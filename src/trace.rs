//! Lightweight diagnostic stage tracing for Explorer/worker runs.
//! Writes a compact diagnostic trail for every Explorer/worker run.
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn operation_id() -> String {
    format!("{}-{:x}", std::process::id(), rand::random::<u64>())
}

pub fn stage(run_id: &str, stage: &str, fields: &[(&str, String)]) {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = base.join("zap").join("diagnostics.log");
    let Some(parent) = path.parent() else {
        return;
    };
    let _ = std::fs::create_dir_all(parent);
    let Ok(parent_meta) = std::fs::symlink_metadata(parent) else {
        return;
    };
    if !parent_meta.is_dir() || parent_meta.file_type().is_symlink() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if parent_meta.file_attributes() & 0x0400 != 0 {
            return;
        }
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
            if metadata.len() > 5 * 1024 * 1024 {
                let rotated = path.with_extension("log.1");
                let _ = std::fs::rename(&path, rotated);
            }
        }
        Ok(_) => return,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return,
    }
    let mut line = format!(
        "{timestamp}\trun={run_id}\tstage={stage}\tpid={}",
        std::process::id()
    );
    for (key, value) in fields {
        line.push_str(&format!("\t{key}={}", sanitize(value)));
    }
    line.push('\n');
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Diagnostics are best-effort, but must not follow a replacement
        // junction/symlink into an unrelated file.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x20_000;
        options.custom_flags(O_NOFOLLOW);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x100;
        options.custom_flags(O_NOFOLLOW);
    }
    if let Ok(mut file) = options.open(path) {
        if file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}
fn sanitize(value: &str) -> String {
    value.replace(['\t', '\r', '\n'], " ")
}
