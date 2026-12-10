# Repository agent guidance

Agents working in this repository must read the root `AGENTS.md` first.

## General rules

- Inspect the relevant files before editing.
- Prefer small, reviewable changes over broad rewrites.
- Preserve deletion safety checks, confirmation gates, protected-path checks, and reparse-point handling.
- Use dedicated file/search tools where possible.
- Do not commit or publish unless the user explicitly asks.
- Never expose secrets or commit local credentials.
- Report failed tests honestly; do not present a partial build as a release.

## Work areas

- Deletion engine: preserve safety and add focused tests.
- Explorer integration: test Unicode, long paths, multi-selection, and alternative file managers.
- UI: keep GPUI and legacy UI behavior aligned where both are supported.
- Packaging: verify both installer and portable artifacts.

## Handoff format

When handing work back, include:

1. files changed;
2. behavior changed;
3. checks run and their exact result;
4. known failures or limitations;
5. artifact paths and checksums for packaging work.
