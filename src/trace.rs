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
    let _ = std::fs::create_dir_all(path.parent().unwrap_or_else(|| std::path::Path::new(".")));
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let rotated = path.with_extension("log.1");
        let _ = std::fs::rename(&path, rotated);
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
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}
fn sanitize(value: &str) -> String {
    value.replace(['\t', '\r', '\n'], " ")
}
