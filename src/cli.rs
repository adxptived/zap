use crate::delete::DeleteOptions;
use crate::filter::FilterConfig;
use glob::Pattern;
use std::{ffi::OsString, io, path::PathBuf};

use owo_colors::{AnsiColors, OwoColorize};

const MAX_THREADS: usize = crate::parallelism::MAX_WORKERS;

#[derive(Debug, Clone)]
pub struct CliOptions {
    pub dry_run: bool,
    /// Set when neither `--yes`/`--force` nor `--dry-run` was given: the
    /// caller must show a preview and ask for interactive confirmation
    /// before deleting. Kept separate from `dry_run` so an explicit
    /// `--dry-run` (preview only, never prompts) is distinguishable from
    /// "preview, then ask" (previously both collapsed into `dry_run`,
    /// which made the confirmation prompt unreachable).
    pub needs_confirm: bool,
    pub threads: Option<usize>,
    pub impact: Option<crate::parallelism::Impact>,
    pub paths: Vec<PathBuf>,
    pub batch: bool,
    pub silent: bool,
    pub filter: FilterConfig,
    pub shred: bool,
    pub only_empty: bool,
    pub recycle: bool,
    pub no_size_preview: bool,
    /// Skip writing the operation journal for this run (`--no-journal`).
    pub no_journal: bool,
    /// `--newer-than` / `--older-than` exactly as given. Relative ages
    /// (`30d`) resolve against the clock at parse time, so the batch scope
    /// compares these strings instead of the resolved times.
    pub newer_than_spec: Option<String>,
    pub older_than_spec: Option<String>,
}

impl CliOptions {
    /// Batch scope for `binary`: launches merge only when every option
    /// except the paths (and the `--batch` flag itself) is identical.
    /// Compute it from freshly parsed options, before any in-process
    /// adjustment, so the launcher and its worker agree on the scope.
    pub fn batch_scope(&self, binary: &str) -> String {
        // Resolved times differ between processes parsing the same `30d`;
        // the raw `*_spec` strings (part of `config`) identify the filter.
        let config = Self {
            paths: Vec::new(),
            batch: false,
            filter: FilterConfig {
                newer_than: None,
                older_than: None,
                ..self.filter.clone()
            },
            ..self.clone()
        };
        crate::batch::batch_scope(binary, &format!("{config:?}"))
    }

    pub fn to_delete_options(
        &self,
        use_current_pool: bool,
        allow_dangerous: bool,
    ) -> DeleteOptions {
        let opts = if use_current_pool {
            DeleteOptions::default()
        } else {
            DeleteOptions::default().with_threads(self.threads)
        };
        let opts = opts.with_impact(self.impact.unwrap_or_default());
        let opts = if self.silent { opts.silent() } else { opts };
        let opts = opts.with_filter(self.filter.clone());
        let opts = if self.shred { opts.shred() } else { opts };
        let opts = if self.only_empty {
            opts.only_empty()
        } else {
            opts
        };
        let opts = if self.recycle { opts.recycle() } else { opts };
        if allow_dangerous {
            opts.allow_dangerous()
        } else {
            opts
        }
    }
}

#[derive(Debug)]
pub enum CliAction {
    Run(CliOptions),
    PrintHelp,
    PrintVersion,
    /// Print the most recent journal entries (`--journal [N]`, default 20).
    ShowJournal(usize),
}

/// Default number of journal entries shown by `--journal`.
pub const DEFAULT_JOURNAL_ENTRIES: usize = 20;

/// Parse a byte count that optionally carries a binary unit suffix
/// (`k`/`kb`, `m`/`mb`, `g`/`gb`, `t`/`tb`, case-insensitive). Plain
/// integers are interpreted as bytes; fractional values are allowed
/// with a suffix (e.g. `1.5gb`).
fn parse_byte_size(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let (number, multiplier): (&str, u64) =
        if let Some(n) = lower.strip_suffix("kb").or_else(|| lower.strip_suffix('k')) {
            (n, 1024)
        } else if let Some(n) = lower.strip_suffix("mb").or_else(|| lower.strip_suffix('m')) {
            (n, 1024 * 1024)
        } else if let Some(n) = lower.strip_suffix("gb").or_else(|| lower.strip_suffix('g')) {
            (n, 1024 * 1024 * 1024)
        } else if let Some(n) = lower.strip_suffix("tb").or_else(|| lower.strip_suffix('t')) {
            (n, 1024_u64.pow(4))
        } else {
            return lower.parse::<u64>().ok();
        };
    let number = number.trim();
    if multiplier == 1 {
        return number.parse::<u64>().ok();
    }
    let value = number.parse::<f64>().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let bytes = value * multiplier as f64;
    if bytes > u64::MAX as f64 {
        return None;
    }
    Some(bytes as u64)
}

/// Arguments whose next token is an operand, even if it looks like a flag.
pub fn flag_requires_value(flag: &str) -> bool {
    matches!(
        flag,
        "--paths-file"
            | "--consume-paths-file"
            | "--impact"
            | "--threads"
            | "-j"
            | "--exclude"
            | "--include"
            | "--min-size"
            | "--newer-than"
            | "--older-than"
    )
}

pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> io::Result<CliAction> {
    parse_inner(args, None)
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Default)]
pub struct Console {
    pub json: bool,
    pub stdin0: bool,
    pub quiet: bool,
    pub color: Color,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

// Console-only options must not change the Explorer worker's grammar.
pub fn parse_console(
    args: impl IntoIterator<Item = OsString>,
    console: &mut Console,
) -> io::Result<CliAction> {
    let args = crate::batch::checked_arguments(args)?;
    // Recognize output preferences even on a subsequent syntax error. Never
    // interpret an operand or anything after the literal-path delimiter.
    let mut scan = args.iter();
    while let Some(arg) = scan.next() {
        match arg.to_str() {
            Some("--") => break,
            Some("--json") => console.json = true,
            Some("--stdin0") => console.stdin0 = true,
            Some("--quiet" | "-q") => console.quiet = true,
            Some("--no-color") => console.color = Color::Never,
            Some("--color") => {
                if let Some(value) = scan.next().and_then(|s| s.to_str()) {
                    match value {
                        "auto" => console.color = Color::Auto,
                        "always" => console.color = Color::Always,
                        "never" => console.color = Color::Never,
                        _ => (),
                    }
                }
            }
            Some(flag) if flag_requires_value(flag) => {
                scan.next();
            }
            _ => (),
        }
    }
    let action = parse_inner(args, Some(console))?;
    if console.json && !matches!(action, CliAction::Run(_)) {
        return Err(invalid("--json is for preview and execution only"));
    }
    Ok(action)
}

fn read_stdin0(paths: &mut Vec<PathBuf>, budget: &mut crate::batch::InputBudget) -> io::Result<()> {
    use std::io::{BufRead, IsTerminal, Read};
    let mut input = io::stdin().lock();
    if input.is_terminal() {
        return Err(invalid("--stdin0 requires redirected input"));
    }
    let mut record = Vec::new();
    loop {
        record.clear();
        let n = input
            .by_ref()
            .take((2 * crate::batch::MAX_PATH_BYTES + 1) as u64)
            .read_until(0, &mut record)?;
        if n == 0 {
            break;
        }
        if record.pop() != Some(0) || record.is_empty() {
            return Err(invalid(
                "--stdin0 expects nonempty NUL-terminated paths within the path limit",
            ));
        }
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStringExt;
            PathBuf::from(OsString::from_vec(std::mem::take(&mut record)))
        };
        #[cfg(not(unix))]
        let path = PathBuf::from(
            std::str::from_utf8(&record).map_err(|_| invalid("--stdin0 expects UTF-8"))?,
        );
        budget.push(&path)?;
        paths.push(path);
    }
    Ok(())
}

fn parse_inner(
    args: impl IntoIterator<Item = OsString>,
    console: Option<&Console>,
) -> io::Result<CliAction> {
    let mut stdin0 = false;
    enum Selection {
        Path(PathBuf),
        Manifest { path: PathBuf, consume: bool },
    }
    let mut dry_run = false;
    let mut force = false;
    let mut batch = false;
    let mut silent = false;
    let mut shred = false;
    let mut only_empty = false;
    let mut recycle = false;
    let mut no_size_preview = false;
    let mut no_journal = false;
    let mut threads = None;
    let mut impact = None;
    let mut selection = Vec::new();
    let mut filter_includes: Vec<Pattern> = Vec::new();
    let mut filter_excludes: Vec<Pattern> = Vec::new();
    let mut min_size: Option<u64> = None;
    let mut newer_than: Option<std::time::SystemTime> = None;
    let mut older_than: Option<std::time::SystemTime> = None;
    let mut newer_than_spec: Option<String> = None;
    let mut older_than_spec: Option<String> = None;
    let mut iter = crate::batch::checked_arguments(args)?.into_iter();
    let mut flags_done = false;

    while let Some(arg) = iter.next() {
        if flags_done {
            selection.push(Selection::Path(PathBuf::from(arg)));
            continue;
        }
        match arg.to_str() {
            Some("--") => flags_done = true,
            Some(s)
                if s.eq_ignore_ascii_case("-Embedding") || s.eq_ignore_ascii_case("/Embedding") =>
            {
                continue;
            }
            Some("--json" | "--no-color") if console.is_some() => (),
            Some("--quiet" | "-q") if console.is_some() => silent = true,
            Some("--color") if console.is_some() => {
                if !matches!(
                    iter.next().as_deref().and_then(|v| v.to_str()),
                    Some("auto" | "always" | "never")
                ) {
                    return Err(invalid("--color requires auto, always or never"));
                }
            }
            Some("--stdin0") if console.is_some() && !stdin0 => stdin0 = true,
            Some("--dry-run") => dry_run = true,
            Some("--batch") => batch = true,
            Some("--silent") => silent = true,
            Some("--shred") => shred = true,
            Some("--only-empty") => only_empty = true,
            Some("--recycle") => recycle = true,
            Some("--no-size-preview") => no_size_preview = true,
            Some("--no-journal") => no_journal = true,
            Some(flag @ ("--paths-file" | "--consume-paths-file")) => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{flag} requires a file path"),
                    )
                })?;
                if value.as_encoded_bytes().starts_with(b"-") {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected a manifest path, not an option",
                    ));
                }
                selection.push(Selection::Manifest {
                    path: PathBuf::from(value),
                    consume: flag == "--consume-paths-file",
                });
            }
            Some("--force") | Some("--yes") => force = true,
            Some("--impact") => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--impact requires low, balanced, or fast",
                    )
                })?;
                let value = value.to_str().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--impact must be valid UTF-8")
                })?;
                impact = Some(crate::parallelism::Impact::parse(value).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--impact must be one of: low, balanced, fast",
                    )
                })?);
            }
            Some("--threads") | Some("-j") => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "--threads requires a value")
                })?;
                let parsed = value.to_str().and_then(|s| s.parse::<usize>().ok());
                let count = parsed.filter(|v| *v > 0).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--threads must be a positive integer",
                    )
                })?;
                if count > MAX_THREADS {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("--threads must be <= {MAX_THREADS}"),
                    ));
                }
                threads = Some(count);
            }
            Some("--help") | Some("-h") => return Ok(CliAction::PrintHelp),
            Some("--version") | Some("-V") => return Ok(CliAction::PrintVersion),
            Some("--journal") => {
                // Optional count is the only operand of this action.
                let mut count = DEFAULT_JOURNAL_ENTRIES;
                if let Some(next) = iter.next() {
                    match next.to_str().and_then(|s| s.parse::<usize>().ok()) {
                        Some(n) if n > 0 => count = n,
                        _ => {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "--journal takes an optional positive entry count",
                            ))
                        }
                    }
                }
                if iter.next().is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--journal does not accept additional arguments",
                    ));
                }
                return Ok(CliAction::ShowJournal(count));
            }
            Some("--exclude") => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--exclude requires a glob pattern",
                    )
                })?;
                let pat_str = value.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--exclude pattern must be valid UTF-8",
                    )
                })?;
                if pat_str.starts_with('-') || pat_str.eq_ignore_ascii_case("/Embedding") {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected a glob, not an option; use [-] for a literal leading dash",
                    ));
                }
                let pattern = Pattern::new(pat_str).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("invalid glob pattern: {e}"),
                    )
                })?;
                filter_excludes.push(pattern);
            }
            Some("--include") => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--include requires a glob pattern",
                    )
                })?;
                let pat_str = value.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--include pattern must be valid UTF-8",
                    )
                })?;
                if pat_str.starts_with('-') || pat_str.eq_ignore_ascii_case("/Embedding") {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected a glob, not an option; use [-] for a literal leading dash",
                    ));
                }
                let pattern = Pattern::new(pat_str).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("invalid glob pattern: {e}"),
                    )
                })?;
                filter_includes.push(pattern);
            }
            Some("--min-size") => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--min-size requires a byte count",
                    )
                })?;
                let s = value.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--min-size must be valid UTF-8",
                    )
                })?;
                min_size = Some(parse_byte_size(s).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("--min-size must be a byte count like 1048576, 512KB, or 1.5GB, got '{s}'"),
                    )
                })?);
            }
            Some("--newer-than") => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--newer-than requires a date/time or age (e.g. 30d)",
                    )
                })?;
                let s = value.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--newer-than must be valid UTF-8",
                    )
                })?;
                newer_than = Some(parse_time_spec(s)?);
                newer_than_spec = Some(s.to_owned());
            }
            Some("--older-than") => {
                let value = iter.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--older-than requires a date/time or age (e.g. 30d)",
                    )
                })?;
                let s = value.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--older-than must be valid UTF-8",
                    )
                })?;
                older_than = Some(parse_time_spec(s)?);
                older_than_spec = Some(s.to_owned());
            }
            _ => {
                // Reject anything that looks like a flag (long or short).
                // Paths that genuinely start with '-' can be passed after `--`.
                if arg
                    .to_str()
                    .is_some_and(|s| s.len() > 1 && s.starts_with('-'))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "unknown flag: {} (use `--` before paths that start with '-')",
                            arg.to_string_lossy()
                        ),
                    ));
                }
                selection.push(Selection::Path(PathBuf::from(arg)))
            }
        }
    }

    let json = console.is_some_and(|c| c.json);
    if json && batch {
        return Err(invalid("--json cannot be combined with --batch"));
    }
    if stdin0 && (batch || !selection.is_empty()) {
        return Err(invalid(
            "--stdin0 must be the only path source and cannot use --batch",
        ));
    }
    if (stdin0 || json || console.is_some_and(|c| c.quiet)) && !dry_run && !force {
        return Err(invalid(
            "noninteractive mode requires --dry-run, --yes or --force",
        ));
    }
    silent |= json;
    if selection.is_empty() && !stdin0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "please provide one or more paths",
        ));
    }

    if shred && recycle {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--shred and --recycle are mutually exclusive (shredded files cannot be restored from the Recycle Bin)",
        ));
    }

    if recycle && only_empty {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--recycle and --only-empty are mutually exclusive (an empty directory has no content to recover)",
        ));
    }

    if (recycle || only_empty)
        && (!filter_includes.is_empty()
            || !filter_excludes.is_empty()
            || min_size.is_some()
            || newer_than.is_some()
            || older_than.is_some())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if recycle {
                "--recycle cannot be combined with filters: the Recycle Bin move always takes the whole item"
            } else {
                "--only-empty cannot be combined with filters"
            },
        ));
    }

    // Read all inputs without side effects. In particular, a one-shot
    // manifest must survive invalid arguments and informational actions.
    let mut paths = Vec::new();
    let mut consumed = Vec::new();
    let mut budget = crate::batch::InputBudget::default();
    if stdin0 {
        read_stdin0(&mut paths, &mut budget)?;
    }
    for input in selection {
        match input {
            Selection::Path(path) => {
                budget.push(&path)?;
                paths.push(path);
            }
            Selection::Manifest { path, consume } => {
                let loaded = crate::batch::read_paths_file(&path)?;
                if consume {
                    if loaded.is_empty() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "paths file contains no valid paths",
                        ));
                    }
                    consumed.push((path, paths.len()..paths.len() + loaded.len()));
                }
                for item in &loaded {
                    budget.push(item)?;
                }
                paths.extend(loaded);
            }
        }
    }
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "please provide one or more paths",
        ));
    }
    if !dry_run && !consumed.is_empty() {
        if !force {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "--consume-paths-file requires --yes or --force; use --paths-file for interactive confirmation"));
        }
        for (manifest, range) in consumed {
            crate::batch::consume_manifest(&manifest, &paths[range])?;
        }
    }
    crate::path_utils::dedup_paths(&mut paths);

    // If no --yes/--force and no --dry-run: the caller (main.rs) must show
    // a preview and ask for interactive confirmation before deleting.
    let needs_confirm = !dry_run && !force;

    Ok(CliAction::Run(CliOptions {
        dry_run,
        needs_confirm,
        threads,
        impact,
        paths,
        batch,
        silent,
        filter: FilterConfig {
            includes: filter_includes,
            excludes: filter_excludes,
            min_size,
            newer_than,
            older_than,
        },
        shred,
        only_empty,
        recycle,
        no_size_preview,
        no_journal,
        newer_than_spec,
        older_than_spec,
    }))
}

/// Parse a point in time given either as RFC 3339 ("2026-01-01T00:00:00Z")
/// or as a humane "age" duration ("30d", "12h", "90min") meaning that long
/// before now. Used by --newer-than / --older-than.
fn parse_time_spec(s: &str) -> io::Result<std::time::SystemTime> {
    if let Ok(dt) = humantime::parse_rfc3339(s) {
        return Ok(dt);
    }
    match humantime::parse_duration(s) {
        Ok(age) => std::time::SystemTime::now()
            .checked_sub(age)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "duration too large")),
        Err(e) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid date/time or duration: {e} (expected RFC 3339 like 2026-01-01T00:00:00Z or an age like 30d, 12h)"),
        )),
    }
}

pub fn print_help() {
    println!("Usage: zap [FLAGS] [OPTIONS] <path>...");
    println!("       zap --help");
    println!("       zap --version");
    println!();
    println!("Without --yes, zap shows a preview and asks for confirmation.");
    println!();
    println!("Flags:");
    println!("  --yes, --force      Confirm deletion (required to actually delete)");
    println!("  --dry-run           Preview what would be deleted without removing");
    println!(
        "  --silent            Suppress deletion progress and summaries, not explicit previews"
    );
    println!("  --json              One JSON v1 document on stdout (preview or execution)");
    println!("  --quiet, -q         Suppress human output except errors");
    println!("  --stdin0            Read only NUL-terminated paths from a pipe, never flags");
    println!("  These three require --dry-run or --yes/--force. JSON and stdin0 reject --batch.");
    println!("  --color MODE        auto (default), always, never; --no-color means never");
    println!("  Exit: 0 success, 1 failure; JSON also 2 input, 3 refusal, 4 cancellation");
    println!("  --shred             Overwrite files with random data before deleting");
    println!("  --only-empty        Only delete if directory is empty");
    println!("  --recycle           Send to Recycle Bin instead of permanent delete");
    println!("  --no-size-preview   Skip directory size calculation in the confirmation preview");
    println!("  --no-journal        Do not record this run in the operation journal");
    println!("  --journal [N]       Show the N most recent journal entries (default 20) and exit");
    println!();
    println!("Options:");
    println!(
        "  --threads N, -j N   Use N threads for deletion (1–{})",
        MAX_THREADS
    );
    println!("  --impact PROFILE    Computer load: low, balanced (default), or fast");
    println!("  --include GLOB      Only delete paths matching glob pattern (repeatable)");
    println!("  --exclude GLOB      Skip paths matching glob pattern (repeatable)");
    println!(
        "  --min-size SIZE     Only delete files of at least SIZE (bytes, or 512KB/10MB/1.5GB)"
    );
    println!("  --newer-than WHEN    Only delete files newer than date/time (RFC 3339) or age (e.g. 12h, 30d)");
    println!("  --older-than WHEN    Only delete files older than date/time (RFC 3339) or age (e.g. 12h, 30d)");
    println!("  --                  Treat all remaining arguments as paths");
    println!();
    println!("Examples:");
    println!("  zap --dry-run ./node_modules");
    println!("  zap --json --dry-run -- ./build");
    println!("  zap --json --yes -- ./build");
    println!("  zap --yes --threads 8 ./build ./dist");
    println!("  zap --yes --exclude '*.log' --min-size 10MB ./project");
    println!("  zap --yes --shred ./secret-files");
    println!("  zap --only-empty ./cache");
}

pub fn print_version() {
    println!("zap {}", env!("CARGO_PKG_VERSION"));
}

pub fn print_error(err: &io::Error) {
    eprintln!(
        "{} {}",
        " ERROR ".on_color(AnsiColors::BrightRed).black(),
        err
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_time_spec_accepts_rfc3339() {
        let dt = parse_time_spec("2026-01-01T00:00:00Z").unwrap();
        assert!(dt < std::time::SystemTime::now());
    }

    #[test]
    fn test_parse_time_spec_accepts_age_duration() {
        let dt = parse_time_spec("30d").unwrap();
        let expected =
            std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600);
        let diff = expected.duration_since(dt).unwrap_or_else(|e| e.duration());
        assert!(diff < std::time::Duration::from_secs(5), "diff {diff:?}");
    }

    #[test]
    fn test_parse_time_spec_rejects_garbage() {
        assert!(parse_time_spec("yesterday-ish").is_err());
    }

    #[test]
    fn test_parse_args_journal_default_and_explicit_count() {
        match parse_args([OsString::from("--journal")]).unwrap() {
            CliAction::ShowJournal(n) => assert_eq!(n, DEFAULT_JOURNAL_ENTRIES),
            other => panic!("expected ShowJournal, got {other:?}"),
        }
        match parse_args([OsString::from("--journal"), OsString::from("50")]).unwrap() {
            CliAction::ShowJournal(n) => assert_eq!(n, 50),
            other => panic!("expected ShowJournal, got {other:?}"),
        }
        assert!(parse_args([OsString::from("--journal"), OsString::from("0")]).is_err());
        assert!(parse_args([OsString::from("--journal"), OsString::from("abc")]).is_err());
    }

    #[test]
    fn test_parse_args_auto_enables_dry_run() {
        let result = parse_args([OsString::from("file.txt")]).unwrap();
        match result {
            CliAction::Run(options) => {
                assert!(!options.dry_run);
                assert!(options.needs_confirm);
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_accepts_no_size_preview() {
        let result = parse_args([
            OsString::from("--no-size-preview"),
            OsString::from("file.txt"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert!(options.needs_confirm);
                assert!(options.no_size_preview);
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_accepts_force() {
        let result = parse_args([OsString::from("--yes"), OsString::from("file.txt")]).unwrap();
        match result {
            CliAction::Run(options) => {
                assert!(!options.dry_run);
                assert!(!options.needs_confirm);
                assert_eq!(options.threads, None);
                assert_eq!(options.paths, vec![PathBuf::from("file.txt")]);
                assert!(!options.no_size_preview);
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_accepts_dry_run_without_force() {
        let result = parse_args([OsString::from("--dry-run"), OsString::from("file.txt")]).unwrap();
        match result {
            CliAction::Run(options) => {
                assert!(options.dry_run);
                assert!(!options.needs_confirm);
                assert_eq!(options.threads, None);
                assert_eq!(options.paths, vec![PathBuf::from("file.txt")]);
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_dry_run_with_yes_acts_as_dry_run() {
        let result = parse_args([
            OsString::from("--dry-run"),
            OsString::from("--yes"),
            OsString::from("file.txt"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert!(options.dry_run);
                assert!(!options.needs_confirm);
                assert_eq!(options.threads, None);
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_multiple_paths() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("path1"),
            OsString::from("path2"),
            OsString::from("path3"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert!(!options.dry_run);
                assert_eq!(options.threads, None);
                assert_eq!(
                    options.paths,
                    vec![
                        PathBuf::from("path1"),
                        PathBuf::from("path2"),
                        PathBuf::from("path3"),
                    ]
                );
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_deduplicates_paths_preserving_order() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("a"),
            OsString::from("b"),
            OsString::from("a"),
            OsString::from("c"),
            OsString::from("b"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert_eq!(
                    options.paths,
                    vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c"),]
                );
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_accepts_threads() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--threads"),
            OsString::from("2"),
            OsString::from("file.txt"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert_eq!(options.threads, Some(2));
                assert_eq!(options.paths, vec![PathBuf::from("file.txt")]);
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_accepts_impact_profile() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--impact"),
            OsString::from("low"),
            OsString::from("file.txt"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert_eq!(options.impact, Some(crate::parallelism::Impact::Low))
            }
            _ => panic!("expected run action"),
        }
        assert!(parse_args([
            OsString::from("--yes"),
            OsString::from("--impact"),
            OsString::from("turbo"),
            OsString::from("file.txt"),
        ])
        .is_err());
    }

    #[test]
    fn test_parse_args_rejects_zero_threads() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--threads"),
            OsString::from("0"),
            OsString::from("file.txt"),
        ]);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("positive integer"));
    }

    #[test]
    fn test_parse_args_rejects_excessive_threads() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--threads"),
            OsString::from("100000"),
            OsString::from("file.txt"),
        ]);
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains(&format!("<= {MAX_THREADS}")));
    }

    #[test]
    fn test_parse_args_double_dash_treats_rest_as_paths() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--"),
            OsString::from("--weird-name"),
            OsString::from("-x"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert_eq!(
                    options.paths,
                    vec![PathBuf::from("--weird-name"), PathBuf::from("-x")]
                );
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_parse_args_rejects_unknown_short_flag() {
        let result = parse_args([OsString::from("-x"), OsString::from("file.txt")]);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("unknown flag"));
    }

    #[test]
    fn only_empty_rejects_ignored_filters() {
        let args = ["--only-empty", "--include", "keep", "folder"].map(OsString::from);
        assert!(parse_args(args).is_err());
    }

    #[test]
    fn test_parse_args_rejects_recycle_with_only_empty() {
        let args = vec![
            OsString::from("--recycle"),
            OsString::from("--only-empty"),
            OsString::from("some-path"),
        ];
        assert!(parse_args(args.into_iter()).is_err());
    }

    #[test]
    fn test_parse_args_rejects_recycle_with_filters() {
        let args = vec![
            OsString::from("--recycle"),
            OsString::from("--min-size"),
            OsString::from("1mb"),
            OsString::from("some-path"),
        ];
        assert!(parse_args(args.into_iter()).is_err());
    }

    #[test]
    fn test_parse_args_rejects_shred_with_recycle() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--shred"),
            OsString::from("--recycle"),
            OsString::from("file.txt"),
        ]);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("mutually exclusive"));
    }

    #[test]
    fn test_parse_byte_size_plain_bytes() {
        assert_eq!(parse_byte_size("0"), Some(0));
        assert_eq!(parse_byte_size("1048576"), Some(1048576));
    }

    #[test]
    fn test_parse_byte_size_with_suffixes() {
        assert_eq!(parse_byte_size("1k"), Some(1024));
        assert_eq!(parse_byte_size("512KB"), Some(512 * 1024));
        assert_eq!(parse_byte_size("10MB"), Some(10 * 1024 * 1024));
        assert_eq!(parse_byte_size("1g"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_byte_size("1TB"), Some(1024_u64.pow(4)));
        assert_eq!(
            parse_byte_size("1.5GB"),
            Some((1.5 * 1024.0 * 1024.0 * 1024.0) as u64)
        );
    }

    #[test]
    fn test_parse_byte_size_rejects_garbage() {
        assert_eq!(parse_byte_size(""), None);
        assert_eq!(parse_byte_size("abc"), None);
        assert_eq!(parse_byte_size("-5"), None);
        assert_eq!(parse_byte_size("-1kb"), None);
        assert_eq!(parse_byte_size("kb"), None);
        assert_eq!(parse_byte_size("1.5"), None); // fractional bytes need a unit
    }

    #[test]
    fn test_parse_args_min_size_accepts_human_units() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--min-size"),
            OsString::from("10MB"),
            OsString::from("file.txt"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => {
                assert_eq!(options.filter.min_size, Some(10 * 1024 * 1024));
            }
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn test_batch_scope_tells_relative_ages_apart() {
        let scope = |args: &[&str]| match parse_args(args.iter().map(OsString::from)).unwrap() {
            CliAction::Run(options) => options.batch_scope("zapw"),
            other => panic!("expected run action, got {other:?}"),
        };
        let a = scope(&["--yes", "--older-than", "30d", "x"]);
        // Same spec parsed again (a sibling process): same scope.
        assert_eq!(a, scope(&["--yes", "--older-than", "30d", "y"]));
        // A different age must never merge into the same batch.
        assert_ne!(a, scope(&["--yes", "--older-than", "1d", "x"]));
        assert_ne!(a, scope(&["--yes", "--newer-than", "30d", "x"]));
    }

    #[test]
    fn test_parse_args_accepts_threads_at_cap() {
        let result = parse_args([
            OsString::from("--yes"),
            OsString::from("--threads"),
            OsString::from(MAX_THREADS.to_string()),
            OsString::from("file.txt"),
        ])
        .unwrap();
        match result {
            CliAction::Run(options) => assert_eq!(options.threads, Some(MAX_THREADS)),
            _ => panic!("expected run action"),
        }
    }

    #[test]
    fn embedding_flag_is_ignored() {
        let with_dash = parse_args([
            OsString::from("-Embedding"),
            OsString::from("--yes"),
            OsString::from("a"),
        ])
        .unwrap();
        let with_slash = parse_args([
            OsString::from("/Embedding"),
            OsString::from("--yes"),
            OsString::from("a"),
        ])
        .unwrap();
        let plain = parse_args([OsString::from("--yes"), OsString::from("a")]).unwrap();
        match (with_dash, with_slash, plain) {
            (CliAction::Run(a), CliAction::Run(b), CliAction::Run(c)) => {
                assert_eq!(a.paths, c.paths);
                assert_eq!(b.paths, c.paths);
                assert_eq!(a.needs_confirm, c.needs_confirm);
                assert_eq!(b.needs_confirm, c.needs_confirm);
            }
            _ => panic!("expected run actions"),
        }
    }

    #[test]
    fn glob_cannot_swallow_control_flags() {
        for glob in ["--include", "--exclude"] {
            for flag in ["--dry-run", "--recycle", "--", "-h"] {
                assert!(parse_args(["--yes", glob, flag, "target"].map(OsString::from)).is_err());
            }
        }
    }

    #[test]
    fn parse_args_supports_paths_file_and_consume_paths_file() {
        let dir = std::env::temp_dir().join(format!("zap-cli-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths_file = dir.join("list.paths");
        let sample = vec![
            PathBuf::from(r"C:\tmp\one.txt"),
            PathBuf::from(r"C:\tmp\two"),
        ];
        crate::batch::write_paths_file(&paths_file, &sample).unwrap();

        let read_only = parse_args([
            OsString::from("--yes"),
            OsString::from("--paths-file"),
            paths_file.as_os_str().to_os_string(),
        ])
        .unwrap();
        match read_only {
            CliAction::Run(opts) => assert_eq!(opts.paths, sample),
            other => panic!("expected run action, got {other:?}"),
        }
        assert!(paths_file.exists());

        for preview in [true, false] {
            let mut args = vec![
                OsString::from("--consume-paths-file"),
                paths_file.clone().into_os_string(),
            ];
            if preview {
                args.extend(["--dry-run", "--yes"].map(OsString::from));
            }
            assert_eq!(parse_args(args).is_ok(), preview);
            assert!(paths_file.exists());
        }

        let consumed = parse_args([
            OsString::from("--yes"),
            OsString::from("--consume-paths-file"),
            paths_file.as_os_str().to_os_string(),
        ])
        .unwrap();
        match consumed {
            CliAction::Run(opts) => assert_eq!(opts.paths, sample),
            other => panic!("expected run action, got {other:?}"),
        }
        assert!(!paths_file.exists());

        assert!(parse_args([OsString::from("--yes"), OsString::from("--paths-file")]).is_err());
        assert!(parse_args([
            OsString::from("--yes"),
            OsString::from("--consume-paths-file")
        ])
        .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
