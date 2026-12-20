use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Condvar, LazyLock, Mutex};

use rand::RngCore;

const MAX_CONCURRENT_SHREDS: usize = 2;
static SHRED_SLOTS: LazyLock<(Mutex<usize>, Condvar)> =
    LazyLock::new(|| (Mutex::new(0), Condvar::new()));

const MIN_SHRED_PASSES: usize = 1;

/// Overwrite buffer size. 1 MiB keeps syscall count low on multi-GB files
/// while staying cheap to allocate per shredded file.
const SHRED_BUF_BYTES: usize = 1024 * 1024;

struct ShredPermit;

impl ShredPermit {
    fn acquire() -> io::Result<Self> {
        let (lock, signal) = &*SHRED_SLOTS;
        let mut active = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        while *active >= MAX_CONCURRENT_SHREDS {
            if crate::stop::is_stop_requested() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "shred cancelled",
                ));
            }
            let waited = signal
                .wait_timeout(active, std::time::Duration::from_millis(100))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            active = waited.0;
        }
        *active += 1;
        Ok(Self)
    }
}

impl Drop for ShredPermit {
    fn drop(&mut self) {
        let (lock, signal) = &*SHRED_SLOTS;
        let mut active = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *active = active.saturating_sub(1);
        signal.notify_one();
    }
}

pub fn shred_file(path: &Path, passes: usize) -> io::Result<()> {
    let original = capture_original(path)?;
    shred_selected(path, passes, &original)
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "shred target identity unavailable or changed",
    )
}

#[cfg(windows)]
fn open_entry(path: &Path, access: u32) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = OpenOptions::new()
        .access_mode(access | FILE_READ_ATTRIBUTES)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    validate_shred_metadata(&file.metadata()?)?;
    Ok(file)
}

#[cfg(windows)]
fn capture_original(path: &Path) -> io::Result<fs::File> {
    // Pin the original before inspecting it, including empty and multi-link files.
    open_entry(path, 0)
}

#[cfg(windows)]
fn identity(file: &fs::File) -> io::Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct FileIdInfo {
        volume: u64,
        id: [u8; 16],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut std::ffi::c_void,
            class: i32,
            info: *mut std::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    let mut info = FileIdInfo {
        volume: 0,
        id: [0; 16],
    };
    // SAFETY: class 18 returns FILE_ID_INFO into this correctly sized live buffer.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            18,
            std::ptr::addr_of_mut!(info).cast(),
            std::mem::size_of::<FileIdInfo>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if info.id == [0; 16] {
        return Err(changed());
    }
    Ok((info.volume, info.id))
}

#[cfg(windows)]
fn shred_selected(path: &Path, passes: usize, original: &fs::File) -> io::Result<()> {
    use crate::winapi;
    use std::os::windows::io::OwnedHandle;
    let expected = identity(original)?;
    let verified = |access| {
        let file = open_entry(path, access)?;
        if identity(&file)? != expected {
            return Err(changed());
        }
        Ok(file)
    };
    let shared = link_count(original)? > 1;
    let access = winapi::ACCESS_DELETE | if shared { 0 } else { winapi::ACCESS_WRITE_DATA };
    let mut file = match verified(access) {
        Err(e)
            if e.kind() == io::ErrorKind::PermissionDenied
                && !shared
                && original.metadata()?.permissions().readonly() =>
        {
            let attrs = OwnedHandle::from(verified(winapi::ACCESS_WRITE_ATTRIBUTES)?);
            if link_count(original)? != 1 || !winapi::clear_readonly(&attrs)? {
                return Err(e);
            }
            verified(access)?
        }
        result => result?,
    };
    let scrub = !shared && matches!(overwrite(&mut file, passes)?, Overwrite::Done);
    let handle = OwnedHandle::from(file);
    if scrub {
        let name: Vec<u16> = random_name().encode_utf16().collect();
        let _ = winapi::rename_in_place(&handle, &name);
    }
    match winapi::delete_posix(&handle) {
        Err(e) if winapi::is_posix_delete_unsupported(&e) => winapi::delete_legacy(&handle),
        result => result,
    }
}

#[cfg(not(windows))]
fn capture_original(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    validate_shred_metadata(&meta)?;
    Ok(meta)
}

#[cfg(unix)]
fn verify(expected: &fs::Metadata, current: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    validate_shred_metadata(current)?;
    if expected.ino() == 0 || expected.dev() != current.dev() || expected.ino() != current.ino() {
        return Err(changed());
    }
    Ok(())
}

#[cfg(unix)]
fn shred_selected(path: &Path, passes: usize, expected: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if expected.nlink() > 1 {
        verify(expected, &fs::symlink_metadata(path)?)?;
        return fs::remove_file(path);
    }
    let mut options = OpenOptions::new();
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Linux exposes O_NOFOLLOW so the open itself is race-safe. Without
        // this, a link swap after symlink_metadata() could redirect writes.
        const O_NOFOLLOW: i32 = 0x20_000;
        options.custom_flags(O_NOFOLLOW);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x100;
        options.custom_flags(O_NOFOLLOW);
    }
    let mut file = match options.write(true).open(path) {
        Err(e)
            if e.kind() == io::ErrorKind::PermissionDenied && expected.permissions().readonly() =>
        {
            let attrs = options.write(false).read(true).open(path)?;
            let meta = attrs.metadata()?;
            verify(expected, &meta)?;
            if meta.nlink() != 1 {
                return Err(e);
            }
            attrs.set_permissions(fs::Permissions::from_mode(meta.mode() | 0o200))?;
            options.read(false).write(true).open(path)?
        }
        result => result?,
    };
    verify(expected, &file.metadata()?)?;
    let outcome = overwrite(&mut file, passes)?;
    verify(expected, &fs::symlink_metadata(path)?)?;
    match outcome {
        Overwrite::HardLinked => fs::remove_file(path),
        Overwrite::Done => remove_with_scrubbed_name(path, expected),
    }
}

#[cfg(not(any(windows, unix)))]
fn shred_selected(_: &Path, _: usize, _: &fs::Metadata) -> io::Result<()> {
    Err(changed())
}

fn validate_shred_metadata(meta: &fs::Metadata) -> io::Result<()> {
    if meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to shred a symbolic link; link left untouched",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x0400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to shred a reparse point; entry left untouched",
            ));
        }
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shred requires a regular file",
        ));
    }
    Ok(())
}

/// Result of [`overwrite`].
pub(crate) enum Overwrite {
    /// Every byte was overwritten and synced; the caller deletes the file.
    Done,
    /// Left untouched: other hard links share the data. A hard-linked file
    /// shares its data with names outside the deletion target (pnpm stores,
    /// dedup tools). Overwriting it would destroy that data too, and the
    /// content stays reachable through the other links anyway — so the
    /// caller only removes this name.
    HardLinked,
}

/// Overwrite the whole content of an open, writable file in place:
/// `passes - 1` random passes, then zeros, each synced to the device.
pub(crate) fn overwrite(file: &mut fs::File, passes: usize) -> io::Result<Overwrite> {
    let _permit = ShredPermit::acquire()?;
    match link_count(file)? {
        0 => return Err(changed()),
        1 => (),
        _ => return Ok(Overwrite::HardLinked),
    }
    let passes = passes.max(MIN_SHRED_PASSES);
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(Overwrite::Done);
    }

    // Cap the buffer at the file length — no point allocating 1 MiB to
    // shred a 4 KiB file.
    let mut buf = vec![0u8; SHRED_BUF_BYTES.min(len.max(1) as usize)];
    let mut rng = rand::thread_rng();

    for pass in 0..passes {
        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "shred cancelled",
            ));
        }
        file.seek(SeekFrom::Start(0))?;
        let mut written = 0u64;

        while written < len {
            crate::stop::wait_if_paused();
            if crate::stop::is_stop_requested() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "shred cancelled",
                ));
            }
            let chunk = ((len - written) as usize).min(buf.len());
            if pass < passes - 1 {
                rng.fill_bytes(&mut buf[..chunk]);
            } else {
                buf[..chunk].fill(0);
            }
            file.write_all(&buf[..chunk])?;
            written += chunk as u64;
        }
        file.flush()?;
        // `flush` only empties userspace buffers; force each pass onto the
        // physical device, otherwise the OS may coalesce all passes into a
        // single write and the overwrite guarantee is lost.
        file.sync_data()?;
    }
    Ok(Overwrite::Done)
}

/// Random 12-letter name used to hide a shredded file's original name.
pub(crate) fn random_name() -> String {
    let mut rng = rand::thread_rng();
    (0..12)
        .map(|_| char::from(b'a' + (rng.next_u32() % 26) as u8))
        .collect()
}

#[cfg(windows)]
fn link_count(file: &fs::File) -> io::Result<u32> {
    crate::winapi::link_count(file)
}

#[cfg(unix)]
fn link_count(file: &fs::File) -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink() as u32)
}

#[cfg(not(any(windows, unix)))]
fn link_count(_file: &fs::File) -> io::Result<u32> {
    Ok(1)
}

/// The overwrite passes destroy the contents, but the original *filename*
/// would still linger in directory metadata (and journals like NTFS $LogFile)
/// after a plain remove. Rename to an anonymous name first so the deleted
/// entry no longer reveals what the file was called. Best-effort: if the
/// rename fails (e.g. a name collision or permissions), fall back to
/// deleting under the original name — content destruction already happened.
#[cfg(unix)]
fn remove_with_scrubbed_name(path: &Path, expected: &fs::Metadata) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        for _ in 0..3 {
            verify(expected, &fs::symlink_metadata(path)?)?;
            let scrubbed = parent.join(random_name());
            if fs::symlink_metadata(&scrubbed).is_ok() {
                continue;
            }
            if fs::rename(path, &scrubbed).is_ok() {
                verify(expected, &fs::symlink_metadata(&scrubbed)?)?;
                return fs::remove_file(&scrubbed);
            }
            break;
        }
    }
    verify(expected, &fs::symlink_metadata(path)?)?;
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> std::path::PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("zap-shred-test-{}-{}", id, random_name()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn replacement_survives_shred_open() {
        for data in [b"original".as_slice(), b""] {
            let dir = temp_dir();
            let path = dir.join("selected");
            let moved = dir.join("moved");
            fs::write(&path, data).unwrap();
            {
                let original = capture_original(&path).unwrap();
                fs::rename(&path, &moved).unwrap();
                fs::write(&path, b"survivor").unwrap();
                assert_eq!(
                    shred_selected(&path, 1, &original).unwrap_err().kind(),
                    io::ErrorKind::InvalidData
                );
                assert_eq!(fs::read(&path).unwrap(), b"survivor");
                assert_eq!(fs::read(&moved).unwrap(), data);
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn test_shred_file_removes_file() {
        let dir = temp_dir();
        let path = dir.join("secret.txt");
        let original = b"top secret data that must be destroyed completely";
        fs::write(&path, original).unwrap();

        shred_file(&path, 3).unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_shred_file_multiple_passes() {
        let dir = temp_dir();
        let path = dir.join("data.bin");
        let data = vec![0xAAu8; 4096];
        fs::write(&path, &data).unwrap();

        shred_file(&path, 7).unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_shred_file_rejects_symlink_without_touching_target() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir();
        let target = dir.join("outside.txt");
        let link = dir.join("selected.txt");
        fs::write(&target, b"must survive").unwrap();
        symlink(&target, &link).unwrap();

        let err = shred_file(&link, 3).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(&target).unwrap(), b"must survive");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_shred_file_nonexistent() {
        let dir = temp_dir();
        let result = shred_file(&dir.join("no-such-file"), 1);
        assert!(result.is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_shred_leaves_directory_empty() {
        // The name-scrubbing rename must not leave the anonymous file behind.
        let dir = temp_dir();
        let path = dir.join("secret-name.txt");
        fs::write(&path, b"payload").unwrap();
        shred_file(&path, 2).unwrap();
        assert!(!path.exists());
        let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert!(leftovers.is_empty(), "no files may remain after shred");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_shred_hard_link_keeps_data_of_other_names() {
        // Regression: shredding one name of a hard-linked file zeroed the
        // data of the other name, which lives outside the deletion target.
        let dir = temp_dir();
        let outside = dir.join("outside.txt");
        let link = dir.join("link.txt");
        fs::write(&outside, b"IMPORTANT DATA").unwrap();
        fs::hard_link(&outside, &link).unwrap();

        shred_file(&link, 3).unwrap();
        assert!(!link.exists());
        assert_eq!(fs::read(&outside).unwrap(), b"IMPORTANT DATA");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shred_readonly_files() {
        let dir = temp_dir();
        let path = dir.join("readonly");
        for data in [b"original".as_slice(), b""] {
            fs::write(&path, data).unwrap();
            let mut permissions = fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&path, permissions).unwrap();
            shred_file(&path, 1).unwrap();
            assert!(!path.exists());
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn test_shred_empty_file() {
        let dir = temp_dir();
        let path = dir.join("empty.bin");
        std::fs::File::create(&path).unwrap();
        assert!(path.exists());
        shred_file(&path, 1).unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
