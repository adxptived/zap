# Changelog Convention

Zap follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## Structure

Keep an `## [Unreleased]` section at the top of `CHANGELOG.md`. When cutting a release, move entries under `## [X.Y.Z] - YYYY-MM-DD` and start a fresh empty `## [Unreleased]`.

Use only the sections that apply to that release, in this order:

1. `### Security` — safety fixes, protected-path hardening, symlink/junction/TOCTOU defenses
2. `### Added` — new user-facing features, CLI flags, GUI screens, Explorer menu options
3. `### Changed` — changes in existing user-visible behavior or defaults
4. `### Performance` — measurable speed or memory improvements (include benchmark context or link to `docs/BENCHMARKS.md`)
5. `### Fixed` — user-visible bug fixes
6. `### Removed` — removed features, flags, or legacy components

## Writing Rules

- **Write for users, not git log readers.** Describe *what changed and why it matters*, never paste raw commit lists or internal function names unless part of the public CLI/config surface.
- **English only, clear imperative or past-tense bullets.** Keep each bullet concise (1–2 sentences) and bold the feature/area prefix (e.g., `- **Explorer menu:** Added 5 one-click menu presets...`).
- **No internal agent/tool attribution.** Never mention AI assistants, internal audit waves, or temporary planning documents in `CHANGELOG.md` or GitHub release notes.
- **Be honest about verification and signing.** Never claim Authenticode signing unless `signtool verify /pa` succeeded. Never omit known breaking changes or safety-relevant caveats.
- **Group related changes.** Merge multiple commits for one feature into a single cohesive bullet.
