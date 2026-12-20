# Performance and security stream report (v1)

Date: 2026-12-14

## Changes

- Hardened `src/shred.rs` against link/reparse substitutions:
  - switched the initial check to `symlink_metadata`;
  - refuses symbolic links, Windows reparse points, and non-regular files;
  - opens with `FILE_FLAG_OPEN_REPARSE_POINT` on Windows and `O_NOFOLLOW` on Linux/macOS;
  - compares file identity before changing permissions, after overwriting, and before rename/unlink (Win32 handle identity for single-link files; stable inode checks on Unix);
  - uses `symlink_metadata` for scrub-name collision checks;
  - added a Unix regression test that proves a symlink target is not touched.
- Hardened `src/protect.rs` registry enumeration:
  - grows both the value-name and value-data buffers when `RegEnumValueW` returns `ERROR_MORE_DATA`;
  - bounds buffers (16 Ki UTF-16 name, 1 MiB data) and skips malformed oversized values;
  - fixes an infinite retry loop caused by the former fixed 260-unit name buffer.

## Verification

- ZIP archive integrity: `unzip -t` passed.
- Full Rust build/test verification: not run because this execution environment has no `cargo` or `rustc` installed.
- Windows-specific compile paths (registry and file-index APIs) require CI or a Windows Rust toolchain before release.

- Hardened `src/batch.rs` coordination:
  - quiet-poll counting now uses directory entry types instead of opening every committed file on each poll;
  - lock-owner refresh uses no-follow/reparse-point-safe open flags and rejects non-regular lock files;
  - batch directories are checked as plain directories before polling, writing, reading, and stale recursive cleanup;
  - added a Unix regression test for a symlinked lock path.
