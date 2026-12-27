//! Read-only size inventory. Never passes paths to the deletion engine.
use rayon::prelude::*;
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    ffi::OsString,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use zap::winapi::DirHandle;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Target {
    Temp,
    Windows,
    Browsers,
    Folder(PathBuf),
}

pub(super) struct Progress {
    pub started: std::time::Instant,
    pub bytes: AtomicU64,
    pub folders: AtomicU64,
    pub stop: AtomicBool,
    pub files: AtomicU64,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            started: std::time::Instant::now(),
            stop: AtomicBool::new(false),
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            folders: AtomicU64::new(0),
        }
    }
}

pub(super) fn run<T: Send>(workers: usize, task: impl FnOnce() -> T + Send) -> T {
    match rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .stack_size(4 * 1024 * 1024)
        .build()
    {
        Ok(pool) => pool.install(task),
        Err(_) => task(),
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Totals {
    pub bytes: u64,
    pub allocated: u64,
    pub files: u64,
    pub skipped: u64,
}
impl Totals {
    pub(super) fn merge(&mut self, rhs: Self) {
        self.allocated = self.allocated.saturating_add(rhs.allocated);
        self.bytes = self.bytes.saturating_add(rhs.bytes);
        self.files += rhs.files;
        self.skipped += rhs.skipped;
    }
}

pub(super) struct Entry {
    pub name: String,
    pub path: Option<PathBuf>,
    pub stats: Totals,
    pub children: Vec<Entry>,
}

#[derive(Default)]
pub(super) struct Report {
    pub path: Option<PathBuf>,
    pub rows: Vec<Entry>,
    pub total: Totals,
    pub omitted: usize,
}

// Resolve every component relative to a verified directory handle, including
// the ancestors of the chosen folder. Do not follow mount points or links.
pub(super) fn open(path: &Path) -> io::Result<DirHandle> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        || parts.next() != Some(Component::RootDir)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut drive = prefix.as_os_str().to_owned();
    drive.push(r"\");
    let mut dir = DirHandle::open(Path::new(&drive))?;
    for c in parts {
        let Component::Normal(name) = c else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        dir = dir.open_child(&name.encode_wide().collect::<Vec<_>>())?;
    }
    Ok(dir)
}

// Keep only directory names until their verified parent has finished listing
// a batch. Workers open children relative to that handle, never by joined path.
pub(super) fn list<T: Send>(
    dir: &DirHandle,
    progress: &Progress,
    depth: usize,
    mut file: impl FnMut(&[u16], u64),
    scan: impl Fn(&DirHandle) -> T + Sync,
    mut child: impl FnMut(&[u16], Option<T>),
) -> io::Result<Totals> {
    let stop = || progress.stop.load(Ordering::Relaxed);
    if stop() {
        return Ok(Totals::default());
    }
    progress.folders.fetch_add(1, Ordering::Relaxed);
    let mut names = Vec::<Vec<u16>>::new();
    let mut flush = |names: &mut Vec<Vec<u16>>| {
        let visit = |name: &Vec<u16>| {
            if stop() {
                return None;
            }
            dir.open_child(name).ok().map(|sub| scan(&sub))
        };
        if depth < 20
            && names.len() > 1
            && rayon::current_thread_index().is_some()
            && rayon::current_num_threads() > 1
        {
            let results = names.par_iter().map(visit).collect::<Vec<_>>();
            for (name, result) in names.drain(..).zip(results) {
                child(&name, result)
            }
        } else {
            for name in names.drain(..) {
                if stop() {
                    break;
                }
                child(&name, visit(&name))
            }
        }
    };
    let mut direct = Totals::default();
    let mut pending = Totals::default();
    let publish = |pending: &mut Totals| {
        if pending.files > 0 {
            progress.files.fetch_add(pending.files, Ordering::Relaxed);
            progress.bytes.fetch_add(pending.bytes, Ordering::Relaxed);
            *pending = Totals::default();
        }
    };
    let result = dir.for_each_entry_while(|e| {
        if e.is_reparse_point() {
            direct.skipped += 1
        } else if e.is_dir() {
            names.push(e.name.to_owned());
            if names.len() == 512 {
                if stop() {
                    return false;
                }
                flush(&mut names)
            }
        } else {
            direct.files += 1;
            direct.bytes = direct.bytes.saturating_add(e.size);
            direct.allocated = direct.allocated.saturating_add(e.allocated.unwrap_or(0));
            pending.files += 1;
            pending.bytes = pending.bytes.saturating_add(e.size);
            if pending.files == 1024 {
                publish(&mut pending);
                if stop() {
                    return false;
                }
            }
            file(e.name, e.size);
        }
        true
    });
    publish(&mut pending);
    if !stop() {
        flush(&mut names)
    }
    result.map(|_| direct)
}

fn count(dir: &DirHandle, depth: usize, progress: &Progress) -> Totals {
    let skipped = Totals {
        skipped: 1,
        ..Default::default()
    };
    if depth >= 96 {
        return skipped;
    }
    let mut stats = Totals::default();
    let direct = list(
        dir,
        progress,
        depth,
        |_, _| {},
        |sub| count(sub, depth + 1, progress),
        |_, child| stats.merge(child.unwrap_or(skipped)),
    );
    stats.merge(direct.unwrap_or(skipped));
    stats
}

fn count_with_children(dir: &DirHandle, progress: &Progress) -> (Totals, Vec<(Entry, bool)>) {
    let skipped = Totals {
        skipped: 1,
        ..Default::default()
    };
    let mut stats = Totals::default();
    let mut top = BinaryHeap::new();
    const SUB_LIMIT: usize = 16;
    let mut keep = |name: &[u16], is_dir: bool, child_stats: Totals| {
        if child_stats.bytes == 0 {
            return;
        }
        let key = (child_stats.bytes, is_dir);
        if top.len() == SUB_LIMIT {
            if top.peek().is_some_and(|Reverse((k, _, _, _))| *k >= key) {
                return;
            }
            top.pop();
        }
        top.push(Reverse((
            key,
            OsString::from_wide(name),
            child_stats.files,
            child_stats.skipped,
        )));
    };
    let keep = std::cell::RefCell::new(&mut keep);
    let direct = list(
        dir,
        progress,
        1,
        |name, bytes| {
            keep.borrow_mut()(
                name,
                false,
                Totals {
                    bytes,
                    files: 1,
                    ..Default::default()
                },
            );
        },
        |sub| count(sub, 2, progress),
        |name, child| {
            let child_stats = child.unwrap_or(skipped);
            stats.merge(child_stats);
            keep.borrow_mut()(name, true, child_stats);
        },
    );
    stats.merge(direct.unwrap_or(skipped));
    let children = top
        .into_sorted_vec()
        .into_iter()
        .map(|Reverse(((bytes, is_dir), name, files, skipped))| {
            (
                Entry {
                    name: name.to_string_lossy().into_owned(),
                    path: None,
                    stats: Totals {
                        bytes,
                        files,
                        skipped,
                        ..Default::default()
                    },
                    children: Vec::new(),
                },
                is_dir,
            )
        })
        .collect();
    (stats, children)
}

pub(super) const LIMIT: usize = 256;
fn folder(path: PathBuf, progress: &Progress) -> io::Result<Report> {
    let dir = open(&path)?;
    let mut report = Report::default();
    // Keep only the largest direct entries. Subtree totals always cover all entries.
    let mut largest = BinaryHeap::new();
    let mut sub_children = std::collections::HashMap::<OsString, Vec<(Entry, bool)>>::new();
    let mut keep = |name: &[u16], is_dir: bool, stats: Totals| {
        let key = (stats.bytes, is_dir);
        if largest.len() == LIMIT {
            report.omitted += 1;
            if largest
                .peek()
                .is_some_and(|Reverse((k, _, _, _))| *k >= key)
            {
                return;
            }
            largest.pop();
        }
        largest.push(Reverse((
            key,
            OsString::from_wide(name),
            stats.files,
            stats.skipped,
        )));
    };
    let keep = std::cell::RefCell::new(&mut keep);
    let direct = list(
        &dir,
        progress,
        0,
        |name, bytes| {
            keep.borrow_mut()(
                name,
                false,
                Totals {
                    bytes,
                    files: 1,
                    ..Default::default()
                },
            )
        },
        |sub| count_with_children(sub, progress),
        |name, child| {
            let (stats, children) = child.unwrap_or((
                Totals {
                    skipped: 1,
                    ..Default::default()
                },
                Vec::new(),
            ));
            report.total.merge(stats);
            if !children.is_empty() {
                sub_children.insert(OsString::from_wide(name), children);
            }
            keep.borrow_mut()(name, true, stats);
        },
    )?;
    report.total.merge(direct);
    for Reverse(((bytes, is_dir), name, files, skipped)) in largest.into_sorted_vec() {
        let entry_path = is_dir.then(|| path.join(&name));
        let children = sub_children
            .remove(&name)
            .unwrap_or_default()
            .into_iter()
            .map(|(mut ch, child_is_dir)| {
                if child_is_dir {
                    if let Some(ref parent) = entry_path {
                        ch.path = Some(parent.join(&ch.name));
                    }
                }
                ch
            })
            .collect();
        report.rows.push(Entry {
            name: name.to_string_lossy().into_owned(),
            path: entry_path,
            stats: Totals {
                bytes,
                files,
                skipped,
                ..Default::default()
            },
            children,
        });
    }
    report.path = Some(path);
    Ok(report)
}

fn chromium_profile(name: &str) -> bool {
    name == "Default"
        || name
            .strip_prefix("Profile ")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn caches(base: &Path, progress: &Progress, measure: bool) -> Report {
    let mut report = Report::default();
    let visit = |report: &mut Report, path: PathBuf, label: String| match open(&path) {
        Ok(dir) => {
            let stats = if measure {
                count(&dir, 0, progress)
            } else {
                Totals::default()
            };
            report.total.merge(stats);
            report.rows.push(Entry {
                name: label,
                path: Some(path),
                stats,
                children: Vec::new(),
            });
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => report.total.skipped += 1,
    };
    for (browser, relative, firefox) in [
        ("Chrome", "Google/Chrome/User Data", false),
        ("Edge", "Microsoft/Edge/User Data", false),
        ("Brave", "BraveSoftware/Brave-Browser/User Data", false),
        ("Yandex", "Yandex/YandexBrowser/User Data", false),
        ("Firefox", "Mozilla/Firefox/Profiles", true),
    ] {
        let root = base.join(relative);
        let dir = match open(&root) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                report.total.skipped += 1;
                continue;
            }
        };
        let result = dir.for_each_entry_while(|entry| {
            if progress.stop.load(Ordering::Relaxed) {
                return false;
            }
            if entry.is_dir() && !entry.is_reparse_point() {
                let name = OsString::from_wide(entry.name);
                let display = name.to_string_lossy();
                if firefox || chromium_profile(&display) {
                    let allowed: &[&str] = if firefox {
                        &["cache2/entries"]
                    } else {
                        &["Cache/Cache_Data", "Code Cache", "GPUCache"]
                    };
                    for leaf in allowed {
                        visit(
                            &mut report,
                            root.join(&name).join(leaf),
                            format!("{browser} · {display} · {leaf}"),
                        );
                    }
                }
            }
            true
        });
        if result.is_err() {
            report.total.skipped += 1
        }
    }
    report.rows.sort_by_key(|r| Reverse(r.stats.bytes));
    report
}

pub(super) fn scan(target: Target, progress: &Progress) -> io::Result<Report> {
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or(io::ErrorKind::NotFound)
    };
    match target {
        Target::Temp => folder(env("TEMP")?, progress),
        Target::Windows => folder(env("SystemRoot")?.join("Temp"), progress),
        Target::Browsers => Ok(caches(&env("LOCALAPPDATA")?, progress, true)),
        Target::Folder(path) => folder(path, progress),
    }
}

pub(super) struct Shortcut {
    pub name: String,
    pub label: String,
    pub path: PathBuf,
}
pub(super) fn shortcuts() -> Vec<Shortcut> {
    let mut links = Vec::new();
    for (var, suffix, name, label) in [
        ("TEMP", "", "%TEMP%", ""),
        ("SystemRoot", "Temp", "Windows Temp", ""),
        ("LOCALAPPDATA", "D3DSCache", "DirectX", "D3DSCache"),
        ("LOCALAPPDATA", "CrashDumps", "CrashDumps", ""),
        ("LOCALAPPDATA", "NVIDIA/DXCache", "NVIDIA", "DXCache"),
        ("LOCALAPPDATA", "NVIDIA/GLCache", "NVIDIA", "GLCache"),
        ("LOCALAPPDATA", "AMD/DxCache", "AMD", "DxCache"),
    ] {
        let Some(base) = std::env::var_os(var) else {
            continue;
        };
        let mut path = PathBuf::from(base);
        if !suffix.is_empty() {
            path.push(suffix);
        }
        if open(&path).is_ok() || var == "TEMP" || var == "SystemRoot" {
            links.push(Shortcut {
                name: name.into(),
                label: label.into(),
                path,
            });
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        for row in caches(Path::new(&local), &Progress::default(), false).rows {
            let Some(path) = row.path else { continue };
            let mut labels = row.name.split(" · ");
            let browser = labels.next().unwrap_or_default();
            let profile = labels.next().unwrap_or_default();
            let category = match labels.next().unwrap_or_default() {
                "Cache/Cache_Data" | "cache2/entries" => "Cache",
                label => label,
            };
            links.push(Shortcut {
                name: format!("{browser} · {category}"),
                label: profile.into(),
                path,
            });
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture(kind: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "zap-space-{kind}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        root
    }
    fn write(root: &Path, rel: &str, data: &str) {
        let file = root.join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }
    #[test]
    fn cache_allowlist_excludes_user_data() {
        let root = fixture("cache");
        let profile = root.join("Google/Chrome/User Data/Default");
        for path in [
            "Cookies",
            "Network/Cookies",
            "Login Data",
            "History",
            "Local Storage/leveldb/db",
            "Service Worker/CacheStorage/site",
            "Cache/User Data",
        ] {
            write(&profile, path, "private");
        }
        write(&profile, "Cache/Cache_Data/item", "123");
        write(
            &root,
            "Microsoft/Edge/User Data/Profile 2/Code Cache/js/a",
            "abcde",
        );
        write(
            &root,
            "Mozilla/Firefox/Profiles/test.default/cache2/entries/a",
            "1",
        );
        write(
            &root,
            "Mozilla/Firefox/Profiles/test.default/places.sqlite",
            "private",
        );
        write(
            &root,
            "Google/Chrome/User Data/NotProfile/Cache/Cache_Data/x",
            "private",
        );
        let progress = Progress::default();
        let links = caches(&root, &progress, false);
        assert_eq!(links.rows.len(), 3);
        assert_eq!(progress.files.load(Ordering::Relaxed), 0);
        let r = caches(&root, &Progress::default(), true);
        assert_eq!((r.total.files, r.total.bytes, r.rows.len()), (3, 9, 3));
        assert_eq!(r.total.skipped, 0);
        assert_eq!(fs::read(profile.join("Cookies")).unwrap(), b"private");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn inventory_keeps_largest_and_counts_all() {
        let root = fixture("map");
        for i in 0..LIMIT + 4 {
            write(&root, &format!("{i}.tmp"), "1");
        }
        write(&root, "Папка/nested/file", "0123456789");
        let p = Progress::default();
        let r = folder(root.clone(), &p).unwrap();
        assert_eq!(r.rows.len(), LIMIT);
        assert_eq!(r.omitted, 5);
        assert_eq!(r.total.bytes, LIMIT as u64 + 14);
        assert_eq!(r.rows[0].name, "Папка");
        assert_eq!(r.rows[0].stats.bytes, 10);
        p.stop.store(true, Ordering::Relaxed);
        assert!(folder(root.clone(), &p).unwrap().rows.is_empty());
        assert!(open(&root.join("..")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parallel_and_serial_map_match_across_directory_batches() {
        let root = fixture("parallel");
        for i in 0..518 {
            write(&root, &format!("{i}/nested/data"), "0123456789");
        }
        let collect = |n| {
            let progress = Progress::default();
            let r = run(n, || folder(root.clone(), &progress)).unwrap();
            assert_eq!(progress.files.load(Ordering::Relaxed), 518);
            assert_eq!(progress.bytes.load(Ordering::Relaxed), 5180);
            assert_eq!(r.total.skipped, 0);
            assert_eq!(r.omitted, 518 - LIMIT);
            r.total
        };
        assert_eq!(collect(1), collect(8));
        fs::remove_dir_all(root).unwrap();
    }
}
