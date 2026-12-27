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

#[test]
fn guardrails_max_files_max_bytes_and_expect_plan() {
    let t = Fixture::new();
    let dir = t.0.join("batch_dir");
    fs::create_dir(&dir).unwrap();
    for name in ["a.bin", "b.bin", "c.bin"] {
        fs::write(dir.join(name), [42u8; 100]).unwrap();
    }

    let preview_out = t.json(&["--json", "--dry-run", "--", "batch_dir"], b"");
    assert_eq!(preview_out.status.code(), Some(0));
    let preview: serde_json::Value = serde_json::from_slice(&preview_out.stdout).unwrap();
    assert_eq!(preview["kind"], "preview");
    assert_eq!(preview["would_refuse"], false);
    assert_eq!(preview["stats"]["files"], 3);
    assert_eq!(preview["stats"]["bytes"], 300);
    let digest = preview["plan_digest"].as_str().unwrap().to_owned();
    assert_eq!(digest.len(), 16);

    let max_files_out = t.json(
        &[
            "--json",
            "--yes",
            "--no-journal",
            "--max-files",
            "2",
            "--",
            "batch_dir",
        ],
        b"",
    );
    assert_eq!(max_files_out.status.code(), Some(3));
    let max_files_json: serde_json::Value = serde_json::from_slice(&max_files_out.stdout).unwrap();
    assert_eq!(max_files_json["kind"], "error");
    assert_eq!(max_files_json["error_code"], "LIMIT_EXCEEDED");
    assert!(dir.join("a.bin").is_file());

    let max_bytes_out = t.json(
        &[
            "--json",
            "--yes",
            "--no-journal",
            "--max-bytes",
            "200",
            "--",
            "batch_dir",
        ],
        b"",
    );
    assert_eq!(max_bytes_out.status.code(), Some(3));
    let max_bytes_json: serde_json::Value = serde_json::from_slice(&max_bytes_out.stdout).unwrap();
    assert_eq!(max_bytes_json["kind"], "error");
    assert_eq!(max_bytes_json["error_code"], "LIMIT_EXCEEDED");
    assert!(dir.join("b.bin").is_file());

    let mismatch_out = t.json(
        &[
            "--json",
            "--yes",
            "--no-journal",
            "--expect-plan",
            "0000000000000000",
            "--",
            "batch_dir",
        ],
        b"",
    );
    assert_eq!(mismatch_out.status.code(), Some(3));
    let mismatch_json: serde_json::Value = serde_json::from_slice(&mismatch_out.stdout).unwrap();
    assert_eq!(mismatch_json["kind"], "error");
    assert_eq!(mismatch_json["error_code"], "PLAN_MISMATCH");
    assert!(dir.join("c.bin").is_file());

    let ok_out = t.json(
        &[
            "--json",
            "--yes",
            "--no-journal",
            "--expect-plan",
            &digest,
            "--max-files",
            "5",
            "--max-bytes",
            "1024",
            "--",
            "batch_dir",
        ],
        b"",
    );
    assert_eq!(ok_out.status.code(), Some(0));
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(ok_json["kind"], "run");
    assert_eq!(ok_json["totals"]["succeeded"], 1);
    assert!(!dir.exists());
}

#[test]
fn context_saving_max_errors_and_summary_only() {
    let t = Fixture::new();
    let out = t.json(
        &[
            "--json",
            "--yes",
            "--no-journal",
            "--summary-only",
            "--max-errors",
            "1",
            "--",
            "missing-a",
            "missing-b",
            "missing-c",
        ],
        b"",
    );
    assert_eq!(out.status.code(), Some(1));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["kind"], "run");
    assert!(
        doc.get("results").is_none(),
        "summary-only must omit results"
    );
    assert_eq!(doc["totals"]["failed"], 3);
    assert_eq!(doc["truncated_errors"], 2);
    assert_eq!(doc["error_counts_by_code"]["NOT_FOUND"], 3);
    let errors = doc["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["error_code"], "NOT_FOUND");
    assert_eq!(errors[0]["retryable"], false);
    assert!(errors[0]["hint"].is_string());
}

#[test]
fn paths_json_accepts_array_and_rejects_malformed() {
    let t = Fixture::new();

    let bad_out = t.json(&["--json", "--dry-run", "--paths-json"], b"not json");
    assert_eq!(bad_out.status.code(), Some(2));
    let bad_doc: serde_json::Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    assert_eq!(bad_doc["kind"], "error");
    assert_eq!(bad_doc["error_code"], "INVALID_ARGUMENT");

    let preview_out = t.json(&["--json", "--dry-run", "--paths-json"], b"[\"selected\"]");
    assert_eq!(preview_out.status.code(), Some(0));
    let preview_doc: serde_json::Value = serde_json::from_slice(&preview_out.stdout).unwrap();
    assert_eq!(preview_doc["kind"], "preview");
    assert_eq!(preview_doc["stats"]["files"], 1);
    assert!(t.0.join("selected").is_file());

    let del_out = t.json(
        &["--json", "--yes", "--no-journal", "--paths-json"],
        b"[\"selected\"]",
    );
    assert_eq!(del_out.status.code(), Some(0));
    assert!(!t.0.join("selected").exists());
}

#[test]
fn preview_reports_would_refuse_for_protected_path() {
    let t = Fixture::new();
    #[cfg(windows)]
    let protected = r"C:\Windows";
    #[cfg(not(windows))]
    let protected = "/etc";

    let out = t.json(&["--json", "--dry-run", "--", "selected", protected], b"");
    assert_eq!(out.status.code(), Some(3));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["kind"], "preview");
    assert_eq!(doc["would_refuse"], true);
    assert!(doc["refused_paths"]
        .as_array()
        .is_some_and(|arr| !arr.is_empty()));
    assert!(t.0.join("selected").is_file());
}

#[test]
fn json_stream_emits_ndjson_events() {
    let t = Fixture::new();
    let out = t.run(
        env!("CARGO_BIN_EXE_zap"),
        &["--json-stream", "--yes", "--no-journal", "--", "selected"],
        b"",
    );
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect();
    assert!(
        lines.len() >= 3,
        "expected start, progress, summary: {lines:?}"
    );
    assert_eq!(lines.first().unwrap()["kind"], "start");
    assert_eq!(lines[1]["kind"], "progress");
    assert_eq!(lines.last().unwrap()["kind"], "summary");
    assert!(!t.0.join("selected").exists());
}
