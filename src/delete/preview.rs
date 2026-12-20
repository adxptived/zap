use super::*;

/// Preview a deletion without changing anything: what deleting `path`
/// would remove, with the same validation as a real run (filesystem roots,
/// protected paths) and the same filter semantics — filtered-out files are
/// kept, and so is every directory that still holds one. Links are counted
/// as links and never followed.
pub fn preview_path(
    path: &Path,
    filter: &FilterConfig,
    allow_dangerous: bool,
) -> io::Result<TreeStats> {
    if crate::scan::stop_checkpoint() {
        return Err(crate::scan::interrupted());
    }
    let metadata = validate_delete_target(path, allow_dangerous)?.metadata;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(if link_matches(path, &metadata, filter) {
                TreeStats::link()
            } else {
                TreeStats::default()
            });
        }
    }
    if metadata.file_type().is_symlink() {
        return Ok(if link_matches(path, &metadata, filter) {
            TreeStats::link()
        } else {
            TreeStats::default()
        });
    }
    if metadata.is_file() {
        let base = path.parent().unwrap_or_else(|| Path::new(""));
        let kept = !filter.is_empty()
            && !filter.matches_relative(
                path,
                base,
                true,
                Some(metadata.len()),
                metadata.modified().ok(),
            );
        return Ok(if kept {
            TreeStats::default()
        } else {
            TreeStats::file(metadata.len())
        });
    }
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("unsupported filesystem entry: {}", path.display()),
        ));
    }
    crate::size::selected_stats(path, filter, crate::scan::stop_checkpoint)
}

/// --only-empty never removes a file, a directory link, or a non-empty directory.
pub fn preview_only_empty(path: &Path, allow_dangerous: bool) -> io::Result<TreeStats> {
    if crate::scan::stop_checkpoint() {
        return Err(crate::scan::interrupted());
    }
    let metadata = validate_delete_target(path, allow_dangerous)?.metadata;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & crate::winapi::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(TreeStats::default());
        }
    }
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || std::fs::read_dir(path)?.next().transpose()?.is_some()
    {
        Ok(TreeStats::default())
    } else {
        Ok(TreeStats::dir())
    }
}
