//! Pure Explorer planner/handler parity and isolated non-destructive dispatch.
#![allow(dead_code)]

#[path = "../src/shell_ext/src/paths.rs"]
mod shell_paths;
#[path = "../src/shell_ext/src/settings.rs"]
mod shell_settings;

use shell_settings::{MenuAction, ShellMenuConfig};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use zap::context_menu::{plan, preview, KeySpec, MenuTargets, RegValue};
use zap::settings::Settings;

fn key<'a>(keys: &'a [KeySpec], suffix: &str) -> Option<&'a KeySpec> {
    keys.iter().find(|k| k.path.ends_with(suffix))
}

fn value<'a>(key: &'a KeySpec, name: &str) -> Option<&'a str> {
    key.values.iter().find_map(|(k, v)| match v {
        RegValue::Str(text) if k == name => Some(text.as_str()),
        _ => None,
    })
}

#[test]
fn menu_matrix_all_512_configs_and_eight_query_conditions() {
    let targets = MenuTargets {
        zapg: PathBuf::from(r"C:\Запуск Zap\zapg.exe"),
        zapw: PathBuf::from(r"C:\Запуск Zap\zapw.exe"),
        zap_shell: PathBuf::from(r"C:\Запуск Zap\zap_shell.dll"),
    };
    let mut configs = 0;
    for language in ["en", "ru"] {
        for layout in ["submenu", "flat"] {
            for mask in 0..=127u8 {
                let has = |bit: u8| mask & (1u8 << bit) != 0;
                let ini = format!(
                    "language={language}\nmenu.layout={layout}\nmenu.enabled={}\nmenu.icons={}\nmenu.shift_only={}\nmenu.dialog={}\nmenu.recycle={}\nmenu.quick_delete={}\nmenu.background={}\n",
                    has(0), has(1), has(2), has(3), has(4), has(5), has(6),
                );
                let settings = Settings::parse(&ini);
                let cfg = ShellMenuConfig::parse(&ini);
                let keys = plan(&settings, &targets);
                let entries = preview(&settings);
                let has_selection_verbs = has(0) && mask & 0b0011_1000 != 0;
                let has_bg = has(0) && has(6);
                let actions: Vec<MenuAction> = [
                    (3, MenuAction::Dialog),
                    (4, MenuAction::Recycle),
                    (5, MenuAction::QuickDelete),
                ]
                .into_iter()
                .filter_map(|(i, a)| has(i).then_some(a))
                .collect();
                let with_group = layout == "submenu" && has_selection_verbs;
                assert_eq!(
                    keys.len(),
                    usize::from(has_selection_verbs) * actions.len() * 3
                        + usize::from(with_group)
                        + usize::from(has_bg) * 2
                );
                assert!(key(&keys, r"*\shellex\ContextMenuHandlers\Zap").is_none());
                assert!(key(&keys, r"Directory\shellex\ContextMenuHandlers\Zap").is_none());
                if has_selection_verbs {
                    for (suffix, action) in [
                        ("1-dialog", MenuAction::Dialog),
                        ("2-recycle", MenuAction::Recycle),
                        ("3-delete", MenuAction::QuickDelete),
                    ] {
                        if !actions.contains(&action) {
                            continue;
                        }
                        let (id, exe, arg) = match action {
                            MenuAction::Dialog => {
                                ("{2A7821B3-9307-4DBB-9AF0-F2716E22B637}", "zapg", "dialog")
                            }
                            MenuAction::Recycle => {
                                ("{B677B570-29D2-4BD8-91F6-4895E54DAAB8}", "zapw", "recycle")
                            }
                            MenuAction::QuickDelete => {
                                ("{8BBF7D6E-160A-4099-B3A3-9A74277386F7}", "zapw", "delete")
                            }
                        };
                        let server = key(&keys, &format!(r"CLSID\{id}\LocalServer32")).unwrap();
                        assert_eq!(
                            value(server, ""),
                            Some(
                                format!(r#""C:\Запуск Zap\{exe}.exe" --com-server {arg}"#).as_str()
                            )
                        );
                        let base = r"AllFilesystemObjects\shell";
                        let name = if with_group {
                            let parent = key(&keys, &format!(r"{base}\zap")).unwrap();
                            assert_eq!(value(parent, "SubCommands"), Some(""));
                            assert_eq!(value(parent, "Extended"), has(2).then_some(""));
                            format!(r"{base}\zap\shell\zap-{suffix}")
                        } else {
                            format!(r"{base}\zap-{suffix}")
                        };
                        let verb = key(&keys, &name).unwrap();
                        assert_eq!(
                            value(verb, "MUIVerb"),
                            Some(action.label(cfg.language, cfg.layout))
                        );
                        assert_eq!(value(verb, "MultiSelectModel"), Some("Player"));
                        assert_eq!(value(verb, "Icon").is_some(), has(1));
                        assert_eq!(
                            value(verb, "Extended"),
                            (has(2) && !with_group).then_some("")
                        );
                        let target = key(&keys, &format!(r"{name}\DropTarget")).unwrap();
                        assert_eq!(value(target, "CLSID"), Some(id));
                    }
                }
                let bg = key(&keys, r"Directory\Background\shell\zap");
                assert_eq!(bg.is_some(), has_bg);
                if let Some(bg) = bg {
                    assert_eq!(value(bg, "Extended"), has(2).then_some(""));
                    assert_eq!(
                        value(bg, "Icon"),
                        has(1).then_some(r#""C:\Запуск Zap\zapg.exe",0"#)
                    );
                    assert_eq!(value(bg, "Position"), Some("Bottom"));
                    assert_eq!(
                        value(bg, "MUIVerb"),
                        Some(if language == "ru" {
                            "Zap: удалить открытую папку…"
                        } else {
                            "Zap: Delete open folder…"
                        })
                    );
                    assert_eq!(
                        value(
                            key(&keys, r"Directory\Background\shell\zap\command").unwrap(),
                            ""
                        ),
                        Some(r#""C:\Запуск Zap\zapg.exe" "%V\.""#)
                    );
                }
                let visible_actions = if has_selection_verbs {
                    actions.as_slice()
                } else {
                    &[]
                };
                assert_eq!(
                    entries.len(),
                    visible_actions.len() + usize::from(with_group)
                );
                if with_group {
                    assert_eq!(entries[0].label, "Zap");
                    assert_eq!(
                        (
                            entries[0].submenu,
                            entries[0].depth,
                            entries[0].separator_before,
                            entries[0].icon
                        ),
                        (true, 0, false, has(1))
                    );
                }
                let handler_actions = cfg.build_actions();
                for (idx, (&action, entry)) in visible_actions
                    .iter()
                    .zip(&entries[usize::from(with_group)..])
                    .enumerate()
                {
                    let sep = with_group && idx > 0 && action == MenuAction::QuickDelete;
                    assert_eq!(
                        (
                            entry.submenu,
                            entry.depth,
                            entry.separator_before,
                            entry.icon
                        ),
                        (false, u8::from(with_group), sep, has(1))
                    );
                    assert_eq!(handler_actions[idx], (action, sep));
                    assert_eq!(entry.label, action.label(cfg.language, cfg.layout));
                    assert_eq!(MenuAction::from_verb(action.canonical_verb()), Some(action));
                }
                let mut visibility = String::new();
                for (selection, flags) in [
                    (true, 0),
                    (true, 0x100),
                    (true, 1),
                    (true, 8),
                    (true, 0x101),
                    (true, 0x108),
                    (false, 0),
                    (false, 0x100),
                ] {
                    let expected =
                        has(0) && selection && (flags & 9 == 0) && (!has(2) || flags & 0x100 != 0);
                    let actual = cfg.visible(selection, flags) && !handler_actions.is_empty();
                    assert_eq!(actual, expected && !actions.is_empty(), "{ini}");
                    visibility.push(if actual { '1' } else { '0' });
                }
                println!(
                    "CASE\t{language}\t{layout}\t{mask:07b}\t{}\t{}\t{visibility}\t{}",
                    keys.len(),
                    entries.len(),
                    bg.is_some()
                );
                configs += 1;
            }
        }
    }
    assert_eq!(configs, 512);
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("zap-menu-test-{}-{now}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn verify_fixture(selected: &[PathBuf]) {
    for path in selected {
        if path.is_dir() {
            assert_eq!(fs::read(path.join("child.txt")).unwrap(), b"test sentinel");
        } else {
            assert_eq!(fs::read(path).unwrap(), b"test sentinel");
        }
    }
}

fn isolate<'a>(cmd: &'a mut Command, root: &Path) -> &'a mut Command {
    cmd.env("ZAP_HEADLESS", "1")
        .env("ZAP_NO_JOURNAL", "1")
        .env("APPDATA", root)
        .env("LOCALAPPDATA", root)
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_DATA_HOME", root)
}

#[test]
fn safe_menu_routes_preserve_lossless_handoff_on_dry_run() {
    let fixture = Fixture::new();
    let folder = fixture.0.join("папка с пробелом");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("child.txt"), b"test sentinel").unwrap();
    let file = fixture.0.join("отчёт 文件.txt");
    fs::write(&file, b"test sentinel").unwrap();
    let mut batch = Vec::new();
    for index in 0..150 {
        let fixture_path = fixture.0.join(format!("файл {index:03}.txt"));
        fs::write(&fixture_path, b"test sentinel").unwrap();
        batch.push(fixture_path);
    }
    for (scenario, selected) in [
        ("FILE", std::slice::from_ref(&file)),
        ("FOLDER", std::slice::from_ref(&folder)),
        ("FILES", &batch[..3]),
        ("MIX", &[file.clone(), folder.clone()][..]),
        ("BULK", &batch[..]),
    ] {
        for (action, exe, flags, windowless) in [
            (
                MenuAction::Dialog,
                "zapg.exe",
                &["--consume-paths-file"][..],
                false,
            ),
            (
                MenuAction::Recycle,
                "zapw.exe",
                &["--yes", "--recycle", "--consume-paths-file"][..],
                true,
            ),
            (
                MenuAction::QuickDelete,
                "zapw.exe",
                &["--yes", "--consume-paths-file"][..],
                true,
            ),
        ] {
            let launch = action.launch();
            assert_eq!(
                (launch.executable, launch.args, launch.windowless),
                (exe, flags, windowless)
            );
            let handoff = shell_paths::write_invocation_file_in(&fixture.0, selected).unwrap();
            assert_eq!(zap::batch::read_paths_file(&handoff).unwrap(), selected);

            // The dialog GUI is not launched; the CLI is the harmless control for its handoff.
            let bin = if launch.windowless {
                env!("CARGO_BIN_EXE_zapw")
            } else {
                env!("CARGO_BIN_EXE_zap")
            };
            let mut command = Command::new(bin);
            let result = isolate(&mut command, &fixture.0)
                .arg("--dry-run")
                .args(launch.args)
                .arg(&handoff)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert_eq!(zap::batch::read_paths_file(&handoff).unwrap(), selected);
            verify_fixture(selected);
            println!(
            "ROUTE\t{scenario}\t{}\t{}\t{:?}\t{}\tdry_run\t{}/{} fixtures unchanged\thandoff preserved",
            action.canonical_verb(),
            launch.executable,
            launch.args,
            launch.windowless, selected.len(), selected.len()
        );
        }
    }
    assert!(MenuAction::from_verb("not_a_zap_verb").is_none());
}

#[test]
fn malformed_hdrop_rejected_before_dispatch() {
    let mut header = vec![0; 20];
    header[0] = 20;
    header[16] = 1;
    header.extend_from_slice(&[b'x', 0, 0, 0]); // single NUL is not a complete DROPFILES list
    assert!(shell_paths::parse_hdrop_wide(&header).is_none());
    assert!(shell_paths::parse_hdrop_ansi_bytes(&header).is_none());
}

#[cfg(windows)]
fn parse_windows_command_line(cmd: &str) -> Vec<String> {
    use std::ffi::c_void;
    #[link(name = "shell32")]
    extern "system" {
        fn CommandLineToArgvW(lp_cmd_line: *const u16, p_num_args: *mut i32) -> *mut *mut u16;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }
    let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let mut argc: i32 = 0;
    // SAFETY: `wide` is NUL-terminated and `argc` is a valid out-pointer.
    let argv = unsafe { CommandLineToArgvW(wide.as_ptr(), &mut argc) };
    assert!(!argv.is_null(), "CommandLineToArgvW failed for: {cmd}");
    let count = usize::try_from(argc).expect("negative argc");
    let mut args = Vec::with_capacity(count);
    // SAFETY: `argv` points to `count` NUL-terminated UTF-16 strings allocated by Windows.
    unsafe {
        for i in 0..count {
            let ptr = *argv.add(i);
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            args.push(String::from_utf16(std::slice::from_raw_parts(ptr, len)).unwrap());
        }
        LocalFree(argv.cast::<c_void>());
    }
    args
}

#[test]
fn background_command_parses_drive_root_and_subdir_cleanly() {
    let targets = MenuTargets {
        zapg: PathBuf::from(r"C:\Запуск Zap\zapg.exe"),
        zapw: PathBuf::from(r"C:\Запуск Zap\zapw.exe"),
        zap_shell: PathBuf::from(r"C:\Запуск Zap\zap_shell.dll"),
    };
    let keys = plan(&Settings::default(), &targets);
    let template = value(
        key(&keys, r"Directory\Background\shell\zap\command").unwrap(),
        "",
    )
    .unwrap();
    assert_eq!(template, r#""C:\Запуск Zap\zapg.exe" "%V\.""#);

    #[cfg(windows)]
    for (expanded_v, expected) in [
        (r"C:\", r"C:\"),
        (r"C:\dir", r"C:\dir"),
        (r"C:\папка с пробелом", r"C:\папка с пробелом"),
    ] {
        let cmd = template.replace("%V", expanded_v);
        let args = parse_windows_command_line(&cmd);
        assert_eq!(args.len(), 2, "{cmd}");
        assert_eq!(args[0], r"C:\Запуск Zap\zapg.exe");
        assert!(!args[1].contains('"'), "corrupted argument: {}", args[1]);
        let resolved = std::path::absolute(Path::new(&args[1])).unwrap();
        assert_eq!(resolved, PathBuf::from(expected));
    }
}

#[test]
fn background_contents_entry_generates_dialog_only_command_and_cleans_up() {
    let targets = MenuTargets {
        zapg: PathBuf::from(r"C:\Запуск Zap\zapg.exe"),
        zapw: PathBuf::from(r"C:\Запуск Zap\zapw.exe"),
        zap_shell: PathBuf::from(r"C:\Запуск Zap\zap_shell.dll"),
    };

    // Default settings keep show_background_contents = false.
    let default_keys = plan(&Settings::default(), &targets);
    assert!(key(&default_keys, r"Directory\Background\shell\zap_contents").is_none());

    for (language, expected_label) in [
        ("en", "Zap: Empty this folder…"),
        ("ru", "Zap: очистить содержимое этой папки…"),
    ] {
        for (icons, shift_only) in [(true, false), (false, true)] {
            let ini = format!(
                "language={language}\nmenu.enabled=true\nmenu.icons={icons}\nmenu.shift_only={shift_only}\nmenu.background=true\nmenu.background_contents=true\n"
            );
            let settings = Settings::parse(&ini);
            assert!(settings.menu.show_background_contents);
            let keys = plan(&settings, &targets);

            let entry = key(&keys, r"Directory\Background\shell\zap_contents").unwrap();
            assert_eq!(value(entry, "MUIVerb"), Some(expected_label));
            assert_eq!(value(entry, "Position"), Some("Bottom"));
            assert_eq!(
                value(entry, "Icon"),
                icons.then_some(r#""C:\Запуск Zap\zapg.exe",0"#)
            );
            assert_eq!(value(entry, "Extended"), shift_only.then_some(""));

            let template = value(
                key(&keys, r"Directory\Background\shell\zap_contents\command").unwrap(),
                "",
            )
            .unwrap();
            assert_eq!(
                template,
                r#""C:\Запуск Zap\zapg.exe" --contents-only "%V\.""#
            );
            assert!(!template.contains("zapw"));
            assert!(!template.contains("--yes"));

            #[cfg(windows)]
            for (expanded_v, expected) in [
                (r"C:\", r"C:\"),
                (r"C:\dir", r"C:\dir"),
                (r"C:\папка с пробелом", r"C:\папка с пробелом"),
            ] {
                let cmd = template.replace("%V", expanded_v);
                let args = parse_windows_command_line(&cmd);
                assert_eq!(args.len(), 3, "{cmd}");
                assert_eq!(args[0], r"C:\Запуск Zap\zapg.exe");
                assert_eq!(args[1], "--contents-only");
                assert!(!args[2].contains('"'), "corrupted argument: {}", args[2]);
                let resolved = std::path::absolute(Path::new(&args[2])).unwrap();
                assert_eq!(resolved, PathBuf::from(expected));
            }
        }
    }

    // Disabling menu suppresses background_contents too.
    let disabled = Settings::parse("menu.enabled=false\nmenu.background_contents=true\n");
    assert!(plan(&disabled, &targets).is_empty());
}
