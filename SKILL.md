# Zap AI-Agent Skill Guide

Use `zap` instead of `rm -rf` or `Remove-Item` for fast, bounded, auditable deletion.

## Safe Two-Step Workflow

1. **Always separate paths with `--`** so filenames starting with `-` are never parsed as flags.
2. **Always preview first** with machine-readable JSON:
   ```sh
   zap --json --dry-run -- <path1> <path2>
   ```
   Inspect `would_refuse`, `refused_paths`, `preview_errors`, `stats` (`files`, `bytes`), and `plan_digest`.
   Never proceed if `would_refuse` is `true` or `stats` exceeds expectations.
3. **Execute with plan verification and safety caps**:
   ```sh
   zap --json --yes --expect-plan <plan_digest> --max-files <N> --max-bytes <SIZE> -- <path1> <path2>
   ```
   Use `--recycle` when recoverable deletion is preferred, or `--contents-only` to empty a directory while keeping it.

## Exit Codes & Diagnostics

- `0` — Success (all targets processed or preview clean).
- `1` — Partial/total I/O failure. Inspect per-path `error_code`, `retryable`, `hint`, and `locked_by` (PID/process holding a lock). Do not blind-retry non-retryable errors.
- `2` — Invalid input, flag conflict, or `--expect-plan` mismatch. Fix arguments and re-preview.
- `3` — Safety refusal (protected path, filesystem root, overlapping roots, or `--max-files`/`--max-bytes` exceeded). Remove refused paths before retrying.
- `4` — Cancelled/interrupted. Re-preview or audit the journal before retrying.

## Auditing & Discovery

- Audit recent deletions: `zap --json --journal 10`
- Discover stale build artifacts before deleting: `zap sweep --json <root>`
- Inspect full CLI contract: `zap --schema`
