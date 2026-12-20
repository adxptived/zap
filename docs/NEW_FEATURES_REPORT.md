# New features: Recycle Bin access

## Implemented

- Added a safe `open_recycle_bin()` helper that launches the Windows
  `shell:RecycleBinFolder` shell target.
- Added **Settings → Behavior → Windows Recycle Bin → Open** in the GPUI
  settings screen.
- The action delegates restore and empty operations to Explorer. Zap never
  manipulates the shell's private `$Recycle.Bin` storage directly.
- The settings status line reports whether launching Explorer was accepted and
  shows a localized error if process creation fails.

## Existing related functionality verified

- Recycle operations use `IFileOperation` with `FOF_ALLOWUNDO` and per-item
  progress/error reporting.
- Recycle failures do not fall back to permanent deletion.
- The GUI and background worker already expose operation status and Windows
  taskbar progress through the existing status/taskbar adapters.

## Verification

The source tree was inspected and the new code is limited to Windows-only
paths. This environment does not contain `cargo`/`rustfmt`, so a full build and
Windows Explorer smoke test must be run on a Windows Rust toolchain.
