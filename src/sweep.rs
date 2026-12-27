//! Developer artifact scanner (`zap sweep`).
//!
//! Walks a root directory safely (never following symlinks or Windows reparse
//! points, never entering `.git` or already-matched artifact folders, and never
//! returning protected paths) and identifies marker-verified build/dependency
//! artifact directories with their size, file count, and project age.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: u64 = 86_400;
const PROJECT_MTIME_MAX_DEPTH: usize = 4;
const PROJECT_MTIME_MAX_ENTRIES: usize = 256;

/// Ordering applied to [`SweepReport::candidates`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SweepSort {
    #[default]
    SizeDesc,
    AgeDesc,
    PathAsc,
}

/// Configuration for [`scan_sweep`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepOptions {
    /// Only include candidates whose project is at least this many days old.
    pub min_age_days: Option<u64>,
    /// Optional allow-list of artifact `kind` strings (empty means all kinds).
    pub kinds: Vec<String>,
    /// Maximum directory depth relative to `root` (depth 1 = direct children of `root`).
    pub max_depth: Option<usize>,
    /// Sort order for returned candidates.
    pub sort_by: SweepSort,
}

/// A single marker-verified developer artifact directory discovered by [`scan_sweep`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepCandidate {
    pub path: PathBuf,
    pub project_root: PathBuf,
    pub kind: String,
    pub marker: String,
    pub size_bytes: u64,
    pub file_count: u64,
    pub project_last_modified_unix: u64,
    pub project_age_days: u64,
}

/// Aggregate result returned by [`scan_sweep`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepReport {
    pub root: PathBuf,
    pub candidates: Vec<SweepCandidate>,
    pub total_bytes: u64,
    pub total_files: u64,
    pub skipped_dirs: usize,
}

#[derive(Debug, Clone, Copy)]
enum MarkerPattern {
    Exact(&'static str),
    Suffix(&'static str),
    Prefix(&'static str),
    PrefixWithExt(&'static str),
}

impl MarkerPattern {
    fn matches(self, name: &str) -> bool {
        match self {
            MarkerPattern::Exact(expected) => name_eq(name, expected),
            MarkerPattern::Suffix(suffix) => {
                name.len() > suffix.len() && name_ends_with(name, suffix)
            }
            MarkerPattern::Prefix(prefix) => name_starts_with(name, prefix),
            MarkerPattern::PrefixWithExt(prefix) => {
                name.len() > prefix.len() && name_starts_with(name, prefix)
            }
        }
    }
}

struct ArtifactRule {
    dir_names: &'static [&'static str],
    kind: &'static str,
    markers: &'static [MarkerPattern],
}

const ARTIFACT_RULES: &[ArtifactRule] = &[
    ArtifactRule {
        dir_names: &["target"],
        kind: "rust-target",
        markers: &[MarkerPattern::Exact("Cargo.toml")],
    },
    ArtifactRule {
        dir_names: &["node_modules"],
        kind: "node-modules",
        markers: &[MarkerPattern::Exact("package.json")],
    },
    ArtifactRule {
        dir_names: &["bin", "obj"],
        kind: "dotnet-build",
        markers: &[
            MarkerPattern::Suffix(".csproj"),
            MarkerPattern::Suffix(".fsproj"),
            MarkerPattern::Suffix(".vbproj"),
        ],
    },
    ArtifactRule {
        dir_names: &[".venv", "venv"],
        kind: "python-venv",
        markers: &[
            MarkerPattern::Exact("pyproject.toml"),
            MarkerPattern::Exact("requirements.txt"),
            MarkerPattern::Exact("setup.py"),
        ],
    },
    ArtifactRule {
        dir_names: &["__pycache__"],
        kind: "python-cache",
        markers: &[
            MarkerPattern::Suffix(".py"),
            MarkerPattern::Exact("pyproject.toml"),
        ],
    },
    ArtifactRule {
        dir_names: &[".next"],
        kind: "nextjs-cache",
        markers: &[
            MarkerPattern::Exact("package.json"),
            MarkerPattern::PrefixWithExt("next.config."),
        ],
    },
    ArtifactRule {
        dir_names: &[".nuxt"],
        kind: "nuxt-cache",
        markers: &[
            MarkerPattern::Exact("package.json"),
            MarkerPattern::PrefixWithExt("nuxt.config."),
        ],
    },
    ArtifactRule {
        dir_names: &[".gradle"],
        kind: "gradle-cache",
        markers: &[
            MarkerPattern::Exact("build.gradle"),
            MarkerPattern::Exact("build.gradle.kts"),
            MarkerPattern::Prefix("settings.gradle"),
        ],
    },
    ArtifactRule {
        dir_names: &["dist"],
        kind: "build-dist",
        markers: &[
            MarkerPattern::Exact("package.json"),
            MarkerPattern::Exact("tsconfig.json"),
            MarkerPattern::Exact("pyproject.toml"),
        ],
    },
    ArtifactRule {
        dir_names: &["DerivedData"],
        kind: "xcode-derived",
        markers: &[
            MarkerPattern::Suffix(".xcodeproj"),
            MarkerPattern::Suffix(".xcworkspace"),
            MarkerPattern::Exact("Package.swift"),
        ],
    },
];

fn name_eq(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn name_starts_with(name: &str, prefix: &str) -> bool {
    if cfg!(windows) {
        name.len() >= prefix.len()
            && name.is_char_boundary(prefix.len())
            && name[..prefix.len()].eq_ignore_ascii_case(prefix)
    } else {
        name.starts_with(prefix)
    }
}

fn name_ends_with(name: &str, suffix: &str) -> bool {
    if cfg!(windows) {
        let start = name.len().saturating_sub(suffix.len());
        name.len() >= suffix.len()
            && name.is_char_boundary(start)
            && name[start..].eq_ignore_ascii_case(suffix)
    } else {
        name.ends_with(suffix)
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn is_protected_candidate(path: &Path) -> bool {
    crate::protect::is_protected_path(path) || crate::protect::is_dangerous_target(path)
}

fn is_known_artifact_dir_name(name: &str) -> bool {
    ARTIFACT_RULES
        .iter()
        .any(|rule| rule.dir_names.iter().any(|&dir| name_eq(name, dir)))
}

fn match_artifact_rule(dir_name: &str, sibling_names: &[String]) -> Option<(&'static str, String)> {
    for rule in ARTIFACT_RULES {
        if !rule.dir_names.iter().any(|&dir| name_eq(dir_name, dir)) {
            continue;
        }
        for pattern in rule.markers {
            if let Some(matched) = sibling_names
                .iter()
                .filter(|sibling| pattern.matches(sibling))
                .min()
            {
                return Some((rule.kind, matched.clone()));
            }
        }
    }
    None
}

fn kind_allowed(kind: &str, allowed_kinds: &[String]) -> bool {
    if allowed_kinds.is_empty() {
        return true;
    }
    allowed_kinds
        .iter()
        .any(|allowed| allowed.trim().eq_ignore_ascii_case(kind))
}

fn system_time_to_unix(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Bounded BFS over non-artifact files in `project_root` to estimate the
/// project's most recent modification timestamp.
fn project_last_modified_unix(project_root: &Path) -> u64 {
    let mut latest = 0u64;
    let mut visited = 0usize;
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((project_root.to_path_buf(), 0));

    while let Some((dir, depth)) = queue.pop_front() {
        if crate::stop::is_stop_requested() || visited >= PROJECT_MTIME_MAX_ENTRIES {
            break;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            if visited >= PROJECT_MTIME_MAX_ENTRIES {
                break;
            }
            visited += 1;

            let name = entry.file_name();
            let name_lossy = name.to_string_lossy();
            if name_eq(&name_lossy, ".git") {
                continue;
            }

            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_symlink_or_reparse(&meta) {
                continue;
            }

            if meta.is_dir() {
                if is_known_artifact_dir_name(&name_lossy) {
                    continue;
                }
                if depth < PROJECT_MTIME_MAX_DEPTH {
                    queue.push_back((path, depth + 1));
                }
            } else if meta.is_file() {
                latest = latest.max(meta.modified().map(system_time_to_unix).unwrap_or(0));
            }
        }
    }

    if latest == 0 {
        latest = fs::symlink_metadata(project_root)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .map(system_time_to_unix)
            .unwrap_or(0);
    }

    latest
}

/// Best-effort iterative size/file counter used as a fallback if the fast
/// `crate::size::try_tree_stats_until` encounters an unreadable child entry.
fn fallback_dir_size_and_files(root: &Path) -> io::Result<(u64, u64)> {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack = vec![(root.to_path_buf(), 0usize)];

    while let Some((dir, depth)) = stack.pop() {
        if crate::stop::is_stop_requested() {
            return Err(crate::scan::interrupted());
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            if crate::stop::is_stop_requested() {
                return Err(crate::scan::interrupted());
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if is_symlink_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() && depth < crate::scan::DEPTH_LIMIT {
                stack.push((path, depth + 1));
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                files = files.saturating_add(1);
            }
        }
    }

    Ok((bytes, files))
}

fn measure_candidate(path: &Path) -> io::Result<(u64, u64)> {
    match crate::size::try_tree_stats_until(path, &crate::stop::is_stop_requested) {
        Ok(stats) => Ok((stats.bytes, stats.files)),
        Err(err) if err.kind() == io::ErrorKind::Interrupted => Err(err),
        Err(_) => fallback_dir_size_and_files(path),
    }
}

struct DiscoveredCandidate {
    path: PathBuf,
    project_root: PathBuf,
    kind: String,
    marker: String,
}

/// Scan `root` for marker-verified developer artifact directories.
pub fn scan_sweep(root: &Path, options: &SweepOptions) -> io::Result<SweepReport> {
    if crate::stop::is_stop_requested() {
        return Err(crate::scan::interrupted());
    }

    let root_meta = fs::symlink_metadata(root)?;
    if is_symlink_or_reparse(&root_meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to sweep symlink or reparse point root: {}",
                root.display()
            ),
        ));
    }
    if !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("sweep root is not a directory: {}", root.display()),
        ));
    }

    let now_unix = system_time_to_unix(SystemTime::now());
    let max_depth = options
        .max_depth
        .unwrap_or(crate::scan::DEPTH_LIMIT)
        .min(crate::scan::DEPTH_LIMIT);

    let mut discovered: Vec<DiscoveredCandidate> = Vec::new();
    let mut skipped_dirs: usize = 0;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];

    while let Some((dir, depth)) = stack.pop() {
        if crate::stop::is_stop_requested() {
            return Err(crate::scan::interrupted());
        }
        if depth >= max_depth {
            continue;
        }

        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => {
                skipped_dirs += 1;
                continue;
            }
        };

        let mut sibling_names: Vec<String> = Vec::new();
        let mut child_dirs: Vec<(PathBuf, String)> = Vec::new();

        for entry_res in read_dir {
            let Ok(entry) = entry_res else {
                continue;
            };
            let file_name = entry.file_name();
            let name_str = file_name.to_string_lossy().into_owned();
            sibling_names.push(name_str.clone());

            let child_path = entry.path();
            let meta = match fs::symlink_metadata(&child_path) {
                Ok(m) => m,
                Err(_) => {
                    skipped_dirs += 1;
                    continue;
                }
            };
            if is_symlink_or_reparse(&meta) {
                skipped_dirs += 1;
                continue;
            }
            if meta.is_dir() {
                child_dirs.push((child_path, name_str));
            }
        }

        // Process in reverse lexicographical order so LIFO stack pops in ascending order.
        child_dirs.sort_by(|a, b| b.1.cmp(&a.1));

        for (child_path, child_name) in child_dirs {
            if name_eq(&child_name, ".git") {
                continue;
            }

            if let Some((kind, marker)) = match_artifact_rule(&child_name, &sibling_names) {
                // Never traverse inside a matched artifact directory, even if filtered out.
                if is_protected_candidate(&child_path) {
                    skipped_dirs += 1;
                    continue;
                }
                if kind_allowed(kind, &options.kinds) {
                    discovered.push(DiscoveredCandidate {
                        path: child_path,
                        project_root: dir.clone(),
                        kind: kind.to_string(),
                        marker,
                    });
                }
                continue;
            }

            if depth + 1 < max_depth {
                stack.push((child_path, depth + 1));
            }
        }
    }

    // Compute project modification times once per unique project root and apply age filter
    // before spending I/O sizing candidate directories.
    let mut project_mtimes: HashMap<PathBuf, u64> = HashMap::new();
    let mut aged: Vec<(DiscoveredCandidate, u64, u64)> = Vec::with_capacity(discovered.len());

    for cand in discovered {
        if crate::stop::is_stop_requested() {
            return Err(crate::scan::interrupted());
        }
        let last_mod = *project_mtimes
            .entry(cand.project_root.clone())
            .or_insert_with(|| project_last_modified_unix(&cand.project_root));
        let age_days = now_unix.saturating_sub(last_mod) / SECONDS_PER_DAY;
        if options
            .min_age_days
            .is_some_and(|min_age| age_days < min_age)
        {
            continue;
        }
        aged.push((cand, last_mod, age_days));
    }

    // Size all surviving candidates in parallel with Rayon.
    let mut candidates: Vec<SweepCandidate> = aged
        .into_par_iter()
        .map(|(cand, last_mod, age_days)| {
            let (size_bytes, file_count) = measure_candidate(&cand.path)?;
            Ok(SweepCandidate {
                path: cand.path,
                project_root: cand.project_root,
                kind: cand.kind,
                marker: cand.marker,
                size_bytes,
                file_count,
                project_last_modified_unix: last_mod,
                project_age_days: age_days,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;

    match options.sort_by {
        SweepSort::SizeDesc => {
            candidates.sort_by(|a, b| {
                b.size_bytes
                    .cmp(&a.size_bytes)
                    .then_with(|| a.path.cmp(&b.path))
            });
        }
        SweepSort::AgeDesc => {
            candidates.sort_by(|a, b| {
                b.project_age_days
                    .cmp(&a.project_age_days)
                    .then_with(|| {
                        a.project_last_modified_unix
                            .cmp(&b.project_last_modified_unix)
                    })
                    .then_with(|| b.size_bytes.cmp(&a.size_bytes))
                    .then_with(|| a.path.cmp(&b.path))
            });
        }
        SweepSort::PathAsc => {
            candidates.sort_by(|a, b| a.path.cmp(&b.path));
        }
    }

    let mut total_bytes = 0u64;
    let mut total_files = 0u64;
    for c in &candidates {
        total_bytes = total_bytes.saturating_add(c.size_bytes);
        total_files = total_files.saturating_add(c.file_count);
    }

    Ok(SweepReport {
        root: root.to_path_buf(),
        candidates,
        total_bytes,
        total_files,
        skipped_dirs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "zap-sweep-{label}-{}-{id}-{}",
            std::process::id(),
            system_time_to_unix(SystemTime::now())
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn finds_rust_target_with_cargo_toml() {
        let root = temp_dir("rust-hit");
        let project = root.join("my-crate");
        let target = project.join("target");
        fs::create_dir_all(target.join("debug")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        fs::write(target.join("debug").join("demo.bin"), vec![1u8; 1024]).unwrap();
        fs::write(target.join("debug").join("other.bin"), vec![2u8; 512]).unwrap();

        let report = scan_sweep(&root, &SweepOptions::default()).unwrap();
        assert_eq!(report.candidates.len(), 1);
        let cand = &report.candidates[0];
        assert_eq!(cand.path, target);
        assert_eq!(cand.project_root, project);
        assert_eq!(cand.kind, "rust-target");
        assert_eq!(cand.marker, "Cargo.toml");
        assert_eq!(cand.size_bytes, 1536);
        assert_eq!(cand.file_count, 2);
        assert_eq!(report.total_bytes, 1536);
        assert_eq!(report.total_files, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ignores_target_without_cargo_toml() {
        let root = temp_dir("rust-miss");
        let folder = root.join("not-a-rust-project");
        let target = folder.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(folder.join("README.md"), "hello").unwrap();
        fs::write(target.join("data.bin"), vec![0u8; 256]).unwrap();

        let report = scan_sweep(&root, &SweepOptions::default()).unwrap();
        assert!(report.candidates.is_empty());
        assert_eq!(report.total_bytes, 0);
        assert_eq!(report.total_files, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_node_modules_with_package_json_and_skips_nested_artifacts() {
        let root = temp_dir("node");
        let project = root.join("web-app");
        let nm = project.join("node_modules");
        let nested_pkg = nm.join("some-dep");
        let nested_nm = nested_pkg.join("node_modules");
        fs::create_dir_all(&nested_nm).unwrap();
        fs::write(project.join("package.json"), "{}").unwrap();
        fs::write(nested_pkg.join("package.json"), "{}").unwrap();
        fs::write(nested_nm.join("index.js"), vec![b'x'; 200]).unwrap();

        let report = scan_sweep(&root, &SweepOptions::default()).unwrap();
        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].path, nm);
        assert_eq!(report.candidates[0].kind, "node-modules");
        assert_eq!(report.candidates[0].marker, "package.json");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_dotnet_bin_and_obj_with_csproj() {
        let root = temp_dir("dotnet");
        let project = root.join("MyService");
        fs::create_dir_all(project.join("bin").join("Debug")).unwrap();
        fs::create_dir_all(project.join("obj").join("Debug")).unwrap();
        fs::write(project.join("MyService.csproj"), "<Project />").unwrap();
        fs::write(
            project.join("bin").join("Debug").join("app.dll"),
            vec![1u8; 400],
        )
        .unwrap();
        fs::write(
            project.join("obj").join("Debug").join("app.obj"),
            vec![2u8; 300],
        )
        .unwrap();

        // Decoy bin/obj without .csproj must not match.
        let decoy = root.join("misc");
        fs::create_dir_all(decoy.join("bin")).unwrap();
        fs::write(decoy.join("bin").join("tool.exe"), vec![3u8; 100]).unwrap();

        let report = scan_sweep(&root, &SweepOptions::default()).unwrap();
        assert_eq!(report.candidates.len(), 2);
        assert!(report.candidates.iter().all(|c| c.kind == "dotnet-build"));
        assert!(report
            .candidates
            .iter()
            .all(|c| c.marker == "MyService.csproj"));
        assert_eq!(report.total_bytes, 700);
        assert_eq!(report.total_files, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_by_min_age_days() {
        let root = temp_dir("age");
        let now = SystemTime::now();
        let ten_days_ago = now - Duration::from_secs(10 * SECONDS_PER_DAY + 60);

        let old_proj = root.join("old-proj");
        fs::create_dir_all(old_proj.join("target")).unwrap();
        let old_cargo = old_proj.join("Cargo.toml");
        fs::write(&old_cargo, "[package]").unwrap();
        set_mtime(&old_cargo, ten_days_ago);
        fs::write(old_proj.join("target").join("a.bin"), vec![0u8; 100]).unwrap();

        let fresh_proj = root.join("fresh-proj");
        fs::create_dir_all(fresh_proj.join("target")).unwrap();
        fs::write(fresh_proj.join("Cargo.toml"), "[package]").unwrap();
        fs::write(fresh_proj.join("target").join("b.bin"), vec![0u8; 500]).unwrap();

        let report = scan_sweep(
            &root,
            &SweepOptions {
                min_age_days: Some(5),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].project_root, old_proj);
        assert!(report.candidates[0].project_age_days >= 10);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sorts_by_size_age_and_path() {
        let root = temp_dir("sort");
        let now = SystemTime::now();

        let a_proj = root.join("a-small-old");
        fs::create_dir_all(a_proj.join("target")).unwrap();
        let a_cargo = a_proj.join("Cargo.toml");
        fs::write(&a_cargo, "[package]").unwrap();
        set_mtime(&a_cargo, now - Duration::from_secs(20 * SECONDS_PER_DAY));
        fs::write(a_proj.join("target").join("f.bin"), vec![0u8; 100]).unwrap();

        let b_proj = root.join("b-big-new");
        fs::create_dir_all(b_proj.join("target")).unwrap();
        fs::write(b_proj.join("Cargo.toml"), "[package]").unwrap();
        fs::write(b_proj.join("target").join("f.bin"), vec![0u8; 1000]).unwrap();

        let c_proj = root.join("c-mid-mid");
        fs::create_dir_all(c_proj.join("target")).unwrap();
        let c_cargo = c_proj.join("Cargo.toml");
        fs::write(&c_cargo, "[package]").unwrap();
        set_mtime(&c_cargo, now - Duration::from_secs(7 * SECONDS_PER_DAY));
        fs::write(c_proj.join("target").join("f.bin"), vec![0u8; 500]).unwrap();

        let by_size = scan_sweep(
            &root,
            &SweepOptions {
                sort_by: SweepSort::SizeDesc,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            by_size
                .candidates
                .iter()
                .map(|c| c.size_bytes)
                .collect::<Vec<_>>(),
            vec![1000, 500, 100]
        );

        let by_age = scan_sweep(
            &root,
            &SweepOptions {
                sort_by: SweepSort::AgeDesc,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            by_age
                .candidates
                .iter()
                .map(|c| c.project_root.clone())
                .collect::<Vec<_>>(),
            vec![a_proj.clone(), c_proj.clone(), b_proj.clone()]
        );

        let by_path = scan_sweep(
            &root,
            &SweepOptions {
                sort_by: SweepSort::PathAsc,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            by_path
                .candidates
                .iter()
                .map(|c| c.project_root.clone())
                .collect::<Vec<_>>(),
            vec![a_proj, b_proj, c_proj]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_git_directories() {
        let root = temp_dir("git-skip");
        let fake_inside_git = root.join(".git").join("worktree");
        fs::create_dir_all(fake_inside_git.join("target")).unwrap();
        fs::write(fake_inside_git.join("Cargo.toml"), "[package]").unwrap();
        fs::write(fake_inside_git.join("target").join("x.bin"), vec![0u8; 64]).unwrap();

        let report = scan_sweep(&root, &SweepOptions::default()).unwrap();
        assert!(report.candidates.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_by_kinds_and_matches_other_ecosystems() {
        let root = temp_dir("ecosystems");

        let py = root.join("py-app");
        fs::create_dir_all(py.join(".venv")).unwrap();
        fs::create_dir_all(py.join("__pycache__")).unwrap();
        fs::write(py.join("pyproject.toml"), "[project]").unwrap();
        fs::write(py.join(".venv").join("pyvenv.cfg"), "home = /usr").unwrap();
        fs::write(py.join("__pycache__").join("a.pyc"), vec![0u8; 32]).unwrap();

        let next = root.join("next-app");
        fs::create_dir_all(next.join(".next")).unwrap();
        fs::write(next.join("next.config.mjs"), "export default {}").unwrap();
        fs::write(next.join(".next").join("cache.bin"), vec![0u8; 64]).unwrap();

        let gradle = root.join("gradle-app");
        fs::create_dir_all(gradle.join(".gradle")).unwrap();
        fs::write(gradle.join("settings.gradle.kts"), "").unwrap();
        fs::write(gradle.join(".gradle").join("lock"), vec![0u8; 16]).unwrap();

        let report = scan_sweep(
            &root,
            &SweepOptions {
                kinds: vec!["python-venv".to_string(), "nextjs-cache".to_string()],
                sort_by: SweepSort::PathAsc,
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(report.candidates.len(), 2);
        assert_eq!(report.candidates[0].kind, "nextjs-cache");
        assert_eq!(report.candidates[0].marker, "next.config.mjs");
        assert_eq!(report.candidates[1].kind, "python-venv");
        assert_eq!(report.candidates[1].marker, "pyproject.toml");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(windows)]
    fn does_not_follow_windows_junctions() {
        let root = temp_dir("junction-root");
        let outside = temp_dir("junction-outside");
        let real_project = outside.join("real-crate");
        fs::create_dir_all(real_project.join("target")).unwrap();
        fs::write(real_project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(real_project.join("target").join("big.bin"), vec![0u8; 512]).unwrap();

        // Junction pointing to an outside project.
        let link_proj = root.join("linked-crate");
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link_proj)
            .arg(&real_project)
            .output()
            .unwrap();
        assert!(status.status.success());

        // Junction named `target` next to a real Cargo.toml.
        let local_proj = root.join("local-crate");
        fs::create_dir_all(&local_proj).unwrap();
        fs::write(local_proj.join("Cargo.toml"), "[package]").unwrap();
        let link_target = local_proj.join("target");
        let status2 = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link_target)
            .arg(real_project.join("target"))
            .output()
            .unwrap();
        assert!(status2.status.success());

        let report = scan_sweep(&root, &SweepOptions::default()).unwrap();
        assert!(report.candidates.is_empty());
        assert!(report.skipped_dirs >= 2);

        // Sweeping a junction root directly must be refused.
        let root_err = scan_sweep(&link_proj, &SweepOptions::default()).unwrap_err();
        assert_eq!(root_err.kind(), io::ErrorKind::InvalidInput);

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    #[cfg(unix)]
    fn does_not_follow_unix_symlinks() {
        let root = temp_dir("symlink-root");
        let outside = temp_dir("symlink-outside");
        let real_project = outside.join("real-crate");
        fs::create_dir_all(real_project.join("target")).unwrap();
        fs::write(real_project.join("Cargo.toml"), "[package]").unwrap();
        fs::write(real_project.join("target").join("big.bin"), vec![0u8; 512]).unwrap();

        let link_proj = root.join("linked-crate");
        std::os::unix::fs::symlink(&real_project, &link_proj).unwrap();

        let local_proj = root.join("local-crate");
        fs::create_dir_all(&local_proj).unwrap();
        fs::write(local_proj.join("Cargo.toml"), "[package]").unwrap();
        std::os::unix::fs::symlink(real_project.join("target"), local_proj.join("target")).unwrap();

        let report = scan_sweep(&root, &SweepOptions::default()).unwrap();
        assert!(report.candidates.is_empty());
        assert!(report.skipped_dirs >= 2);

        let root_err = scan_sweep(&link_proj, &SweepOptions::default()).unwrap_err();
        assert_eq!(root_err.kind(), io::ErrorKind::InvalidInput);

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
