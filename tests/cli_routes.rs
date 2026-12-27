//! Portable black-box CLI routes. Destructive commands only receive paths into
//! this test's unique disposable fixture. No Explorer, COM, elevated actions,
//! shred, or Recycle Bin operation is invoked.
use std::{
    ffi::OsStr,
    fs::{self, File, FileTimes},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, UNIX_EPOCH},
};

const CLI: &str = env!("CARGO_BIN_EXE_zap");
const WORKER: &str = env!("CARGO_BIN_EXE_zapw");
const SENTINEL: &[u8] = b"outside the selection";

struct Area(PathBuf);
impl Area {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("zap-route-{:032x}", rand::random::<u128>()));
        fs::create_dir(&root).expect("fresh fixture");
        let root = root.canonicalize().unwrap();
        for name in ["data", "tmp", "batch"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        fs::write(root.join("control"), SENTINEL).unwrap();
        Self(root)
    }
    fn path(&self, rel: &str) -> PathBuf {
        let path = self.0.join(rel);
        assert!(path.starts_with(&self.0) && path != self.0);
        assert!(!Path::new(rel).is_absolute());
        assert!(Path::new(rel)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))));
        path
    }
    fn file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
    fn cmd(&self, exe: &str) -> Command {
        let mut command = Command::new(exe);
        command
            .current_dir(&self.0)
            .env("APPDATA", self.path("data"))
            .env("LOCALAPPDATA", self.path("data"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("XDG_CONFIG_HOME", self.path("data"))
            .env("HOME", &self.0)
            .env("TMP", self.path("tmp"))
            .env("TEMP", self.path("tmp"))
            .env("TMPDIR", self.path("tmp"))
            .env("ZAP_BATCH_ROOT", self.path("batch"))
            .env("ZAP_HEADLESS", "1")
            .env_remove("ZAP_NO_JOURNAL")
            .stdin(Stdio::null());
        command
    }
    fn run(&self, exe: &str, args: &[&str]) -> Output {
        let result = self.cmd(exe).args(args).output().unwrap();
        self.check_control();
        result
    }
    fn cli(&self, args: &[&str]) -> Output {
        self.run(CLI, args)
    }
    fn worker(&self, args: &[&str]) -> Output {
        let result = self
            .cmd(WORKER)
            .arg("--zapw-worker")
            .args(args)
            .output()
            .unwrap();
        self.check_control();
        result
    }
    fn check_control(&self) {
        assert_eq!(fs::read(self.path("control")).unwrap(), SENTINEL);
    }
    fn journal(&self) -> PathBuf {
        self.path("data/zap/journal.log")
    }
}
impl Drop for Area {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ok(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}
fn bad(output: &Output, error: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        err(output).contains(error),
        "expected {error:?}; {output:?}"
    );
}
fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}
fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
fn quiet(output: &Output) {
    ok(output);
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );
}

#[test]
fn cli01_help_and_version_aliases() {
    let t = Area::new();
    for a in ["--help", "-h"] {
        let o = t.cli(&[a]);
        ok(&o);
        assert!(o.stderr.is_empty());
        assert!(out(&o).contains("Usage: zap") && out(&o).contains("--dry-run"));
    }
    for a in ["--version", "-V"] {
        let o = t.cli(&[a]);
        ok(&o);
        assert!(o.stderr.is_empty());
        assert_eq!(out(&o).trim(), format!("zap {}", env!("CARGO_PKG_VERSION")));
    }
    assert!(!t.journal().exists());
}

#[test]
fn cli02_no_tty_never_treats_yes_in_stdin_as_consent() {
    let t = Area::new();
    let file = t.file("target", b"unchanged");
    bad(
        &t.cli(&["target"]),
        "interactive confirmation requires a terminal",
    );
    let mut yes = File::create(t.path("piped-answer")).unwrap();
    std::io::Write::write_all(&mut yes, b"yes\ny\n").unwrap();
    drop(yes);
    let o = t
        .cmd(CLI)
        .args(["--silent", "--no-size-preview", "target"])
        .stdin(File::open(t.path("piped-answer")).unwrap())
        .output()
        .unwrap();
    bad(&o, "interactive confirmation requires a terminal");
    assert_eq!(fs::read(file).unwrap(), b"unchanged");
    assert!(!t.journal().exists());
    t.check_control();
}

#[test]
fn cli03_dry_run_wins_and_dash_delimiter_keeps_unicode() {
    let t = Area::new();
    let file = t.file("--данные テスト.txt", b"1234567");
    for force in ["--yes", "--force"] {
        let o = t.cli(&[
            force,
            "--dry-run",
            "--no-size-preview",
            "--",
            "--данные テスト.txt",
        ]);
        ok(&o);
        assert!(err(&o).contains("--данные テスト.txt"));
        assert!(err(&o).contains("7 B"));
        assert!(err(&o).contains("Total:"));
        assert_eq!(fs::read(&file).unwrap(), b"1234567");
    }
    assert!(!t.journal().exists());
}

#[test]
fn cli04_delete_aliases_and_load_options() {
    let t = Area::new();
    for (i, (confirm, count, load)) in [
        ("--yes", "--threads", "low"),
        ("--force", "-j", "balanced"),
        ("--yes", "--threads", "fast"),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("fixture-{i}");
        let file = t.file(&name, b"delete me");
        let o = t.cli(&[
            confirm,
            "--silent",
            "--no-journal",
            count,
            "1",
            "--impact",
            load,
            &name,
        ]);
        quiet(&o);
        assert!(!file.exists());
    }
    assert!(!t.journal().exists());
}

#[test]
fn cli05_repeated_masks_and_metadata_filter_preview_and_run() {
    let t = Area::new();
    let matching_time = 1_577_836_800;
    for (name, bytes, stamp) in [
        ("a.tmp", 2048, matching_time),
        ("b.cache", 3072, matching_time),
        ("skip.tmp", 2048, matching_time),
        ("keep.cache", 2048, matching_time),
        ("old.tmp", 2048, 946_684_800),
        ("short.tmp", 1, matching_time),
        ("future.tmp", 2048, 1_704_067_200),
        ("other.txt", 2048, matching_time),
    ] {
        let p = t.file(&format!("target/{name}"), &vec![9; bytes]);
        File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(stamp)))
            .unwrap();
    }
    let opts = [
        "--no-journal",
        "--include",
        "*.tmp",
        "--include",
        "*.cache",
        "--exclude",
        "skip.*",
        "--exclude",
        "keep.*",
        "--min-size",
        "1KB",
        "--newer-than",
        "2010-01-01T00:00:00Z",
        "--older-than",
        "2022-01-01T00:00:00Z",
        "target",
    ];
    let mut preview = vec!["--dry-run"];
    preview.extend(opts);
    let o = t.cli(&preview);
    ok(&o);
    assert!(err(&o).contains("2 file(s), 0 folder(s), 5 KB"), "{o:?}");
    assert_eq!(fs::read_dir(t.path("target")).unwrap().count(), 8);
    let mut run = vec!["--yes", "--silent"];
    run.extend(opts);
    quiet(&t.cli(&run));
    let mut actual: Vec<_> = fs::read_dir(t.path("target"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    actual.sort();
    assert_eq!(
        actual,
        [
            "future.tmp",
            "keep.cache",
            "old.tmp",
            "other.txt",
            "short.tmp",
            "skip.tmp"
        ]
    );
    let o = t.cli(&["--dry-run", "--older-than", "1d", "target"]);
    ok(&o);
    assert!(err(&o).contains("6 file(s)"), "{o:?}");
}

#[test]
fn cli06_only_empty_preview_and_run() {
    let t = Area::new();
    fs::create_dir(t.path("empty")).unwrap();
    let keep = t.file("nonempty/keep", b"keep");
    let regular = t.file("regular", b"not directory");
    let o = t.cli(&["--dry-run", "--only-empty", "empty", "nonempty", "regular"]);
    ok(&o);
    assert!(
        err(&o).contains("0 file(s), 1 folder(s), 0 B")
            && err(&o).matches("nothing matches the filters").count() == 2,
        "{o:?}"
    );
    assert!(t.path("empty").is_dir());
    quiet(&t.cli(&[
        "--yes",
        "--silent",
        "--no-journal",
        "--only-empty",
        "empty",
        "nonempty",
        "regular",
    ]));
    assert!(!t.path("empty").exists());
    assert_eq!(fs::read(keep).unwrap(), b"keep");
    assert_eq!(fs::read(regular).unwrap(), b"not directory");
}

#[test]
fn cli07_invalid_actions_and_values_leave_selection() {
    let t = Area::new();
    let file = t.file("target", b"unchanged");
    let opts: &[(&[&str], &str)] = &[
        (&[], "please provide one or more paths"),
        (&["--wat", "target"], "unknown flag"),
        (&["--threads", "0", "target"], "positive integer"),
        (&["--threads", "65", "target"], "must be <= 64"),
        (&["-j"], "requires a value"),
        (&["--impact", "turbo", "target"], "low, balanced, fast"),
        (&["--impact"], "requires"),
        (&["--include", "[", "target"], "invalid glob"),
        (&["--exclude"], "requires a glob"),
        (
            &["--min-size", "nonsense", "target"],
            "must be a byte count",
        ),
        (&["--newer-than", "yesterday", "target"], "invalid date"),
        (&["--older-than"], "requires a date"),
        (&["--journal", "0"], "positive entry count"),
        (
            &[
                "--no-journal",
                "--dry-run",
                "--recycle",
                "--shred",
                "target",
            ],
            "mutually exclusive",
        ),
        (
            &["--dry-run", "--recycle", "--only-empty", "target"],
            "mutually exclusive",
        ),
        (
            &["--dry-run", "--recycle", "--min-size", "1", "target"],
            "cannot be combined with filters",
        ),
        (
            &["--dry-run", "--only-empty", "--include", "target", "target"],
            "cannot be combined with filters",
        ),
    ];
    for (args, expected) in opts {
        bad(&t.cli(args), expected);
        assert_eq!(fs::read(&file).unwrap(), b"unchanged", "{args:?}");
    }
    assert!(!t.journal().exists());
}

#[test]
fn cli08_shred_and_recycle_preview_only() {
    let t = Area::new();
    for flag in ["--shred", "--recycle"] {
        let p = t.file("target", b"intact");
        let o = t.cli(&["--dry-run", flag, "target"]);
        ok(&o);
        assert!(err(&o).contains("Total:"));
        assert_eq!(fs::read(p).unwrap(), b"intact");
    }
    assert!(!t.journal().exists());
}

#[test]
fn cli09_journal_default_explicit_count_and_disable() {
    let t = Area::new();
    let o = t.cli(&["--journal"]);
    ok(&o);
    assert!(out(&o).contains("Journal is empty"));
    let one = t.file("first-recorded", b"x");
    let two = t.file("second-recorded", b"x");
    let silent = t.file("not-recorded", b"x");
    quiet(&t.cli(&["--yes", "--silent", "first-recorded"]));
    quiet(&t.cli(&["--yes", "--silent", "second-recorded"]));
    quiet(&t.cli(&["--yes", "--silent", "--no-journal", "not-recorded"]));
    assert!(!one.exists() && !two.exists() && !silent.exists());
    let all = t.cli(&["--journal"]);
    ok(&all);
    let text = out(&all);
    assert!(
        text.contains("2 most recent operations")
            && text.contains("first-recorded")
            && text.contains("second-recorded")
            && !text.contains("not-recorded"),
        "{all:?}"
    );
    let json = t.cli(&["--json", "--journal"]);
    ok(&json);
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let entries = json["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["status"], "succeeded");
    let recorded = Path::new(entries[0]["path"].as_str().unwrap());
    assert!(recorded.is_absolute() && recorded.ends_with("first-recorded"));
    let latest = t.cli(&["--journal", "1"]);
    ok(&latest);
    let text = out(&latest);
    assert!(
        text.contains("1 most recent operations")
            && text.contains("second-recorded")
            && !text.contains("first-recorded"),
        "{latest:?}"
    );
}

#[test]
fn cli10_paths_file_kept_or_consumed_as_requested() {
    let t = Area::new();
    let p = t.file("отчёт 資料.txt", b"12345678");
    let manifest = t.path("list");
    zap::batch::write_paths_file(&manifest, &[p.clone(), p.clone()]).unwrap();
    let o = t.cli(&["--dry-run", "--paths-file", "list"]);
    ok(&o);
    assert_eq!(err(&o).matches("отчёт 資料.txt").count(), 1, "{o:?}");
    assert_eq!(fs::read(&p).unwrap(), b"12345678");
    assert!(manifest.is_file());
    quiet(&t.cli(&[
        "--yes",
        "--silent",
        "--no-journal",
        "--consume-paths-file",
        "list",
    ]));
    assert!(!manifest.exists() && !p.exists());
    bad(
        &t.cli(&["--dry-run", "--paths-file"]),
        "requires a file path",
    );
    bad(
        &t.cli(&["--dry-run", "--consume-paths-file"]),
        "requires a file path",
    );
    bad(
        &t.cli(&["--dry-run", "--paths-file", "batch"]),
        "not a regular file",
    );
}

#[test]
fn cli11_batch_merges_two_safe_invocations() {
    let t = Area::new();
    let a = t.file("a", b"x");
    let b = t.file("b", b"x");
    let launch = |path: &OsStr| {
        t.cmd(CLI)
            .args(["--batch", "--yes", "--silent", "--no-journal", "--"])
            .arg(path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = launch(a.as_os_str());
    let second = launch(b.as_os_str());
    quiet(&first.wait_with_output().unwrap());
    quiet(&second.wait_with_output().unwrap());
    assert!(!a.exists() && !b.exists());
    assert_batch_drained(&t);
    t.check_control();
    assert!(!t.journal().exists());
}

#[test]
fn cli12_worker_no_confirmation_explicit_preview_and_delete() {
    let t = Area::new();
    let target = t.file("target", b"unchanged");
    quiet(&t.worker(&["target"]));
    assert_eq!(fs::read(&target).unwrap(), b"unchanged");
    quiet(&t.worker(&["--yes", "--dry-run", "target"]));
    assert_eq!(fs::read(&target).unwrap(), b"unchanged");
    assert!(!t.journal().exists());
    quiet(&t.worker(&["--yes", "--no-journal", "target"]));
    assert!(!target.exists() && !t.journal().exists());
}

#[test]
fn cli13_worker_paths_file_and_batch() {
    let t = Area::new();
    let target = t.file("worker-target", b"x");
    let manifest = t.path("manifest");
    zap::batch::write_paths_file(&manifest, std::slice::from_ref(&target)).unwrap();
    // No internal flag: exercise the direct handoff path in the launcher.
    quiet(&t.run(
        WORKER,
        &["--dry-run", "--yes", "--consume-paths-file", "manifest"],
    ));
    assert_eq!(
        zap::batch::read_paths_file(&manifest).unwrap(),
        std::slice::from_ref(&target)
    );
    assert!(target.exists());
    quiet(&t.worker(&["--batch", "--dry-run", "--yes", target.to_str().unwrap()]));
    assert!(target.exists() && !t.journal().exists());
    quiet(&t.worker(&["--batch", "--yes", "--no-journal", target.to_str().unwrap()]));
    assert!(!target.exists() && !t.journal().exists());
    assert_batch_drained(&t);
}

#[test]
fn cli14_embedding_is_ignored_and_missing_target_reports_failure() {
    let t = Area::new();
    let target = t.file("target", b"abc");
    let o = t.cli(&["-Embedding", "/Embedding", "--dry-run", "target"]);
    ok(&o);
    assert!(err(&o).contains("3 B"));
    assert_eq!(fs::read(target).unwrap(), b"abc");
    bad(
        &t.cli(&["--dry-run", "not-created"]),
        "some paths cannot be deleted",
    );
    assert!(!t.journal().exists());
}

#[test]
fn cli15_running_executable_cannot_delete_its_disposable_copy() {
    let t = Area::new();
    let name = Path::new(CLI).file_name().unwrap().to_str().unwrap();
    let local_executable = t.path(name);
    fs::copy(CLI, &local_executable).unwrap();
    let bytes = fs::read(&local_executable).unwrap();
    let o = t.run(
        local_executable.to_str().unwrap(),
        &["--yes", "--no-journal", "--", name],
    );
    bad(&o, "refusing to delete the running executable");
    assert_eq!(fs::read(local_executable).unwrap(), bytes);
    assert!(!t.journal().exists());
}

#[test]
fn cli16_concurrent_worker_batch_scopes_do_not_mix_preview_and_delete() {
    let t = Area::new();
    let preview = t.file("preview-target", b"must remain");
    let delete = t.file("delete-target", b"may be removed");
    let launch = |opts: &[&str], path: &Path| {
        t.cmd(WORKER)
            .args(["--zapw-worker", "--batch", "--yes", "--no-journal"])
            .args(opts)
            .arg("--")
            .arg(path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = launch(&[], &delete);
    let b = launch(&["--dry-run"], &preview);
    quiet(&a.wait_with_output().unwrap());
    quiet(&b.wait_with_output().unwrap());
    assert_eq!(fs::read(preview).unwrap(), b"must remain");
    assert!(!delete.exists() && !t.journal().exists());
    assert_batch_drained(&t);
    t.check_control();
}

#[test]
fn cli17_batch_without_confirmation_is_never_consent() {
    let t = Area::new();
    let target = t.file("target", b"must remain");
    let o = t.cli(&["--batch", "--no-journal", target.to_str().unwrap()]);
    bad(&o, "interactive confirmation requires a terminal");
    assert_eq!(fs::read(target).unwrap(), b"must remain");
    assert!(!t.journal().exists());
    assert_batch_drained(&t);
}

#[test]
fn cli18_consume_only_after_successful_validation() {
    let t = Area::new();
    let target = t.file("target", b"preserve");
    let list = t.path("list");
    zap::batch::write_paths_file(&list, std::slice::from_ref(&target)).unwrap();
    let before = fs::read(&list).unwrap();
    for (opts, diagnostic) in [
        (&["--unknown"][..], "unknown flag"),
        (&["--recycle", "--shred"][..], "mutually exclusive"),
        (&["--paths-file", "batch"][..], "not a regular file"),
    ] {
        let mut args = vec!["--dry-run", "--consume-paths-file", "list"];
        args.extend_from_slice(opts);
        bad(&t.cli(&args), diagnostic);
        assert_eq!(fs::read(&list).unwrap(), before);
    }
    for info in [vec!["--help"], vec!["--version"], vec!["--journal", "1"]] {
        let mut args = vec!["--consume-paths-file", "list"];
        args.extend(info);
        ok(&t.cli(&args));
        assert_eq!(fs::read(&list).unwrap(), before);
    }
    let malformed = t.file("malformed-list", b"not encoded");
    bad(
        &t.cli(&["--dry-run", "--consume-paths-file", "malformed-list"]),
        "paths file contains no valid paths",
    );
    assert_eq!(fs::read(malformed).unwrap(), b"not encoded");
    assert_eq!(fs::read(target).unwrap(), b"preserve");
}

#[test]
fn cli19_journal_rejects_trailing_arguments() {
    let t = Area::new();
    for extra in ["unexpected-path", "--yes"] {
        bad(
            &t.cli(&["--journal", "1", extra]),
            "--journal does not accept additional arguments",
        );
    }
    assert!(!t.journal().exists());
}

#[test]
fn cli20_worker_preserves_hyphen_operands_after_delimiter_and_flag_values() {
    let t = Area::new();
    for name in [
        "--zapw-worker",
        "--zapw-batch-written",
        "--consume-paths-file",
        "--com-server",
    ] {
        let target = t.file(name, b"may be removed");
        let args = ["--yes", "--no-journal", "--include", name, "--", name];
        assert!(!t.worker(&args).status.success());
        assert!(target.exists());
        let pattern = format!("[-]{}", &name[1..]);
        quiet(&t.worker(&["--yes", "--no-journal", "--include", &pattern, "--", name]));
        assert!(!target.exists(), "{name} treated as an option, not a path");
    }
    assert!(!t.journal().exists());
}

fn assert_batch_drained(t: &Area) {
    for entry in fs::read_dir(t.path("batch")).unwrap() {
        let entry = entry.unwrap();
        assert_eq!(entry.path().extension(), Some(OsStr::new("publish-gate")));
        assert!(entry.file_type().unwrap().is_file());
        assert_eq!(entry.metadata().unwrap().len(), 0);
    }
}

#[test]
fn batch_preserves_origin_working_directory() {
    let t = Area::new();
    let a = t.file("first/one", b"selected");
    let b = t.file("second/two", b"selected");
    let guard_a = t.file("first/two", b"guard A");
    let guard_b = t.file("second/one", b"guard B");
    let launch = |dir: &str, name: &str| {
        t.cmd(CLI)
            .current_dir(t.path(dir))
            .args(["--batch", "--yes", "--no-journal", "--silent", "--", name])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = launch("first", "one");
    let second = launch("second", "two");
    quiet(&first.wait_with_output().unwrap());
    quiet(&second.wait_with_output().unwrap());
    assert!(!a.exists() && !b.exists());
    assert_eq!(fs::read(guard_a).unwrap(), b"guard A");
    assert_eq!(fs::read(guard_b).unwrap(), b"guard B");
    assert_batch_drained(&t);
}

#[test]
fn cli21_schema_help_json_print_skill_and_completions() {
    let t = Area::new();

    let schema_out = t.cli(&["--schema"]);
    ok(&schema_out);
    assert!(schema_out.stderr.is_empty());
    let schema: serde_json::Value = serde_json::from_slice(&schema_out.stdout).unwrap();
    assert_eq!(schema["schema_version"], 1);
    assert_eq!(schema["tool"], "zap");
    assert!(schema["flags"].as_array().is_some_and(|a| !a.is_empty()));

    let help_json_out = t.cli(&["--help", "--json"]);
    ok(&help_json_out);
    assert!(help_json_out.stderr.is_empty());
    let help_schema: serde_json::Value = serde_json::from_slice(&help_json_out.stdout).unwrap();
    assert_eq!(help_schema, schema);

    let skill_out = t.cli(&["--print-skill"]);
    ok(&skill_out);
    assert!(skill_out.stderr.is_empty());
    let skill_text = out(&skill_out);
    assert!(skill_text.contains("--dry-run") && skill_text.contains("--expect-plan"));

    let ps_out = t.cli(&["--completions", "powershell"]);
    ok(&ps_out);
    assert!(ps_out.stderr.is_empty());
    let ps_text = out(&ps_out);
    assert!(ps_text.contains("Register-ArgumentCompleter") && ps_text.contains("--schema"));

    assert!(!t.journal().exists());
}

#[test]
fn cli22_contents_only_and_prune_empty() {
    let t = Area::new();
    let inner_a = t.file("box/a.txt", b"aaa");
    let inner_b = t.file("box/nested/b.txt", b"bbb");
    quiet(&t.cli(&[
        "--yes",
        "--silent",
        "--no-journal",
        "--contents-only",
        "box",
    ]));
    assert!(t.path("box").is_dir(), "root directory must be preserved");
    assert!(!inner_a.exists() && !inner_b.exists());
    assert_eq!(fs::read_dir(t.path("box")).unwrap().count(), 0);

    let prune_target = t.file("tree/drop/old.tmp", b"tmp");
    let keep_file = t.file("tree/keep/stay.txt", b"keep");
    quiet(&t.cli(&[
        "--yes",
        "--silent",
        "--no-journal",
        "--include",
        "*.tmp",
        "--prune-empty",
        "tree",
    ]));
    assert!(!prune_target.exists());
    assert!(
        !t.path("tree/drop").exists(),
        "empty subdir should be pruned"
    );
    assert_eq!(fs::read(&keep_file).unwrap(), b"keep");
}

#[test]
fn cli23_sweep_json_discovers_and_optionally_deletes_artifacts() {
    let t = Area::new();
    t.file("proj/Cargo.toml", b"[package]\nname = \"demo\"\n");
    let artifact = t.file("proj/target/debug/app.bin", &[7u8; 256]);
    let decoy = t.file("decoy/target/keep.bin", &[9u8; 64]);

    let scan_out = t.cli(&["sweep", "--json", "."]);
    ok(&scan_out);
    let scan_json: serde_json::Value = serde_json::from_slice(&scan_out.stdout).unwrap();
    assert_eq!(scan_json["kind"], "sweep");
    assert_eq!(scan_json["total_bytes"], 256);
    assert_eq!(scan_json["total_files"], 1);
    assert!(scan_json.get("deleted").is_none());
    let candidates = scan_json["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0]["kind"], "rust-target");
    assert_eq!(candidates[0]["marker"], "Cargo.toml");
    assert!(artifact.is_file(), "sweep without --yes must not delete");
    assert!(decoy.is_file());

    let del_out = t.cli(&["sweep", "--json", "--yes", "--no-journal", "."]);
    ok(&del_out);
    let del_json: serde_json::Value = serde_json::from_slice(&del_out.stdout).unwrap();
    assert_eq!(del_json["kind"], "sweep");
    let deleted = del_json["deleted"].as_array().unwrap();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0]["status"], "succeeded");
    assert!(!t.path("proj/target").exists());
    assert!(
        decoy.is_file(),
        "unverified decoy target must remain intact"
    );
}
