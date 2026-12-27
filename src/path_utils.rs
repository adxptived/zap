//! Path formatting helpers shared across binaries.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Extract just the filename (last component) from a path for progress display.
pub fn progress_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

/// Deduplicate paths in-place, preserving first-occurrence order.
pub fn dedup_paths(paths: &mut Vec<PathBuf>) {
    if paths.len() < 2 {
        return;
    }
    let mut seen: HashSet<&Path> = HashSet::with_capacity(paths.len());
    let keep: Vec<bool> = paths
        .iter()
        .map(|path| seen.insert(path.as_path()))
        .collect();
    let mut iter = keep.into_iter();
    paths.retain(|_| iter.next().unwrap_or(false));
}

/// Reject intersecting roots instead of silently widening a filtered selection
/// or racing a recursive operation against another selected target. Never
/// canonicalize here: resolving a link would change what the user selected.
pub fn reject_overlapping_roots(paths: &[PathBuf]) -> std::io::Result<()> {
    if paths.len() < 2 {
        return Ok(());
    }
    let mut roots = paths
        .iter()
        .map(|path| {
            let path = std::path::absolute(path)?;
            // Comparison only: Windows names differing in case are one entry.
            Ok(if cfg!(windows) {
                PathBuf::from(path.to_string_lossy().to_lowercase())
            } else {
                path
            })
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    // Path ordering compares components, so a prefix precedes its descendants.
    roots.sort_unstable();
    if roots.windows(2).any(|pair| pair[1].starts_with(&pair[0])) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "overlapping targets: select a folder or its contents, not both",
        ));
    }
    Ok(())
}

/// Truncate a path string to `max_len` chars, prepending "..." if cut.
pub fn compact_path(path: &Path, max_len: usize) -> String {
    let text = path.to_string_lossy();
    // Inspect the suffix only; Explorer selections may have very long paths.
    if text.len() <= max_len {
        return text.into_owned();
    }
    if max_len < 4 {
        return text.chars().take(max_len).collect();
    }
    let mut chars = text.char_indices().rev();
    let Some((start, _)) = chars.nth(max_len - 4) else {
        return text.into_owned();
    };
    if chars.nth(3).is_none() {
        return text.into_owned();
    }
    format!("...{}", &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_preserves_exact_limit_and_unicode_tail() {
        for text in [
            "",
            "a",
            "abc",
            "абвг",
            "путь/📁/архив.txt",
            "folder/long_unicode_документ.txt",
        ] {
            let chars: Vec<_> = text.chars().collect();
            for n in 0..=chars.len() + 1 {
                let expected = if n >= chars.len() {
                    text.to_owned()
                } else if n < 4 {
                    chars[..n].iter().collect()
                } else {
                    format!(
                        "...{}",
                        chars[chars.len() - (n - 3)..].iter().collect::<String>()
                    )
                };
                assert_eq!(compact_path(Path::new(text), n), expected);
            }
        }
    }

    #[test]
    fn overlapping_selections_are_rejected_before_execution() {
        for names in [["a/b/c", "a", "a-other"], ["a/b", "a/./b", "c"]] {
            assert!(reject_overlapping_roots(&names.map(PathBuf::from)).is_err());
        }
        assert!(reject_overlapping_roots(&["a/b", "a/bb", "a/c"].map(PathBuf::from)).is_ok());
        assert_eq!(
            reject_overlapping_roots(&["Work", "wORK/sub"].map(PathBuf::from)).is_err(),
            cfg!(windows)
        );
        assert_eq!(
            reject_overlapping_roots(&["Папка", "папка/b"].map(PathBuf::from)).is_err(),
            cfg!(windows)
        );
    }

    #[test]
    fn equivalent_spellings_are_deduplicated_in_order() {
        let mut paths = ["a/b", "x", "a/./b", "x", "c"].map(PathBuf::from).to_vec();
        dedup_paths(&mut paths);
        assert_eq!(paths, ["a/b", "x", "c"].map(PathBuf::from));
    }
}
