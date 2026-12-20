//! A failure report is display data, never an instruction to delete anything.
//! A worker sends a single bounded frame to its sibling GUI over anonymous
//! pipes. No paths on the command line, no shared file, no user-supplied file
//! to unlink. A manual retry revalidates identity and still requires review.
use crate::{
    parallelism::{Impact, MAX_WORKERS},
    settings::Language,
};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAGIC: &[u8; 8] = b"ZAPFAIL2";
const MAX_PAYLOAD: usize = 16 * 1024 * 1024;
const MAX_ENTRIES: usize = crate::batch::MAX_INPUT_PATHS;
const MAX_FIELD: usize = 65_536;
// Avoid a second unbounded metadata pass on very large Explorer selections.
const MAX_IDENTITIES: usize = MAX_ENTRIES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Delete,
    Recycle,
    Shred,
}
impl Method {
    pub fn title(self, lang: Language) -> &'static str {
        match (self, lang == Language::Russian) {
            (Self::Delete, true) => "Удаление",
            (Self::Recycle, true) => "Перемещение в корзину",
            (Self::Shred, true) => "Затирание и удаление",
            (Self::Delete, false) => "Delete",
            (Self::Recycle, false) => "Recycle Bin",
            (Self::Shred, false) => "Overwrite and delete",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reason {
    Locked,
    Denied,
    Partial,
    Missing,
    Protected,
    Other,
}
impl Reason {
    pub const ALL: [Self; 6] = [
        Self::Locked,
        Self::Denied,
        Self::Partial,
        Self::Missing,
        Self::Protected,
        Self::Other,
    ];
    pub fn classify(message: &str) -> Self {
        if let Some(c) = crate::delete::FailureCodes::parse(message) {
            return if c.denied == 0 && c.other == 0 && (c.sharing > 0 || c.locked > 0) {
                Self::Locked
            } else if c.sharing == 0 && c.locked == 0 && c.other == 0 && c.denied > 0 {
                Self::Denied
            } else {
                Self::Partial
            };
        }
        let first = message.lines().next().unwrap_or_default().trim();
        if first.starts_with("refusing to delete ")
            || first.contains("no longer a plain directory")
            || first.contains("cannot safely recycle this link")
        {
            return Self::Protected;
        }
        if first.starts_with("some entries inside directory failed")
            || first.ends_with("could not be deleted")
        {
            return Self::Partial;
        }
        // Only the terminal OS suffix counts. A filename or nested detail that
        // happens to mention an error code is not a diagnostic by itself.
        let code = first
            .strip_suffix(')')
            .and_then(|s| s.rsplit_once("(os error "))
            .filter(|(prefix, _)| {
                let diagnostic = prefix
                    .rsplit_once(": ")
                    .map_or(*prefix, |(_, message)| message);
                !diagnostic.contains(['\\', '/'])
            })
            .and_then(|(_, n)| n.parse::<u32>().ok());
        match code {
            Some(32 | 33) => Self::Locked,
            Some(5) => Self::Denied,
            Some(2 | 3) => Self::Missing,
            _ if [
                "Access denied",
                "Access is denied",
                "Permission denied",
                "Отказано в доступе",
            ]
            .iter()
            .any(|v| first.starts_with(v)) =>
            {
                Self::Denied
            }
            _ if first.starts_with("No such file or directory") => Self::Missing,
            _ => Self::Other,
        }
    }
    pub fn title(self, lang: Language) -> &'static str {
        match (self, lang == Language::Russian) {
            (Self::Locked, true) => "Занято программой",
            (Self::Denied, true) => "Отказано в доступе",
            (Self::Partial, true) => "Не всё в папке удалено",
            (Self::Missing, true) => "Уже отсутствует",
            (Self::Protected, true) => "Защищённый путь",
            (Self::Other, true) => "Другая ошибка",
            (Self::Locked, false) => "In use",
            (Self::Denied, false) => "Access denied",
            (Self::Partial, false) => "Folder partially processed",
            (Self::Missing, false) => "No longer present",
            (Self::Protected, false) => "Protected location",
            (Self::Other, false) => "Other error",
        }
    }
    pub fn hint(self, lang: Language) -> &'static str {
        match (self, lang == Language::Russian) {
            (Self::Locked, true) => {
                "Закройте программу, которая использует файл, и проверьте оставшиеся файлы."
            }
            (Self::Denied, true) => "Проверьте права на файл и его папку.",
            (Self::Partial, true) => {
                "Проверьте содержимое папки и выберите оставшиеся файлы заново."
            }
            (Self::Missing, true) => "Проверьте путь. Отсутствующий объект не попадает в повтор.",
            (Self::Protected, true) => "Объект исключён из повтора. Проверьте исходный путь.",
            (Self::Other, true) => "Откройте подробности и проверьте путь перед повтором.",
            (Self::Locked, false) => "Close the app using this file, then review what remains.",
            (Self::Denied, false) => "Check permissions on this file and its parent folder.",
            (Self::Partial, false) => "Inspect the folder and reselect the remaining files.",
            (Self::Missing, false) => "Check the path. Missing items are excluded from retry.",
            (Self::Protected, false) => "Excluded from retry. Check the original path.",
            (Self::Other, false) => "Open details and check the path before retrying.",
        }
    }
}

// File identifiers are a stale-selection check, not a capability. Neither
// the report nor its public constructors authorize a destructive action.
type Identity = [u64; 5];

#[cfg(windows)]
fn file_identity(path: &Path) -> Option<Identity> {
    if !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    {
        return None;
    }
    crate::winapi::retry_file_identity(path)
}
#[cfg(unix)]
fn file_identity(path: &Path) -> Option<Identity> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.nlink() != 1 {
        return None;
    }
    Some([
        m.dev(),
        m.ino(),
        m.ctime() as u64,
        m.ctime_nsec() as u64,
        m.len(),
    ])
}
#[cfg(not(any(unix, windows)))]
fn file_identity(_: &Path) -> Option<Identity> {
    None
}

fn suitable(path: &Path) -> bool {
    path.is_absolute()
        && path.file_name().is_some()
        && path
            .to_str()
            .is_some_and(|s| !s.chars().any(unsafe_display))
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}
fn unsafe_display(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}
fn display_line(text: &str) -> String {
    text.chars()
        .map(|c| if unsafe_display(c) { '�' } else { c })
        .collect()
}

#[derive(Default, Debug)]
pub struct RetryIdentities(HashMap<PathBuf, Identity>);
impl RetryIdentities {
    /// Before deletion, never after it. Relative paths, links (including
    /// reparse points), multihardlink files and directories are read-only.
    /// A directory retry could collect files that weren't present originally.
    pub fn capture(&mut self, paths: &[PathBuf]) {
        if paths.len() > MAX_IDENTITIES.saturating_sub(self.0.len()) {
            return;
        }
        for path in paths {
            if suitable(path) {
                if let Some(id) = file_identity(path) {
                    self.0.insert(path.clone(), id);
                }
            }
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub path: PathBuf,
    pub error: String,
    identity: Option<Identity>,
}
impl Failure {
    pub fn name(&self) -> String {
        display_line(&crate::path_utils::progress_name(&self.path))
    }
    pub fn reason(&self) -> Reason {
        Reason::classify(&self.error)
    }
    pub fn path_text(&self) -> String {
        display_line(&self.path.to_string_lossy())
    }
    pub fn description(&self, lang: Language) -> String {
        crate::messages::localize(&self.error, lang)
            .lines()
            .map(display_line)
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn retry_candidate(&self) -> bool {
        self.identity.is_some()
            && suitable(&self.path)
            && !matches!(
                self.reason(),
                Reason::Protected | Reason::Partial | Reason::Missing
            )
            && !matches!(
                self.error.trim(),
                "cancelled by user" | "deletion cancelled" | "shred cancelled"
            )
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureReport {
    pub total: u64,
    pub succeeded: u64,
    pub skipped: u64,
    pub method: Method,
    /// A bounded display sample. Never use its length for aggregate counts.
    pub entries: Vec<Failure>,
    omitted: [u64; 6],
    pub no_journal: bool,
    pub threads: Option<usize>,
    pub impact: Impact,
}
impl FailureReport {
    pub fn new(
        method: Method,
        succeeded: u64,
        skipped: u64,
        failures: Vec<(PathBuf, String)>,
    ) -> Self {
        Self::from_failures(method, succeeded, skipped, failures)
    }
    /// Keep every cause count, but only a bounded number of examples with a
    /// bounded cumulative wire footprint. Do not collect this iterator first.
    pub fn from_failures(
        method: Method,
        succeeded: u64,
        skipped: u64,
        failures: impl IntoIterator<Item = (PathBuf, String)>,
    ) -> Self {
        let mut report = Self {
            total: succeeded.saturating_add(skipped),
            succeeded,
            skipped,
            method,
            entries: Vec::new(),
            omitted: [0; 6],
            no_journal: false,
            threads: None,
            impact: Impact::Balanced,
        };
        let mut payload = 5 + 8 * (4 + 6); // flags + summary and six omitted cause counters
        let mut path_bytes = 0;
        for (mut path, mut error) in failures {
            report.total = report.total.saturating_add(1);
            // Reserve the worst case (lengths, tag and an optional file ID).
            let path_len = crate::batch::native_bytes(path.as_os_str());
            let fits = report.entries.len() < MAX_ENTRIES
                && path_len <= crate::batch::MAX_PATH_BYTES
                && path_len <= crate::batch::MAX_INPUT_BYTES - path_bytes
                && error.len() <= MAX_FIELD
                && payload + 49 + path_len + error.len() <= MAX_PAYLOAD;
            if fits {
                path_bytes += path_len;
                payload += 49 + path_len + error.len();
                path.shrink_to_fit();
                error.shrink_to_fit();
                report.entries.push(Failure {
                    path,
                    error,
                    identity: None,
                });
            } else {
                let count = &mut report.omitted[Reason::classify(&error) as usize];
                *count = count.saturating_add(1);
            }
        }
        report
    }
    pub fn failed_count(&self) -> u64 {
        self.omitted_count()
            .saturating_add(self.entries.len() as u64)
    }
    pub fn omitted_count(&self) -> u64 {
        self.omitted.iter().copied().fold(0, u64::saturating_add)
    }
    pub fn with_identities(mut self, mut ids: RetryIdentities) -> Self {
        if self.omitted_count() != 0 {
            return self;
        }
        for item in &mut self.entries {
            item.identity = ids.0.remove(&item.path);
        }
        self
    }
    pub fn groups(&self) -> Vec<(Reason, usize)> {
        let mut counts = self
            .omitted
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX));
        for e in &self.entries {
            let count = &mut counts[e.reason() as usize];
            *count = count.saturating_add(1);
        }
        Reason::ALL
            .into_iter()
            .filter_map(|r| (counts[r as usize] > 0).then_some((r, counts[r as usize])))
            .collect()
    }
    pub fn retry_candidates(&self) -> usize {
        if self.omitted_count() != 0 {
            return 0;
        }
        self.entries.iter().filter(|e| e.retry_candidate()).count()
    }
    /// Recheck when entering the review and again at explicit confirmation.
    /// Do not add newly-selected files, follow links or retry an entire tree.
    pub fn retry_paths(&self) -> Vec<PathBuf> {
        if self.omitted_count() != 0 {
            return Vec::new();
        }
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        for item in &self.entries {
            if !item.retry_candidate() || !seen.insert(&item.path) {
                continue;
            }
            if file_identity(&item.path) != item.identity {
                continue;
            }
            if !crate::protect::validate_delete_target(&item.path, false)
                .is_ok_and(|v| v.metadata.is_file() && v.canonical.is_some())
            {
                continue;
            }
            paths.push(item.path.clone());
        }
        paths
    }
    pub fn text(&self, lang: Language) -> String {
        use std::fmt::Write as _;
        let mut text = if lang == Language::Russian {
            format!(
                "{}: выполнено {} из {}; ошибки: {}; пропущено: {}.",
                self.method.title(lang),
                self.succeeded,
                self.total,
                self.failed_count(),
                self.skipped
            )
        } else {
            format!(
                "{}: completed {} of {}; failed: {}; skipped: {}.",
                self.method.title(lang),
                self.succeeded,
                self.total,
                self.failed_count(),
                self.skipped
            )
        };
        if self.omitted_count() > 0 {
            if lang == Language::Russian {
                let _ = write!(
                    text,
                    "\nПоказано {} из {}. Отчёт сокращён, повтор отключён.",
                    self.entries.len(),
                    self.failed_count()
                );
            } else {
                let _ = write!(
                    text,
                    "\nShowing {} of {}. Report shortened; retry disabled.",
                    self.entries.len(),
                    self.failed_count()
                );
            }
            for (reason, n) in self.groups() {
                let _ = write!(text, "\n{}: {n}", reason.title(lang));
            }
        }
        for entry in &self.entries {
            let _ = write!(
                text,
                "\n{} · {}\n{}",
                entry.reason().title(lang),
                entry.path_text(),
                entry.description(lang)
            );
        }
        text
    }

    /// Protocol v2: six omitted counters, tagged native paths (Windows UTF-16LE, Unix raw bytes),
    /// UTF-8 diagnostics, explicit lengths, little endian integers, and an
    /// accidental-corruption checksum. It is not an authentication mechanism.
    pub fn write_to(&self, mut writer: impl Write) -> io::Result<()> {
        self.validate()?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[
            native_tag(),
            self.method as u8,
            u8::from(self.no_journal),
            self.threads.unwrap_or_default() as u8,
            self.impact as u8,
        ]);
        for word in [
            self.total,
            self.succeeded,
            self.skipped,
            self.entries.len() as u64,
        ] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        for n in self.omitted {
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        for e in &self.entries {
            if crate::batch::native_bytes(e.path.as_os_str()) > MAX_FIELD {
                return Err(invalid());
            }
            let path = encode_path(&e.path);
            for field in [path.as_slice(), e.error.as_bytes()] {
                if field.is_empty()
                    || field.len() > MAX_FIELD
                    || bytes.len() + field.len() + 4 > MAX_PAYLOAD
                {
                    return Err(invalid());
                }
                bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
                bytes.extend_from_slice(field);
            }
            bytes.push(u8::from(e.identity.is_some()));
            if let Some(id) = e.identity {
                for n in id {
                    bytes.extend_from_slice(&n.to_le_bytes());
                }
            }
            if bytes.len() > MAX_PAYLOAD {
                return Err(invalid());
            }
        }
        writer.write_all(MAGIC)?;
        writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
        writer.write_all(&checksum(&bytes).to_le_bytes())?;
        writer.write_all(&bytes)?;
        writer.flush()
    }
    pub fn read_from(mut reader: impl Read) -> io::Result<Self> {
        if read::<8>(&mut reader)? != *MAGIC {
            return Err(invalid());
        }
        let n = u32::from_le_bytes(read(&mut reader)?) as usize;
        if n > MAX_PAYLOAD {
            return Err(invalid());
        }
        let expected = word(&mut reader)?;
        let mut bytes = vec![0; n];
        reader.read_exact(&mut bytes)?;
        if checksum(&bytes) != expected {
            return Err(invalid());
        }
        let mut input = bytes.as_slice();
        let [tag, method, journal, threads, impact] = read(&mut input)?;
        if tag != native_tag() || journal > 1 || threads as usize > MAX_WORKERS {
            return Err(invalid());
        }
        let method = match method {
            0 => Method::Delete,
            1 => Method::Recycle,
            2 => Method::Shred,
            _ => return Err(invalid()),
        };
        let impact = match impact {
            0 => Impact::Low,
            1 => Impact::Balanced,
            2 => Impact::Fast,
            _ => return Err(invalid()),
        };
        let total = word(&mut input)?;
        let succeeded = word(&mut input)?;
        let skipped = word(&mut input)?;
        let count = word(&mut input)?;
        let mut omitted = [0; 6];
        for n in &mut omitted {
            *n = word(&mut input)?;
        }
        if count > MAX_ENTRIES as u64 || count > input.len() as u64 / 11 {
            return Err(invalid());
        }
        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let path = decode_path(field(&mut input)?)?;
            let error = std::str::from_utf8(field(&mut input)?)
                .map_err(|_| invalid())?
                .to_owned();
            let identity = match read::<1>(&mut input)? {
                [0] => None,
                [1] => Some([
                    word(&mut input)?,
                    word(&mut input)?,
                    word(&mut input)?,
                    word(&mut input)?,
                    word(&mut input)?,
                ]),
                _ => return Err(invalid()),
            };
            entries.push(Failure {
                path,
                error,
                identity,
            });
        }
        if !input.is_empty() {
            return Err(invalid());
        }
        let report = Self {
            total,
            succeeded,
            skipped,
            method,
            entries,
            omitted,
            no_journal: journal != 0,
            threads: (threads != 0).then_some(threads.into()),
            impact,
        };
        report.validate()?;
        Ok(report)
    }
    fn validate(&self) -> io::Result<()> {
        let failed = self
            .omitted
            .iter()
            .try_fold(self.entries.len() as u64, |n, k| n.checked_add(*k))
            .ok_or_else(invalid)?;
        if failed == 0
            || self.entries.len() > MAX_ENTRIES
            || (self.omitted_count() > 0 && self.entries.iter().any(|e| e.identity.is_some()))
            || crate::batch::validate_combined_refs(
                self.entries.iter().map(|e| e.path.as_path()),
                &[],
            )
            .is_err()
            || self
                .threads
                .is_some_and(|n| !(1..=MAX_WORKERS).contains(&n))
            || self
                .succeeded
                .checked_add(self.skipped)
                .and_then(|n| n.checked_add(failed))
                != Some(self.total)
            || self.entries.iter().filter(|e| e.identity.is_some()).count() > MAX_IDENTITIES
            || self.entries.iter().any(|e| {
                e.error.is_empty()
                    || e.error.contains('\0')
                    || e.path.as_os_str().is_empty()
                    || e.path.as_os_str().as_encoded_bytes().contains(&0)
            })
        {
            return Err(invalid());
        }
        Ok(())
    }
}
pub const ACK: [u8; 4] = *b"ZOK1";
/// Called once, on the first real frame of a worker report.
pub fn acknowledge() {
    let mut out = io::stdout().lock();
    let _ = out.write_all(&ACK).and_then(|()| out.flush());
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Zap failure report")
}
fn checksum(data: &[u8]) -> u64 {
    data.iter().fold(14695981039346656037u64, |h, x| {
        (h ^ u64::from(*x)).wrapping_mul(1099511628211)
    })
}
fn read<const N: usize>(mut input: impl Read) -> io::Result<[u8; N]> {
    let mut a = [0; N];
    input.read_exact(&mut a)?;
    Ok(a)
}
fn word(input: impl Read) -> io::Result<u64> {
    Ok(u64::from_le_bytes(read(input)?))
}
fn field<'a>(input: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let n = u32::from_le_bytes(read(&mut *input)?) as usize;
    if n == 0 || n > MAX_FIELD || n > input.len() {
        return Err(invalid());
    }
    let (a, b) = input.split_at(n);
    *input = b;
    Ok(a)
}
fn native_tag() -> u8 {
    if cfg!(windows) {
        1
    } else {
        2
    }
}
#[cfg(windows)]
fn encode_path(p: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}
#[cfg(windows)]
fn decode_path(bytes: &[u8]) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    if !bytes.len().is_multiple_of(2) {
        return Err(invalid());
    }
    let wide = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|s| u16::from_le_bytes(*s))
        .collect::<Vec<_>>();
    Ok(std::ffi::OsString::from_wide(&wide).into())
}
#[cfg(unix)]
fn encode_path(p: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    p.as_os_str().as_bytes().to_owned()
}
#[cfg(unix)]
fn decode_path(bytes: &[u8]) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Ok(std::ffi::OsString::from_vec(bytes.to_owned()).into())
}
#[cfg(not(any(unix, windows)))]
fn encode_path(p: &Path) -> Vec<u8> {
    p.to_string_lossy().as_bytes().to_owned()
}
#[cfg(not(any(unix, windows)))]
fn decode_path(bytes: &[u8]) -> io::Result<PathBuf> {
    Ok(PathBuf::from(
        std::str::from_utf8(bytes).map_err(|_| invalid())?,
    ))
}

/// Read-only notices never carry commands, filesystem access or retry data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub message: String,
    pub hint: String,
}
impl Notice {
    pub fn selection_error(lang: Language) -> Self {
        let (title, message, hint) = if lang == Language::Russian {
            (
                "Проводник не передал выбор",
                "Zap не получил список объектов. Операция не запускалась.",
                "Выберите объекты заново и повторите команду.",
            )
        } else {
            (
                "Selection unavailable",
                "Zap could not read the Explorer selection. Nothing was started.",
                "Select the items again and retry the command.",
            )
        };
        Self {
            title: title.into(),
            message: message.into(),
            hint: hint.into(),
        }
    }
    pub fn launch_error(lang: Language) -> Self {
        let (title, message, hint) = if lang == Language::Russian {
            (
                "Не удалось запустить Zap",
                "Фоновая операция не запускалась.",
                "Проверьте установку Zap и выберите файлы заново.",
            )
        } else {
            (
                "Could not start Zap",
                "The background operation did not start.",
                "Check the Zap installation and select the files again.",
            )
        };
        Self {
            title: title.into(),
            message: message.into(),
            hint: hint.into(),
        }
    }
    pub fn request_error(lang: Language) -> Self {
        let (title, message, hint) = if lang == Language::Russian {
            (
                "Не удалось проверить команду",
                "Список или параметры не прошли проверку. Объекты не изменены.",
                "Проверьте пути и параметры. Лимит списка: 4096 путей и 8 МиБ.",
            )
        } else {
            (
                "Could not verify the request",
                "The selection or arguments were invalid. No files were changed.",
                "Check paths and options. List limit: 4096 paths and 8 MiB.",
            )
        };
        Self {
            title: title.into(),
            message: message.into(),
            hint: hint.into(),
        }
    }
    fn validate(&self) -> io::Result<()> {
        for (value, max) in [
            (&self.title, 512),
            (&self.message, 4096),
            (&self.hint, 2048),
        ] {
            if value.trim().is_empty() || value.len() > max || value.chars().any(unsafe_display) {
                return Err(invalid());
            }
        }
        Ok(())
    }
    pub fn write_to(&self, mut writer: impl Write) -> io::Result<()> {
        self.validate()?;
        let mut bytes = Vec::new();
        for value in [&self.title, &self.message, &self.hint] {
            bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
            bytes.extend_from_slice(value.as_bytes());
        }
        writer.write_all(b"ZAPNOTE1")?;
        writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
        writer.write_all(&checksum(&bytes).to_le_bytes())?;
        writer.write_all(&bytes)?;
        writer.flush()
    }
    pub fn read_from(mut reader: impl Read) -> io::Result<Self> {
        if read::<8>(&mut reader)? != *b"ZAPNOTE1" {
            return Err(invalid());
        }
        let len = u32::from_le_bytes(read(&mut reader)?) as usize;
        if len > 8192 {
            return Err(invalid());
        }
        let expected = word(&mut reader)?;
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes)?;
        if checksum(&bytes) != expected {
            return Err(invalid());
        }
        let mut input = bytes.as_slice();
        let mut text = || {
            std::str::from_utf8(field(&mut input)?)
                .map(str::to_owned)
                .map_err(|_| invalid())
        };
        let notice = Self {
            title: text()?,
            message: text()?,
            hint: text()?,
        };
        if !input.is_empty() {
            return Err(invalid());
        }
        notice.validate()?;
        Ok(notice)
    }
}
/// Notifications use the co-installed GPUI viewer, never an executable
/// resolved through PATH. The only argument is a fixed internal mode.
pub fn send_notice(notice: &Notice) -> io::Result<()> {
    let mut bytes = Vec::new();
    notice.write_to(&mut bytes)?;
    dispatch("--notice", bytes)
}
pub fn send_report(report: &FailureReport) -> io::Result<()> {
    let mut bytes = Vec::new();
    report.write_to(&mut bytes)?;
    dispatch("--failure-report", bytes)
}
#[cfg(windows)]
fn dispatch(mode: &str, bytes: Vec<u8>) -> io::Result<()> {
    if std::env::var_os("ZAP_HEADLESS").is_some() {
        return Ok(());
    }
    let mut command =
        std::process::Command::new(std::env::current_exe()?.with_file_name("zapg.exe"));
    command.arg(mode);
    let outcome = present(command, bytes, std::time::Duration::from_secs(8))?;
    if outcome == Presentation::Pending {
        diagnostics("viewer_ack_pending", 1);
    }
    Ok(())
}

#[cfg(not(windows))]
fn dispatch(_: &str, _: Vec<u8>) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "GPUI viewer requires Windows",
    ))
}
#[cfg(any(windows, test))]
#[derive(PartialEq, Eq, Debug)]
enum Presentation {
    Acknowledged,
    Pending,
}

#[cfg(any(windows, test))]
fn present(
    mut command: std::process::Command,
    bytes: Vec<u8>,
    timeout: std::time::Duration,
) -> std::io::Result<Presentation> {
    use std::io::{self, Read, Write};
    use std::process::Stdio;
    use std::sync::mpsc::{sync_channel, RecvTimeoutError};
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing report pipe"))?;
    let mut output = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing report acknowledgement"))?;
    let (tx, rx) = sync_channel(1);
    // A stale viewer that never consumes stdin must not hang a shell worker.
    // This helper owns both pipes, no application locks or open target files.
    std::thread::Builder::new()
        .name("zap-report-handoff".into())
        .spawn(move || {
            let send = || -> io::Result<Presentation> {
                input.write_all(&bytes)?;
                drop(input);
                let mut ack = [0; 4];
                output.read_exact(&mut ack)?;
                if ack != ACK {
                    return Err(io::Error::other("invalid acknowledgement"));
                }
                Ok(Presentation::Acknowledged)
            };
            let _ = tx.send(send());
        })?;
    let result = match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) if child.try_wait()?.is_none() => {
            // It may be waiting on the graphics stack. Do not kill it, block the
            // worker, or open a second, potentially duplicate modal over it.
            Ok(Presentation::Pending)
        }
        Err(_) => Err(io::Error::other("report viewer closed before rendering")),
    };
    // Successful viewers are independent GUI processes. A finished viewer is
    // reaped here; a live one is never waited on synchronously or terminated.
    let _ = child.try_wait();
    result
}

/// No path or external text can be interpolated in an emergency event.
fn event_code(event: &'static str) -> &'static str {
    match event {
        "viewer_unavailable" | "viewer_ack_pending" | "notice_unavailable"
        | "report_unavailable" | "notice_invalid" | "report_invalid" | "selection_rejected"
        | "hud_unavailable" | "gui_unavailable" | "gpu_unavailable" | "gui_failed"
        | "hud_invalid" | "hud_failed" | "gui_invalid" | "viewer_invalid" | "startup_failed"
        | "app_unavailable" | "report_failed" | "notice_failed" => event,
        _ => "error",
    }
}
pub fn diagnostics(event: &'static str, count: usize) {
    let code = event_code(event);
    crate::trace::stage(
        &crate::trace::operation_id(),
        code,
        &[("count", count.to_string())],
    );
    let _ = writeln!(std::io::stderr().lock(), "Zap: {code}; count={count}");
}

#[cfg(test)]
mod pipe_tests {
    use super::*;
    #[test]
    fn diagnostic_codes_are_fixed() {
        assert_eq!(event_code("report_unavailable"), "report_unavailable");
        assert_eq!(event_code(r"C:\Private\report.tmp"), "error");
        assert_eq!(event_code("selection_rejected\nsecret"), "error");
    }
    #[cfg(unix)]
    fn fixture(script: &str) -> std::process::Command {
        let mut command = std::process::Command::new("/bin/sh");
        command.env_clear().arg("-c").arg(script);
        command
    }
    #[cfg(unix)]
    #[test]
    fn anonymous_pipe_accepts_ack_and_rejects_closed_or_wrong_viewers() {
        use std::time::Duration;
        let data = b"synthetic-payload".to_vec();
        let timeout = Duration::from_secs(2);
        let check = fixture("v=$(/bin/cat); [ \"$v\" = synthetic-payload ] && printf ZOK1");
        assert_eq!(
            present(check, data.clone(), timeout).unwrap(),
            Presentation::Acknowledged
        );
        assert!(present(
            fixture("/bin/cat >/dev/null; printf NOPE"),
            data.clone(),
            timeout
        )
        .is_err());
        assert!(present(fixture("exit 2"), data.clone(), timeout).is_err());
        assert!(present(
            std::process::Command::new("/nonexistent/zap-missing"),
            data,
            timeout
        )
        .is_err());
    }
    #[cfg(unix)]
    #[test]
    fn slow_reader_does_not_block_the_worker_or_spawn_a_second_viewer() {
        use std::time::Duration;
        let status = present(
            fixture("/bin/sleep 0.3; /bin/cat >/dev/null; printf ZOK1"),
            vec![1; 1024 * 1024],
            Duration::from_millis(15),
        )
        .unwrap();
        assert_eq!(status, Presentation::Pending);
    }
}
