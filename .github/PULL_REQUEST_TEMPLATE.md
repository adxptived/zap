## Summary

- What changed and why.

## Safety Checklist

- [ ] Preserves `--yes` / `--force` confirmation gate and `--dry-run` non-destructive behavior
- [ ] Preserves filesystem-root and protected-path refusal
- [ ] Does not traverse symlinks, junctions, or reparse points
- [ ] Preserves handle-relative Windows verification (`ensure_validated`, `DirHandle::verified`)
- [ ] Recycle Bin never falls back to permanent deletion

## Verification

- [ ] `cargo fmt -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace -- --test-threads=1`
