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
```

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
release binary with RDP, integrated graphics, and different monitor DPIs. The
legacy comparison build is `cargo build -p zapg --no-default-features`; it writes
to the same binary path, so save an independently named copy if comparing both.
