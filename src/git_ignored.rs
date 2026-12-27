//! Discovery of Git-ignored files and directories with optional secret protection.
//!
//! Used by `--git-ignored` and `--keep-secrets` to safely target build artifacts
//! and untracked ignored outputs inside a Git repository without ever touching
//! `.git` metadata or sensitive local files such as `.env` or private keys.

use glob::{MatchOptions, Pattern};
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Default filename glob patterns treated as local secrets when `--keep-secrets`
/// is enabled.
pub const DEFAULT_SECRET_PATTERNS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "appsettings.Development.json",
    "id_rsa",
    "id_ed25519",
];

/// Maximum directory nesting depth inspected when checking whether an ignored
/// directory contains a secret file.
const SECRET_DIR_SCAN_DEPTH: usize = 3;

/// Maximum number of filesystem entries inspected per ignored directory during
/// secret detection so huge trees (e.g. `node_modules`) remain fast.
const SECRET_DIR_SCAN_ENTRY_LIMIT: usize = 4096;

/// Result of scanning a Git repository for ignored paths.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GitIgnoredScan {
    pub repo_root: PathBuf,
    pub targets: Vec<PathBuf>,
    pub kept_secrets: Vec<PathBuf>,
}

fn secret_match_options() -> MatchOptions {
    MatchOptions {
        case_sensitive: false,
        require_literal_separator: false,
        require_literal_leading_dot: false,
    }
}

/// Returns `true` if `path`'s filename matches any pattern in
/// [`DEFAULT_SECRET_PATTERNS`] (case-insensitively).
pub fn is_secret_path(path: &Path) -> bool {
    let Some(file_name) = path.file_name() else {
        return false;
    };
    let lower_name = file_name.to_string_lossy().to_lowercase();
    let opts = secret_match_options();
    DEFAULT_SECRET_PATTERNS.iter().any(|raw| {
        Pattern::new(&raw.to_lowercase())
            .map(|pat| pat.matches_with(&lower_name, opts))
            .unwrap_or(false)
    })
}

/// Scan `root` for Git-ignored paths.
///
/// Refuses directories that do not contain a `.git` entry. Never returns `.git`
/// or any path inside `.git`. Prefers `git status --ignored --porcelain=v1 -z -uall`
/// and falls back to a built-in `.gitignore` + `.git/info/exclude` glob matcher
/// if the `git` binary is not installed.
///
/// When `keep_secrets` is `true`, paths matching [`is_secret_path`] (as well as
/// ignored directories containing a secret file) are placed in `kept_secrets`
/// instead of `targets`.
pub fn scan_git_ignored(root: &Path, keep_secrets: bool) -> io::Result<GitIgnoredScan> {
    validate_git_repo(root)?;

    let raw_ignored = match run_git_status_ignored(root) {
        Ok(paths) => paths,
        Err(err) if err.kind() == io::ErrorKind::NotFound => scan_with_gitignore_fallback(root)?,
        Err(err) => return Err(err),
    };

    Ok(partition_scan_results(root, raw_ignored, keep_secrets))
}

fn validate_git_repo(root: &Path) -> io::Result<()> {
    let root_meta = fs::symlink_metadata(root)?;
    if is_symlink_or_reparse(&root_meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to scan symlink or reparse point root: {}",
                root.display()
            ),
        ));
    }
    if !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a directory: {}", root.display()),
        ));
    }

    let git_entry = root.join(".git");
    if fs::symlink_metadata(&git_entry).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a git repository (missing .git): {}", root.display()),
        ));
    }

    Ok(())
}

fn partition_scan_results(
    root: &Path,
    candidates: Vec<PathBuf>,
    keep_secrets: bool,
) -> GitIgnoredScan {
    let mut targets = Vec::new();
    let mut kept_secrets = Vec::new();

    for path in candidates {
        let rel = path.strip_prefix(root).unwrap_or(&path);
        if !is_safe_relative_path(rel) {
            continue;
        }

        if keep_secrets
            && (is_secret_path(&path)
                || dir_contains_secret(&path, SECRET_DIR_SCAN_DEPTH, SECRET_DIR_SCAN_ENTRY_LIMIT))
        {
            kept_secrets.push(path);
        } else {
            targets.push(path);
        }
    }

    targets.sort();
    targets.dedup();
    kept_secrets.sort();
    kept_secrets.dedup();

    GitIgnoredScan {
        repo_root: root.to_path_buf(),
        targets,
        kept_secrets,
    }
}

fn is_git_dir_component(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy()
        .trim_end_matches(['.', ' '])
        .eq_ignore_ascii_case(".git")
}

fn is_safe_relative_path(rel: &Path) -> bool {
    let mut has_normal = false;
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                if is_git_dir_component(part) {
                    return false;
                }
                has_normal = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    has_normal
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn is_plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| !is_symlink_or_reparse(&meta) && meta.is_dir())
        .unwrap_or(false)
}

/// Breadth-first check for secret files inside an ignored directory without
/// following symlinks or reparse points.
fn dir_contains_secret(path: &Path, max_depth: usize, entry_limit: usize) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return false;
    }

    let mut queue = VecDeque::new();
    queue.push_back((path.to_path_buf(), 0usize));
    let mut inspected = 0usize;

    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            inspected += 1;
            if inspected > entry_limit {
                return false;
            }
            let entry_path = entry.path();
            if is_secret_path(&entry_path) {
                return true;
            }
            if depth < max_depth {
                if let Ok(entry_meta) = fs::symlink_metadata(&entry_path) {
                    if !is_symlink_or_reparse(&entry_meta) && entry_meta.is_dir() {
                        queue.push_back((entry_path, depth + 1));
                    }
                }
            }
        }
    }

    false
}

fn run_git_status_ignored(root: &Path) -> io::Result<Vec<PathBuf>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--ignored", "--porcelain=v1", "-z", "-uall"])
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!(
            "git status failed: {}",
            stderr.trim()
        )));
    }

    Ok(parse_git_status_z(root, &output.stdout))
}

fn parse_git_status_z(root: &Path, stdout: &[u8]) -> Vec<PathBuf> {
    let mut results = Vec::new();
    let mut records = stdout.split(|&b| b == 0);

    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }
        let status = &record[..2];
        // Rename/copy porcelain v1 -z records are followed by an extra NUL-terminated source path.
        if matches!(status[0], b'R' | b'C') || matches!(status[1], b'R' | b'C') {
            let _ = records.next();
            continue;
        }
        if !record.starts_with(b"!! ") {
            continue;
        }
        let raw_path = String::from_utf8_lossy(&record[3..]);
        let trimmed = raw_path.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            continue;
        }
        let rel = relative_from_posix(trimmed);
        if is_safe_relative_path(&rel) {
            results.push(root.join(rel));
        }
    }

    results
}

fn relative_from_posix(raw: &str) -> PathBuf {
    let mut rel = PathBuf::new();
    for segment in raw.split(['/', '\\']) {
        if !segment.is_empty() {
            rel.push(segment);
        }
    }
    rel
}

#[derive(Debug, Clone)]
struct IgnoreRule {
    base_rel: String,
    pattern: Pattern,
    negated: bool,
    dir_only: bool,
    anchored: bool,
}

impl IgnoreRule {
    fn parse(line: &str, base_rel: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        let trimmed_start = line.trim_start();
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            return None;
        }

        let mut text = line.trim_end();
        if text.is_empty() {
            return None;
        }

        let (negated, rest) = match text.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        text = rest;

        let (dir_only, rest) = match text.strip_suffix('/') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        text = rest;

        let (leading_slash, rest) = match text.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        text = rest;

        if text.is_empty() {
            return None;
        }

        let anchored = leading_slash || text.contains('/');
        let pattern = if cfg!(windows) {
            Pattern::new(&text.to_lowercase()).ok()?
        } else {
            Pattern::new(text).ok()?
        };

        Some(Self {
            base_rel: base_rel.to_string(),
            pattern,
            negated,
            dir_only,
            anchored,
        })
    }

    fn matches(&self, entry_rel_posix: &str, file_name: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }

        let scoped_rel = if self.base_rel.is_empty() {
            entry_rel_posix
        } else if let Some(rest) = entry_rel_posix.strip_prefix(&self.base_rel) {
            match rest.strip_prefix('/') {
                Some(inner) => inner,
                None => return false,
            }
        } else {
            return false;
        };

        let opts = MatchOptions {
            case_sensitive: !cfg!(windows),
            require_literal_separator: self.anchored,
            require_literal_leading_dot: false,
        };

        if cfg!(windows) {
            let rel_lower = scoped_rel.to_lowercase();
            let name_lower = file_name.to_lowercase();
            if self.anchored {
                self.pattern.matches_with(&rel_lower, opts)
            } else {
                self.pattern.matches_with(&name_lower, opts)
                    || self.pattern.matches_with(&rel_lower, opts)
            }
        } else if self.anchored {
            self.pattern.matches_with(scoped_rel, opts)
        } else {
            self.pattern.matches_with(file_name, opts)
                || self.pattern.matches_with(scoped_rel, opts)
        }
    }
}

fn load_rules_from_file(path: &Path, base_rel: &str, out: &mut Vec<IgnoreRule>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return;
    }
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    for line in content.lines() {
        if let Some(rule) = IgnoreRule::parse(line, base_rel) {
            out.push(rule);
        }
    }
}

fn is_ignored_by_rules(
    rules: &[IgnoreRule],
    rel_posix: &str,
    file_name: &str,
    is_dir: bool,
) -> bool {
    let mut ignored = false;
    for rule in rules {
        if rule.matches(rel_posix, file_name, is_dir) {
            ignored = !rule.negated;
        }
    }
    ignored
}

/// Compact fallback scanner using `.git/info/exclude` and `.gitignore` files
/// when `git` is not installed.
fn scan_with_gitignore_fallback(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut rules = Vec::new();
    let git_dir = root.join(".git");
    let git_info = git_dir.join("info");
    if is_plain_dir(&git_dir) && is_plain_dir(&git_info) {
        load_rules_from_file(&git_info.join("exclude"), "", &mut rules);
    }
    load_rules_from_file(&root.join(".gitignore"), "", &mut rules);

    let mut ignored = Vec::new();
    walk_fallback_dir(root, root, "", 0, &rules, &mut ignored)?;
    Ok(ignored)
}

fn walk_fallback_dir(
    root: &Path,
    dir: &Path,
    rel_dir_posix: &str,
    depth: usize,
    inherited_rules: &[IgnoreRule],
    out: &mut Vec<PathBuf>,
) -> io::Result<()> {
    if depth >= crate::scan::DEPTH_LIMIT {
        return Ok(());
    }
    let mut local_rules = inherited_rules.to_vec();
    if !rel_dir_posix.is_empty() {
        load_rules_from_file(&dir.join(".gitignore"), rel_dir_posix, &mut local_rules);
    }

    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        Err(err) => return Err(err),
    };

    for entry in entries.flatten() {
        let name_os = entry.file_name();
        if is_git_dir_component(&name_os) {
            continue;
        }
        let name = name_os.to_string_lossy();
        let entry_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
        let is_reparse = is_symlink_or_reparse(&meta);
        let is_dir = !is_reparse && meta.is_dir();

        let rel_posix = if rel_dir_posix.is_empty() {
            name.to_string()
        } else {
            format!("{rel_dir_posix}/{name}")
        };

        if is_ignored_by_rules(&local_rules, &rel_posix, &name, is_dir) {
            let rel = entry_path.strip_prefix(root).unwrap_or(&entry_path);
            if is_safe_relative_path(rel) {
                out.push(entry_path);
            }
        } else if is_dir {
            walk_fallback_dir(root, &entry_path, &rel_posix, depth + 1, &local_rules, out)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_repo_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "zap-git-ignored-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn is_secret_path_matches_default_patterns_case_insensitively() {
        assert!(is_secret_path(Path::new(".env")));
        assert!(is_secret_path(Path::new("sub/.ENV")));
        assert!(is_secret_path(Path::new(".env.local")));
        assert!(is_secret_path(Path::new(".env.production")));
        assert!(is_secret_path(Path::new("certs/server.pem")));
        assert!(is_secret_path(Path::new("certs/PRIVATE.KEY")));
        assert!(is_secret_path(Path::new("keystore.p12")));
        assert!(is_secret_path(Path::new("signing.pfx")));
        assert!(is_secret_path(Path::new("appsettings.Development.json")));
        assert!(is_secret_path(Path::new("appsettings.development.json")));
        assert!(is_secret_path(Path::new("ssh/id_rsa")));
        assert!(is_secret_path(Path::new("ssh/id_ed25519")));

        assert!(!is_secret_path(Path::new("README.md")));
        assert!(!is_secret_path(Path::new("target/debug/app.exe")));
        assert!(!is_secret_path(Path::new("appsettings.json")));
    }

    #[test]
    fn scan_refuses_non_git_directory() {
        let dir = temp_repo_dir("non-git");
        let err = scan_git_ignored(&dir, true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_git_status_z_never_includes_git_dir_and_skips_renames() {
        let root = Path::new("repo");
        let payload = b"!! target/\0!! .env\0!! .git/config\0!! sub/.git/HEAD\0R  new.txt\0!! fake.txt\0?? untracked.txt\0";
        let parsed = parse_git_status_z(root, payload);
        assert_eq!(parsed, vec![root.join("target"), root.join(".env")]);
    }

    #[test]
    fn fallback_gitignore_parser_handles_globs_negation_exclude_and_never_includes_git() {
        let root = temp_repo_dir("fallback");
        fs::create_dir_all(root.join(".git").join("info")).unwrap();
        fs::create_dir_all(root.join("build")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();

        fs::write(root.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            root.join(".gitignore"),
            "# build outputs\n*.log\n!keep.log\nbuild/\n.git\n.env\n*.key\n",
        )
        .unwrap();
        fs::write(
            root.join(".git").join("info").join("exclude"),
            "local-cache.tmp\n",
        )
        .unwrap();

        fs::write(root.join("debug.log"), "log").unwrap();
        fs::write(root.join("keep.log"), "keep").unwrap();
        fs::write(root.join("build").join("out.bin"), "bin").unwrap();
        fs::write(root.join("local-cache.tmp"), "tmp").unwrap();
        fs::write(root.join(".env"), "SECRET=1").unwrap();
        fs::write(root.join("src").join("private.key"), "key").unwrap();
        fs::write(root.join("src").join("main.rs"), "fn main() {}").unwrap();

        let raw = scan_with_gitignore_fallback(&root).unwrap();

        // `.git` and anything inside `.git` must never appear.
        assert!(raw.iter().all(|p| {
            let rel = p.strip_prefix(&root).unwrap_or(p);
            is_safe_relative_path(rel)
        }));
        assert!(!raw.contains(&root.join("keep.log")));
        assert!(!raw.contains(&root.join("src").join("main.rs")));

        // With keep_secrets = true, `.env` and `private.key` are placed in kept_secrets.
        let kept = partition_scan_results(&root, raw.clone(), true);
        assert_eq!(
            kept.targets,
            vec![
                root.join("build"),
                root.join("debug.log"),
                root.join("local-cache.tmp"),
            ]
        );
        assert_eq!(
            kept.kept_secrets,
            vec![root.join(".env"), root.join("src").join("private.key")]
        );

        // With keep_secrets = false, secrets are included in targets.
        let all = partition_scan_results(&root, raw, false);
        assert!(all.kept_secrets.is_empty());
        assert!(all.targets.contains(&root.join(".env")));
        assert!(all.targets.contains(&root.join("src").join("private.key")));
        assert!(all.targets.contains(&root.join("build")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ignored_directory_containing_secret_is_kept_when_keep_secrets_enabled() {
        let root = temp_repo_dir("secret-dir");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("ignored_cfg").join("nested")).unwrap();
        fs::write(root.join(".gitignore"), "ignored_cfg/\n").unwrap();
        fs::write(
            root.join("ignored_cfg").join("nested").join(".env.local"),
            "TOKEN=abc",
        )
        .unwrap();

        let raw = scan_with_gitignore_fallback(&root).unwrap();
        let scan_keep = partition_scan_results(&root, raw.clone(), true);
        assert!(scan_keep.targets.is_empty());
        assert_eq!(scan_keep.kept_secrets, vec![root.join("ignored_cfg")]);

        let scan_allow = partition_scan_results(&root, raw, false);
        assert_eq!(scan_allow.targets, vec![root.join("ignored_cfg")]);
        assert!(scan_allow.kept_secrets.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parse_git_status_z_rejects_case_and_trailing_dot_git_variants() {
        let root = Path::new("repo");
        let payload = b"!! .GIT/config\0!! .git./HEAD\0!! .GIT /index\0!! sub/.Git/objects\0!! ../escape.txt\0!! ok.log\0";
        let parsed = parse_git_status_z(root, payload);
        assert_eq!(parsed, vec![root.join("ok.log")]);
    }

    #[test]
    fn scan_refuses_symlink_or_junction_repo_root() {
        let parent = temp_repo_dir("symlink-root");
        let real_repo = parent.join("real");
        fs::create_dir_all(real_repo.join(".git")).unwrap();
        let link_repo = parent.join("link");

        #[cfg(windows)]
        let created = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_repo)
            .arg(&real_repo)
            .status()
            .is_ok_and(|s| s.success());
        #[cfg(not(windows))]
        let created = std::os::unix::fs::symlink(&real_repo, &link_repo).is_ok();

        if created {
            let err = scan_git_ignored(&link_repo, true).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }

        #[cfg(windows)]
        let _ = fs::remove_dir(&link_repo);
        #[cfg(not(windows))]
        let _ = fs::remove_file(&link_repo);
        let _ = fs::remove_dir_all(&parent);
    }
}
