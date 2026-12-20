use serde::Serialize;
use std::{
    collections::HashMap,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    sync::OnceLock,
};
use zap::{cli, delete, protect, size::TreeStats};

static OUTPUT: OnceLock<cli::Console> = OnceLock::new();
pub fn init(console: cli::Console) {
    let _ = OUTPUT.set(console);
}
pub fn output() -> &'static cli::Console {
    OUTPUT.get_or_init(Default::default)
}
pub fn color(stdout: bool) -> bool {
    match output().color {
        cli::Color::Always => true,
        cli::Color::Never => false,
        cli::Color::Auto => {
            std::env::var_os("NO_COLOR").is_none()
                && if stdout {
                    io::stdout().is_terminal()
                } else {
                    io::stderr().is_terminal()
                }
        }
    }
}

#[derive(Serialize)]
struct Document<'a> {
    version: u8,
    mode: &'static str,
    exit_code: i32,
    error: Option<String>,
    results: Vec<Root<'a>>,
    total: Option<Stats>,
}
#[derive(Serialize)]
struct Root<'a> {
    path: std::borrow::Cow<'a, str>,
    #[cfg(unix)]
    path_bytes: Option<Vec<u8>>,
    #[cfg(windows)]
    path_utf16: Option<Vec<u16>>,
    status: Status,
    error: Option<String>,
    stats: Option<Stats>,
    protected: Option<bool>,
}
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Preview,
    Succeeded,
    Skipped,
    Failed,
    Cancelled,
}
#[derive(Serialize)]
struct Stats {
    files: u64,
    dirs: u64,
    links: u64,
    entries: u64,
    bytes: u64,
}
impl From<TreeStats> for Stats {
    fn from(s: TreeStats) -> Self {
        Self {
            files: s.files,
            dirs: s.dirs,
            links: s.links,
            entries: s.entries,
            bytes: s.bytes,
        }
    }
}
impl<'a> Root<'a> {
    fn new(path: &'a Path, status: Status, error: Option<String>) -> Self {
        Self {
            path: path.to_string_lossy(),
            #[cfg(unix)]
            path_bytes: path
                .to_str()
                .is_none()
                .then(|| path.as_os_str().as_encoded_bytes().to_vec()),
            #[cfg(windows)]
            path_utf16: path.to_str().is_none().then(|| {
                use std::os::windows::ffi::OsStrExt;
                path.as_os_str().encode_wide().collect()
            }),
            status,
            error,
            stats: None,
            protected: None,
        }
    }
}
impl Document<'_> {
    fn finish(self) -> bool {
        let code = self.exit_code;
        println!(
            "{}",
            serde_json::to_string(&self).expect("serializable CLI result")
        );
        if code != 0 {
            std::process::exit(code)
        }
        true
    }
}
pub fn fail(err: &io::Error, code: i32) -> bool {
    if output().json {
        return Document {
            version: 1,
            mode: "error",
            exit_code: code,
            error: Some(err.to_string()),
            results: vec![],
            total: None,
        }
        .finish();
    }
    if color(false) {
        cli::print_error(err)
    } else {
        eprintln!(" ERROR  {err}")
    }
    false
}
pub fn preview(options: &cli::CliOptions) -> bool {
    let mut total = TreeStats::default();
    let mut code = 0;
    let results = options
        .paths
        .iter()
        .map(|path| {
            let result = if options.only_empty {
                delete::preview_only_empty(path, true)
            } else {
                delete::preview_path(path, &options.filter, true)
            };
            let mut root = match result {
                Ok(stats) => {
                    total += stats;
                    let mut root = Root::new(path, Status::Preview, None);
                    root.stats = Some(stats.into());
                    root
                }
                Err(err) => {
                    code = 1;
                    if !output().json {
                        super::report_error(path, &err);
                    }
                    Root::new(path, Status::Failed, Some(err.to_string()))
                }
            };
            root.protected = Some(protect::is_dangerous_target(path));
            root
        })
        .collect();
    if !output().json {
        return code == 0;
    }
    Document {
        version: 1,
        mode: "preview",
        exit_code: code,
        error: None,
        results,
        total: Some(total.into()),
    }
    .finish()
}
pub fn execution(
    options: &cli::CliOptions,
    errors: &[(PathBuf, io::Error)],
    skipped: &[usize],
) -> bool {
    let index: HashMap<_, _> = errors.iter().map(|(p, e)| (p.as_os_str(), e)).collect();
    let mut code = 0;
    let results = options
        .paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let error = index.get(path.as_os_str()).map(|e| e.to_string());
            let status = match &error {
                Some(message) if zap::messages::is_cancelled(message) => {
                    if code == 0 {
                        code = 4;
                    }
                    Status::Cancelled
                }
                Some(_) => {
                    code = 1;
                    Status::Failed
                }
                None if skipped.binary_search(&i).is_ok() => Status::Skipped,
                None => Status::Succeeded,
            };
            Root::new(path, status, error)
        })
        .collect();
    Document {
        version: 1,
        mode: "execute",
        exit_code: code,
        error: None,
        results,
        total: None,
    }
    .finish()
}
