//! Pre-deletion risk badge inspection and Windows verbatim broken-name helpers.
//!
//! All inspection in this module is fast, read-only, and never follows
//! symlinks or Windows reparse points.

use std::fs;
use std::path::{Path, PathBuf};

use crate::protect::{check_custom_protected, CustomProtectLevel, CustomProtectedRule};

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
#[cfg(windows)]
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
#[cfg(windows)]
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// Risk indicators surfaced before deleting a target path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RiskBadge {
    /// Cloud-synced or placeholder item (OneDrive, Dropbox, iCloud, or Windows
    /// cloud/offline file attributes).
    CloudFile,
    /// Directory containing a `.git` entry (checked without following symlinks).
    GitRepo,
    /// Network share path (UNC `\\server\share` or `\\?\UNC\...`).
    NetworkPath,
    /// Regular file with multiple hard links when shred mode is enabled.
    HardLinkedShred { links: u32 },
    /// Regular file with named NTFS Alternate Data Streams when shred mode is enabled.
    AlternateDataStreams { count: usize },
    /// Path with a Windows reserved device name, trailing dot/space, or length >= 260.
    VerbatimBrokenName,
    /// Path matched a user-configured custom protection rule requiring double confirmation.
    CustomProtectedConfirm { pattern: String },
    /// Path matched a user-configured custom protection rule blocking deletion.
    CustomProtectedBlock { pattern: String },
}

/// Inspect `path` and return all applicable [`RiskBadge`] warnings.
///
/// This function is read-only and never follows symlinks or reparse points.
pub fn inspect_path_risks(
    path: &Path,
    shred_mode: bool,
    custom_rules: &[CustomProtectedRule],
) -> Vec<RiskBadge> {
    let mut badges = Vec::new();

    if is_network_path(path) {
        badges.push(RiskBadge::NetworkPath);
    }

    if is_broken_windows_name(path) {
        badges.push(RiskBadge::VerbatimBrokenName);
    }

    let meta = fs::symlink_metadata(path).ok();

    if is_cloud_path(path) || meta.as_ref().is_some_and(has_cloud_attributes) {
        badges.push(RiskBadge::CloudFile);
    }

    if let Some(meta) = meta.as_ref().filter(|m| !is_reparse_or_symlink(m)) {
        if meta.is_dir() && fs::symlink_metadata(path.join(".git")).is_ok() {
            badges.push(RiskBadge::GitRepo);
        }

        if shred_mode && meta.is_file() {
            if let Some(links) = hard_link_count(path, meta).filter(|&links| links > 1) {
                badges.push(RiskBadge::HardLinkedShred { links });
            }
            let ads = crate::shred::list_alternate_data_streams(path);
            if !ads.is_empty() {
                badges.push(RiskBadge::AlternateDataStreams { count: ads.len() });
            }
        }
    }

    if let Some(matched) = check_custom_protected(path, custom_rules) {
        match matched.level {
            CustomProtectLevel::Block => {
                badges.push(RiskBadge::CustomProtectedBlock {
                    pattern: matched.pattern,
                });
            }
            CustomProtectLevel::DoubleConfirm => {
                badges.push(RiskBadge::CustomProtectedConfirm {
                    pattern: matched.pattern,
                });
            }
        }
    }

    badges
}

/// Returns `true` if `path` contains a Windows reserved device name
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`), a component
/// ending in a dot or space (such as `foo.` or `foo `), or has a logical
/// path length of at least 260 UTF-16 code units (`MAX_PATH`).
pub fn is_broken_windows_name(path: &Path) -> bool {
    const MAX_PATH_LEN: usize = 260;

    let raw = path.to_string_lossy();
    let (logical_len, remainder) = if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if starts_with_ignore_ascii_case(rest, br"UNC\") {
            let unc_tail = &rest[4..];
            (2 + unc_tail.encode_utf16().count(), unc_tail)
        } else {
            (rest.encode_utf16().count(), rest)
        }
    } else if let Some(rest) = raw.strip_prefix(r"\\.\") {
        (rest.encode_utf16().count(), rest)
    } else {
        (raw.encode_utf16().count(), raw.as_ref())
    };

    if logical_len >= MAX_PATH_LEN {
        return true;
    }

    for (index, component) in remainder
        .split(['\\', '/'])
        .filter(|c| !c.is_empty())
        .enumerate()
    {
        if component == "." || component == ".." {
            continue;
        }
        if index == 0 && is_drive_component(component) {
            continue;
        }
        if component.ends_with('.') || component.ends_with(' ') {
            return true;
        }
        if is_reserved_windows_device_name(component) {
            return true;
        }
    }

    false
}

/// Convert an absolute Windows drive or UNC path into a verbatim `\\?\...` or
/// `\\?\UNC\...` path without normalizing or mangling trailing dots/spaces or
/// reserved device names.
///
/// Returns `None` for relative paths, drive-relative paths (`C:foo`), device
/// namespace paths (`\\.\...`), or non-Windows paths.
#[cfg(windows)]
pub fn to_verbatim_path(path: &Path) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const BACKSLASH: u16 = b'\\' as u16;
    const SLASH: u16 = b'/' as u16;
    const QUESTION: u16 = b'?' as u16;
    const DOT: u16 = b'.' as u16;
    const COLON: u16 = b':' as u16;

    let raw: Vec<u16> = path.as_os_str().encode_wide().collect();
    if raw.is_empty() {
        return None;
    }

    if raw.starts_with(&[BACKSLASH, BACKSLASH, QUESTION, BACKSLASH]) {
        return Some(path.to_path_buf());
    }

    if raw.starts_with(&[BACKSLASH, BACKSLASH, DOT, BACKSLASH]) {
        return None;
    }

    if raw.starts_with(&[BACKSLASH, BACKSLASH]) {
        let rest = &raw[2..];
        let sep = rest.iter().position(|&c| c == BACKSLASH || c == SLASH)?;
        if sep == 0 || sep + 1 >= rest.len() || matches!(rest[sep + 1], BACKSLASH | SLASH) {
            return None;
        }
        let mut out: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
        out.extend(rest.iter().map(|&c| if c == SLASH { BACKSLASH } else { c }));
        return Some(PathBuf::from(OsString::from_wide(&out)));
    }

    if raw.len() >= 3
        && u8::try_from(raw[0]).is_ok_and(|b| b.is_ascii_alphabetic())
        && raw[1] == COLON
        && matches!(raw[2], BACKSLASH | SLASH)
    {
        let mut out: Vec<u16> = r"\\?\".encode_utf16().collect();
        out.extend(raw.iter().map(|&c| if c == SLASH { BACKSLASH } else { c }));
        return Some(PathBuf::from(OsString::from_wide(&out)));
    }

    None
}

/// Convert an absolute Windows drive or UNC path into a verbatim `\\?\...` or
/// `\\?\UNC\...` path without normalizing or mangling trailing dots/spaces or
/// reserved device names.
///
/// Returns `None` for relative paths, drive-relative paths (`C:foo`), device
/// namespace paths (`\\.\...`), or non-Windows paths.
#[cfg(not(windows))]
pub fn to_verbatim_path(path: &Path) -> Option<PathBuf> {
    let raw = path.to_str()?;
    if raw.is_empty() {
        return None;
    }

    if raw.starts_with(r"\\?\") {
        return Some(path.to_path_buf());
    }

    if raw.starts_with(r"\\.\") {
        return None;
    }

    if let Some(rest) = raw.strip_prefix(r"\\") {
        let sep = rest.find(['\\', '/'])?;
        if sep == 0 || sep + 1 >= rest.len() || matches!(rest.as_bytes()[sep + 1], b'\\' | b'/') {
            return None;
        }
        let normalized = rest.replace('/', r"\");
        return Some(PathBuf::from(format!(r"\\?\UNC\{normalized}")));
    }

    let bytes = raw.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        let normalized = raw.replace('/', r"\");
        return Some(PathBuf::from(format!(r"\\?\{normalized}")));
    }

    None
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn is_drive_component(component: &str) -> bool {
    let bytes = component.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_reserved_windows_device_name(component: &str) -> bool {
    let base = component.split('.').next().unwrap_or(component);
    let base = base.trim_end_matches(' ');
    if base.eq_ignore_ascii_case("CON")
        || base.eq_ignore_ascii_case("PRN")
        || base.eq_ignore_ascii_case("AUX")
        || base.eq_ignore_ascii_case("NUL")
    {
        return true;
    }
    let bytes = base.as_bytes();
    bytes.len() == 4
        && matches!(bytes[3], b'1'..=b'9')
        && (bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT"))
}

fn is_network_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return starts_with_ignore_ascii_case(rest, br"UNC\");
    }
    if raw.starts_with(r"\\.\") {
        return false;
    }
    if let Some(rest) = raw.strip_prefix(r"\\") {
        return !rest.is_empty() && !rest.starts_with(['\\', '/', '?', '.']);
    }
    false
}

fn strip_windows_prefix(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if starts_with_ignore_ascii_case(rest, br"UNC\") {
            return &rest[4..];
        }
        return rest;
    }
    if let Some(rest) = raw.strip_prefix(r"\\.\") {
        return rest;
    }
    raw
}

fn is_cloud_component(component: &str) -> bool {
    component.eq_ignore_ascii_case("onedrive")
        || starts_with_ignore_ascii_case(component, b"onedrive - ")
        || component.eq_ignore_ascii_case("dropbox")
        || starts_with_ignore_ascii_case(component, b"dropbox (")
        || component.eq_ignore_ascii_case("iclouddrive")
        || component.eq_ignore_ascii_case("icloud drive")
        || component.eq_ignore_ascii_case("com~apple~clouddocs")
}

#[cfg(windows)]
fn path_starts_with_ci(path: &str, root: &str) -> bool {
    let mut path_parts = path.split(['\\', '/']).filter(|s| !s.is_empty());
    let mut root_parts = root.split(['\\', '/']).filter(|s| !s.is_empty());
    let Some(first_root) = root_parts.next() else {
        return false;
    };
    if !path_parts
        .next()
        .is_some_and(|p| p.eq_ignore_ascii_case(first_root))
    {
        return false;
    }
    for part in root_parts {
        if !path_parts
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case(part))
        {
            return false;
        }
    }
    true
}

fn is_cloud_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let stripped = strip_windows_prefix(&raw);
    for component in stripped.split(['\\', '/']).filter(|c| !c.is_empty()) {
        if is_cloud_component(component) {
            return true;
        }
    }
    #[cfg(windows)]
    {
        for var in ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"] {
            if let Ok(root) = std::env::var(var) {
                let root = root.trim_end_matches(['\\', '/']);
                if !root.is_empty() && path_starts_with_ci(stripped, strip_windows_prefix(root)) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(windows)]
fn has_cloud_attributes(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const CLOUD_MASK: u32 = FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    meta.file_attributes() & CLOUD_MASK != 0
}

#[cfg(not(windows))]
fn has_cloud_attributes(_meta: &fs::Metadata) -> bool {
    false
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn hard_link_count(path: &Path, _meta: &fs::Metadata) -> Option<u32> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let opened_meta = file.metadata().ok()?;
    if opened_meta.file_type().is_symlink()
        || opened_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !opened_meta.is_file()
    {
        return None;
    }
    crate::winapi::link_count(&file).ok()
}

#[cfg(unix)]
fn hard_link_count(_path: &Path, meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    Some(u32::try_from(meta.nlink()).unwrap_or(u32::MAX))
}

#[cfg(not(any(windows, unix)))]
fn hard_link_count(_path: &Path, _meta: &fs::Metadata) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("zap-risk-test-{pid}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_network_path_detection() {
        for path in [
            r"\\server\share",
            r"\\server\share\dir\file.txt",
            r"\\?\UNC\server\share\dir",
            r"\\?\unc\fileserver\public",
        ] {
            let badges = inspect_path_risks(Path::new(path), false, &[]);
            assert!(
                badges.contains(&RiskBadge::NetworkPath),
                "expected NetworkPath for {path}, got {badges:?}"
            );
        }

        for path in [
            r"C:\Users\alice\work",
            r"\\?\C:\Users\alice\work",
            r"\\.\PhysicalDrive0",
            "/tmp/local-file",
        ] {
            let badges = inspect_path_risks(Path::new(path), false, &[]);
            assert!(
                !badges.contains(&RiskBadge::NetworkPath),
                "unexpected NetworkPath for {path}, got {badges:?}"
            );
        }
    }

    #[test]
    fn test_git_repo_detection_and_no_symlink_follow() {
        let dir = temp_dir();

        // Standard repository with `.git` directory.
        let repo = dir.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let badges = inspect_path_risks(&repo, false, &[]);
        assert!(badges.contains(&RiskBadge::GitRepo));

        // Worktree / submodule with `.git` file.
        let worktree = dir.join("worktree");
        fs::create_dir(&worktree).unwrap();
        fs::write(
            worktree.join(".git"),
            b"gitdir: ../repo/.git/worktrees/wt\n",
        )
        .unwrap();
        let badges = inspect_path_risks(&worktree, false, &[]);
        assert!(badges.contains(&RiskBadge::GitRepo));

        // Plain directory without `.git`.
        let plain = dir.join("plain");
        fs::create_dir(&plain).unwrap();
        let badges = inspect_path_risks(&plain, false, &[]);
        assert!(!badges.contains(&RiskBadge::GitRepo));

        // Symlink to a git repo must NOT be followed.
        let link = dir.join("repo-link");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&repo, &link).is_ok();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&repo, &link).is_ok();
        #[cfg(not(any(windows, unix)))]
        let linked = false;

        if linked {
            let badges = inspect_path_risks(&link, false, &[]);
            assert!(
                !badges.contains(&RiskBadge::GitRepo),
                "symlink must not be followed to detect GitRepo"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_verbatim_broken_windows_names() {
        let long_path = format!(r"C:\work\{}", "a".repeat(260));
        for path in [
            r"C:\tmp\aux",
            r"C:\tmp\AUX",
            r"C:\tmp\nul",
            r"C:\tmp\CON.txt",
            r"C:\tmp\prn.log",
            r"C:\tmp\com1",
            r"C:\tmp\COM9.dat",
            r"C:\tmp\lpt1",
            r"C:\tmp\LPT9",
            r"C:\tmp\foo.",
            r"C:\tmp\foo ",
            r"C:\tmp\aux\child.txt",
            r"\\?\C:\tmp\foo.",
            long_path.as_str(),
        ] {
            assert!(
                is_broken_windows_name(Path::new(path)),
                "expected broken: {path}"
            );
            let badges = inspect_path_risks(Path::new(path), false, &[]);
            assert!(
                badges.contains(&RiskBadge::VerbatimBrokenName),
                "expected VerbatimBrokenName for {path}, got {badges:?}"
            );
        }

        for path in [
            r"C:\tmp\normal.txt",
            r"C:\tmp\.gitignore",
            r"C:\tmp\console.txt",
            r"C:\tmp\com0",
            r"C:\tmp\com10",
            r"C:\tmp\lpt0",
            r"C:\tmp\lpt10",
            r".\relative\file.txt",
            r"..\parent\file.txt",
        ] {
            assert!(
                !is_broken_windows_name(Path::new(path)),
                "unexpected broken: {path}"
            );
            let badges = inspect_path_risks(Path::new(path), false, &[]);
            assert!(
                !badges.contains(&RiskBadge::VerbatimBrokenName),
                "unexpected VerbatimBrokenName for {path}, got {badges:?}"
            );
        }
    }

    #[test]
    fn test_to_verbatim_path() {
        assert_eq!(
            to_verbatim_path(Path::new(r"C:\dir\foo.")),
            Some(PathBuf::from(r"\\?\C:\dir\foo."))
        );
        assert_eq!(
            to_verbatim_path(Path::new(r"C:\dir\foo ")),
            Some(PathBuf::from(r"\\?\C:\dir\foo "))
        );
        assert_eq!(
            to_verbatim_path(Path::new(r"C:\dir\aux")),
            Some(PathBuf::from(r"\\?\C:\dir\aux"))
        );
        assert_eq!(
            to_verbatim_path(Path::new("C:/dir/foo.")),
            Some(PathBuf::from(r"\\?\C:\dir\foo."))
        );
        assert_eq!(
            to_verbatim_path(Path::new(r"\\server\share\foo.")),
            Some(PathBuf::from(r"\\?\UNC\server\share\foo."))
        );
        assert_eq!(
            to_verbatim_path(Path::new(r"\\?\C:\dir\foo.")),
            Some(PathBuf::from(r"\\?\C:\dir\foo."))
        );
        assert_eq!(
            to_verbatim_path(Path::new(r"\\?\UNC\server\share\foo ")),
            Some(PathBuf::from(r"\\?\UNC\server\share\foo "))
        );

        for non_convertible in [
            "",
            r"relative\foo.",
            "C:",
            r"C:relative\foo",
            r"\\.\PhysicalDrive0",
            r"\\server",
            r"\\server\",
            "/unix/absolute/path",
        ] {
            assert_eq!(
                to_verbatim_path(Path::new(non_convertible)),
                None,
                "expected None for {non_convertible:?}"
            );
        }
    }

    #[test]
    fn test_custom_protected_confirm_and_block() {
        let rules = vec![
            CustomProtectedRule {
                pattern: ".env".into(),
                level: CustomProtectLevel::DoubleConfirm,
            },
            CustomProtectedRule {
                pattern: "*.kdbx".into(),
                level: CustomProtectLevel::Block,
            },
        ];

        let confirm_badges = inspect_path_risks(Path::new("project/.env"), false, &rules);
        assert!(confirm_badges.contains(&RiskBadge::CustomProtectedConfirm {
            pattern: ".env".into(),
        }));
        assert!(!confirm_badges
            .iter()
            .any(|b| matches!(b, RiskBadge::CustomProtectedBlock { .. })));

        let block_badges = inspect_path_risks(Path::new("vault/secrets.kdbx"), false, &rules);
        assert!(block_badges.contains(&RiskBadge::CustomProtectedBlock {
            pattern: "*.kdbx".into(),
        }));
        assert!(!block_badges
            .iter()
            .any(|b| matches!(b, RiskBadge::CustomProtectedConfirm { .. })));

        let clean_badges = inspect_path_risks(Path::new("notes/readme.txt"), false, &rules);
        assert!(clean_badges.is_empty());
    }

    #[test]
    fn test_cloud_path_detection() {
        for path in [
            r"C:\Users\alice\OneDrive\docs\report.docx",
            r"C:\Users\alice\OneDrive - Contoso\file.txt",
            r"C:\Users\alice\Dropbox\photos",
            r"C:\Users\alice\iCloudDrive\notes.txt",
            "/Users/alice/Library/Mobile Documents/com~apple~CloudDocs/file.txt",
        ] {
            let badges = inspect_path_risks(Path::new(path), false, &[]);
            assert!(
                badges.contains(&RiskBadge::CloudFile),
                "expected CloudFile for {path}, got {badges:?}"
            );
        }
    }

    #[test]
    fn test_hard_linked_shred_badge() {
        let dir = temp_dir();
        let original = dir.join("original.txt");
        let link = dir.join("link.txt");
        fs::write(&original, b"shared payload").unwrap();
        fs::hard_link(&original, &link).unwrap();

        let shred_badges = inspect_path_risks(&link, true, &[]);
        assert!(
            shred_badges.contains(&RiskBadge::HardLinkedShred { links: 2 }),
            "expected HardLinkedShred {{ links: 2 }}, got {shred_badges:?}"
        );

        let normal_badges = inspect_path_risks(&link, false, &[]);
        assert!(
            !normal_badges
                .iter()
                .any(|b| matches!(b, RiskBadge::HardLinkedShred { .. })),
            "HardLinkedShred should only appear when shred_mode is true"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_alternate_data_streams_shred_badge() {
        let dir = temp_dir();
        let file = dir.join("with-ads.txt");
        fs::write(&file, b"primary stream").unwrap();

        let mut ads_os = file.as_os_str().to_os_string();
        ads_os.push(":secret");
        let ads_path = PathBuf::from(ads_os);

        // Skip cleanly if the temp directory is not on an ADS-capable filesystem (e.g. FAT32).
        if fs::write(&ads_path, b"hidden stream").is_err() {
            let _ = fs::remove_dir_all(&dir);
            return;
        }

        let shred_badges = inspect_path_risks(&file, true, &[]);
        assert!(
            shred_badges.contains(&RiskBadge::AlternateDataStreams { count: 1 }),
            "expected AlternateDataStreams {{ count: 1 }}, got {shred_badges:?}"
        );

        let normal_badges = inspect_path_risks(&file, false, &[]);
        assert!(
            !normal_badges
                .iter()
                .any(|b| matches!(b, RiskBadge::AlternateDataStreams { .. })),
            "AlternateDataStreams should only appear when shred_mode is true"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
