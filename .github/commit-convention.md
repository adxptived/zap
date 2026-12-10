# Commit convention

Use Conventional Commits:

```text
<type>(optional scope): concise imperative summary
```

Allowed types:

- `feat`: user-visible functionality
- `fix`: user-visible bug fix
- `perf`: measurable performance improvement
- `refactor`: behavior-preserving code change
- `ui`: visual or interaction changes
- `test`: tests or test infrastructure
- `docs`: documentation
- `build`: packaging, installer, or build scripts
- `ci`: continuous integration
- `chore`: maintenance that does not change behavior
- `security`: safety or security hardening

Rules:

- Keep the subject in English, lowercase after the colon, and under 72 characters when practical.
- Use the imperative mood: `add`, `fix`, `improve`, `remove`.
- Explain the reason and important safety implications in the body when the change is non-trivial.
- Do not combine unrelated features in one commit.
- Every commit created by Claude Code must end with:

```text
Co-Authored-By: Claude Code <noreply@anthropic.com>
```

Examples:

```text
feat(status): add configurable HUD placement
fix(delete): report partial success without masking failures
build: package the portable Windows archive
```
