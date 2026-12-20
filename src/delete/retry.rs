use super::*;
use crate::parallelism::Impact;

pub fn set_writable(path: &Path) -> io::Result<()> {
    let mut perms = std::fs::symlink_metadata(path)?.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(path, perms)
}

/// Only already-open handles admit a retry. A name is not an identity:
/// after an initial share denial a different file may appear under that name.
/// Never hand a path, closure that re-opens a name, or overwrite operation to
/// this policy. The only callers issue disposition on the borrowed handle.
#[cfg(any(windows, test))]
pub(crate) trait HeldEntry {}
#[cfg(windows)]
impl HeldEntry for crate::winapi::NtHandle {}
#[cfg(windows)]
impl HeldEntry for crate::winapi::DirHandle {}
#[cfg(windows)]
impl HeldEntry for std::os::windows::io::OwnedHandle {}

#[cfg(any(windows, test))]
const RETRY_BUDGET_MS: u64 = 80;
#[cfg(any(windows, test))]
fn lock_delays(impact: Impact) -> &'static [u64] {
    match impact {
        Impact::Low => &[8],
        Impact::Balanced | Impact::Fast => &[10, 40],
    }
}

#[cfg(any(windows, test))]
fn retry_pinned_with<H: HeldEntry>(
    handle: &H,
    impact: Impact,
    mut op: impl FnMut(&H) -> io::Result<()>,
    mut wait: impl FnMut(u64) -> io::Result<()>,
    elapsed: impl Fn() -> u64,
) -> io::Result<()> {
    let mut result = op(handle);
    for &ms in lock_delays(impact) {
        if !matches!(
            result.as_ref().err().and_then(|err| err.raw_os_error()),
            Some(32 | 33)
        ) {
            break;
        }
        if elapsed().saturating_add(ms) > RETRY_BUDGET_MS {
            break;
        }
        wait(ms)?;
        if elapsed() >= RETRY_BUDGET_MS {
            break;
        }
        result = op(handle);
        // If the error changes to access denial while waiting, report that
        // outcome; do not fall through to code which reopens a name.
        if result.as_ref().is_err_and(|err| {
            err.kind() == io::ErrorKind::PermissionDenied
                && !matches!(err.raw_os_error(), Some(32 | 33))
        }) {
            return result.map_err(io::Error::other);
        }
    }
    result
}

#[cfg(windows)]
pub(crate) fn retry_pinned<H: HeldEntry>(
    handle: &H,
    impact: Impact,
    op: impl Fn(&H) -> io::Result<()>,
) -> io::Result<()> {
    // The timer is started lazily: the success path does not query the clock.
    let start = std::cell::OnceCell::new();
    retry_pinned_with(
        handle,
        impact,
        op,
        |ms| {
            deletion_checkpoint()?;
            crate::stop::wait_for_lock_delay(std::time::Duration::from_millis(ms));
            deletion_checkpoint()
        },
        || {
            start
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_millis() as u64
        },
    )
}

pub(super) fn deletion_checkpoint() -> io::Result<()> {
    crate::stop::wait_if_paused();
    if crate::stop::is_stop_requested() {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "cancelled by user",
        ))
    } else {
        Ok(())
    }
}

fn already_absent(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn remove_with_recovery(
    path: &Path,
    op: impl Fn(&Path) -> io::Result<()>,
    is_dir: bool,
    _impact: Impact,
) -> io::Result<()> {
    // A transient sharing violation on open provides no stable identity.
    // Report it immediately. Do not delete a replacement at the same path.
    already_absent((|| {
        let err = match op(path) {
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !(cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33))) =>
            {
                err
            }
            other => return other,
        };
        let meta = std::fs::symlink_metadata(path)?;
        if meta.is_dir() != is_dir || meta.file_type().is_symlink() {
            return Err(err);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(err);
            }
        }
        if !meta.permissions().readonly() {
            return Err(err);
        }
        deletion_checkpoint()?;
        set_writable(path)?;
        deletion_checkpoint()?;
        op(path)
    })())
}

pub fn remove_file_with_retry(path: &Path) -> io::Result<()> {
    remove_file_with_retry_impact(path, Impact::Balanced)
}

pub fn remove_file_with_retry_impact(path: &Path, impact: Impact) -> io::Result<()> {
    #[cfg(test)]
    if is_injected_failure(path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "injected remove_file failure",
        ));
    }
    remove_with_recovery(path, |p| std::fs::remove_file(p), false, impact)
}

pub fn remove_dir_with_retry(path: &Path) -> io::Result<()> {
    remove_dir_with_retry_impact(path, Impact::Balanced)
}

pub(crate) fn remove_dir_with_retry_impact(path: &Path, impact: Impact) -> io::Result<()> {
    remove_with_recovery(path, |p| std::fs::remove_dir(p), true, impact)
}

pub fn delete_symlink(path: &Path) -> io::Result<()> {
    delete_symlink_for(path, Impact::Balanced)
}

pub(super) fn delete_symlink_for(path: &Path, _impact: Impact) -> io::Result<()> {
    already_absent((|| {
        let meta = std::fs::symlink_metadata(path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            let attrs = meta.file_attributes();
            if attrs & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                // Do not chmod a link by name on failure: that can mutate
                // permissions on its target, which may lie outside the tree.
                return if attrs & crate::winapi::FILE_ATTRIBUTE_DIRECTORY != 0 {
                    std::fs::remove_dir(path)
                } else {
                    std::fs::remove_file(path)
                };
            }
        }
        #[cfg(not(windows))]
        if meta.file_type().is_symlink() {
            return std::fs::remove_file(path);
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no longer a symbolic link",
        ))
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Held(u64);
    impl HeldEntry for Held {}

    #[test]
    fn sharing_release_then_success_touches_only_the_pinned_entry() {
        let original = Held(7);
        let current_name = Cell::new(7);
        let mut seen = Vec::new();
        let elapsed = Cell::new(0);
        retry_pinned_with(
            &original,
            Impact::Balanced,
            |h| {
                seen.push(h.0);
                match seen.len() {
                    1 => Err(io::Error::from_raw_os_error(32)),
                    2 => Err(io::Error::from_raw_os_error(33)),
                    _ => Ok(()),
                }
            },
            |delay| {
                current_name.set(9); // Name was replaced during the wait.
                elapsed.set(elapsed.get() + delay);
                Ok(())
            },
            || elapsed.get(),
        )
        .unwrap();
        assert_eq!(seen, [7, 7, 7]);
        assert_eq!(current_name.get(), 9);
        assert_eq!(elapsed.get(), 50);
    }

    #[test]
    fn persistent_locks_have_a_fixed_retry_budget_by_profile() {
        for (impact, attempts, delay) in [
            (Impact::Low, 2, 8),
            (Impact::Balanced, 3, 50),
            (Impact::Fast, 3, 50),
        ] {
            for code in [32, 33] {
                let mut calls = 0;
                let elapsed = Cell::new(0);
                let res = retry_pinned_with(
                    &Held(0),
                    impact,
                    |_| {
                        calls += 1;
                        Err(io::Error::from_raw_os_error(code))
                    },
                    |ms| {
                        elapsed.set(elapsed.get() + ms);
                        Ok(())
                    },
                    || elapsed.get(),
                );
                assert_eq!(res.unwrap_err().raw_os_error(), Some(code));
                assert_eq!((calls, elapsed.get()), (attempts, delay));
            }
        }
    }

    #[test]
    fn no_second_attempt_after_cancellation_or_expired_deadline() {
        for cancel in [true, false] {
            let mut calls = 0;
            let elapsed = Cell::new(0);
            let res = retry_pinned_with(
                &Held(0),
                Impact::Balanced,
                |_| {
                    calls += 1;
                    Err(io::Error::from_raw_os_error(32))
                },
                |_| {
                    elapsed.set(RETRY_BUDGET_MS);
                    if cancel {
                        Err(io::ErrorKind::Interrupted.into())
                    } else {
                        Ok(())
                    }
                },
                || elapsed.get(),
            );
            assert_eq!(calls, 1);
            if cancel {
                assert_eq!(res.unwrap_err().kind(), io::ErrorKind::Interrupted);
            } else {
                assert_eq!(res.unwrap_err().raw_os_error(), Some(32));
            }
        }
    }

    #[test]
    fn no_sleep_when_budget_cannot_fit_the_next_delay() {
        let mut calls = 0;
        let err = retry_pinned_with(
            &Held(0),
            Impact::Balanced,
            |_| {
                calls += 1;
                Err(io::Error::from_raw_os_error(32))
            },
            |_| panic!("deadline already too close"),
            || RETRY_BUDGET_MS - 2,
        )
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(err.raw_os_error(), Some(32));
    }

    #[test]
    fn access_denied_missing_type_and_other_errors_never_retry() {
        for code in [2, 3, 5, 19, 87, 145, 267] {
            let mut calls = 0;
            let err = retry_pinned_with(
                &Held(0),
                Impact::Fast,
                |_| {
                    calls += 1;
                    Err(io::Error::from_raw_os_error(code))
                },
                |_| panic!("not a sharing lock"),
                || 0,
            )
            .unwrap_err();
            assert_eq!(calls, 1);
            assert_eq!(err.raw_os_error(), Some(code));
        }
    }

    #[test]
    fn a_lock_followed_by_acl_denial_does_not_reopen_the_name() {
        let mut calls = 0;
        let err = retry_pinned_with(
            &Held(0),
            Impact::Balanced,
            |_| {
                calls += 1;
                if calls == 1 {
                    Err(io::Error::from_raw_os_error(32))
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "ACL denial (os error 5)",
                    ))
                }
            },
            |_| Ok(()),
            || 0,
        )
        .unwrap_err();
        assert_eq!(calls, 2);
        assert_ne!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("os error 5"));
    }

    #[test]
    fn opening_by_name_does_not_retry_the_replacement() {
        let calls = Cell::new(0);
        for code in [32, 33] {
            calls.set(0);
            let err = remove_with_recovery(
                Path::new("fixture.tmp"),
                |_| {
                    calls.set(calls.get() + 1);
                    Err(io::Error::from_raw_os_error(code))
                },
                false,
                Impact::Fast,
            )
            .unwrap_err();
            assert_eq!(calls.get(), 1);
            assert_eq!(err.raw_os_error(), Some(code));
        }
    }
}
