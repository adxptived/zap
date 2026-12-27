# Security Policy

Zap is destructive filesystem software. Safety and security regressions are treated as release blockers.

## Supported Versions

Only the latest release and the main development branch receive security and safety fixes.

## Reporting a Vulnerability or Safety Bug

Please **do not** open a public issue for exploitable safety bugs (for example: TOCTOU symlink/junction redirection, protected-path bypass, privilege-escalation via Explorer shell verbs, or silent permanent deletion from Recycle Bin mode).

Instead:

1. Use GitHub's private **Security Advisories** ("Report a vulnerability") on this repository.
2. Include a minimal reproduction using **disposable temporary directories** (`%TEMP%`), Zap version, and Windows build number.
3. Never include real credentials, personal file paths, or unsanitized logs.

## Core Safety Invariants

Every release is tested against these invariants:

- Confirmation gate (`--yes` / `--force`) and non-destructive `--dry-run`.
- Filesystem-root and protected-path refusal (Windows system/profile/Known Folders and Unix system trees).
- No traversal through symlinks, junctions, or other reparse points.
- Handle-relative Windows verification (`ensure_validated`, `DirHandle::verified`) against mid-run path/type swaps.
- Recycle Bin mode never silently falls back to permanent deletion.
- Secure delete (`--shred`) never overwrites hard-linked data.
- Folder-background context-menu actions always open confirmation or read-only scan and never silently delete.
