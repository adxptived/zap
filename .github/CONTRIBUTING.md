# Contributing to Zap

## Before changing code

- Read `SECURITY.md` and `.github/commit-convention.md` before editing.
- Keep changes focused; Zap deletes user data and safety regressions are release blockers.
- Never use `--yes` on personal or production data. Use disposable test directories.
- Do not add secrets, credentials, local settings, generated installers, or machine-specific files.

## Required checks

Run from the repository root:

```text
cargo fmt
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
```

For packaging changes, also run:

```text
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rebuild.ps1 -Full
```

The release build must produce both `dist/output/Zap-Setup.exe` and `dist/output/Zap-Portable.zip`.

## Pull requests

Describe:

- the user-visible behavior;
- safety impact and affected deletion paths;
- Windows-specific behavior and alternative file-manager impact;
- tests and build commands run;
- known limitations or intentionally skipped checks.

UI changes should include screenshots or a short recording when practical. Changes to deletion, Explorer transport, reparse-point handling, recycle behavior, or installer scripts require focused tests.

## Releases

- Follow [.github/changelog-convention.md](.github/changelog-convention.md) when updating `CHANGELOG.md`.
- Build and verify the installer and portable archive.
- Publish SHA-256 checksums for release artifacts.
- Do not claim Authenticode signing unless signing verification passed.
- Release notes must not contain internal agent/tool attribution or implementation-only commit summaries.
