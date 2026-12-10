use super::*;
use crate::parallelism::Impact;

pub fn set_writable(path: &Path) -> io::Result<()> {
    let mut perms = std::fs::symlink_metadata(path)?.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(path, perms)
}

pub(crate) fn is_transient_lock(err: &io::Error) -> bool {
    cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33))
}

fn lock_delays(impact: Impact) -> &'static [u64] {
    match impact {
        Impact::Low => &[0],
        Impact::Balanced | Impact::Fast => &[10, 50],
    }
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

/// Retry sharing/lock violations only. ACL and type errors cannot be fixed by waiting.
pub(crate) fn retry_transient(impact: Impact, op: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let mut result = op();
    for &delay in lock_delays(impact) {
        if !result.as_ref().is_err_and(is_transient_lock) {
            break;
        }
        deletion_checkpoint()?;
        if delay != 0 {
            std::thread::park_timeout(std::time::Duration::from_millis(delay));
        }
        deletion_checkpoint()?;
        result = op();
    }
    result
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
    impact: Impact,
) -> io::Result<()> {
    let result = already_absent(retry_transient(impact, || {
        let err = match op(path) {
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => err,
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
    }));
    #[cfg(windows)]
    if result
        .as_ref()
        .is_err_and(|err| err.kind() == io::ErrorKind::PermissionDenied)
    {
        // The POSIX disposition path can remove entries when the parent ACL
        // prevents the ordinary Win32 remove call from changing attributes.
        return already_absent(crate::winapi::force_delete(path));
    }
    result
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

pub(super) fn delete_symlink_for(path: &Path, impact: Impact) -> io::Result<()> {
    already_absent(retry_transient(impact, || {
        let meta = std::fs::symlink_metadata(path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            let attrs = meta.file_attributes();
            if attrs & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                let remove = || {
                    if attrs & crate::winapi::FILE_ATTRIBUTE_DIRECTORY != 0 {
                        std::fs::remove_dir(path)
                    } else {
                        std::fs::remove_file(path)
                    }
                };
                return match remove() {
                    Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                        set_writable(path)?;
                        remove()
                    }
                    result => result,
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
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_retry_budget_depends_on_profile() {
        assert_eq!(lock_delays(Impact::Low), &[0]);
        assert_eq!(lock_delays(Impact::Balanced), &[10, 50]);
        assert_eq!(lock_delays(Impact::Fast), &[10, 50]);
        assert!(!is_transient_lock(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }
}
