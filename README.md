<p align="center">
  <img src="assets/branding/zap.png" width="120" alt="Zap" />
</p>

<h1 align="center">Zap</h1>

<p align="center">
  Fast folder and file deletion for Windows, right from Explorer.
</p>

<p align="center">
  <a href="https://github.com/adxptived/zap/releases/latest"><img src="https://img.shields.io/github/v/release/adxptived/zap" alt="Latest release" /></a>
  <a href="https://github.com/adxptived/zap/actions/workflows/ci.yml"><img src="https://github.com/adxptived/zap/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="LICENSE.txt"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License" /></a>
</p>

> **Zap Next · local GPUI candidate, not an upstream installer.**
> Build these sources. Old published screenshots and installers do not represent
> this candidate. Read [Windows verification and fixture instructions](docs/VERIFY_RU.md)
> before trying it with any files. The GUI runs on Windows. Every Zap-owned window
> uses GPUI, including worker status, startup errors and structured failure reports.

**Large queues.** Folders stream through bounded batches. Explicit input lists have a separate hard limit of 4096 roots and 8 MiB of native path data. An invalid or oversized selection is rejected, not partially executed. For a busy computer start with `--impact low`. Use preview first. Do not substitute the parent folder for a subset of files: this would also select unrelated entries.

## Using it

Right-click files or folders in Explorer and open **Zap**:

| Menu item | What happens |
| --- | --- |
| **Delete with confirmation…** | Opens a review dialog: size, item count, and a choice of action |
| **Move to Recycle Bin** | Moved to the bin when supported. A failed recycle is not converted into deletion. |
| **Delete permanently (no confirmation)** | Starts a permanent operation immediately. Check your selection first; no undo. |

Right-clicking the empty space of a folder offers **Zap: Delete open folder…**,
which always asks first.

### Operation results

The read-only report groups failed roots by cause. Open a row for the full path
and details; copy one path or the report explicitly. Successful and cancelled
items are excluded from retries. Only unchanged, independently verified regular
files may go back to a review queue, with the original method. Unverified files,
links, whole folders and filtered requests need a new selection. A report is
never an instruction to delete; the operator must still start the reviewed job.

Opening a locked file can fail when another app is using it. Close the owning
app or wait, then review what remains. Zap does not terminate that application.
Where a Windows handle is already available, a short cancel-aware wait may
retry the same operation on that same handle, not reopen the path by name.

Use Ctrl+O for files, Ctrl+Shift+O for folders or Ctrl+L for a path. Preview
with Ctrl+P. Permanent operations need intentional input: a plain Enter on the
queue is not a destructive shortcut. Stop does not undo completed operations.
Overwriting data is not a guarantee of physical erasure on an SSD or backup.

### Settings

Open **Zap Settings** from the Start menu, the dialog, or `zapg --settings`:

- language (system, English, Russian);
- the Explorer menu: submenu or flat, icons, which actions, Shift-only;
- the default action, auto-close after success, failure messages, worker threads;
- the status HUD: enabled state, monitor, corner/custom position, and dismissal delay;
- background error dialogs may be suppressed; doing so never turns a failure into a success;
- the operation journal — enabled destructive runs write to `%LOCALAPPDATA%\zap\journal.log`;
- Windows Recycle Bin — open Explorer to review, restore, or empty recycled items;
- diagnostic tracing — `%LOCALAPPDATA%\zap\diagnostics.log`, rotated automatically when it reaches 5 MB.

## Safety

Zap deletes for real, so it refuses what it should not touch:

- **Drive and share roots** (`C:\`, `\\server\share`) — always refused.
- **System folders** — `C:\Windows`, `Program Files`, `ProgramData` and
  everything inside them need an explicit extra confirmation.
- **Profile folders** — `C:\Users`, your profile and its Desktop, Documents,
  Downloads, AppData, OneDrive and other known folders (also when redirected
  to another drive) need it too; what is *inside* them stays deletable.
- **Links are never followed** — symlinks and junctions are removed as links,
  and the engine opens every folder relative to its parent, so a link swapped
  in mid-run cannot redirect it elsewhere.
- **The Recycle Bin never turns into permanent deletion** — anything the bin
  cannot take (too large, network drive) is skipped with an error.
- **Secure delete leaves hard links alone** — a file shared with other names
  is unlinked, not overwritten. On SSDs overwriting is best-effort.

## Command line

```text
zap [options] <path>...
```

Without `--yes` Zap shows what it is about to delete and asks first.

| Option | |
| --- | --- |
| `--yes` | Delete without asking |
| `--dry-run` | Show what would be deleted (files, folders, size), change nothing |
| `--recycle` | Move to the Recycle Bin |
| `--shred` | Overwrite files before deleting |
| `--only-empty` | Delete folders only if they are empty |
| `--include GLOB`, `--exclude GLOB` | Delete only matching / skip matching paths (repeatable) |
| `--min-size SIZE` | Only files of at least SIZE (`512k`, `10mb`, `1.5g`) |
| `--newer-than WHEN`, `--older-than WHEN` | By modification time: a date (`2026-01-01T00:00:00Z`) or an age (`12h`, `30d`) |
| `--threads N` | Number of worker threads |
| `--journal [N]` | Show the last N journal entries |
| `--no-journal` | Do not log this run |

```shell
zap --dry-run D:\projects\app\node_modules
zap --yes D:\projects\app\node_modules D:\projects\app\dist
zap --yes --exclude "*.log" D:\temp\build
zap --yes --older-than 30d D:\downloads\cache
```

`zap --help` lists everything. The command-line tool also builds and is
tested on Linux, where `/usr`, `/etc`, `/home`, your home folder and the like
are protected the same way.

## Building

The Cargo workspace contains the CLI and detached `zapw.exe` worker, the Windows GPUI `zapg.exe` confirmation/settings/HUD viewer, and the `zap_shell.dll` Explorer extension. The worker sends status to the viewer over IPC; keep the components together.

Requirements: Rust stable (CLI and GUI minimum 1.89) x64 MSVC, C++ build tools, Windows SDK including fxc.exe (GPUI_FXC_PATH if needed), and Inno Setup 6 for installer builds. Keep the worker and viewer in the same application directory.

```shell
cargo build --locked --workspace --release  # three executables and zap_shell.dll in target\release
rebuild.bat                # optimized build + installer and portable ZIP
```

The release pipeline writes both artifacts to `dist/output`:

- `Zap-Setup.exe` — per-user installer with Explorer integration;
- `Zap-Portable.zip` — portable binaries, shell DLL, icon and manifests.

`rebuild.ps1 -Full` uses the locked `release-optimized` workspace profile, checks ZIP entries against the staged files, and writes `SHA256SUMS` for both packages. Verify hashes before distribution; they do not establish signing status.

To repackage already staged files in `bin`, use:

```powershell
.\rebuild.ps1 -Installer
```

Before sending changes:

```shell
cargo fmt
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace -- --test-threads=1
```

Set `ZAP_SIGN_CERT_THUMBPRINT` to have `rebuild.ps1` sign the binaries and the
installer. Contributor notes and the module map are in [AGENTS.md](AGENTS.md);
the history is in [CHANGELOG.md](CHANGELOG.md).

## License

[Apache-2.0](LICENSE.txt)
