# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

## [2.0.0] - 2026-12-27

### Security

- **Shortcuts (`.lnk`) in the Explorer context menu no longer delete their target** — shell registration moved from `*` / `Directory` to `AllFilesystemObjects` so deleting a shortcut removes only the `.lnk` file itself.
- **GUI file picker no longer dereferences `.lnk` shortcuts** — native `IFileOpenDialog` now sets `FOS_NODEREFERENCELINKS`.
- **Relocated user folders and custom protected paths** — ancestors of relocated Known Folders (such as Documents) are now protected, and users can configure custom protected directories and glob rules (`Block` or `DoubleConfirm`) across CLI, `zapw`, and `zapg`.
- **NTFS Alternate Data Streams (ADS) & FAT32/exFAT shredding** — secure delete now overwrites named `$DATA` streams on single-link NTFS files (returning an error if an ADS cannot be overwritten) and degrades safely on FAT32/exFAT volumes.
- **Drive-root background menu quoting** — background context-menu commands now use `"%V\."` so right-clicking a drive root never corrupts the path argument.
- **Hardened path & filter guards** — short-name bypasses (`PROGRA~1`), `\\localhost\C$`, `::$INDEX_ALLOCATION`, bare drive letters (`C:`), trailing dot/space names (`foo.`), empty `--exclude=""` / `--include=""`, and case-sensitive `--exclude` mismatches are all rejected or handled safely.

### Added

- **Explorer context menu presets & native icons** — 5 one-click menu profiles (**Standard**, **Minimal**, **Safe**, **Full**, **Shift only** + automatic **Custom** indicator), distinct Windows shell icons per action, and optional folder-background **Empty this folder…** and **Clean dev artifacts…** (`--sweep`) commands.
- **Lock Inspector, Watch & Retry, and Schedule on Reboot** — read-only Windows Restart Manager lookup shows which process holds a locked file (`locked_by` in CLI/GUI), with background Watch & Retry and `MOVEFILE_DELAY_UNTIL_REBOOT` scheduling (plus pending-entry management in Settings).
- **New deletion modes & guardrails** — `--contents-only`, `--prune-empty`, `--instant-vacate` (frees directory path in < 1 ms via `MoveFileExW`), `--quarantine`, `--max-size`, `--shred-passes N`, silent-delete escalation thresholds, and battery Auto-Yield.
- **Developer & hygiene tools** — `zap sweep` (marker-verified build artifact scanner in CLI and GUI), `--git-ignored` with `--keep-secrets`, and named Cleanup Recipes (`recipes.ini`).
- **AI-Agent Ready CLI & MCP** — `--schema` / `--help --json`, `--print-skill` (`SKILL.md`), `--mcp`, `--max-files`, `--max-bytes`, `--expect-plan`, `--max-errors`, `--summary-only`, `--json-stream` (NDJSON), `--paths-json`, `--completions powershell|bash|zsh|fish`, and `-i` interactive picker.
- **Refreshed GPUI app** — sidebar navigation, silver 3D folder hero, icon-rich UI across all screens, built-in **Cleanup** suite (**Shortcuts** for `%TEMP%`/Windows Temp/GPU & browser caches, interactive nested **Space Map** with local drives & breadcrumbs, WinDirStat-style **Disk Tree** with synced bottom treemap, and **Build Files** scanner), async paginated **History**, upgraded floating **Status HUD**, built-in **About** tab (version, GitHub links, update check), collapsible Queue filters, Smart Risk Badges, and off-UI-thread path inspection.
- **Explorer multi-select up to 65,536 items** — file/folder context menu now registers `zap_shell.dll` (`IShellExtInit` + `IContextMenu` on `AllFilesystemObjects`), bypassing Windows Explorer's 100-item static-verb limit and raising the explicit selection budget to **65,536 paths / 32 MiB**.
- **Windows 11 & packaging** — `IExplorerCommand` COM handler in `zap_shell.dll`, WinGet & Scoop manifests, single `Zap` Start Menu shortcut, automatic cleanup of legacy `turbo-delete` / Roaming `zap` PATH entries, and GitHub Release / Nightly workflows.

### Performance

- **Direct NT API engine** — switched directory enumeration to `ntdll::NtQueryDirectoryFile(FileDirectoryInformation)` and verification to `NtQueryInformationFile(FileAttributeTagInformation)`, skipped `FILE_OPEN_FOR_BACKUP_INTENT` on regular files (with automatic `STATUS_ACCESS_DENIED` fallback), added zero-allocation `LazyPath` traversal, async 64-file `rayon::scope` streaming for large flat folders, and `depth >= 2` `rayon::join` pipelining for deep trees.
- **Lock-free parallel disk & cache scanning** — read-only `NtQueryDirectoryFile` scanner with thread-local subtrees (zero global `Mutex` contention), parallel multi-drive scanning, 64 KiB reused directory buffers, and 10-minute in-memory sharing between **Tree** and **Space Map** to eliminate redundant SSD reads.
- **Head-to-head Windows 11 NVMe results** (`zap --impact fast`, `release-optimized`, ~11–12 MiB peak RAM): **4×–56× faster** than Windows built-ins, **1.3×–5.5× faster** than `FastCopy 5.12.1`, **1.6×–7.3× faster** than `Bun`, **+16.5% faster than `rmz 3.3.0`** on Read-Only `.git/objects` (285 ms vs 341 ms), and **+6.3% faster than `rmz 3.3.0`** on 10k flat folders (1,483 ms vs 1,583 ms). See `docs/BENCHMARKS.md`.

## [1.4.0] - 2026-10-24

### Added

- **"Check only" shows what would go** — the GUI preview reports files,
  folders, links and size; `--dry-run` prints them per path with a total.
- **Open journal** link in Settings.
- **Optional code signing** in `rebuild.ps1` (`ZAP_SIGN_CERT_THUMBPRINT`).
- **Protected paths on Linux/macOS** — system trees, `/home`, `/var`, `/tmp`,
  `$HOME` and its standard folders.

### Changed

- **Recycle Bin uses `IFileOperation`** — per-item results, progress, Stop
  support, no 260-character limit of our own.
- **Engine errors are translated** in the Russian GUI and in the quick-delete
  failure notice; English text reads "1 entry", not "1 entries".
- `delete.rs` and the GUI's `ui.rs` are split into modules.

### Removed

- **Space analysis (treemap) in the deletion dialog** — the dialog is for
  confirming a deletion; the treemap and its background size walk are gone.

### Fixed

- **"Move to Recycle Bin" could delete permanently** — items the bin cannot
  take (too large, network shares, drives without a bin) were destroyed
  without a prompt. They are now skipped with an error.
- **`--dry-run` ignored `--include`/`--exclude`/size/date filters** and
  reported the whole folder.
- **CI lint failed on Ubuntu** — Windows-only code tripped `dead_code` there.
- **Dialog stayed tall after visiting Settings** — the window could only
  grow: the content was measured on the central panel, whose size always
  equals the window. It is now measured on its own, so the window shrinks
  back as well. The settings link in the dialog is labelled like on the
  home screen instead of being a bare gear icon.
- **Secure delete overwrote hard-linked data** outside the deleted folder;
  hard-linked files are now only unlinked.
- **Filtered runs (`--include`/`--exclude`) always reported failure**
  ("directory not empty") although the right files were deleted.
- **Tree deletion is fully handle-relative**, so a junction swapped in
  mid-run cannot redirect the traversal or a single delete.
- **Explorer batches no longer lose late launches**, and paths skipped by
  Ctrl+C are journaled as cancelled, not deleted.
- **More protected folders**: OneDrive, Saved Games, Favorites, Links,
  Contacts, Searches, `.ssh`, relocated profiles and redirected folders.

- **No more UAC prompt on every context-menu action** — zapg and zapw
  manifests requested `requireAdministrator`, so every Explorer action asked
  for elevation, drag & drop into the (elevated) dialog was blocked by UIPI,
  and the installer could not run the menu registration (error 740). Both
  now run `asInvoker` and are long-path aware; when items fail, the dialog
  offers **Retry as administrator** for just those items.
- **Installer reused the old "Turbo Delete" Start Menu group** — shortcuts
  now go to "Zap" and the legacy group and Python helpers are removed.
- **Folder-background menu could silently delete the open folder** — the
  background "Zap Delete" entry received `%V` (the folder being viewed) and
  deleted it without confirmation. The background entry now only opens the
  confirmation dialog.
- **Empty-state window did not shrink** — a top-level right-to-left layout
  claimed the full height; the Close button floated mid-window.
- **`force_delete` could not open directories** — the POSIX-delete fallback
  lacked `FILE_FLAG_BACKUP_SEMANTICS`, so it always failed on empty
  directories and directory junctions despite being documented for them.
- **Win32 helpers now handle paths longer than 260 characters** by adding
  the `\\?\` prefix, matching what the Rust standard library does.
- **zapw now journals context-menu deletions** — the Explorer context-menu
  worker (the most common deletion surface) previously never wrote to the
  operation journal; it now records per-path outcomes for direct, batch,
  and late-drained deletions, honoring `--no-journal`/`ZAP_NO_JOURNAL`.
- **Cancelled bulk deletions no longer reported as successes** — when Stop
  interrupts a bulk file deletion, the skipped paths are now marked
  "cancelled by user" instead of silently passing as deleted in the GUI
  item list and the operation journal.

### Added

- **Settings** (`%APPDATA%\zap\settings.ini`) with a settings screen in
  zapg — opened from the ⚙ button, the home screen, the new "Zap Settings"
  Start Menu shortcut or `zapg --settings`. Language, context menu, default
  dialog action, auto-close, journal, failure notifications, threads.
- **Configurable Explorer menu, registered by zapg itself** — submenu or
  flat layout, icons on/off (text-only menu), per-action visibility,
  folder-background entry, Shift-only, English/Russian labels, with a live
  preview. `zapg --register-menu` / `--unregister-menu` replace the
  PyInstaller-built Python helpers (Python is no longer needed to build).
- **Russian UI** for the dialog, chosen automatically from the Windows
  display language or set explicitly.
- **Home screen** when zapg starts without paths: drop zone and settings.
- **Failure message for windowless deletions** — "Delete permanently" and
  "Move to Recycle Bin" used to fail silently (e.g. on a locked file); zapw
  now shows which items failed and why. Can be turned off in settings.
- **`zap --journal [N]`** — print the N most recent operation-journal
  entries (default 20) plus the journal location, spanning the rotated
  file when the current journal is short.
- **Shred filename scrubbing** — after the overwrite passes, shredded files
  are renamed to an anonymous name before removal so the original filename
  no longer lingers in directory metadata; best-effort with a safe
  fallback to plain removal.

### Changed

- **Redesigned zapg dialog** — Segoe UI font, tuned light and dark themes,
  a Delete / Recycle Bin / Shred mode switch instead of three checkboxes,
  thread limit and journal opt-out moved under "Advanced". The selection
  list with per-item sizes is visible before the run (items can be removed),
  progress shows percent, items/s and time left, and failures are listed
  with their errors plus a "Copy report" button. The window fits its
  content instead of using fixed heights; a successful run shows its result
  briefly before closing.
- **Real progress for folder deletions in the GUI** — the background size
  pass now also counts entries, so deleting a single large folder shows a
  percentage and ETA instead of an empty bar until completion. Progress and
  ETA are weighted by entry count, which tracks deletion time far better
  than bytes.
- **Default worker pool capped at 8 threads** — measured wall time is flat
  past ~8 workers, while extra threads only took CPU from other programs.
  `--threads` still overrides it.
- CLI prints `Done in N.NNs` instead of a bare number.

### Performance

- **New Windows tree-delete engine** — unfiltered directory deletion now
  lists each folder with `FindFirstFileExW` (large fetch, no short names),
  deletes files immediately and recurses in parallel, removing each folder
  as soon as it is empty. Replaces the scan thread + two channels + per-depth
  directory barriers, drops one `GetFileAttributesW` per directory, and
  handles read-only entries in one POSIX-delete call. A locked file is now
  reported once instead of cascading errors up every parent folder.
- **Size calculation ~45× faster on Windows** — sizes are read from
  directory listings instead of opening every file (`metadata()` per file
  cost as much kernel time as deleting it). On a 40k-file tree the CLI size
  preview dropped from 4.6 s to 0.1 s, and the GUI's background size pass
  no longer competes with the deletion for kernel time. The treemap uses the
  same path.
- **Faster shred** — the overwrite buffer grew from 64 KiB to 1 MiB
  (capped at the file size), cutting syscall count ~16x on large files,
  and the RNG handle is reused across chunks instead of re-created per
  64 KiB block.

- **Parallel size scanning** — `dir_size_recursive` now bridges the walk
  onto the rayon pool so per-entry metadata reads run in parallel, resolves
  plain files with a single metadata call (no jwalk spin-up), and the GUI
  sizes all selected roots concurrently. Size badge and byte-weighted ETA
  appear much sooner on large or bulk selections.
- **Faster treemap collection** — `dir_size_tree` no longer walks every
  file's ancestor chain (O(files × depth) allocations); sizes are credited
  to the immediate parent and rolled up in one bottom-up pass.
- **Cheaper treemap rendering** — entries are sorted, capped and summed once
  in the collection thread; render frames no longer sort or sum the raw
  entry list (which could hold tens of thousands of paths).
- **O(1) event routing in zapg** — worker events are applied through a
  path→index map per frame instead of a linear scan per event, and batch /
  drag-and-drop dedup uses a HashSet instead of quadratic scans.

### Added

- **Operation journal** — every real (non-dry-run) run is appended to
  `%LOCALAPPDATA%\zap\journal.log` as tab-separated lines
  (`timestamp  action  ok|error  path`), covering CLI, GUI and worker runs.
  Opt out with `--no-journal` or the `ZAP_NO_JOURNAL=1` env var. Best-effort:
  journaling never fails or slows down a deletion.
- **Pause/Resume in the GUI** — a new Pause button next to Stop blocks all
  deletion loops at their next checkpoint and resumes them on click; Stop
  still works while paused, and paused time is excluded from the elapsed
  timer and the ETA.
- **Byte-weighted progress + ETA** — the zapg progress bar and a new
  `ETA ~…` readout now weight items by their on-disk size (computed by the
  existing background size pass, no extra walks) instead of counting every
  item equally, which is far more accurate on mixed selections.

- **Stop button in the GUI** — the Cancel button becomes a working *Stop*
  during a run: it raises the graceful-stop flag, the in-flight item aborts
  and everything not yet started is marked "cancelled by user".
- **Drag & drop in the GUI** — drop files/folders onto the zapg window to
  add them to the list (with a drop-hint overlay); duplicates are skipped
  and the size badge / system-folder warning refresh automatically.
- **Humane age filters** — `--newer-than` / `--older-than` now accept ages
  like `12h`, `30d`, `90min` in addition to RFC 3339 timestamps.

- **GitHub Actions CI** (`.github/workflows/ci.yml`): fmt + clippy (deny
  warnings) + tests on Linux and Windows + release build with uploaded
  Windows binaries on every push/PR.
- **Shred in the GUI** — new "Shred (overwrite data, unrecoverable)"
  checkbox in zapg; mutually exclusive with Recycle Bin mode, with its own
  button color-independent label and warning hint.
- **Taskbar progress (Windows)** — the zapg taskbar button now mirrors run
  progress via `ITaskbarList3` (green fill while running, red on failures),
  implemented with raw COM FFI, no new dependencies.

### Changed

- **Batched Recycle Bin moves** — recycling several items now issues a
  *single* `SHFileOperationW` call (one shell roundtrip, one Explorer
  "Undo" entry) in zap, zapw and the batch context-menu flow.

### Fixed

- Recycle Bin moves now always pass absolute paths to the shell and reject
  paths beyond the shell's `MAX_PATH` limit with a clear error instead of a
  cryptic shell code.

- **Critical:** zapw (the windowless context-menu worker) dropped the
  `--recycle`, `--shred`, `--only-empty` and filter flags by constructing
  `DeleteOptions` manually — the "Move to Recycle Bin" context-menu entry
  deleted permanently. Now built via `to_delete_options` + regression test.

## [1.3.0] - 2026-06-12

Correctness and refactor release — pipeline fixes, safer flags, GUI cleanup.

### Fixed

- **Scan + delete pipeline restored**: file batches were collected into a
  vector and only deleted after the full scan finished, silently disabling
  the 1.2.0 pipeline overlap. Batches are now processed as they arrive via
  `par_bridge`, so deletion overlaps scanning again.
- **`--only-empty` race**: emptiness was checked with a separate read before
  deleting, which raced with concurrent file creation. Now relies on atomic
  `remove_dir` semantics (`DirectoryNotEmpty` → skip), and non-empty
  directories are reported instead of failing the run.
- **Top-level file roots now respect filters**: passing a file directly with
  `--include`/`--exclude`/`--min-size`/date filters previously deleted it
  unconditionally; filters are now applied.
- **`--shred` durability**: each overwrite pass now calls `sync_data` so
  passes actually reach the disk instead of being coalesced by the OS cache.
- **Ctrl-C responsiveness**: the stop flag is now honored between file
  batches, directory batches, and before the final root removal; cancelled
  runs report "Cancelled" instead of finishing silently.
- **Treemap layout**: row orientation no longer disagrees with the
  remaining-bounds bookkeeping (rectangles could overlap or leave gaps);
  layout is iterative (no stack overflow on huge trees) and capped at the
  150 largest entries.
- **Treemap sizes double-counted**: the GUI summed every directory *and* the
  files inside it; it now uses each root's immediate children, so the total
  matches the real selection size.
- Tests that assert Windows protected paths are now gated to Windows
  instead of failing on other platforms.

### Added

- **Recycle Bin integration in Explorer and GUI**: new "Move to Recycle Bin"
  context-menu entry (windowless, instant, recoverable) and a
  "Move to Recycle Bin" checkbox in the `zapg` confirmation dialog (amber
  *Recycle* button, adjusted hints).
- `--min-size` accepts human-readable sizes: `10k`, `5mb`, `1.5g`, `2tb`
  (binary multiples), in addition to plain bytes.
- `--` end-of-flags separator for deleting paths that start with `-`.
- Unknown short flags are rejected with a hint instead of being treated as
  paths to delete.
- `--shred` and `--recycle` are now mutually exclusive (previously shredded
  files were *not* recycled despite the flag).
- GUI: scrollable per-item status list for multi-select runs, with per-path
  success/failure indicators.
- GUI: per-rectangle colors in the disk-usage treemap.

### Stability

- One unreadable entry (access denied, file vanished mid-scan) no longer
  aborts the whole scan+delete run — it is skipped and any real failure is
  reported via the failure summary.
- `--recycle` is now rejected when combined with `--only-empty` or with
  filters: previously `--only-empty`/filters were silently ignored and the
  *entire* item was moved to the Recycle Bin.
- Interactive confirmation now says "Move to Recycle Bin?" instead of
  "Delete permanently?" when `--recycle` is active.

- GUI no longer hangs forever if the delete worker thread dies unexpectedly —
  remaining items are marked failed and the dialog finishes.
- Transient file locks (antivirus/indexer) are retried briefly (10/50 ms)
  before falling back to force-delete, so fewer spurious failures.

### Internal

- `zapg` god-object split into `main.rs` / `app.rs` / `ui.rs` modules.
- Deduplicated read-only-retry logic in `delete.rs`; `only_empty` no longer
  threads through every pipeline function signature.
- `CliOptions` derives `Clone`; option rebuilding boilerplate removed in
  `main.rs` and `zapw.rs`.
- GUI preview size calculation parallelised; treemap data no longer cloned
  every frame.
- 20+ new unit tests (parser, treemap geometry, only-empty/filter edge
  cases, treemap data collection); suite: 98 tests, clippy-clean.

## [1.2.0] - 2026-05-25

Performance release — parallel scan, pipeline delete, and adaptive parallelism.

### Performance

- **Pipeline scan + delete**: file deletion now starts immediately as `jwalk`
  discovers entries instead of waiting for the full scan to finish. On large
  directories (100 k+ entries) this eliminates the entire scan-then-delete
  dead-time, effectively halving elapsed time.
- **Parallel directory walk**: `jwalk` now uses
  `Parallelism::RayonNewPool(N)` (up to 8 I/O threads) instead of the
  default single-threaded walk. Directories with deep or wide trees scan
  noticeably faster.
- **Adaptive chunk size**: Rayon `par_chunks` batch size is now computed
  dynamically (`total / (threads * 4)`, clamped to `[64, 65536]`) so small
  deletes get fine-grained parallelism and large ones amortise per-chunk
  overhead, instead of a fixed 16 384.
- **Reduced progress-bar overhead**: scan tick interval raised from 32 to 512
  entries, cutting the number of atomic progress-bar updates by 16×.
- **Larger initial Vec capacity**: `files_and_links` pre-allocates 8 192
  slots (was 1 024), reducing reallocations on moderately sized trees.
- `panic = "abort"` added to the `release-optimized` profile — removes
  unwinding tables, shrinks binaries slightly.

### Dependencies

- Added `crossbeam-channel 0.5` for the bounded scan → delete pipeline
  channel.

### Internal

- New `scan_into_channel` API in `scan.rs` — streaming scan that sends
  `File` / `Symlink` entries directly into a caller-supplied channel while
  accumulating `Dir` entries for depth-first removal.
- `delete_directory_pool_inner` split into `delete_directory_pipeline`
  (no-filter fast path) and `delete_directory_filtered` (filter-aware path).
- Shared helpers `process_file_batch`, `delete_dir_batches`, and `finalize`
  extracted to eliminate duplication between the two paths.

### Release Artifact

- Installer: `Zap.exe` (v1.2.0)
- SHA256: `12464F2E2BAF63C4681D1A5BD4377B4A6C1E0AB6B1619BF6222ED9557D2C4A47`
