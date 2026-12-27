# Zap Repository Guidelines

## Overview

Zap is a Rust 2021 Windows-first CLI for fast, safe directory deletion. It uses `jwalk` for scanning and `rayon` for parallel work. It builds three binaries: `zap.exe` (CLI), `zapw.exe` (windowless Explorer worker), and `zapg.exe` (GUI).

## Layout

- `src/main.rs`, `src/cli.rs`: CLI dispatch, flags, previews, batch coordination.
- `src/delete/`: deletion engine (`mod.rs`, `directory.rs`, `bulk.rs`, `preview.rs`, `retry.rs`, `report.rs`, tests).
- `src/tree_delete.rs`, `src/winapi.rs`: Windows handle-relative fast path, enumeration, reparse-point-safe deletion.
- `src/scan.rs`, `src/filter.rs`, `src/size.rs`: scanning, filtering, statistics.
- `src/protect.rs`, `src/shred.rs`, `src/recycle.rs`: safety guards, secure deletion, Recycle Bin integration.
- `src/status.rs`, `src/settings.rs`, `src/trace.rs`: status HUD, persisted settings, diagnostics.
- `src/context_menu.rs`, `src/shell_verb.rs`, `src/shell_ext/`: Explorer registration, COM selection transport, shell extension.
- `src/bin/zapg/`: GUI app, app state, GPUI UI, settings and progress screens.
- `src/bin/zapw.rs`: silent/windowless deletion and Explorer feedback.
- `src/journal.rs`, `src/messages.rs`, `src/parallelism.rs`, `src/stop.rs`, `src/path_utils.rs`: shared infrastructure.
- `dist/`, `rebuild.ps1`, `rebuild.bat`, `bin/`, `assets/`: installer, packaging, staged binaries, assets.

## Build, test, and lint

```text
cargo fmt
cargo fmt -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
cargo build --release
cargo build --profile release-optimized
powershell -NoProfile -ExecutionPolicy Bypass -File .\rebuild.ps1 -Full
```

`rebuild.ps1 -Full` must produce `dist/output/Zap-Setup.exe` and `dist/output/Zap-Portable.zip`. Use `rebuild.bat` for non-interactive release automation and `rebuild-ui.bat` only for interactive development. CI runs format, Clippy, tests on Linux/Windows, and a Windows build.

If tests interfere through global stop state or temporary directories, rerun the failing test alone with `--test-threads=1`; report the full-suite failure honestly and never claim all tests passed.

## CLI

- Preview: `cargo run -- --dry-run .\folder`.
- Delete: `cargo run -- --yes .\folder`.
- Multiple paths: `cargo run -- --yes .\a .\b file.txt`.
- Tuning: `--threads N`/`-j N`, `--impact low|balanced|fast`.
- Modes: `--recycle`, `--shred`, `--only-empty`.
- Filters: `--include`, `--exclude`, `--min-size`, `--newer-than`, `--older-than`.
- Other: `--help`, `--version`, `--journal [N]`, `--no-journal`.
- Actual deletion requires `--yes`/`--force`; `--dry-run` never deletes or prompts.

## Safety requirements

This is destructive software. Preserve all of these when changing deletion logic:

- confirmation gate (`--yes`/`--force`) and dry-run semantics;
- filesystem-root and protected-path refusal (Windows system/profile/program paths and Unix system trees, `/home`, `/var`, `/tmp`, `$HOME` standard folders);
- no traversal through symlinks, junctions, or other reparse points;
- handle-relative Windows verification so a path/type swap cannot redirect deletion;
- read-only recovery only through the existing retry logic;
- Recycle Bin never falls back to permanent deletion;
- shred never overwrites hard-linked data (only unlinks the selected name);
- batch paths are lossless UTF-16 data and are decoded through safe constructors;
- background-folder context-menu action opens confirmation and never silently deletes.

Never run destructive commands against user data. Use disposable temporary directories. Do not follow untrusted paths or weaken explicit user intent validation.

## UI and Explorer rules

- GPUI is the single Windows UI (non-Windows builds run controller and unit tests only).
- Partial success must be explicit: show successful, failed, skipped, and pending counts separately; list failed paths and localized reasons; retain retry, admin retry, copy-report, and journal actions.
- Alternative file managers must receive clear feedback when selection transport fails; never silently exit.
- Context-menu `plan()`/`preview()` are pure contracts and must remain localized, deterministic, safe for Unicode/long paths, and tested for multi-selection, layout, icons, Shift-only mode, and stale-key cleanup.
- Status placement must respect monitor work areas, DPI, clamping, custom coordinates, and auto-dismiss settings.
- `settings.ini` is tolerant: unknown/broken values fall back to defaults. Do not make a broken settings file block deletion.
- Diagnostics live at `%LOCALAPPDATA%\zap\diagnostics.log`; keep entries sanitized and bounded by rotation.

## Code style

Use rustfmt defaults, four-space indentation, clear `snake_case` functions and `PascalCase` types. Prefer focused changes over broad refactors. Keep CLI/engine errors English and localize only presentation text. Add focused tests for safety, Windows behavior, settings parsing, UI outcome states, and packaging changes.

## Git, agents, and releases

- Read this file and `CONTRIBUTING.md` before editing. Agent notes belong in `.claude/agents/`; commit rules are in `.github/commit-convention.md`.
- Use Conventional Commits with an English imperative subject under 72 characters: `feat(status): add configurable HUD placement`.
- Separate unrelated changes. Every Claude-created commit ends with:
  `Co-Authored-By: Claude Code <noreply@anthropic.com>`.
- Do not commit `target/`, `build/`, `dist/output/`, diagnostics, secrets, credentials, or machine-local settings. Do not commit/push/tag/release unless explicitly requested.
- Before committing run format, Clippy, and tests. Before release verify both artifacts, checksums, release notes, and signing status. Never claim signing unless `signtool verify /pa` passed.
- Release notes are user-facing English summaries of all changes since the previous release, not a commit dump and not internal agent attribution.
