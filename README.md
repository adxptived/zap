<p align="center">
  <img src="assets/branding/zap.png" width="120" alt="Zap" />
</p>

<h1 align="center">Zap</h1>

<p align="center">
  <strong>Fast, handle-safe directory &amp; file deletion for Windows</strong> — CLI, Explorer context menu, and native GPUI app.
</p>

<p align="center">
  <a href="https://github.com/adxptived/zap/releases/latest"><img src="https://img.shields.io/github/v/release/adxptived/zap?style=flat-square&color=2563eb" alt="Latest release" /></a>
  <a href="https://github.com/adxptived/zap/releases"><img src="https://img.shields.io/github/downloads/adxptived/zap/total?style=flat-square&color=16a34a" alt="Total downloads" /></a>
  <a href="https://github.com/adxptived/zap/stargazers"><img src="https://img.shields.io/github/stars/adxptived/zap?style=flat-square&color=eab308" alt="GitHub stars" /></a>
  <a href="https://github.com/adxptived/zap/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/adxptived/zap/ci.yml?style=flat-square&label=CI" alt="CI" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20%7C%20Linux%20CLI-0078D6?style=flat-square" alt="Platform" />
  <a href="LICENSE.txt"><img src="https://img.shields.io/badge/license-Apache--2.0-64748b?style=flat-square" alt="License" /></a>
</p>

<p align="center">
  <a href="#benchmarks">Benchmarks</a> •
  <a href="#install">Install</a> •
  <a href="#command-line">CLI</a> •
  <a href="#windows-explorer--gpui-app">Explorer &amp; GUI</a> •
  <a href="#safety">Safety</a> •
  <a href="#building--packaging">Building</a>
</p>

Zap is a Rust-powered Windows-first deleter built on direct NT kernel APIs (`NtOpenFile`, `NtQueryDirectoryFile`, `NtSetInformationFile` with POSIX delete) and NTFS-aware parallel traversal. It deletes massive `node_modules`, `target`, and Read-Only `.git/objects` trees **4×–56× faster** than Windows built-ins while using only **~11 MiB RAM** and preserving strict anti-TOCTOU and protected-path safety.

- **Direct NT API engine:** POSIX delete semantics bypass Read-Only flags in a single syscall; `--instant-vacate` frees a directory path in **< 1 ms** (`MoveFileExW`) while physical cleanup finishes in the background.
- **Safety first:** Handle-relative traversal prevents symlink/junction TOCTOU redirection; drive roots, system directories, and redirected user profile folders are protected; Recycle Bin never silently falls back to permanent deletion.
- **Native Windows UX:** Explorer context menu (Windows 10 & 11), native GPUI confirmation/settings/HUD (`zapg.exe`), Lock Inspector for locked files, and `zap sweep` for cleaning build artifacts.
- **Automation & AI-agent ready:** Deterministic `--json` / `--json-stream` (NDJSON), `--expect-plan` digest verification, `--max-files` / `--max-bytes` guardrails, and built-in `--mcp` server.

---

## Benchmarks

Median wall-clock time on Windows 11 (AMD Ryzen 7 6800H, NVMe SSD, NTFS, synthetic disposable trees in `%TEMP%` — lower is better, 🏆 = winner):

### vs Windows Built-ins & Standard Tools

| Scenario | `zap` (default) | `zap --impact fast` | `rd /s /q` | PowerShell `Remove-Item` | GNU `rm -rf` | Winner |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Many small files** (`node_modules`-like: 20,000 files, 2,000 folders) | 1.85 s | 🏆 **1.72 s** | 7.72 s | 15.36 s | 15.10 s | 🏆 **`zap --impact fast`** (4.5× vs `rd`, 8.8× vs `rm`) |
| **Mixed project folder** (`target`-like: 10,000 files, 200 folders, 260 MB) | 0.99 s | 🏆 **0.65 s** | 4.95 s | 6.15 s | 3.82 s | 🏆 **`zap --impact fast`** (7.6× vs `rd`, 5.8× vs `rm`) |
| **One huge folder** (single flat folder: 10,000 files × 2 KB) | 🏆 **3.35 s** | 3.48 s | 5.78 s | 8.75 s | 7.85 s | 🏆 **`zap` (default)** (1.7× vs `rd`, 2.3× vs `rm`) |
| **Deeply nested folders** (20 levels deep: 10,000 files) | 1.70 s | 🏆 **0.93 s** | 7.81 s | 17.69 s | 15.47 s | 🏆 **`zap --impact fast`** (8.4× vs `rd`, 16.6× vs `rm`) |
| **Large files** (binaries / media: 200 × 2 MB = 400 MB) | 🏆 **88 ms** | 89 ms | 3.16 s | 312 ms | 192 ms | 🏆 **`zap` (default)** (35.9× vs `rd`, 2.2× vs `rm`) |
| **Read-Only files** (`.git/objects`-like: 5,000 read-only files) | 390 ms | 🏆 **306 ms** | 2.54 s | 2.61 s | 17.13 s | 🏆 **`zap --impact fast`** (8.3× vs `rd`, 56.0× vs `rm`) |

### vs Specialized Fast Deleters (`rmz`, `FastCopy`, `Bun`)

| Scenario | `zap --impact fast` (`release-optimized`) | `rmz` 3.3.0 (Rust) | `FastCopy` 5.12.1 (C++) | `Bun` (`fs.rmSync`) | Winner |
| --- | ---: | ---: | ---: | ---: | --- |
| **Many small files** (`node_modules`-like: 20k files, 2k folders) | 1,345 ms (11.6 MiB) | 🏆 **1,326 ms** (11.2 MiB) | 4,517 ms (23.4 MiB) | 8,433 ms (52.6 MiB) | 🏆 **`rmz`** (+1.5%, near tie) |
| **Mixed project folder** (`target`-like: 10k files, 200 folders) | 522 ms (11.2 MiB) | 🏆 **508 ms** (11.2 MiB) | 1,519 ms (23.1 MiB) | 2,596 ms (54.0 MiB) | 🏆 **`rmz`** (+2.8%, near tie) |
| **One huge folder** (single flat folder: 10k files) | 🏆 **1,483 ms** (11.2 MiB) | 1,583 ms (10.3 MiB) | 1,953 ms (23.6 MiB) | 2,412 ms (54.0 MiB) | 🏆 **`zap --impact fast`** (+6.3% vs `rmz`) |
| **Deeply nested folders** (20 levels deep: 10k files) | 638 ms (12.2 MiB) | 🏆 **584 ms** (16.4 MiB) | 2,250 ms (22.9 MiB) | 3,617 ms (52.6 MiB) | 🏆 **`rmz`** (`zap` uses 26% less RAM) |
| **Read-Only files** (`.git/objects`-like: 5k read-only files) | 🏆 **285 ms** (11.1 MiB) | 341 ms (10.8 MiB) | 1,578 ms (22.4 MiB) | 2,090 ms (52.6 MiB) | 🏆 **`zap --impact fast`** (+16.5% vs `rmz`) |

> **Peak RAM:** Zap stays at **~11–12 MiB** (vs 23 MiB for `FastCopy`, 37 MiB for Node `fs.rmSync`, 53 MiB for `Bun`, and 72 MiB for PowerShell `Remove-Item`).  
> See [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for full tables (including `robocopy /MIR`, Node.js `fs.rmSync`, Python `shutil.rmtree`, peak RAM, stability stress suite, and the reproducible scripts [benchmarks/compare_tools.ps1](benchmarks/compare_tools.ps1) and [benchmarks/stability_check.ps1](benchmarks/stability_check.ps1)).

---

## Install

| Method | Best for | How to install |
| --- | --- | --- |
| **Windows Installer** | Explorer menu + GPUI app + CLI on `PATH` | Download `Zap-Setup.exe` from [GitHub Releases](https://github.com/adxptived/zap/releases/latest) |
| **Portable ZIP** | USB / no installer required | Download `Zap-Portable.zip` from [GitHub Releases](https://github.com/adxptived/zap/releases/latest) and extract |
| **Winget** | Windows package manager | `winget install adxptived.Zap` (manifest in [dist/winget](dist/winget/adxptived.Zap.yaml)) |
| **Scoop** | Developer CLI workflow | `scoop install dist/scoop/zap.json` (manifest in [dist/scoop](dist/scoop/zap.json)) |
| **From source** | Latest commit / Linux CLI | `cargo build --locked --profile release-optimized` |

> Verify release downloads against the published `SHA256SUMS` file on each release page.

---

## Command Line

```text
zap [options] <path>...
```

Without `--yes`, Zap previews what will be deleted and asks for confirmation first.

```shell
zap --dry-run D:\projects\app\node_modules
zap --yes --impact fast D:\projects\app\node_modules D:\projects\app\target
zap --yes --instant-vacate D:\projects\app\node_modules
zap --yes --exclude "*.log" --older-than 30d D:\temp\cache
zap sweep D:\projects                    # scan dev artifacts (node_modules, target, dist...)
```

| Option | Description |
| --- | --- |
| `-y`, `--yes` | Delete without interactive confirmation |
| `-n`, `--dry-run` | Preview files, folders, and size without deleting anything |
| `--impact low\|balanced\|fast` | Resource & priority profile (`balanced` = 4 threads below-normal; `fast` = up to 16 threads) |
| `-j N`, `--threads N` | Explicit worker thread count |
| `--instant-vacate` | Atomically move directory out of the way in < 1 ms, then delete in background |
| `--recycle` | Move to the Windows Recycle Bin (never falls back to permanent delete) |
| `--shred` | Overwrite files before unlinking (`--shred-passes N`) |
| `--contents-only` | Delete everything inside target folder(s), keeping the folder itself |
| `--only-empty` / `--prune-empty` | Delete only empty folders / prune emptied subdirectories after filtered runs |
| `--include GLOB`, `--exclude GLOB` | Filter by glob pattern (repeatable) |
| `--min-size SIZE`, `--max-size SIZE` | Filter by file size (`512k`, `10mb`, `1.5g`) |
| `--newer-than WHEN`, `--older-than WHEN` | Filter by modification time (RFC 3339 date or relative age like `12h`, `30d`) |
| `--quarantine` / `--schedule-reboot` | Move to temporary quarantine / schedule locked files for deletion on reboot |
| `--journal [N]` / `--no-journal` | Show recent journal entries / skip writing to `%LOCALAPPDATA%\zap\journal.log` |
| `--json` / `--json-stream` / `--mcp` | Structured JSON, streaming NDJSON, or MCP stdio server for scripts & AI agents |
| `--stdin0` / `--quiet` | Read NUL-terminated paths from stdin / print errors only |

### Automation & AI Agents

Preview first, inspect `results[].protected` and `results[].stats` (plus `plan_digest`), then execute with `--` before paths:

```shell
zap --json --dry-run -- D:\projects\app\dist
zap --json --yes --expect-plan <digest> --max-files 5000 -- D:\projects\app\dist
zap --json --journal 5
```

With `--json`, exit codes are deterministic: `0` success, `1` failure, `2` invalid input, `3` refusal/guardrail, `4` cancellation.  
`zap --help` lists all options. The CLI also builds and is tested on Linux.

---

## Windows Explorer & GPUI App

<p align="center">
  <img src="assets/screenshots/gpui-main.png" width="49%" alt="Zap Home" />
  <img src="assets/screenshots/gpui-map.png" width="49%" alt="Zap Space Map" />
</p>
<p align="center">
  <img src="assets/screenshots/gpui-tree.png" width="49%" alt="Zap Disk Tree" />
  <img src="assets/screenshots/gpui-settings.png" width="49%" alt="Zap Settings" />
</p>

Every Zap-owned window on Windows uses GPUI — including the main app, Cleanup tools (Shortcuts, Space Map, Disk Tree, Build Files), History, Settings, floating worker status HUD, and structured failure reports.

Right-click files or folders in Explorer and open **Zap** (powered by `zap_shell.dll`, supporting up to **65,536** selected items in a single invocation):

| Menu item | What happens |
| --- | --- |
| **Delete with confirmation…** | Opens a GPUI review dialog: size, item count, and choice of action |
| **Move to Recycle Bin** | Moves to the bin when supported; a failed recycle is never converted into permanent deletion |
| **Delete permanently (no confirmation)** | Starts permanent deletion immediately (no undo) |

Right-clicking empty space inside a folder offers **Zap: Delete open folder…**, which always asks first.

### Operation Results, Locks & Large Queues

- **Structured reports:** Failed roots are grouped by cause with full paths, copy-report actions, and Lock Inspector details for locked files. Zap never kills other apps; where a Windows handle is already open, a short cancel-aware wait retries on that same handle.
- **Honest retries:** Successful and cancelled items are excluded from retries; only unchanged, independently verified regular files can return to a review queue.
- **Large queues:** Folders stream through bounded batches. Explicit input lists support up to **65,536 roots and 32 MiB** of native path data; oversized selections are rejected rather than partially executed. On a busy PC, start with `--impact low`.
- **Keyboard shortcuts:** `Ctrl+O` (files), `Ctrl+Shift+O` (folders), `Ctrl+L` (path), `Ctrl+P` (preview). Plain `Enter` on the queue is never a destructive shortcut.

### Settings

Open **Zap Settings** from the Start menu, the dialog, or `zapg --settings`:

- **Menu presets:** one-click profiles (**Standard**, **Minimal**, **Safe**, **Full**, **Shift only**, plus automatic **Custom** indicator) with live preview and distinct native Windows icons per action;
- **Explorer menu customization:** submenu (`Zap ›`) or flat list, action toggles, optional folder-background commands (*Delete open folder…*, *Empty this folder…*, *Clean dev artifacts…*), and Shift-only mode;
- **Appearance & language:** system/English/Russian UI and System/Light/Dark theme;
- **Engine & safety:** default action, impact profile (`low`/`balanced`/`fast`), worker threads, auto-yield on battery, instant vacate, silent-delete confirmation thresholds, and custom protected paths;
- **Status HUD & logs:** monitor/corner/custom HUD placement, auto-dismiss delay, operation journal (`%LOCALAPPDATA%\zap\journal.log`), and rotating diagnostics (`%LOCALAPPDATA%\zap\diagnostics.log`, 5 MB cap).

---

## Safety

Zap deletes for real, so it refuses what it should not touch:

- **Drive and share roots** (`C:\`, `\\server\share`) — always refused.
- **System folders** — `C:\Windows`, `Program Files`, `ProgramData` and everything inside them require explicit extra confirmation.
- **Profile folders** — `C:\Users`, your profile, and its Desktop, Documents, Downloads, AppData, OneDrive, and other Known Folders (including when redirected to another drive) require extra confirmation; entries *inside* them remain deletable.
- **Links are never followed** — symlinks and junctions are unlinked as links, and every directory/entry is opened relative to its verified parent handle, preventing mid-run TOCTOU redirection.
- **The Recycle Bin never turns into permanent deletion** — items the bin cannot accept (too large, network drive) fail explicitly.
- **Secure delete leaves hard links alone** — a file with multiple hard links is unlinked rather than overwritten. Overwriting on SSDs is best-effort.

---

## Building & Packaging

The Cargo workspace contains the CLI (`zap.exe`), detached worker (`zapw.exe`), Windows GPUI viewer (`zapg.exe`), and Explorer extension (`zap_shell.dll`). Keep all components in the same directory.

Requirements: Rust stable (MSRV 1.89+) x64 MSVC, C++ build tools, Windows SDK (including `fxc.exe`, or `GPUI_FXC_PATH`), and Inno Setup 6 for installer builds.

```shell
cargo build --locked --workspace --release            # release binaries in target\release
cargo build --locked --profile release-optimized      # fat LTO optimized binaries
scripts\rebuild.bat                                   # optimized build + installer & portable ZIP
```

`scripts\rebuild.ps1 -Full` produces `dist/output/Zap-Setup.exe`, `dist/output/Zap-Portable.zip`, and `SHA256SUMS`. To repackage already staged binaries in `bin`, run `.\scripts\rebuild.ps1 -Installer`. Set `ZAP_SIGN_CERT_THUMBPRINT` to sign binaries and the installer.

Before submitting changes:

```shell
cargo fmt
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace -- --test-threads=1
```

Contributing guide: [CONTRIBUTING.md](.github/CONTRIBUTING.md) · Security policy: [SECURITY.md](.github/SECURITY.md) · Changelog: [CHANGELOG.md](CHANGELOG.md).

## License

[Apache-2.0](LICENSE.txt)
