use serde::Serialize;
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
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
#[derive(Serialize)]
struct JournalDocument<'a> {
    version: u8,
    mode: &'static str,
    exit_code: i32,
    journal: std::borrow::Cow<'a, str>,
    entries: Vec<JournalEntry<'a>>,
}
#[derive(Serialize)]
struct JournalEntry<'a> {
    /// "path", or "batch" for the one-line summary of 64 or more roots.
    kind: &'static str,
    time: &'a str,
    action: &'a str,
    status: &'a str,
    error: Option<&'a str>,
    path: &'a str,
}

/// Lines that do not have the four journal fields (a torn write) are omitted.
fn journal_entry(line: &str) -> Option<JournalEntry<'_>> {
    let mut fields = line.splitn(4, '\t');
    let (time, action) = (fields.next()?, fields.next()?);
    let (outcome, path) = (fields.next()?, fields.next()?);
    let (status, error) = match outcome.strip_prefix("error: ") {
        Some(message) => ("failed", Some(message)),
        None if outcome == "ok" => ("succeeded", None),
        None => (outcome, None),
    };
    Some(JournalEntry {
        kind: if path.starts_with("<batch") {
            "batch"
        } else {
            "path"
        },
        time,
        action,
        status,
        error,
        path,
    })
}

pub fn journal(path: &Path, lines: &[String]) -> bool {
    let document = JournalDocument {
        version: 1,
        mode: "journal",
        exit_code: 0,
        journal: path.to_string_lossy(),
        entries: lines
            .iter()
            .filter_map(|line| journal_entry(line))
            .collect(),
    };
    println!(
        "{}",
        serde_json::to_string(&document).expect("serializable journal")
    );
    true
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
            } else if options.recycle {
                delete::preview_recycle(path, true)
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
                Err(err) if zap::messages::is_cancelled(&err.to_string()) => {
                    if code == 0 {
                        code = 4;
                    }
                    Root::new(path, Status::Cancelled, Some(err.to_string()))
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

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmOutcome {
    Confirmed,
    Declined,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReadLineOutcome {
    Line(String),
    Cancelled,
    Eof,
}

#[cfg(windows)]
mod win_console {
    use super::ReadLineOutcome;
    use std::ffi::c_void;
    use std::io::{self, Write};

    #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
    type HANDLE = *mut c_void;

    const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const POLL_INTERVAL_MS: u32 = 50;

    const KEY_EVENT: u16 = 0x0001;
    const VK_BACK: u16 = 0x08;
    const VK_RETURN: u16 = 0x0D;
    const VK_C: u16 = 0x43;
    const LEFT_CTRL_PRESSED: u32 = 0x0008;
    const RIGHT_CTRL_PRESSED: u32 = 0x0004;

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(non_snake_case)]
    struct KeyEventRecord {
        bKeyDown: i32,
        wRepeatCount: u16,
        wVirtualKeyCode: u16,
        wVirtualScanCode: u16,
        uChar: u16,
        dwControlKeyState: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(non_snake_case)]
    struct InputRecord {
        EventType: u16,
        _pad: u16,
        Event: KeyEventRecord,
    }

    const _: () = assert!(std::mem::size_of::<InputRecord>() == 20);

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> HANDLE;
        fn GetConsoleMode(hConsoleHandle: HANDLE, lpMode: *mut u32) -> i32;
        fn WaitForSingleObject(hHandle: HANDLE, dwMilliseconds: u32) -> u32;
        fn ReadConsoleInputW(
            hConsoleInput: HANDLE,
            lpBuffer: *mut InputRecord,
            nLength: u32,
            lpNumberOfEventsRead: *mut u32,
        ) -> i32;
    }

    /// Reads a line from an interactive Windows console handle while polling
    /// `WaitForSingleObject` every 50 ms so Ctrl+C cancels immediately without
    /// waiting for Enter. Returns `None` when stdin is piped/redirected.
    pub(super) fn try_read_console_line() -> Option<ReadLineOutcome> {
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut mode: u32 = 0;
        if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
            return None;
        }

        let mut line = String::new();
        let mut high_surrogate: Option<u16> = None;

        loop {
            if zap::stop::is_stop_requested() {
                eprintln!();
                return Some(ReadLineOutcome::Cancelled);
            }

            let wait = unsafe { WaitForSingleObject(handle, POLL_INTERVAL_MS) };
            if zap::stop::is_stop_requested() {
                eprintln!();
                return Some(ReadLineOutcome::Cancelled);
            }
            if wait == WAIT_TIMEOUT {
                continue;
            }
            if wait != WAIT_OBJECT_0 {
                return Some(ReadLineOutcome::Cancelled);
            }

            let mut record = InputRecord {
                EventType: 0,
                _pad: 0,
                Event: KeyEventRecord {
                    bKeyDown: 0,
                    wRepeatCount: 0,
                    wVirtualKeyCode: 0,
                    wVirtualScanCode: 0,
                    uChar: 0,
                    dwControlKeyState: 0,
                },
            };
            let mut read_count: u32 = 0;
            if unsafe { ReadConsoleInputW(handle, &mut record, 1, &mut read_count) } == 0
                || read_count == 0
            {
                return Some(ReadLineOutcome::Cancelled);
            }

            if record.EventType != KEY_EVENT || record.Event.bKeyDown == 0 {
                continue;
            }

            let key = record.Event;
            let ctrl = (key.dwControlKeyState & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED)) != 0;
            if key.uChar == 3 || (ctrl && key.wVirtualKeyCode == VK_C) {
                eprintln!();
                return Some(ReadLineOutcome::Cancelled);
            }

            if key.wVirtualKeyCode == VK_RETURN
                || key.uChar == u16::from(b'\r')
                || key.uChar == u16::from(b'\n')
            {
                eprintln!();
                return Some(ReadLineOutcome::Line(line));
            }

            let repeats = usize::from(key.wRepeatCount.max(1));
            if key.wVirtualKeyCode == VK_BACK || key.uChar == 8 {
                high_surrogate = None;
                for _ in 0..repeats {
                    if line.pop().is_some() {
                        eprint!("\x08 \x08");
                    }
                }
                let _ = io::stderr().flush();
                continue;
            }

            let code_unit = key.uChar;
            if (0xD800..=0xDBFF).contains(&code_unit) {
                high_surrogate = Some(code_unit);
                continue;
            }
            if (0xDC00..=0xDFFF).contains(&code_unit) {
                if let Some(hi) = high_surrogate.take() {
                    if let Some(Ok(ch)) = char::decode_utf16([hi, code_unit]).next() {
                        for _ in 0..repeats {
                            line.push(ch);
                            eprint!("{ch}");
                        }
                        let _ = io::stderr().flush();
                    }
                }
                continue;
            }
            high_surrogate = None;

            if let Some(ch) = (code_unit >= 0x20)
                .then(|| char::from_u32(u32::from(code_unit)))
                .flatten()
            {
                for _ in 0..repeats {
                    line.push(ch);
                    eprint!("{ch}");
                }
                let _ = io::stderr().flush();
            }
        }
    }
}

fn read_line_piped() -> ReadLineOutcome {
    if zap::stop::is_stop_requested() {
        return ReadLineOutcome::Cancelled;
    }
    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) => {
            if zap::stop::is_stop_requested() {
                ReadLineOutcome::Cancelled
            } else {
                ReadLineOutcome::Eof
            }
        }
        Ok(_) => {
            if zap::stop::is_stop_requested() {
                ReadLineOutcome::Cancelled
            } else {
                ReadLineOutcome::Line(line)
            }
        }
        Err(err) => {
            if matches!(
                err.kind(),
                io::ErrorKind::Interrupted | io::ErrorKind::UnexpectedEof
            ) || zap::stop::is_stop_requested()
            {
                ReadLineOutcome::Cancelled
            } else {
                ReadLineOutcome::Eof
            }
        }
    }
}

fn read_line_cancelable() -> ReadLineOutcome {
    if zap::stop::is_stop_requested() {
        return ReadLineOutcome::Cancelled;
    }
    #[cfg(windows)]
    if let Some(outcome) = win_console::try_read_console_line() {
        return outcome;
    }
    read_line_piped()
}

/// Parses a yes/no confirmation line (`y`/`yes` confirms; anything else declines).
#[allow(dead_code)]
pub fn parse_confirm_answer(input: &str) -> ConfirmOutcome {
    let trimmed = input.trim();
    if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
        ConfirmOutcome::Confirmed
    } else {
        ConfirmOutcome::Declined
    }
}

/// Displays `prompt` on stderr and reads a confirmation answer while honoring
/// Ctrl+C cancellation immediately.
#[allow(dead_code)]
pub fn prompt_confirm_cancelable(prompt: &str) -> ConfirmOutcome {
    if zap::stop::is_stop_requested() {
        return ConfirmOutcome::Cancelled;
    }
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    match read_line_cancelable() {
        ReadLineOutcome::Line(answer) => parse_confirm_answer(&answer),
        ReadLineOutcome::Cancelled => ConfirmOutcome::Cancelled,
        ReadLineOutcome::Eof => {
            if zap::stop::is_stop_requested() {
                ConfirmOutcome::Cancelled
            } else {
                ConfirmOutcome::Declined
            }
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerCommandResult {
    Continue,
    Confirm,
    Cancel,
    Invalid,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InteractiveOutcome {
    Confirmed(Vec<PathBuf>),
    Cancelled,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractivePickerState {
    pub paths: Vec<PathBuf>,
    pub selected: Vec<bool>,
}

#[allow(dead_code)]
impl InteractivePickerState {
    /// Creates a picker state with all candidate paths initially selected.
    pub fn new(paths: Vec<PathBuf>) -> Self {
        let len = paths.len();
        Self {
            paths,
            selected: vec![true; len],
        }
    }

    /// Toggles the 0-based item index; returns `false` if out of bounds.
    pub fn toggle(&mut self, index: usize) -> bool {
        if let Some(slot) = self.selected.get_mut(index) {
            *slot = !*slot;
            true
        } else {
            false
        }
    }

    pub fn select_all(&mut self) {
        self.selected.fill(true);
    }

    pub fn select_none(&mut self) {
        self.selected.fill(false);
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.paths
            .iter()
            .zip(self.selected.iter())
            .filter(|(_, is_selected)| **is_selected)
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selected
            .iter()
            .filter(|&&is_selected| is_selected)
            .count()
    }

    /// Applies one interactive picker command:
    /// - `""`, `"y"`, `"yes"` => confirm current selection
    /// - `"q"`, `"quit"` => cancel
    /// - `"a"`, `"all"` => select all
    /// - `"n"`, `"none"` => select none
    /// - 1-based indices (`"1"`) and inclusive ranges (`"1-3"`), separated by
    ///   spaces or commas => toggle those items
    pub fn apply_command(&mut self, input: &str) -> PickerCommandResult {
        let trimmed = input.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("y")
            || trimmed.eq_ignore_ascii_case("yes")
        {
            return PickerCommandResult::Confirm;
        }
        if trimmed.eq_ignore_ascii_case("q") || trimmed.eq_ignore_ascii_case("quit") {
            return PickerCommandResult::Cancel;
        }
        if trimmed.eq_ignore_ascii_case("a") || trimmed.eq_ignore_ascii_case("all") {
            self.select_all();
            return PickerCommandResult::Continue;
        }
        if trimmed.eq_ignore_ascii_case("n") || trimmed.eq_ignore_ascii_case("none") {
            self.select_none();
            return PickerCommandResult::Continue;
        }

        let len = self.paths.len();
        let mut ranges = Vec::new();
        for token in trimmed
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
        {
            if let Some((start_str, end_str)) = token.split_once('-') {
                let (Ok(start), Ok(end)) = (start_str.parse::<usize>(), end_str.parse::<usize>())
                else {
                    return PickerCommandResult::Invalid;
                };
                if start == 0 || end == 0 || start > end || end > len {
                    return PickerCommandResult::Invalid;
                }
                ranges.push((start - 1)..=(end - 1));
            } else {
                let Ok(idx) = token.parse::<usize>() else {
                    return PickerCommandResult::Invalid;
                };
                if idx == 0 || idx > len {
                    return PickerCommandResult::Invalid;
                }
                ranges.push((idx - 1)..=(idx - 1));
            }
        }

        if ranges.is_empty() {
            return PickerCommandResult::Invalid;
        }
        for range in ranges {
            for idx in range {
                self.toggle(idx);
            }
        }
        PickerCommandResult::Continue
    }
}

/// Runs the interactive `-i` selection prompt on stderr/stdin with Ctrl+C
/// cancellation support, returning the selected paths or `Cancelled`.
#[allow(dead_code)]
pub fn run_interactive_picker(paths: &[PathBuf]) -> InteractiveOutcome {
    if zap::stop::is_stop_requested() {
        return InteractiveOutcome::Cancelled;
    }
    if paths.is_empty() {
        return InteractiveOutcome::Confirmed(Vec::new());
    }

    let mut state = InteractivePickerState::new(paths.to_vec());
    loop {
        if zap::stop::is_stop_requested() {
            return InteractiveOutcome::Cancelled;
        }

        eprintln!();
        for (idx, (path, &selected)) in state.paths.iter().zip(state.selected.iter()).enumerate() {
            let mark = if selected { "x" } else { " " };
            eprintln!("  [{mark}] {}. {}", idx + 1, path.display());
        }
        eprint!(
            "\nToggle (e.g. 1, 1-3), [a]ll, [n]one, [y/Enter] confirm ({}/{}), [q]uit: ",
            state.selected_count(),
            state.paths.len()
        );
        let _ = io::stderr().flush();

        match read_line_cancelable() {
            ReadLineOutcome::Line(input) => match state.apply_command(&input) {
                PickerCommandResult::Confirm => {
                    return InteractiveOutcome::Confirmed(state.selected_paths());
                }
                PickerCommandResult::Cancel => return InteractiveOutcome::Cancelled,
                PickerCommandResult::Continue => {}
                PickerCommandResult::Invalid => {
                    eprintln!("Invalid selection command.");
                }
            },
            ReadLineOutcome::Cancelled | ReadLineOutcome::Eof => {
                return InteractiveOutcome::Cancelled;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_answer_parsing() {
        assert_eq!(parse_confirm_answer("y"), ConfirmOutcome::Confirmed);
        assert_eq!(parse_confirm_answer("Y"), ConfirmOutcome::Confirmed);
        assert_eq!(parse_confirm_answer("yes"), ConfirmOutcome::Confirmed);
        assert_eq!(
            parse_confirm_answer("  YeS \r\n"),
            ConfirmOutcome::Confirmed
        );

        assert_eq!(parse_confirm_answer(""), ConfirmOutcome::Declined);
        assert_eq!(parse_confirm_answer("   \n"), ConfirmOutcome::Declined);
        assert_eq!(parse_confirm_answer("n"), ConfirmOutcome::Declined);
        assert_eq!(parse_confirm_answer("no"), ConfirmOutcome::Declined);
        assert_eq!(parse_confirm_answer("yep"), ConfirmOutcome::Declined);
        assert_eq!(parse_confirm_answer("cancel"), ConfirmOutcome::Declined);
    }

    #[test]
    fn prompt_confirm_returns_cancelled_when_stop_requested() {
        let _guard = zap::stop::TEST_FLAG_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        zap::stop::reset();
        zap::stop::request_stop();
        let outcome = prompt_confirm_cancelable("Delete? [y/N]: ");
        zap::stop::reset();
        assert_eq!(outcome, ConfirmOutcome::Cancelled);
    }

    #[test]
    fn picker_state_initial_and_selection_helpers() {
        let paths = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        let mut state = InteractivePickerState::new(paths.clone());
        assert_eq!(state.selected, vec![true, true, true]);
        assert_eq!(state.selected_paths(), paths);

        assert!(state.toggle(1));
        assert_eq!(state.selected, vec![true, false, true]);
        assert_eq!(
            state.selected_paths(),
            vec![PathBuf::from("a"), PathBuf::from("c")]
        );
        assert!(!state.toggle(99));

        state.select_none();
        assert!(state.selected_paths().is_empty());

        state.select_all();
        assert_eq!(state.selected_paths(), paths);
    }

    #[test]
    fn picker_apply_command_indices_ranges_and_keywords() {
        let paths = vec![
            PathBuf::from("one"),
            PathBuf::from("two"),
            PathBuf::from("three"),
            PathBuf::from("four"),
        ];
        let mut state = InteractivePickerState::new(paths.clone());

        assert_eq!(state.apply_command("n"), PickerCommandResult::Continue);
        assert!(state.selected_paths().is_empty());

        assert_eq!(state.apply_command("1"), PickerCommandResult::Continue);
        assert_eq!(state.selected, vec![true, false, false, false]);

        assert_eq!(state.apply_command("2-4"), PickerCommandResult::Continue);
        assert_eq!(state.selected, vec![true, true, true, true]);

        assert_eq!(state.apply_command("1, 3"), PickerCommandResult::Continue);
        assert_eq!(state.selected, vec![false, true, false, true]);

        assert_eq!(state.apply_command("a"), PickerCommandResult::Continue);
        assert_eq!(state.selected_paths(), paths);

        assert_eq!(state.apply_command(""), PickerCommandResult::Confirm);
        assert_eq!(state.apply_command("  y "), PickerCommandResult::Confirm);
        assert_eq!(state.apply_command("YES"), PickerCommandResult::Confirm);
        assert_eq!(state.apply_command("q"), PickerCommandResult::Cancel);
        assert_eq!(state.apply_command("QUIT"), PickerCommandResult::Cancel);
    }

    #[test]
    fn picker_apply_command_invalid_does_not_mutate_state() {
        let paths = vec![PathBuf::from("one"), PathBuf::from("two")];
        let mut state = InteractivePickerState::new(paths);
        let before = state.selected.clone();

        for bad in ["0", "3", "2-1", "1-3", "0-2", "1 bad", "abc", "-1", "1-"] {
            assert_eq!(
                state.apply_command(bad),
                PickerCommandResult::Invalid,
                "expected Invalid for {bad:?}"
            );
            assert_eq!(state.selected, before, "state mutated for {bad:?}");
        }
    }

    #[test]
    fn interactive_picker_returns_cancelled_when_stop_requested() {
        let _guard = zap::stop::TEST_FLAG_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        zap::stop::reset();
        zap::stop::request_stop();
        let outcome = run_interactive_picker(&[PathBuf::from("a")]);
        zap::stop::reset();
        assert_eq!(outcome, InteractiveOutcome::Cancelled);
    }
}
