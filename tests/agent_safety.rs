//! End-to-end checks for the noninteractive CLI boundary.
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("zap-agent-{:032x}", rand::random::<u128>()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("data")).unwrap();
        for name in ["selected", "guard", "--yes", "--json", "--dry-run", "yes"] {
            fs::write(dir.join(name), name).unwrap();
        }
        Self(dir)
    }
    fn run(&self, exe: &str, args: &[&str], input: &[u8]) -> Output {
        let mut cmd = Command::new(exe);
        for var in [
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_DATA_HOME",
            "ZAP_BATCH_ROOT",
            "TMP",
            "TEMP",
            "TMPDIR",
        ] {
            cmd.env(var, self.0.join("data"));
        }
        let mut child = cmd
            .current_dir(&self.0)
            .env("ZAP_HEADLESS", "1")
            .env_remove("ZAP_NO_JOURNAL")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Err(err) = child.stdin.take().unwrap().write_all(input) {
            assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(fs::read(self.0.join("guard")).unwrap(), b"guard");
        out
    }
    fn json(&self, args: &[&str], input: &[u8]) -> Output {
        let out = self.run(env!("CARGO_BIN_EXE_zap"), args, input);
        let value: serde_json::Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
        assert!(value.is_object());
        assert!(!out.stderr.contains(&0x1b));
        out
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn stdin_records_are_not_consent_or_options() {
    let t = Fixture::new();
    let input = b"yes\0--yes\0--dry-run\0selected\0";
    assert!(!t.json(&["--json", "--stdin0"], input).status.success());
    assert!(t
        .json(&["--json", "--stdin0", "--yes", "--dry-run"], input)
        .status
        .success());
    for name in ["yes", "--yes", "--dry-run", "selected"] {
        assert_eq!(fs::read_to_string(t.0.join(name)).unwrap(), name);
    }
    assert!(!t.0.join("data/zap/journal.log").exists());
}

#[test]
fn bad_input_never_consumes_a_manifest_or_executes_a_prefix() {
    let t = Fixture::new();
    let list = t.0.join("list");
    zap::batch::write_paths_file(&list, &[t.0.join("guard")]).unwrap();
    let original = fs::read(&list).unwrap();
    let duplicates = b"selected\0".repeat(zap::batch::MAX_INPUT_PATHS);
    for data in [
        b"selected\0truncated".as_slice(),
        b"selected\0\0",
        duplicates.as_slice(),
    ] {
        let out = t.json(
            &[
                "--json",
                "--yes",
                "--consume-paths-file",
                "list",
                "--stdin0",
            ],
            data,
        );
        assert!(!out.status.success());
        assert_eq!(fs::read(&list).unwrap(), original);
        assert!(t.0.join("selected").is_file());
    }
    assert!(!t.0.join("data/zap/journal.log").exists());
}

#[test]
fn machine_mode_cannot_claim_async_completion() {
    let t = Fixture::new();
    assert!(!t
        .json(&["--json", "--batch", "--yes", "selected"], b"")
        .status
        .success());
    let worker = t.run(
        env!("CARGO_BIN_EXE_zapw"),
        &["--zapw-worker", "--stdin0", "--yes"],
        b"selected\0",
    );
    assert!(!worker.status.success());
    assert!(t.0.join("selected").exists());
    let out = t.run(
        env!("CARGO_BIN_EXE_zap"),
        &["--dry-run", "--no-color", "--", "--json"],
        b"",
    );
    assert!(out.status.success());
    assert!(!out.stdout.contains(&0x1b) && !out.stderr.contains(&0x1b));
    assert!(serde_json::from_slice::<serde_json::Value>(&out.stdout).is_err());
}
