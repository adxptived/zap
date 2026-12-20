//! Black-box tests: only create, preview, and remove our own temporary fixtures.
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("zap-cli-{:032x}", rand::random::<u128>()));
        fs::create_dir(&dir).expect("create a fresh, unique test directory");
        Self(dir)
    }

    fn run(&self, exe: &str, opts: &[&str], path: &str) -> Output {
        let target = self.0.join(path);
        assert_eq!(target.parent(), Some(self.0.as_path()));
        Command::new(exe)
            .arg("--no-journal")
            .args(opts)
            .arg(&target)
            .current_dir(&self.0)
            .env("LOCALAPPDATA", &self.0)
            .env("APPDATA", &self.0)
            .env("ZAP_HEADLESS", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn cli(&self, opts: &[&str], path: &str) -> Output {
        self.run(env!("CARGO_BIN_EXE_zap"), opts, path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn preview_wins_over_yes_for_unicode_path() {
    let t = Fixture::new();
    let name = "тест с пробелами.txt";
    fs::write(t.0.join(name), b"intact").unwrap();
    let out = t.cli(&["--dry-run", "--yes"], name);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read(t.0.join(name)).unwrap(), b"intact");
}

#[test]
fn no_tty_without_explicit_confirmation_preserves_file() {
    let t = Fixture::new();
    fs::write(t.0.join("file"), b"intact").unwrap();
    assert!(!t.cli(&[], "file").status.success());
    assert_eq!(fs::read(t.0.join("file")).unwrap(), b"intact");
}

#[test]
fn only_empty_handles_both_states_atomically() {
    let t = Fixture::new();
    let dir = t.0.join("test");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("keep"), b"x").unwrap();
    let first = t.cli(&["--yes", "--only-empty"], "test");
    assert!(first.status.success(), "{first:?}");
    assert_eq!(fs::read(dir.join("keep")).unwrap(), b"x");
    fs::remove_file(dir.join("keep")).unwrap();
    let second = t.cli(&["--yes", "--only-empty"], "test");
    assert!(second.status.success(), "{second:?}");
    assert!(!dir.exists());
}

#[test]
fn invalid_filter_combination_cannot_remove_directory() {
    let t = Fixture::new();
    fs::create_dir(t.0.join("empty")).unwrap();
    assert!(!t
        .cli(&["--only-empty", "--yes", "--exclude", "*.keep"], "empty")
        .status
        .success());
    assert!(t.0.join("empty").is_dir());
}

#[test]
fn filtered_preview_and_run_keep_excluded_sibling() {
    let t = Fixture::new();
    let dir = t.0.join("sample");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a.tmp"), b"stale").unwrap();
    fs::write(dir.join("b.keep"), b"wanted").unwrap();
    let out = t.cli(&["--dry-run", "--exclude", "*.keep"], "sample");
    assert!(out.status.success(), "{out:?}");
    assert!(dir.join("a.tmp").exists());
    let out = t.cli(&["--yes", "--exclude", "*.keep"], "sample");
    assert!(out.status.success(), "{out:?}");
    assert!(!dir.join("a.tmp").exists());
    assert_eq!(fs::read(dir.join("b.keep")).unwrap(), b"wanted");
}

#[cfg(not(windows))]
#[test]
fn recycle_never_degrades_to_unlink() {
    let t = Fixture::new();
    fs::write(t.0.join("file"), b"intact").unwrap();
    assert!(!t.cli(&["--yes", "--recycle"], "file").status.success());
    assert_eq!(fs::read(t.0.join("file")).unwrap(), b"intact");
}

#[cfg(unix)]
#[test]
fn directory_link_is_not_followed() {
    let t = Fixture::new();
    fs::create_dir(t.0.join("target")).unwrap();
    fs::write(t.0.join("target/inside"), b"intact").unwrap();
    std::os::unix::fs::symlink(t.0.join("target"), t.0.join("link")).unwrap();
    assert!(t.cli(&["--yes", "--only-empty"], "link").status.success());
    assert!(t.0.join("link").is_symlink());
    assert!(t.cli(&["--yes"], "link").status.success());
    assert!(!t.0.join("link").is_symlink());
    assert_eq!(fs::read(t.0.join("target/inside")).unwrap(), b"intact");
}

#[test]
fn windowless_worker_previews_without_removal() {
    let t = Fixture::new();
    fs::write(t.0.join("fixture"), b"intact").unwrap();
    let out = t.run(
        env!("CARGO_BIN_EXE_zapw"),
        &["--dry-run", "--yes"],
        "fixture",
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read(t.0.join("fixture")).unwrap(), b"intact");
}
