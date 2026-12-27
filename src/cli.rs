use crate::delete::DeleteOptions;
use crate::filter::FilterConfig;
use glob::Pattern;
use std::{ffi::OsString, io, path::PathBuf};

use owo_colors::{AnsiColors, OwoColorize};

const MAX_THREADS: usize = crate::parallelism::MAX_WORKERS;

/// Structured CLI parse/validation error carrying a machine-readable code and
/// optional remediation hint. Wrapped inside `io::Error` by `parse_args` and
/// `parse_console` so existing `io::Result` callers remain compatible while
/// JSON error emitters can extract `error_code()` and `hint()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    code: &'static str,
    message: String,
    hint: Option<&'static str>,
}

impl CliError {
    pub fn new(code: &'static str, message: impl Into<String>, hint: Option<&'static str>) -> Self {
        Self {
            code,
            message: message.into(),
            hint,
        }
    }

    pub fn error_code(&self) -> &'static str {
        self.code
    }

    pub fn hint(&self) -> Option<&'static str> {
        self.hint
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn into_io_error(self) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, self)
    }

    pub fn from_io_error(err: &io::Error) -> Option<&Self> {
        err.get_ref().and_then(|inner| inner.downcast_ref::<Self>())
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

/// Return a machine-readable error code for any CLI `io::Error`.
pub fn error_code_for(err: &io::Error) -> &'static str {
    if let Some(cli_err) = CliError::from_io_error(err) {
        return cli_err.error_code();
    }
    match err.kind() {
        io::ErrorKind::NotFound => "NOT_FOUND",
        io::ErrorKind::PermissionDenied => "PERMISSION_DENIED",
        io::ErrorKind::InvalidData => "INVALID_DATA",
        io::ErrorKind::Interrupted => "CANCELLED",
        _ => "INVALID_ARGUMENT",
    }
}

/// Return an optional remediation hint for any CLI `io::Error`.
pub fn hint_for(err: &io::Error) -> Option<&'static str> {
    CliError::from_io_error(err).and_then(CliError::hint)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepCliOptions {
    pub root: PathBuf,
    pub min_age_days: Option<u64>,
    pub kinds: Vec<String>,
    pub sort: crate::sweep::SweepSort,
    pub json: bool,
    pub force: bool,
    pub dry_run: bool,
    pub impact: crate::parallelism::Impact,
    pub threads: Option<usize>,
    pub no_journal: bool,
}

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
    pub shred_passes: usize,
    pub only_empty: bool,
    pub recycle: bool,
    pub contents_only: bool,
    pub prune_empty: bool,
    pub instant_vacate: bool,
    pub quarantine: bool,
    pub git_ignored: bool,
    pub keep_secrets: bool,
    pub recipe: Option<String>,
    pub schedule_reboot: bool,
    pub interactive: bool,
    pub max_files: Option<u64>,
    pub max_bytes: Option<u64>,
    pub expect_plan: Option<String>,
    pub max_errors: Option<usize>,
    pub summary_only: bool,
    pub json_stream: bool,
    pub paths_json: bool,
    pub no_size_preview: bool,
    /// Skip writing the operation journal for this run (`--no-journal`).
    pub no_journal: bool,
    /// `--newer-than` / `--older-than` exactly as given. Relative ages
    /// (`30d`) resolve against the clock at parse time, so the batch scope
    /// compares these strings instead of the resolved times.
    pub newer_than_spec: Option<String>,
    pub older_than_spec: Option<String>,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            needs_confirm: false,
            threads: None,
            impact: None,
            paths: Vec::new(),
            batch: false,
            silent: false,
            filter: FilterConfig::default(),
            shred: false,
            shred_passes: crate::shred::DEFAULT_SHRED_PASSES,
            only_empty: false,
            recycle: false,
            contents_only: false,
            prune_empty: false,
            instant_vacate: false,
            quarantine: false,
            git_ignored: false,
            keep_secrets: true,
            recipe: None,
            schedule_reboot: false,
            interactive: false,
            max_files: None,
            max_bytes: None,
            expect_plan: None,
            max_errors: None,
            summary_only: false,
            json_stream: false,
            paths_json: false,
            no_size_preview: false,
            no_journal: false,
            newer_than_spec: None,
            older_than_spec: None,
        }
    }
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
        let opts = if self.shred {
            opts.shred().with_shred_passes(self.shred_passes)
        } else {
            opts
        };
        let opts = if self.only_empty {
            opts.only_empty()
        } else {
            opts
        };
        let opts = if self.recycle { opts.recycle() } else { opts };
        let opts = if self.contents_only {
            opts.contents_only()
        } else {
            opts
        };
        let opts = if self.prune_empty {
            opts.prune_empty()
        } else {
            opts
        };
        let opts = if self.instant_vacate {
            opts.instant_vacate()
        } else {
            opts
        };
        if allow_dangerous {
            opts.allow_dangerous()
        } else {
            opts
        }
    }
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum CliAction {
    Run(CliOptions),
    PrintHelp,
    PrintVersion,
    /// Print the most recent journal entries (`--journal [N]`, default 20).
    ShowJournal(usize),
    /// Print the machine-readable CLI/JSON schema (`--schema` or `--help --json`).
    Schema,
    /// Print the built-in AI agent SKILL.md (`--print-skill`).
    PrintSkill,
    /// Run as a stdio MCP server (`--mcp`).
    Mcp,
    /// Print shell completion script (`--completions <powershell|bash|zsh|fish>`).
    Completions(crate::completions::ShellKind),
    /// Scan and optionally clean developer build/dependency artifacts (`zap sweep <root>`).
    Sweep(SweepCliOptions),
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
            | "--max-size"
            | "--newer-than"
            | "--older-than"
            | "--shred-passes"
            | "--recipe"
            | "--max-files"
            | "--max-bytes"
            | "--expect-plan"
            | "--max-errors"
            | "--completions"
            | "--min-age"
            | "--min-age-days"
            | "--kind"
            | "--sort"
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
    pub json_stream: bool,
    pub stdin0: bool,
    pub paths_json: bool,
    pub quiet: bool,
    pub color: Color,
}

fn cli_err(
    code: &'static str,
    message: impl Into<String>,
    hint: Option<&'static str>,
) -> io::Error {
    CliError::new(code, message, hint).into_io_error()
}

fn invalid(message: impl Into<String>) -> io::Error {
    cli_err(
        "INVALID_ARGUMENT",
        message,
        Some("Run 'zap --help' to see accepted options and value formats."),
    )
}

fn missing_value(message: impl Into<String>) -> io::Error {
    cli_err(
        "MISSING_VALUE",
        message,
        Some("Provide a value after the flag, e.g. --flag value or --flag=value."),
    )
}

fn conflict(message: impl Into<String>) -> io::Error {
    cli_err(
        "CONFLICTING_FLAGS",
        message,
        Some("Remove one of the mutually exclusive flags and try again."),
    )
}

fn missing_paths(message: impl Into<String>) -> io::Error {
    cli_err(
        "MISSING_PATHS",
        message,
        Some("Provide one or more paths, or use --recipe <name>, --stdin0, or --paths-json."),
    )
}

fn noninteractive_required(message: impl Into<String>) -> io::Error {
    cli_err(
        "NONINTERACTIVE_REQUIRED",
        message,
        Some("Pass --dry-run to preview or --yes to delete without prompting."),
    )
}

const LONG_FLAGS: &[&str] = &[
    "--batch",
    "--color",
    "--completions",
    "--consume-paths-file",
    "--contents-only",
    "--dry-run",
    "--exclude",
    "--expect-plan",
    "--force",
    "--git-ignored",
    "--help",
    "--impact",
    "--include",
    "--instant-vacate",
    "--interactive",
    "--journal",
    "--json",
    "--json-stream",
    "--keep-secrets",
    "--kind",
    "--max-bytes",
    "--max-errors",
    "--max-files",
    "--max-size",
    "--mcp",
    "--min-age",
    "--min-age-days",
    "--min-size",
    "--newer-than",
    "--no-color",
    "--no-journal",
    "--no-keep-secrets",
    "--no-size-preview",
    "--older-than",
    "--only-empty",
    "--paths-file",
    "--paths-json",
    "--print-skill",
    "--prune-empty",
    "--quarantine",
    "--quiet",
    "--recipe",
    "--recycle",
    "--schedule-reboot",
    "--schema",
    "--shred",
    "--shred-passes",
    "--silent",
    "--sort",
    "--stdin0",
    "--summary-only",
    "--threads",
    "--version",
    "--yes",
];

fn edit_distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.bytes().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(x != y)).min(above.min(row[j]) + 1);
            diagonal = above;
        }
    }
    row[b.len()]
}

fn suggest_flag(flag: &str) -> Option<&'static str> {
    if flag.len() > 32 {
        return None;
    }
    LONG_FLAGS
        .iter()
        .map(|known| (edit_distance(flag, known), *known))
        .min()
        .filter(|(distance, _)| (1..=2).contains(distance))
        .map(|(_, known)| known)
}

/// Expand `--flag=value` and the `-y`/`-n` aliases. Operands of value flags
/// and everything after `--` pass through untouched.
fn expand_console_args(args: Vec<OsString>) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len());
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--") => {
                out.push(arg);
                out.extend(iter);
                break;
            }
            Some("-y") => out.push("--yes".into()),
            Some("-n") => out.push("--dry-run".into()),
            Some(flag) if flag == "--color" || flag_requires_value(flag) => {
                out.push(arg);
                out.extend(iter.next());
            }
            Some(text) => match text.split_once('=') {
                Some((flag, value))
                    if flag.starts_with("--")
                        && (matches!(flag, "--color" | "--journal")
                            || flag_requires_value(flag)) =>
                {
                    out.extend([flag.into(), value.into()]);
                }
                _ => out.push(arg),
            },
            None => out.push(arg),
        }
    }
    out
}

// Console-only options must not change the Explorer worker's grammar.
pub fn parse_console(
    args: impl IntoIterator<Item = OsString>,
    console: &mut Console,
) -> io::Result<CliAction> {
    let args = expand_console_args(crate::batch::checked_arguments(args)?);
    // Recognize output preferences even on a subsequent syntax error. Never
    // interpret an operand or anything after the literal-path delimiter.
    let mut scan = args.iter();
    while let Some(arg) = scan.next() {
        match arg.to_str() {
            Some("--") => break,
            Some("--json") => console.json = true,
            Some("--json-stream") => console.json_stream = true,
            Some("--stdin0") => console.stdin0 = true,
            Some("--paths-json") => console.paths_json = true,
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
    if console.json
        && !matches!(
            action,
            CliAction::Run(_) | CliAction::ShowJournal(_) | CliAction::Schema | CliAction::Sweep(_)
        )
    {
        return Err(conflict(
            "--json is for preview, execution, --journal, --schema/--help, and sweep only",
        ));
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

fn parse_sweep_min_age_days(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed
        .strip_suffix('d')
        .or_else(|| trimmed.strip_suffix('D'))
        .unwrap_or(trimmed);
    digits.parse::<u64>().ok()
}

fn parse_sweep_sort(s: &str) -> Option<crate::sweep::SweepSort> {
    match s.trim().to_ascii_lowercase().as_str() {
        "size" | "size-desc" | "size_desc" => Some(crate::sweep::SweepSort::SizeDesc),
        "age" | "age-desc" | "age_desc" => Some(crate::sweep::SweepSort::AgeDesc),
        "path" | "path-asc" | "path_asc" => Some(crate::sweep::SweepSort::PathAsc),
        _ => None,
    }
}

fn parse_sweep(
    mut iter: std::vec::IntoIter<OsString>,
    console: Option<&Console>,
) -> io::Result<CliAction> {
    let mut root: Option<PathBuf> = None;
    let mut min_age_days: Option<u64> = None;
    let mut kinds: Vec<String> = Vec::new();
    let mut sort = crate::sweep::SweepSort::default();
    let mut json = console.is_some_and(|c| c.json);
    let mut force = false;
    let mut dry_run = false;
    let mut impact = crate::parallelism::Impact::default();
    let mut threads: Option<usize> = None;
    let mut no_journal = false;
    let mut flags_done = false;

    while let Some(arg) = iter.next() {
        if flags_done {
            if root.is_some() {
                return Err(invalid("sweep accepts a single root directory path"));
            }
            root = Some(PathBuf::from(arg));
            continue;
        }
        match arg.to_str() {
            Some("--") => flags_done = true,
            Some("--help") | Some("-h") => {
                if json {
                    return Ok(CliAction::Schema);
                }
                return Ok(CliAction::PrintHelp);
            }
            Some("--json") => json = true,
            Some("--yes") | Some("--force") => force = true,
            Some("--dry-run") => dry_run = true,
            Some("--no-journal") => no_journal = true,
            Some("--quiet" | "-q" | "--no-color") if console.is_some() => (),
            Some("--color") if console.is_some() => {
                if !matches!(
                    iter.next().as_deref().and_then(|v| v.to_str()),
                    Some("auto" | "always" | "never")
                ) {
                    return Err(invalid("--color requires auto, always or never"));
                }
            }
            Some(flag @ ("--min-age" | "--min-age-days")) => {
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value(format!("{flag} requires a number of days")))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid(format!("{flag} must be valid UTF-8")))?;
                min_age_days = Some(parse_sweep_min_age_days(s).ok_or_else(|| {
                    invalid(format!(
                        "{flag} must be a non-negative integer number of days (e.g. 30 or 30d), got '{s}'"
                    ))
                })?);
            }
            Some("--kind") => {
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--kind requires an artifact kind"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--kind must be valid UTF-8"))?;
                if s.is_empty() || s.starts_with('-') {
                    return Err(invalid(
                        "--kind requires a non-empty artifact kind (e.g. rust-target, node-modules)",
                    ));
                }
                let mut added = false;
                for part in s.split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        kinds.push(trimmed.to_ascii_lowercase());
                        added = true;
                    }
                }
                if !added {
                    return Err(invalid("--kind requires at least one artifact kind"));
                }
            }
            Some("--sort") => {
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--sort requires size, age, or path"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--sort must be valid UTF-8"))?;
                sort = parse_sweep_sort(s).ok_or_else(|| {
                    invalid(format!("--sort must be one of: size, age, path, got '{s}'"))
                })?;
            }
            Some("--impact") => {
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--impact requires low, balanced, or fast"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--impact must be valid UTF-8"))?;
                impact = crate::parallelism::Impact::parse(s)
                    .ok_or_else(|| invalid("--impact must be one of: low, balanced, fast"))?;
            }
            Some("--threads") | Some("-j") => {
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--threads requires a value"))?;
                let parsed = value.to_str().and_then(|s| s.parse::<usize>().ok());
                let count = parsed
                    .filter(|v| *v > 0)
                    .ok_or_else(|| invalid("--threads must be a positive integer"))?;
                if count > MAX_THREADS {
                    return Err(invalid(format!("--threads must be <= {MAX_THREADS}")));
                }
                threads = Some(count);
            }
            _ => {
                if arg
                    .to_str()
                    .is_some_and(|s| s.len() > 1 && s.starts_with('-'))
                {
                    let flag = arg.to_string_lossy();
                    let hint = suggest_flag(&flag)
                        .map(|known| format!("did you mean {known}? "))
                        .unwrap_or_default();
                    return Err(cli_err(
                        "UNKNOWN_FLAG",
                        format!(
                            "unknown flag: {flag} ({hint}use `--` before paths that start with '-')"
                        ),
                        Some("Run 'zap --help' to list valid flags, or put '--' before paths starting with '-'."),
                    ));
                }
                if root.is_some() {
                    return Err(invalid("sweep accepts a single root directory path"));
                }
                root = Some(PathBuf::from(arg));
            }
        }
    }

    let root = root.ok_or_else(|| missing_paths("sweep requires a root directory path"))?;
    Ok(CliAction::Sweep(SweepCliOptions {
        root,
        min_age_days,
        kinds,
        sort,
        json,
        force,
        dry_run,
        impact,
        threads,
        no_journal,
    }))
}

fn parse_inner(
    args: impl IntoIterator<Item = OsString>,
    console: Option<&Console>,
) -> io::Result<CliAction> {
    let mut stdin0 = false;
    let mut paths_json = false;
    enum Selection {
        Path(PathBuf),
        Manifest { path: PathBuf, consume: bool },
    }
    let mut dry_run = false;
    let mut force = false;
    let mut batch = false;
    let mut silent = false;
    let mut shred = false;
    let mut shred_passes = crate::shred::DEFAULT_SHRED_PASSES;
    let mut shred_passes_set = false;
    let mut only_empty = false;
    let mut recycle = false;
    let mut contents_only = false;
    let mut prune_empty = false;
    let mut instant_vacate = false;
    let mut quarantine = false;
    let mut git_ignored = false;
    let mut keep_secrets = true;
    let mut recipe: Option<String> = None;
    let mut schedule_reboot = false;
    let mut interactive = false;
    let mut max_files: Option<u64> = None;
    let mut max_bytes: Option<u64> = None;
    let mut expect_plan: Option<String> = None;
    let mut max_errors: Option<usize> = None;
    let mut summary_only = false;
    let mut json_stream = false;
    let mut no_size_preview = false;
    let mut no_journal = false;
    let mut threads = None;
    let mut impact = None;
    let mut selection = Vec::new();
    let mut filter_includes: Vec<Pattern> = Vec::new();
    let mut filter_excludes: Vec<Pattern> = Vec::new();
    let mut min_size: Option<u64> = None;
    let mut max_size: Option<u64> = None;
    let mut newer_than: Option<std::time::SystemTime> = None;
    let mut older_than: Option<std::time::SystemTime> = None;
    let mut newer_than_spec: Option<String> = None;
    let mut older_than_spec: Option<String> = None;
    let mut iter = crate::batch::checked_arguments(args)?.into_iter();
    let mut flags_done = false;
    let mut seen_non_console_token = false;

    while let Some(arg) = iter.next() {
        if flags_done {
            selection.push(Selection::Path(PathBuf::from(arg)));
            continue;
        }
        if !seen_non_console_token && arg.to_str() == Some("sweep") {
            return parse_sweep(iter, console);
        }
        match arg.to_str() {
            Some("--") => {
                seen_non_console_token = true;
                flags_done = true;
            }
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
            Some("--stdin0") if console.is_some() => {
                seen_non_console_token = true;
                stdin0 = true;
            }
            Some("--paths-json") => {
                seen_non_console_token = true;
                paths_json = true;
            }
            Some("--json-stream") => {
                seen_non_console_token = true;
                json_stream = true;
            }
            Some("--summary-only") => {
                seen_non_console_token = true;
                summary_only = true;
            }
            Some("--dry-run") => {
                seen_non_console_token = true;
                dry_run = true;
            }
            Some("--batch") => {
                seen_non_console_token = true;
                batch = true;
            }
            Some("--silent") => {
                seen_non_console_token = true;
                silent = true;
            }
            Some("--shred") => {
                seen_non_console_token = true;
                shred = true;
            }
            Some("--shred-passes") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--shred-passes requires an integer (1-35)"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--shred-passes must be valid UTF-8"))?;
                let n = s.parse::<usize>().ok().filter(|&v| {
                    (crate::shred::MIN_SHRED_PASSES..=crate::shred::MAX_SHRED_PASSES).contains(&v)
                });
                shred_passes = n.ok_or_else(|| {
                    invalid(format!(
                        "--shred-passes must be an integer between {} and {}, got '{s}'",
                        crate::shred::MIN_SHRED_PASSES,
                        crate::shred::MAX_SHRED_PASSES
                    ))
                })?;
                shred_passes_set = true;
            }
            Some("--only-empty") => {
                seen_non_console_token = true;
                only_empty = true;
            }
            Some("--recycle") => {
                seen_non_console_token = true;
                recycle = true;
            }
            Some("--contents-only") => {
                seen_non_console_token = true;
                contents_only = true;
            }
            Some("--prune-empty") => {
                seen_non_console_token = true;
                prune_empty = true;
            }
            Some("--instant-vacate") => {
                seen_non_console_token = true;
                instant_vacate = true;
            }
            Some("--quarantine") => {
                seen_non_console_token = true;
                quarantine = true;
            }
            Some("--git-ignored") => {
                seen_non_console_token = true;
                git_ignored = true;
            }
            Some("--keep-secrets") => {
                seen_non_console_token = true;
                keep_secrets = true;
            }
            Some("--no-keep-secrets") => {
                seen_non_console_token = true;
                keep_secrets = false;
            }
            Some("--recipe") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--recipe requires a recipe name"))?;
                let name = value
                    .to_str()
                    .ok_or_else(|| invalid("--recipe name must be valid UTF-8"))?;
                if name.is_empty() || name.starts_with('-') {
                    return Err(invalid("--recipe requires a non-empty recipe name"));
                }
                recipe = Some(name.to_owned());
            }
            Some("--schedule-reboot") => {
                seen_non_console_token = true;
                schedule_reboot = true;
            }
            Some("--interactive") | Some("-i") => {
                seen_non_console_token = true;
                interactive = true;
            }
            Some("--max-files") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--max-files requires a non-negative integer"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--max-files must be valid UTF-8"))?;
                max_files = Some(s.parse::<u64>().map_err(|_| {
                    invalid(format!(
                        "--max-files must be a non-negative integer, got '{s}'"
                    ))
                })?);
            }
            Some("--max-bytes") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--max-bytes requires a byte count"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--max-bytes must be valid UTF-8"))?;
                max_bytes = Some(parse_byte_size(s).ok_or_else(|| {
                    invalid(format!(
                        "--max-bytes must be a byte count like 1048576, 512KB, or 1.5GB, got '{s}'"
                    ))
                })?);
            }
            Some("--expect-plan") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--expect-plan requires a plan digest"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--expect-plan must be valid UTF-8"))?;
                if s.is_empty() || s.starts_with('-') {
                    return Err(invalid("--expect-plan requires a non-empty plan digest"));
                }
                expect_plan = Some(s.to_owned());
            }
            Some("--max-errors") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--max-errors requires a non-negative integer"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--max-errors must be valid UTF-8"))?;
                max_errors = Some(s.parse::<usize>().map_err(|_| {
                    invalid(format!(
                        "--max-errors must be a non-negative integer, got '{s}'"
                    ))
                })?);
            }
            Some("--no-size-preview") => {
                seen_non_console_token = true;
                no_size_preview = true;
            }
            Some("--no-journal") => {
                seen_non_console_token = true;
                no_journal = true;
            }
            Some(flag @ ("--paths-file" | "--consume-paths-file")) => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value(format!("{flag} requires a file path")))?;
                if value.as_encoded_bytes().starts_with(b"-") {
                    return Err(invalid("expected a manifest path, not an option"));
                }
                selection.push(Selection::Manifest {
                    path: PathBuf::from(value),
                    consume: flag == "--consume-paths-file",
                });
            }
            Some("--force") | Some("--yes") => {
                seen_non_console_token = true;
                force = true;
            }
            Some("--impact") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--impact requires low, balanced, or fast"))?;
                let value = value
                    .to_str()
                    .ok_or_else(|| invalid("--impact must be valid UTF-8"))?;
                impact = Some(
                    crate::parallelism::Impact::parse(value)
                        .ok_or_else(|| invalid("--impact must be one of: low, balanced, fast"))?,
                );
            }
            Some("--threads") | Some("-j") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--threads requires a value"))?;
                let parsed = value.to_str().and_then(|s| s.parse::<usize>().ok());
                let count = parsed
                    .filter(|v| *v > 0)
                    .ok_or_else(|| invalid("--threads must be a positive integer"))?;
                if count > MAX_THREADS {
                    return Err(invalid(format!("--threads must be <= {MAX_THREADS}")));
                }
                threads = Some(count);
            }
            Some("--help") | Some("-h") => {
                if console.is_some_and(|c| c.json) {
                    return Ok(CliAction::Schema);
                }
                return Ok(CliAction::PrintHelp);
            }
            Some("--schema") => return Ok(CliAction::Schema),
            Some("--print-skill") => return Ok(CliAction::PrintSkill),
            Some("--mcp") => return Ok(CliAction::Mcp),
            Some("--completions") => {
                let value = iter.next().ok_or_else(|| {
                    missing_value("--completions requires a shell: powershell, bash, zsh, or fish")
                })?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--completions shell must be valid UTF-8"))?;
                let shell = crate::completions::ShellKind::parse(s).ok_or_else(|| {
                    invalid(format!(
                        "--completions must be one of: powershell, bash, zsh, fish, got '{s}'"
                    ))
                })?;
                return Ok(CliAction::Completions(shell));
            }
            Some("--version") | Some("-V") => return Ok(CliAction::PrintVersion),
            Some("--journal") => {
                // Optional count is the only operand of this action.
                let mut count = DEFAULT_JOURNAL_ENTRIES;
                let mut iter = iter.filter(|arg| {
                    console.is_none()
                        || !matches!(
                            arg.to_str(),
                            Some("--json" | "--quiet" | "-q" | "--no-color")
                        )
                });
                if let Some(next) = iter.next() {
                    match next.to_str().and_then(|s| s.parse::<usize>().ok()) {
                        Some(n) if n > 0 => count = n,
                        _ => {
                            return Err(invalid("--journal takes an optional positive entry count"))
                        }
                    }
                }
                if iter.next().is_some() {
                    return Err(invalid("--journal does not accept additional arguments"));
                }
                return Ok(CliAction::ShowJournal(count));
            }
            Some("--exclude") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--exclude requires a glob pattern"))?;
                let pat_str = value
                    .to_str()
                    .ok_or_else(|| invalid("--exclude pattern must be valid UTF-8"))?;
                if pat_str.starts_with('-') || pat_str.eq_ignore_ascii_case("/Embedding") {
                    return Err(invalid(
                        "expected a glob, not an option; use [-] for a literal leading dash",
                    ));
                }
                let pattern = crate::filter::compile_pattern(pat_str)
                    .map_err(|e| invalid(format!("invalid glob pattern: {e}")))?;
                filter_excludes.push(pattern);
            }
            Some("--include") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--include requires a glob pattern"))?;
                let pat_str = value
                    .to_str()
                    .ok_or_else(|| invalid("--include pattern must be valid UTF-8"))?;
                if pat_str.starts_with('-') || pat_str.eq_ignore_ascii_case("/Embedding") {
                    return Err(invalid(
                        "expected a glob, not an option; use [-] for a literal leading dash",
                    ));
                }
                let pattern = crate::filter::compile_pattern(pat_str)
                    .map_err(|e| invalid(format!("invalid glob pattern: {e}")))?;
                filter_includes.push(pattern);
            }
            Some("--min-size") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--min-size requires a byte count"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--min-size must be valid UTF-8"))?;
                min_size = Some(parse_byte_size(s).ok_or_else(|| {
                    invalid(format!(
                        "--min-size must be a byte count like 1048576, 512KB, or 1.5GB, got '{s}'"
                    ))
                })?);
            }
            Some("--max-size") => {
                seen_non_console_token = true;
                let value = iter
                    .next()
                    .ok_or_else(|| missing_value("--max-size requires a byte count"))?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--max-size must be valid UTF-8"))?;
                max_size = Some(parse_byte_size(s).ok_or_else(|| {
                    invalid(format!(
                        "--max-size must be a byte count like 1048576, 512KB, or 1.5GB, got '{s}'"
                    ))
                })?);
            }
            Some("--newer-than") => {
                seen_non_console_token = true;
                let value = iter.next().ok_or_else(|| {
                    missing_value("--newer-than requires a date/time or age (e.g. 30d)")
                })?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--newer-than must be valid UTF-8"))?;
                newer_than = Some(parse_time_spec(s)?);
                newer_than_spec = Some(s.to_owned());
            }
            Some("--older-than") => {
                seen_non_console_token = true;
                let value = iter.next().ok_or_else(|| {
                    missing_value("--older-than requires a date/time or age (e.g. 30d)")
                })?;
                let s = value
                    .to_str()
                    .ok_or_else(|| invalid("--older-than must be valid UTF-8"))?;
                older_than = Some(parse_time_spec(s)?);
                older_than_spec = Some(s.to_owned());
            }
            _ => {
                seen_non_console_token = true;
                // Reject anything that looks like a flag (long or short).
                // Paths that genuinely start with '-' can be passed after `--`.
                if arg
                    .to_str()
                    .is_some_and(|s| s.len() > 1 && s.starts_with('-'))
                {
                    let flag = arg.to_string_lossy();
                    let hint = suggest_flag(&flag)
                        .map(|known| format!("did you mean {known}? "))
                        .unwrap_or_default();
                    return Err(cli_err(
                        "UNKNOWN_FLAG",
                        format!(
                            "unknown flag: {flag} ({hint}use `--` before paths that start with '-')"
                        ),
                        Some("Run 'zap --help' to list valid flags, or put '--' before paths starting with '-'."),
                    ));
                }
                selection.push(Selection::Path(PathBuf::from(arg)))
            }
        }
    }

    let json = console.is_some_and(|c| c.json);
    if (json || json_stream) && batch {
        return Err(conflict("--json cannot be combined with --batch"));
    }
    if interactive && (json || json_stream) {
        return Err(conflict(
            "--interactive cannot be combined with --json or --json-stream",
        ));
    }
    if interactive && (batch || silent || console.is_some_and(|c| c.quiet)) {
        return Err(conflict(
            "--interactive cannot be combined with --batch, --quiet, or --silent",
        ));
    }
    if stdin0 && paths_json {
        return Err(conflict("--stdin0 and --paths-json are mutually exclusive"));
    }
    if stdin0 && (batch || !selection.is_empty()) {
        return Err(conflict(
            "--stdin0 must be the only path source and cannot use --batch",
        ));
    }
    if paths_json && (batch || !selection.is_empty()) {
        return Err(conflict(
            "--paths-json must be the only path source and cannot use --batch",
        ));
    }
    if (stdin0 || paths_json || json || json_stream || console.is_some_and(|c| c.quiet))
        && !dry_run
        && !force
    {
        return Err(noninteractive_required(
            "noninteractive mode requires --dry-run, --yes or --force",
        ));
    }
    silent |= json || json_stream;

    if shred_passes_set && !shred {
        return Err(conflict("--shred-passes requires --shred"));
    }

    if shred && recycle {
        return Err(conflict(
            "--shred and --recycle are mutually exclusive (shredded files cannot be restored from the Recycle Bin)",
        ));
    }

    if recycle && only_empty {
        return Err(conflict(
            "--recycle and --only-empty are mutually exclusive (an empty directory has no content to recover)",
        ));
    }

    if quarantine && recycle {
        return Err(conflict(
            "--quarantine and --recycle are mutually exclusive",
        ));
    }
    if quarantine && shred {
        return Err(conflict("--quarantine and --shred are mutually exclusive"));
    }
    if quarantine && only_empty {
        return Err(conflict(
            "--quarantine and --only-empty are mutually exclusive",
        ));
    }
    if quarantine && instant_vacate {
        return Err(conflict(
            "--quarantine and --instant-vacate are mutually exclusive",
        ));
    }

    if contents_only && recycle {
        return Err(conflict(
            "--contents-only and --recycle are mutually exclusive",
        ));
    }
    if contents_only && only_empty {
        return Err(conflict(
            "--contents-only and --only-empty are mutually exclusive",
        ));
    }
    if contents_only && instant_vacate {
        return Err(conflict(
            "--contents-only and --instant-vacate are mutually exclusive",
        ));
    }

    if git_ignored && only_empty {
        return Err(conflict(
            "--git-ignored and --only-empty are mutually exclusive",
        ));
    }
    if git_ignored && recipe.is_some() {
        return Err(conflict(
            "--git-ignored and --recipe are mutually exclusive",
        ));
    }

    if let (Some(min), Some(max)) = (min_size, max_size) {
        if min > max {
            return Err(conflict("--min-size cannot be greater than --max-size"));
        }
    }

    if (recycle || only_empty)
        && (!filter_includes.is_empty()
            || !filter_excludes.is_empty()
            || min_size.is_some()
            || max_size.is_some()
            || newer_than.is_some()
            || older_than.is_some())
    {
        return Err(conflict(if recycle {
            "--recycle cannot be combined with filters: the Recycle Bin move always takes the whole item"
        } else {
            "--only-empty cannot be combined with filters"
        }));
    }

    if git_ignored && selection.is_empty() && !stdin0 && !paths_json {
        return Err(missing_paths(
            "--git-ignored requires a repository root path",
        ));
    }

    let allow_empty_paths = recipe.is_some() || paths_json;
    if selection.is_empty() && !stdin0 && !allow_empty_paths {
        return Err(missing_paths("please provide one or more paths"));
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
    if paths.is_empty() && !allow_empty_paths {
        return Err(missing_paths("please provide one or more paths"));
    }
    if !dry_run && !consumed.is_empty() {
        if !force {
            return Err(noninteractive_required(
                "--consume-paths-file requires --yes or --force; use --paths-file for interactive confirmation",
            ));
        }
        for (manifest, range) in consumed {
            crate::batch::consume_manifest(&manifest, &paths[range])?;
        }
    }
    // "link/" would open the directory behind the link instead of the link.
    #[cfg(unix)]
    for path in &mut paths {
        if path.as_os_str().as_encoded_bytes().ends_with(b"/") {
            *path = path.components().collect();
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
            max_size,
            newer_than,
            older_than,
        },
        shred,
        shred_passes,
        only_empty,
        recycle,
        contents_only,
        prune_empty,
        instant_vacate,
        quarantine,
        git_ignored,
        keep_secrets,
        recipe,
        schedule_reboot,
        interactive,
        max_files,
        max_bytes,
        expect_plan,
        max_errors,
        summary_only,
        json_stream,
        paths_json,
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
            .ok_or_else(|| invalid("duration too large")),
        Err(e) => Err(invalid(format!(
            "invalid date/time or duration: {e} (expected RFC 3339 like 2026-01-01T00:00:00Z or an age like 30d, 12h)"
        ))),
    }
}

pub fn help_text() -> String {
    format!(
        "\
Usage: zap [FLAGS] [OPTIONS] [--] <path>...
       zap sweep <root> [OPTIONS]
       zap --help | --schema | --print-skill | --version

Without --yes, zap shows a preview and asks for confirmation.
Values may also be written as --option=value.

Safe / Read-Only:
  --dry-run, -n             Preview what would be deleted without removing anything
  --journal [N]             Show the N most recent journal entries (default {DEFAULT_JOURNAL_ENTRIES}) and exit
  --schema                  Print machine-readable CLI/JSON schema (same as --help --json)
  --print-skill             Print the built-in AI agent SKILL.md protocol and exit
  --completions SHELL       Print shell completions (powershell, bash, zsh, fish) and exit
  --help, -h                Show this help text (with --json, prints schema)
  --version, -V             Show version and exit

Deletion Modes:
  --yes, -y, --force        Delete without interactive confirmation
  --recycle                 Move to Recycle Bin instead of permanent delete
  --shred                   Overwrite files with random data before deleting
  --shred-passes N          Number of shred overwrite passes (1-35, default 3; requires --shred)
  --contents-only           Empty target directories while keeping the root directory itself
  --only-empty              Only delete directories that are already empty
  --prune-empty             Remove empty parent directories left behind after filtered deletion
  --instant-vacate          Rename directory out of the way immediately, then delete in background
  --quarantine              Stage targets in quarantine instead of immediate permanent deletion
  --git-ignored             Delete Git-ignored files inside a repository root
  --keep-secrets            Protect secret files (.env, *.key, *.pem) in --git-ignored (default)
  --no-keep-secrets         Allow --git-ignored to delete secret files as well
  --recipe NAME             Run a named cleanup recipe from recipes.ini (paths optional)
  --schedule-reboot         Schedule locked files for deletion on next Windows reboot
  --interactive, -i         Prompt interactively for each target

Filters:
  --include GLOB            Only delete paths matching glob pattern (repeatable)
  --exclude GLOB            Skip matching paths (repeatable; plain name matches at any depth,
                            patterns with / or \\ match relative paths; empty pattern is rejected)
  --min-size SIZE           Only delete files >= SIZE (bytes, or 512KB/10MB/1.5GB; files only)
  --max-size SIZE           Only delete files <= SIZE (bytes, or 512KB/10MB/1.5GB; files only)
  --older-than WHEN         Only delete entries older than WHEN (e.g. 12h, 30d, 2026-01-01T00:00:00Z)
  --newer-than WHEN         Only delete entries newer than WHEN (e.g. 12h, 30d, 2026-01-01T00:00:00Z)

Automation & AI Agents:
  --json                    Emit one JSON document on stdout (preview, execution, --journal, sweep)
  --json-stream             Emit newline-delimited JSON progress/result events (NDJSON)
  --summary-only            Omit per-path entries and emit aggregate totals only
  --max-errors N            Abort after N errors
  --max-files N             Refuse execution if preview exceeds N files
  --max-bytes SIZE          Refuse execution if preview exceeds SIZE bytes
  --expect-plan DIGEST      Refuse execution unless plan digest matches prior --dry-run --json
  --paths-json              Read target paths as a JSON array from stdin
  --stdin0                  Read NUL-terminated paths from stdin, never flags
  --paths-file FILE         Read target paths from a UTF-16LE/UTF-8 manifest file
  --mcp                     Start stdio Model Context Protocol (MCP) server
  Exit codes: 0 success, 1 failure; JSON also 2 input, 3 refusal, 4 cancellation

Subcommands:
  sweep <root>              Scan developer build/dependency artifacts under <root>
    --min-age DAYS          Only include projects older than DAYS (e.g. 30 or 30d)
    --kind KIND             Filter by artifact kind (repeatable or comma-separated)
    --sort ORDER            Sort results by size (default), age, or path
    --json / --dry-run / --yes / --impact / --threads / --no-journal

Performance & Output:
  --threads N, -j N         Use N worker threads (1-{MAX_THREADS})
  --impact PROFILE          System load profile: low, balanced (default), or fast
  --quiet, -q               Suppress human output except errors
  --silent                  Suppress progress and summaries (keeps explicit previews)
  --color MODE              auto (default), always, never; --no-color means never
  --no-size-preview         Skip size calculation in interactive confirmation preview
  --no-journal              Do not record this run in the operation journal
  --                        Treat all remaining arguments as literal paths

Agent Safety Protocol:
  1. Always put `--` before target paths so filenames starting with `-` are never parsed as flags.
  2. Run `zap --dry-run --json -- <path>...` first; inspect `would_refuse`, `results[].protected`,
     and `stats` (plus `plan_digest` when binding execution with `--expect-plan`).
  3. Execute with `zap --yes --json --expect-plan <digest> -- <path>...` and check `exit_code`.
  4. Audit with `zap --journal 5 --json` if needed.

Examples:
  zap --dry-run -- ./node_modules
  zap --json --dry-run -- ./build
  zap --json --yes --max-files 5000 --max-bytes 2GB -- ./build
  zap --yes --contents-only --prune-empty --older-than 30d -- ./logs
  zap --yes --exclude \"*.log\" --min-size 10MB --max-size 1GB -- ./project
  zap --yes --shred --shred-passes 7 -- ./secret-files
  zap sweep ./projects --min-age 30d --sort size --json
"
    )
}

pub fn print_help() {
    print!("{}", help_text());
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

    fn console_parse(args: &[&str]) -> io::Result<CliAction> {
        parse_console(args.iter().map(OsString::from), &mut Console::default())
    }

    #[test]
    fn console_accepts_equals_values_and_short_aliases() {
        let CliAction::Run(options) =
            console_parse(&["-y", "--threads=3", "--include=a=b", "x"]).unwrap()
        else {
            panic!("expected run action");
        };
        assert!(!options.needs_confirm && !options.dry_run);
        assert_eq!(options.threads, Some(3));
        assert_eq!(options.filter.includes[0].as_str(), "a=b");
        let CliAction::Run(options) = console_parse(&["-n", "x"]).unwrap() else {
            panic!("expected run action");
        };
        assert!(options.dry_run);
    }

    #[test]
    fn console_expansion_never_rewrites_operands_or_literal_paths() {
        let CliAction::Run(options) =
            console_parse(&["--dry-run", "a=b", "--", "-y", "--threads=3"]).unwrap()
        else {
            panic!("expected run action");
        };
        assert!(options.dry_run && options.threads.is_none());
        assert_eq!(
            options.paths,
            ["a=b", "-y", "--threads=3"].map(PathBuf::from)
        );
        assert!(console_parse(&["--yes", "--include", "-n", "x"]).is_err());
        assert!(console_parse(&["--yes=no", "x"]).is_err());
        assert!(parse_args(["-y", "x"].map(OsString::from)).is_err());
    }

    #[test]
    fn unknown_flags_suggest_the_closest_option() {
        let message = |flag| console_parse(&[flag, "x"]).unwrap_err().to_string();
        assert!(message("--dryrun").contains("did you mean --dry-run?"));
        assert!(message("--recyle").contains("did you mean --recycle?"));
        assert!(!message("--something-else").contains("did you mean"));
    }

    #[test]
    fn journal_accepts_json_in_any_position() {
        for args in [
            &["--json", "--journal", "5"][..],
            &["--journal", "--json", "5"],
            &["--journal=5", "--json"],
            &["--journal", "5", "--quiet"],
        ] {
            assert!(matches!(
                console_parse(args).unwrap(),
                CliAction::ShowJournal(5)
            ));
        }
        assert!(console_parse(&["--journal", "5", "--yes"]).is_err());
    }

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

    #[test]
    fn test_parse_max_size_and_range_conflict() {
        let CliAction::Run(opts) =
            console_parse(&["--yes", "--min-size=1KB", "--max-size=10MB", "folder"]).unwrap()
        else {
            panic!("expected run action");
        };
        assert_eq!(opts.filter.min_size, Some(1024));
        assert_eq!(opts.filter.max_size, Some(10 * 1024 * 1024));

        let err = console_parse(&["--yes", "--min-size", "10MB", "--max-size", "1KB", "folder"])
            .unwrap_err();
        assert_eq!(error_code_for(&err), "CONFLICTING_FLAGS");
        assert!(hint_for(&err).is_some());

        // --recycle and --only-empty reject --max-size too
        assert!(console_parse(&["--recycle", "--max-size", "1MB", "folder"]).is_err());
        assert!(console_parse(&["--only-empty", "--max-size", "1MB", "folder"]).is_err());
    }

    #[test]
    fn test_empty_exclude_and_include_rejected() {
        let err = console_parse(&["--yes", "--exclude=", "folder"]).unwrap_err();
        assert_eq!(error_code_for(&err), "INVALID_ARGUMENT");
        assert!(console_parse(&["--yes", "--exclude", "", "folder"]).is_err());
        assert!(console_parse(&["--yes", "--include=", "folder"]).is_err());
    }

    #[test]
    fn test_schema_help_json_print_skill_mcp_completions() {
        assert!(matches!(
            console_parse(&["--schema"]).unwrap(),
            CliAction::Schema
        ));
        assert!(matches!(
            console_parse(&["--help", "--json"]).unwrap(),
            CliAction::Schema
        ));
        assert!(matches!(
            console_parse(&["--json", "--help"]).unwrap(),
            CliAction::Schema
        ));
        assert!(matches!(
            console_parse(&["--help"]).unwrap(),
            CliAction::PrintHelp
        ));
        assert!(matches!(
            console_parse(&["--print-skill"]).unwrap(),
            CliAction::PrintSkill
        ));
        assert!(matches!(console_parse(&["--mcp"]).unwrap(), CliAction::Mcp));

        for shell in ["powershell", "bash", "zsh", "fish"] {
            let expected = crate::completions::ShellKind::parse(shell).unwrap();
            match console_parse(&["--completions", shell]).unwrap() {
                CliAction::Completions(actual) => assert_eq!(actual, expected),
                other => panic!("expected Completions({shell}), got {other:?}"),
            }
            match console_parse(&[&format!("--completions={shell}")]).unwrap() {
                CliAction::Completions(actual) => assert_eq!(actual, expected),
                other => panic!("expected Completions({shell}), got {other:?}"),
            }
        }
        let err = console_parse(&["--completions", "cmd"]).unwrap_err();
        assert_eq!(error_code_for(&err), "INVALID_ARGUMENT");
        let err = console_parse(&["--completions"]).unwrap_err();
        assert_eq!(error_code_for(&err), "MISSING_VALUE");
    }

    #[test]
    fn test_new_deletion_mode_and_agent_flags() {
        let CliAction::Run(opts) = console_parse(&[
            "--yes",
            "--contents-only",
            "--prune-empty",
            "--schedule-reboot",
            "--max-files=100",
            "--max-bytes=50MB",
            "--expect-plan=abc123",
            "--max-errors=5",
            "--summary-only",
            "--json-stream",
            "target",
        ])
        .unwrap() else {
            panic!("expected run action");
        };
        assert!(opts.contents_only);
        assert!(opts.prune_empty);
        assert!(opts.schedule_reboot);
        assert_eq!(opts.max_files, Some(100));
        assert_eq!(opts.max_bytes, Some(50 * 1024 * 1024));
        assert_eq!(opts.expect_plan.as_deref(), Some("abc123"));
        assert_eq!(opts.max_errors, Some(5));
        assert!(opts.summary_only);
        assert!(opts.json_stream);
        assert!(opts.keep_secrets);
        assert_eq!(opts.shred_passes, crate::shred::DEFAULT_SHRED_PASSES);

        // --max-files 0 is allowed
        let CliAction::Run(opts) =
            console_parse(&["--dry-run", "--max-files", "0", "target"]).unwrap()
        else {
            panic!("expected run action");
        };
        assert_eq!(opts.max_files, Some(0));

        // --shred-passes validation
        let CliAction::Run(opts) =
            console_parse(&["--yes", "--shred", "--shred-passes", "7", "target"]).unwrap()
        else {
            panic!("expected run action");
        };
        assert!(opts.shred);
        assert_eq!(opts.shred_passes, 7);
        assert!(console_parse(&["--yes", "--shred", "--shred-passes", "0", "target"]).is_err());
        assert!(console_parse(&["--yes", "--shred", "--shred-passes", "36", "target"]).is_err());
        let err = console_parse(&["--yes", "--shred-passes", "5", "target"]).unwrap_err();
        assert_eq!(error_code_for(&err), "CONFLICTING_FLAGS");

        // --git-ignored and --no-keep-secrets
        let CliAction::Run(opts) =
            console_parse(&["--yes", "--git-ignored", "--no-keep-secrets", "repo"]).unwrap()
        else {
            panic!("expected run action");
        };
        assert!(opts.git_ignored);
        assert!(!opts.keep_secrets);

        // --recipe allows empty positional paths
        let CliAction::Run(opts) = console_parse(&["--yes", "--recipe", "dev-caches"]).unwrap()
        else {
            panic!("expected run action");
        };
        assert_eq!(opts.recipe.as_deref(), Some("dev-caches"));
        assert!(opts.paths.is_empty());

        // --paths-json allows empty positional paths with --yes or --dry-run
        let CliAction::Run(opts) = console_parse(&["--dry-run", "--paths-json"]).unwrap() else {
            panic!("expected run action");
        };
        assert!(opts.paths_json);
        assert!(opts.paths.is_empty());

        // --interactive / -i
        let CliAction::Run(opts) = console_parse(&["-i", "target"]).unwrap() else {
            panic!("expected run action");
        };
        assert!(opts.interactive);
    }

    #[test]
    fn test_new_flag_conflicts_and_error_codes() {
        let cases: &[(&[&str], &str)] = &[
            (
                &["--yes", "--quarantine", "--recycle", "x"],
                "CONFLICTING_FLAGS",
            ),
            (
                &["--yes", "--quarantine", "--shred", "x"],
                "CONFLICTING_FLAGS",
            ),
            (
                &["--yes", "--quarantine", "--only-empty", "x"],
                "CONFLICTING_FLAGS",
            ),
            (
                &["--yes", "--quarantine", "--instant-vacate", "x"],
                "CONFLICTING_FLAGS",
            ),
            (
                &["--yes", "--contents-only", "--recycle", "x"],
                "CONFLICTING_FLAGS",
            ),
            (
                &["--yes", "--contents-only", "--only-empty", "x"],
                "CONFLICTING_FLAGS",
            ),
            (
                &["--yes", "--contents-only", "--instant-vacate", "x"],
                "CONFLICTING_FLAGS",
            ),
            (&["--yes", "--json", "-i", "x"], "CONFLICTING_FLAGS"),
            (
                &["--yes", "--json-stream", "--interactive", "x"],
                "CONFLICTING_FLAGS",
            ),
            (&["--yes", "--git-ignored"], "MISSING_PATHS"),
            (&["--yes"], "MISSING_PATHS"),
            (&["--json", "x"], "NONINTERACTIVE_REQUIRED"),
            (&["--paths-json"], "NONINTERACTIVE_REQUIRED"),
            (&["--paths-json", "--dry-run", "x"], "CONFLICTING_FLAGS"),
            (&["--bogus", "x"], "UNKNOWN_FLAG"),
        ];
        for (args, expected_code) in cases {
            let err = console_parse(args).expect_err(&format!("expected error for {args:?}"));
            assert_eq!(
                error_code_for(&err),
                *expected_code,
                "wrong error code for {args:?}: {err}"
            );
            assert!(
                CliError::from_io_error(&err).is_some(),
                "expected CliError payload for {args:?}"
            );
            assert!(hint_for(&err).is_some(), "expected hint for {args:?}");
        }
    }

    #[test]
    fn test_sweep_subcommand_parsing() {
        let CliAction::Sweep(opts) = console_parse(&[
            "sweep",
            "./workspace",
            "--min-age",
            "30d",
            "--kind",
            "rust-target,node-modules",
            "--kind",
            "python-venv",
            "--sort",
            "age",
            "--json",
            "--dry-run",
            "--impact",
            "low",
            "--threads",
            "4",
            "--no-journal",
        ])
        .unwrap() else {
            panic!("expected Sweep action");
        };
        assert_eq!(opts.root, PathBuf::from("./workspace"));
        assert_eq!(opts.min_age_days, Some(30));
        assert_eq!(
            opts.kinds,
            vec!["rust-target", "node-modules", "python-venv"]
        );
        assert_eq!(opts.sort, crate::sweep::SweepSort::AgeDesc);
        assert!(opts.json);
        assert!(opts.dry_run);
        assert!(!opts.force);
        assert_eq!(opts.impact, crate::parallelism::Impact::Low);
        assert_eq!(opts.threads, Some(4));
        assert!(opts.no_journal);

        // --json before sweep works too
        let CliAction::Sweep(opts) =
            console_parse(&["--json", "sweep", "./workspace", "--yes"]).unwrap()
        else {
            panic!("expected Sweep action");
        };
        assert!(opts.json);
        assert!(opts.force);

        // Missing root fails with MISSING_PATHS
        let err = console_parse(&["sweep"]).unwrap_err();
        assert_eq!(error_code_for(&err), "MISSING_PATHS");

        // Folder literally named `sweep` after a deletion flag is still a path
        let CliAction::Run(opts) = console_parse(&["--dry-run", "sweep"]).unwrap() else {
            panic!("expected Run action for literal folder named sweep");
        };
        assert_eq!(opts.paths, vec![PathBuf::from("sweep")]);
    }

    #[test]
    fn test_help_text_contains_required_sections() {
        let text = help_text();
        for needle in [
            "Safe / Read-Only:",
            "Deletion Modes:",
            "Filters:",
            "Automation & AI Agents:",
            "Subcommands:",
            "Agent Safety Protocol:",
            "--schema",
            "--print-skill",
            "--completions",
            "--max-size",
            "--expect-plan",
            "would_refuse",
            "sweep <root>",
        ] {
            assert!(text.contains(needle), "help text missing {needle:?}");
        }
    }
}
