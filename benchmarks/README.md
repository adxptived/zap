# Zap performance and GUI checks

## Filesystem benchmark (Windows)

Run PowerShell from the repository root. The harness makes a new temporary
directory for each trial, never accepts an existing directory as a deletion
target, and disables the operation journal. Use release binaries for comparisons.

```powershell
pwsh -File .\benchmarks\run.ps1 -ZapExe .\target\release\zap.exe -Files 7400 -Runs 3
pwsh -File .\benchmarks\run.ps1 -ZapExe .\target\release\zap.exe -Files 100000 -Runs 3
pwsh -File .\benchmarks\run.ps1 -ZapExe .\target\release\zap.exe -Files 7400 -Directories 1000 -BytesPerFile 4096 -Runs 3
pwsh -File .\benchmarks\run.ps1 -ZapExe .\target\release\zap.exe -Files 7400 -DryRun
pwsh -File .\benchmarks\run.ps1 -ZapExe .\target\release\zap.exe -Scenario cli-batches -Count 4000 -Runs 20
pwsh -File .\benchmarks\status-smoke.ps1 -ZapwExe .\target\release\zapw.exe
```

## Scenario definitions

- `tree` — direct CLI deletion of one disposable tree.
- `cli-batches` / `explorer-files` — synthetic CLI batches supporting `-DryRun` (preview, then harness cleanup); these do **not** measure Explorer COM activation.
- `shell-verb` requires the English flat menu and uses the registered Explorer verb through `benchmarks/shell-verb-harness.ps1`; it must be run on a disposable folder after menu registration. The harness intentionally fails when the installed verb is absent, rather than falling back to direct CLI deletion.
- `status-smoke.ps1` validates selected-item deletion and preservation of a control item. It reports a new sibling `zapg.exe` window as an observation, not a requirement: settings and short operations can suppress the HUD.

The summary CSV uses nearest-rank percentiles: p50 is the smallest sample at or above the 50th percentile, and p95 uses the same rule at 95%. Traced runs must not be compared with untraced runs.

## Explorer 4000-file manual checklist

1. Create a disposable folder with 4000 files + 10 subfolders.
2. Select all 4010 items in Windows Explorer → right-click → Zap → **Delete permanently (no confirmation)**.
3. While running / immediately after, check process count: `(Get-Process zapw -ErrorAction SilentlyContinue | Measure-Object).Count`.
4. Verify remaining entries in the folder (`0` expected).
5. Repeat for **Move to Recycle Bin** and **Delete with confirmation…** (1 `zapg` window, 4010 items listed).

### Recorded baseline vs. DropTarget + handle-relative bulk

- **Baseline (pre-DropTarget / pre-handle-relative bulk):**
  - `explorer-files` (`Count=4000`, 10 subdirs, `--impact balanced`, batches of 250): `wall_ms=18566.8` (~18.6 s).
  - Explorer manual: multiple `zapw` processes, Explorer hang, partial/lost items when `MultiSelectModel=Document` or hidden menu when `MultiSelectModel=Single`.
- **After handle-relative bulk (`partition_roots` + parent-grouped `EntryRemover`):**
  - `explorer-files` (`Count=4000`, 10 subdirs, `--impact balanced`, batches of 250): `wall_ms=5345.0` (~5.35 s, **3.47× faster** than baseline).

Keep results outside version control (e.g. run the script from `target`). CSV
contains Zap version and executable hash, the checkout revision, Windows version,
profile, dataset, wall time, CPU time, peak working set when sampled, and exit
status. The hash distinguishes builds from dirty trees or another checkout.
Profile order rotates between repetitions. Run the baseline and candidate on
the same physical volume under similar load; record the drive type separately.

Do not infer disk latency or Explorer launch counts from these CSVs. They measure
one CLI process, not a real Explorer multi-select, concurrent size scan, or an
independent disk latency probe. Leave the adaptive controller off until those
measurements justify it.

## Native GUI checks (Windows)

```powershell
cargo build -p zapg
pwsh -File .\benchmarks\gui-smoke.ps1 -ZapGuiExe .\target\debug\zapg.exe
cargo run -p zapg --example gpui-prototype
```

The smoke script exercises opening and closing Home and Settings without
settings writes or file deletion. The synthetic GPUI prototype renders a
virtualized list of 10,000 paths, publishes progress every 150 ms, and reports
time until its first render and time from Stop to its next render. First render
is a proxy, not a measurement of when the window first accepts input.

For UI parity, also test preview, confirmation, drop, recycle, shred, Stop and
Pause on disposable targets, then close while running and while paused. Verify
that **Return** leaves the operation unchanged, **Stop and close** waits for the
worker, and reopening the app doesn't resume the old operation. Repeat on the
release binary with RDP, integrated graphics and different monitor DPIs.
GPUI is mandatory in the Windows application, even with default features disabled.
Read-only synthetic notices, failure reports, HUD data and the isolated Windows
lock probe are described in docs/VERIFY_RU.md. Do not use the active shell verb
harness to check item visibility. An older build is only for a separate A/B test.
