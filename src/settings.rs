//! User settings shared by `zapg`, `zapw` and the context-menu registration.
//!
//! Stored as a small `key = value` file at `%APPDATA%\zap\settings.ini` so it
//! stays human-editable without pulling in a serialization dependency.
//! Unknown keys are ignored and missing keys fall back to defaults, so files
//! written by older or newer versions keep working.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    /// Follow the Windows display language.
    #[default]
    Auto,
    English,
    Russian,
}

impl Language {
    pub const ALL: [Language; 3] = [Language::Auto, Language::English, Language::Russian];

    fn key(self) -> &'static str {
        match self {
            Language::Auto => "auto",
            Language::English => "en",
            Language::Russian => "ru",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.key() == value)
    }

    /// Resolve `Auto` to a concrete language.
    pub fn resolve(self) -> Language {
        match self {
            Language::Auto => system_language(),
            other => other,
        }
    }
}

#[cfg(windows)]
fn system_language() -> Language {
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    const LANG_RUSSIAN: u16 = 0x19;
    // SAFETY: no arguments, returns a LANGID.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    if lang_id & 0x3ff == LANG_RUSSIAN {
        Language::Russian
    } else {
        Language::English
    }
}

#[cfg(not(windows))]
fn system_language() -> Language {
    Language::English
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuLayout {
    /// One "Zap ▸" entry with the actions in a submenu.
    #[default]
    Submenu,
    /// Actions directly in the context menu.
    Flat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DefaultMode {
    #[default]
    Delete,
    Recycle,
    Shred,
}

impl DefaultMode {
    fn key(self) -> &'static str {
        match self {
            DefaultMode::Delete => "delete",
            DefaultMode::Recycle => "recycle",
            DefaultMode::Shred => "shred",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [
            DefaultMode::Delete,
            DefaultMode::Recycle,
            DefaultMode::Shred,
        ]
        .into_iter()
        .find(|m| m.key().eq_ignore_ascii_case(value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: [ThemePreference; 3] = [Self::System, Self::Light, Self::Dark];

    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.key().eq_ignore_ascii_case(value))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomProtectedEntry {
    pub pattern: String,
    pub block: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuPreset {
    Standard,
    Minimal,
    Safe,
    Full,
    ShiftOnly,
}

impl MenuPreset {
    pub const ALL: [Self; 5] = [
        Self::Standard,
        Self::Minimal,
        Self::Safe,
        Self::Full,
        Self::ShiftOnly,
    ];

    pub fn to_menu_settings(self) -> MenuSettings {
        match self {
            Self::Standard => MenuSettings::default(),
            Self::Minimal => MenuSettings {
                enabled: true,
                layout: MenuLayout::Flat,
                icons: true,
                show_dialog: true,
                show_recycle: false,
                show_quick_delete: false,
                show_background: true,
                show_background_contents: false,
                show_background_sweep: false,
                shift_only: false,
            },
            Self::Safe => MenuSettings {
                enabled: true,
                layout: MenuLayout::Submenu,
                icons: true,
                show_dialog: true,
                show_recycle: true,
                show_quick_delete: false,
                show_background: true,
                show_background_contents: false,
                show_background_sweep: false,
                shift_only: false,
            },
            Self::Full => MenuSettings {
                enabled: true,
                layout: MenuLayout::Submenu,
                icons: true,
                show_dialog: true,
                show_recycle: true,
                show_quick_delete: true,
                show_background: true,
                show_background_contents: true,
                show_background_sweep: true,
                shift_only: false,
            },
            Self::ShiftOnly => MenuSettings {
                enabled: true,
                layout: MenuLayout::Submenu,
                icons: true,
                show_dialog: true,
                show_recycle: true,
                show_quick_delete: true,
                show_background: true,
                show_background_contents: false,
                show_background_sweep: false,
                shift_only: true,
            },
        }
    }

    pub fn detect(menu: &MenuSettings) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.to_menu_settings() == *menu)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPreset {
    /// Adapts automatically to CPU count, with instant vacate and battery yield.
    Auto,
    /// Maximum deletion speed (Fast impact, instant vacate, no battery throttle).
    Fast,
    /// Guarded defaults: Recycle Bin mode, balanced load, 1 GB / 10k confirmation guard.
    Safe,
    /// Minimal CPU/disk impact for quiet background cleanup.
    Quiet,
}

impl SettingsPreset {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Fast, Self::Safe, Self::Quiet];

    fn auto_impact() -> crate::parallelism::Impact {
        if crate::parallelism::logical_cpus() >= 6 {
            crate::parallelism::Impact::Fast
        } else {
            crate::parallelism::Impact::Balanced
        }
    }

    pub fn apply(self, s: &mut Settings) {
        s.threads = None;
        s.journal = true;
        match self {
            Self::Auto => {
                s.impact = Self::auto_impact();
                s.instant_vacate = true;
                s.auto_yield_on_battery = true;
                s.default_mode = DefaultMode::Delete;
                s.silent_confirm_max_bytes = 0;
                s.silent_confirm_max_items = 0;
                s.auto_close = true;
            }
            Self::Fast => {
                s.impact = crate::parallelism::Impact::Fast;
                s.instant_vacate = true;
                s.auto_yield_on_battery = false;
                s.default_mode = DefaultMode::Delete;
                s.silent_confirm_max_bytes = 0;
                s.silent_confirm_max_items = 0;
                s.auto_close = true;
            }
            Self::Safe => {
                s.impact = crate::parallelism::Impact::Balanced;
                s.instant_vacate = false;
                s.auto_yield_on_battery = true;
                s.default_mode = DefaultMode::Recycle;
                s.silent_confirm_max_bytes = 1_073_741_824;
                s.silent_confirm_max_items = 10_000;
                s.auto_close = false;
            }
            Self::Quiet => {
                s.impact = crate::parallelism::Impact::Low;
                s.instant_vacate = true;
                s.auto_yield_on_battery = true;
                s.default_mode = DefaultMode::Delete;
                s.silent_confirm_max_bytes = 0;
                s.silent_confirm_max_items = 0;
                s.auto_close = true;
            }
        }
    }

    pub fn detect(s: &Settings) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| {
            let mut probe = s.clone();
            preset.apply(&mut probe);
            probe == *s
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuSettings {
    pub enabled: bool,
    pub layout: MenuLayout,
    pub icons: bool,
    /// "Delete…" — opens the confirmation dialog.
    pub show_dialog: bool,
    /// "Move to Recycle Bin" — silent, recoverable.
    pub show_recycle: bool,
    /// "Delete permanently" — silent, no confirmation.
    pub show_quick_delete: bool,
    /// Entry on the folder background ("Delete this folder…", dialog only).
    pub show_background: bool,
    /// Entry on the folder background to empty its contents.
    pub show_background_contents: bool,
    /// Entry on the folder background to scan & clean developer build artifacts.
    pub show_background_sweep: bool,
    /// Only show the entries on Shift + right-click.
    pub shift_only: bool,
}

impl Default for MenuSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            layout: MenuLayout::Submenu,
            icons: true,
            show_dialog: true,
            show_recycle: true,
            show_quick_delete: true,
            show_background: true,
            show_background_contents: false,
            show_background_sweep: false,
            shift_only: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusPlacement {
    #[default]
    BottomCenter,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Custom,
    Taskbar,
}

impl StatusPlacement {
    fn key(self) -> &'static str {
        match self {
            Self::BottomCenter => "bottom_center",
            Self::TopLeft => "top_left",
            Self::TopRight => "top_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomRight => "bottom_right",
            Self::Custom => "custom",
            Self::Taskbar => "taskbar",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        [
            Self::BottomCenter,
            Self::TopLeft,
            Self::TopRight,
            Self::BottomLeft,
            Self::BottomRight,
            Self::Custom,
            Self::Taskbar,
        ]
        .into_iter()
        .find(|p| p.key() == value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusSettings {
    pub taskbar_progress: bool,
    pub enabled: bool,
    pub placement: StatusPlacement,
    pub dwell_seconds: u8,
    pub monitor: String,
    pub x: i32,
    pub y: i32,
}
impl Default for StatusSettings {
    fn default() -> Self {
        Self {
            taskbar_progress: true,
            enabled: true,
            placement: StatusPlacement::BottomCenter,
            dwell_seconds: 4,
            monitor: "invocation".to_owned(),
            x: 0,
            y: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub language: Language,
    pub theme: ThemePreference,
    pub menu: MenuSettings,
    /// Mode preselected when the dialog opens.
    pub default_mode: DefaultMode,
    /// Close the dialog automatically after a clean run.
    pub auto_close: bool,
    /// Record runs in the operation journal.
    pub journal: bool,
    /// Show a message when a silent context-menu deletion fails.
    pub notify_failures: bool,
    /// Continue silently when individual items cannot be removed.
    pub ignore_errors: bool,
    /// Worker threads; `None` = automatic.
    pub threads: Option<usize>,
    /// Computer load profile used when threads are automatic.
    pub impact: crate::parallelism::Impact,
    pub status: StatusSettings,
    /// Automatically lower worker impact while running on battery power.
    pub auto_yield_on_battery: bool,
    /// Move target aside immediately so the original path can be reused while deleting.
    pub instant_vacate: bool,
    /// Number of overwrite passes used by shred mode (clamped `1..=35`).
    pub shred_passes: u8,
    /// Require confirmation for silent deletion above this byte threshold (`0` = disabled).
    pub silent_confirm_max_bytes: u64,
    /// Require confirmation for silent deletion above this item threshold (`0` = disabled).
    pub silent_confirm_max_items: u64,
    /// Notify when a long-running operation completes.
    pub notify_on_long_op: bool,
    /// Days before reminding about quarantined items (clamped `1..=365`).
    pub quarantine_remind_days: u32,
    /// User-defined protected path patterns.
    pub custom_protected: Vec<CustomProtectedEntry>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::Auto,
            theme: ThemePreference::System,
            menu: MenuSettings::default(),
            default_mode: DefaultMode::Delete,
            auto_close: true,
            journal: true,
            notify_failures: true,
            ignore_errors: false,
            threads: None,
            impact: crate::parallelism::Impact::Fast,
            status: StatusSettings::default(),
            auto_yield_on_battery: true,
            instant_vacate: true,
            shred_passes: 3,
            silent_confirm_max_bytes: 0,
            silent_confirm_max_items: 0,
            notify_on_long_op: false,
            quarantine_remind_days: 7,
            custom_protected: Vec::new(),
        }
    }
}

pub fn settings_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("zap").join("settings.ini")
}

const MAX_SETTINGS_BYTES: u64 = 64 * 1024;

fn ensure_plain_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "settings directory is not a plain directory",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x0400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "settings directory is a reparse point",
            ));
        }
    }
    Ok(())
}

fn set_no_follow(options: &mut OpenOptions) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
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
}

fn open_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    set_no_follow(&mut options);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "settings path is not a regular file",
        ));
    }
    Ok(file)
}

const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_STALE_AGE: Duration = Duration::from_secs(30);
const LOCK_RETRY_MIN: Duration = Duration::from_millis(5);
const LOCK_RETRY_MAX: Duration = Duration::from_millis(50);

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn is_transient_lock_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(5 | 32))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn ensure_parent_dir(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
        ensure_plain_directory(dir)?;
    }
    Ok(())
}

fn lock_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".{:016x}.tmp", rand::random::<u64>()));
    PathBuf::from(os)
}

struct SettingsLock {
    path: PathBuf,
}

impl SettingsLock {
    fn acquire(path: &Path) -> io::Result<Self> {
        Self::acquire_with(path, LOCK_TIMEOUT, LOCK_STALE_AGE)
    }

    fn acquire_with(path: &Path, timeout: Duration, stale_age: Duration) -> io::Result<Self> {
        use std::io::Write as _;

        let lock_path = lock_path_for(path);
        let deadline = Instant::now() + timeout;
        let mut delay = LOCK_RETRY_MIN;

        loop {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            set_no_follow(&mut options);
            match options.open(&lock_path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(Self { path: lock_path });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::symlink_metadata(&lock_path) {
                        if is_reparse_point(&meta) {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "settings lock path is a reparse point",
                            ));
                        }
                        if let Ok(modified) = meta.modified() {
                            if SystemTime::now()
                                .duration_since(modified)
                                .unwrap_or_default()
                                >= stale_age
                                && fs::remove_file(&lock_path).is_ok()
                            {
                                continue;
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "timed out waiting for settings lock",
                        ));
                    }
                    let jitter = Duration::from_millis(u64::from(rand::random::<u8>() % 5));
                    thread::sleep(delay + jitter);
                    delay = (delay * 2).min(LOCK_RETRY_MAX);
                }
                Err(err) if is_transient_lock_error(&err) => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "timed out waiting for settings lock",
                        ));
                    }
                    let jitter = Duration::from_millis(u64::from(rand::random::<u8>() % 5));
                    thread::sleep(delay + jitter);
                    delay = (delay * 2).min(LOCK_RETRY_MAX);
                }
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for SettingsLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Settings {
    const FORMAT_VERSION: u32 = 1;

    /// Load settings, falling back to defaults when the file is missing or
    /// unreadable. Never fails: a broken settings file must not block a
    /// deletion started from Explorer.
    pub fn load() -> Self {
        Self::load_from(&settings_path())
    }

    /// Load settings from an explicit path, falling back to defaults when
    /// missing, oversized, or unreadable.
    pub fn load_from(path: &Path) -> Self {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Self::default();
        };
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_SETTINGS_BYTES {
            return Self::default();
        }
        let Ok(mut file) = open_read(path) else {
            return Self::default();
        };
        let mut text = String::new();
        let read = file
            .by_ref()
            .take(MAX_SETTINGS_BYTES.saturating_add(1))
            .read_to_string(&mut text);
        if read.is_err() || text.len() as u64 > MAX_SETTINGS_BYTES {
            return Self::default();
        }
        Self::parse(&text)
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&settings_path())
    }

    /// Save to an explicit path, including an isolated test profile.
    ///
    /// Serializes concurrent writers via an exclusive lock file and atomic
    /// temp-file replacement so two Zap windows cannot corrupt `settings.ini`.
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        ensure_parent_dir(path)?;
        let _lock = SettingsLock::acquire(path)?;
        self.save_to_unlocked(path)
    }

    /// Atomically reload, apply a targeted edit, and save to the default
    /// settings path so concurrent edits from another window are preserved.
    pub fn update_in_place<F>(edit: F) -> io::Result<Self>
    where
        F: FnOnce(&mut Self),
    {
        Self::update_in_place_at(&settings_path(), edit)
    }

    /// Atomically reload, apply a targeted edit, and save to `path` under the
    /// exclusive settings lock.
    pub fn update_in_place_at<F>(path: &Path, edit: F) -> io::Result<Self>
    where
        F: FnOnce(&mut Self),
    {
        ensure_parent_dir(path)?;
        let _lock = SettingsLock::acquire(path)?;
        let mut current = Self::load_from(path);
        edit(&mut current);
        current.save_to_unlocked(path)?;
        Ok(current)
    }

    /// Alias for [`Self::update_in_place_at`].
    pub fn update_at<F>(path: &Path, edit: F) -> io::Result<Self>
    where
        F: FnOnce(&mut Self),
    {
        Self::update_in_place_at(path, edit)
    }

    /// Reload the latest persisted settings under lock, apply `edit`, persist
    /// the merged result, and update `self` in place.
    pub fn save_merging<F>(&mut self, edit: F) -> io::Result<()>
    where
        F: FnOnce(&mut Self),
    {
        self.save_merging_to(&settings_path(), edit)
    }

    /// Like [`Self::save_merging`], targeting an explicit path.
    pub fn save_merging_to<F>(&mut self, path: &Path, edit: F) -> io::Result<()>
    where
        F: FnOnce(&mut Self),
    {
        *self = Self::update_in_place_at(path, edit)?;
        Ok(())
    }

    fn save_to_unlocked(&self, path: &Path) -> io::Result<()> {
        // Exclusive creation keeps simultaneous settings windows from
        // truncating each other's staging file.
        use std::io::Write as _;
        let tmp = temp_path_for(path);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        set_no_follow(&mut options);
        let mut file = options.open(&tmp)?;
        let written = file
            .write_all(self.to_text().as_bytes())
            .and_then(|()| file.flush());
        drop(file);
        let result = written.and_then(|()| atomic_replace(&tmp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    pub fn parse(text: &str) -> Self {
        let mut s = Settings::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let flag = parse_bool(value);
            match key {
                "language" => s.language = Language::parse(value).unwrap_or(s.language),
                "theme" => s.theme = ThemePreference::parse(value).unwrap_or(s.theme),
                "default_mode" => {
                    s.default_mode = DefaultMode::parse(value).unwrap_or(s.default_mode)
                }
                "auto_close" => s.auto_close = flag.unwrap_or(s.auto_close),
                "journal" => s.journal = flag.unwrap_or(s.journal),
                "notify_failures" => s.notify_failures = flag.unwrap_or(s.notify_failures),
                "ignore_errors" => s.ignore_errors = flag.unwrap_or(s.ignore_errors),
                "impact" => s.impact = crate::parallelism::Impact::parse(value).unwrap_or(s.impact),
                "auto_yield_on_battery" => {
                    s.auto_yield_on_battery = flag.unwrap_or(s.auto_yield_on_battery)
                }
                "instant_vacate" => s.instant_vacate = flag.unwrap_or(s.instant_vacate),
                "shred_passes" => {
                    s.shred_passes = value
                        .parse::<u8>()
                        .map(|n| n.clamp(1, 35))
                        .unwrap_or(s.shred_passes)
                }
                "silent_confirm_max_bytes" => {
                    s.silent_confirm_max_bytes = value.parse().unwrap_or(s.silent_confirm_max_bytes)
                }
                "silent_confirm_max_items" => {
                    s.silent_confirm_max_items = value.parse().unwrap_or(s.silent_confirm_max_items)
                }
                "notify_on_long_op" => s.notify_on_long_op = flag.unwrap_or(s.notify_on_long_op),
                "quarantine_remind_days" => {
                    s.quarantine_remind_days = value
                        .parse::<u32>()
                        .map(|n| n.clamp(1, 365))
                        .unwrap_or(s.quarantine_remind_days)
                }
                "status.taskbar_progress" => {
                    s.status.taskbar_progress = flag.unwrap_or(s.status.taskbar_progress)
                }
                "status.enabled" => s.status.enabled = flag.unwrap_or(s.status.enabled),
                "status.placement" => {
                    s.status.placement = StatusPlacement::parse(value).unwrap_or(s.status.placement)
                }
                "status.dwell_seconds" => {
                    s.status.dwell_seconds = value
                        .parse::<u8>()
                        .ok()
                        .filter(|n| (1..=30).contains(n))
                        .unwrap_or(s.status.dwell_seconds)
                }
                "status.monitor" => s.status.monitor = value.to_owned(),
                "status.x" => s.status.x = value.parse().unwrap_or(s.status.x),
                "status.y" => s.status.y = value.parse().unwrap_or(s.status.y),
                "threads" => {
                    s.threads = value
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=crate::parallelism::MAX_WORKERS).contains(n))
                }
                "menu.enabled" => s.menu.enabled = flag.unwrap_or(s.menu.enabled),
                "menu.layout" => {
                    s.menu.layout = match value {
                        "flat" => MenuLayout::Flat,
                        "submenu" => MenuLayout::Submenu,
                        _ => s.menu.layout,
                    }
                }
                "menu.icons" => s.menu.icons = flag.unwrap_or(s.menu.icons),
                "menu.dialog" => s.menu.show_dialog = flag.unwrap_or(s.menu.show_dialog),
                "menu.recycle" => s.menu.show_recycle = flag.unwrap_or(s.menu.show_recycle),
                "menu.quick_delete" => {
                    s.menu.show_quick_delete = flag.unwrap_or(s.menu.show_quick_delete)
                }
                "menu.background" => {
                    s.menu.show_background = flag.unwrap_or(s.menu.show_background)
                }
                "menu.background_contents" => {
                    s.menu.show_background_contents =
                        flag.unwrap_or(s.menu.show_background_contents)
                }
                "menu.background_sweep" => {
                    s.menu.show_background_sweep = flag.unwrap_or(s.menu.show_background_sweep)
                }
                "menu.shift_only" => s.menu.shift_only = flag.unwrap_or(s.menu.shift_only),
                "custom_protected.block" if !value.is_empty() && !value.contains('\0') => {
                    s.custom_protected.push(CustomProtectedEntry {
                        pattern: value.to_owned(),
                        block: true,
                    });
                }
                "custom_protected.confirm" if !value.is_empty() && !value.contains('\0') => {
                    s.custom_protected.push(CustomProtectedEntry {
                        pattern: value.to_owned(),
                        block: false,
                    });
                }
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut out = format!(
            "# Zap settings. Edit in the Zap settings window or by hand.\nversion = {}\n",
            Self::FORMAT_VERSION
        );
        let mut kv = |k: &str, v: &str| {
            let _ = writeln!(out, "{k} = {v}");
        };
        kv("language", self.language.key());
        kv("theme", self.theme.key());
        kv("default_mode", self.default_mode.key());
        kv("auto_close", bool_str(self.auto_close));
        kv("journal", bool_str(self.journal));
        kv("notify_failures", bool_str(self.notify_failures));
        kv("ignore_errors", bool_str(self.ignore_errors));
        kv(
            "threads",
            &self
                .threads
                .map_or_else(|| "auto".to_owned(), |n| n.to_string()),
        );
        kv("impact", self.impact.key());
        kv(
            "auto_yield_on_battery",
            bool_str(self.auto_yield_on_battery),
        );
        kv("instant_vacate", bool_str(self.instant_vacate));
        kv("shred_passes", &self.shred_passes.clamp(1, 35).to_string());
        kv(
            "silent_confirm_max_bytes",
            &self.silent_confirm_max_bytes.to_string(),
        );
        kv(
            "silent_confirm_max_items",
            &self.silent_confirm_max_items.to_string(),
        );
        kv("notify_on_long_op", bool_str(self.notify_on_long_op));
        kv(
            "quarantine_remind_days",
            &self.quarantine_remind_days.clamp(1, 365).to_string(),
        );
        kv(
            "status.taskbar_progress",
            bool_str(self.status.taskbar_progress),
        );
        kv("status.enabled", bool_str(self.status.enabled));
        kv("status.placement", self.status.placement.key());
        kv(
            "status.dwell_seconds",
            &self.status.dwell_seconds.to_string(),
        );
        kv("status.monitor", &self.status.monitor);
        kv("status.x", &self.status.x.to_string());
        kv("status.y", &self.status.y.to_string());
        kv("menu.enabled", bool_str(self.menu.enabled));
        kv(
            "menu.layout",
            match self.menu.layout {
                MenuLayout::Submenu => "submenu",
                MenuLayout::Flat => "flat",
            },
        );
        kv("menu.icons", bool_str(self.menu.icons));
        kv("menu.dialog", bool_str(self.menu.show_dialog));
        kv("menu.recycle", bool_str(self.menu.show_recycle));
        kv("menu.quick_delete", bool_str(self.menu.show_quick_delete));
        kv("menu.background", bool_str(self.menu.show_background));
        kv(
            "menu.background_contents",
            bool_str(self.menu.show_background_contents),
        );
        kv(
            "menu.background_sweep",
            bool_str(self.menu.show_background_sweep),
        );
        kv("menu.shift_only", bool_str(self.menu.shift_only));
        for entry in &self.custom_protected {
            let pattern = entry.pattern.trim();
            if pattern.is_empty() || pattern.contains(['\r', '\n', '\0']) {
                continue;
            }
            let key = if entry.block {
                "custom_protected.block"
            } else {
                "custom_protected.confirm"
            };
            kv(key, pattern);
        }
        out
    }
}

/// Replace `to` with `from` without a delete-before-rename window.
///
/// POSIX rename replaces an existing destination atomically. Windows' standard
/// `std::fs::rename` does not, so use MoveFileEx with REPLACE_EXISTING there;
/// otherwise every settings save after the first would fail on Windows.
fn atomic_replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        extern "system" {
            fn MoveFileExW(existing: *const u16, replacement: *const u16, flags: u32) -> i32;
        }
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        let mut source: Vec<u16> = from.as_os_str().encode_wide().collect();
        let mut destination: Vec<u16> = to.as_os_str().encode_wide().collect();
        source.push(0);
        destination.push(0);
        for attempt in 0..5 {
            // SAFETY: both buffers are NUL-terminated UTF-16 strings and remain
            // alive for the duration of the Win32 call.
            let ok = unsafe {
                MoveFileExW(
                    source.as_ptr(),
                    destination.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok != 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if attempt < 4 && is_transient_lock_error(&err) {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            return Err(err);
        }
        unreachable!()
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

fn bool_str(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_presets_roundtrip_and_detect() {
        for preset in MenuPreset::ALL {
            let menu = preset.to_menu_settings();
            assert_eq!(MenuPreset::detect(&menu), Some(preset));
        }
        assert!(!MenuPreset::Safe.to_menu_settings().show_quick_delete);
        assert!(MenuPreset::Full.to_menu_settings().show_background_sweep);
        assert!(MenuPreset::ShiftOnly.to_menu_settings().shift_only);
    }

    #[test]
    fn round_trips_through_text() {
        let settings = Settings {
            language: Language::Russian,
            theme: ThemePreference::Dark,
            menu: MenuSettings {
                enabled: true,
                layout: MenuLayout::Flat,
                icons: false,
                show_dialog: true,
                show_recycle: false,
                show_quick_delete: true,
                show_background: false,
                show_background_contents: true,
                show_background_sweep: true,
                shift_only: true,
            },
            default_mode: DefaultMode::Recycle,
            auto_close: false,
            journal: false,
            notify_failures: false,
            ignore_errors: true,
            threads: Some(6),
            impact: crate::parallelism::Impact::Fast,
            status: StatusSettings::default(),
            auto_yield_on_battery: true,
            instant_vacate: true,
            shred_passes: 7,
            silent_confirm_max_bytes: 1024 * 1024 * 50,
            silent_confirm_max_items: 500,
            notify_on_long_op: true,
            quarantine_remind_days: 14,
            custom_protected: vec![
                CustomProtectedEntry {
                    pattern: r"C:\Work\Important".to_owned(),
                    block: true,
                },
                CustomProtectedEntry {
                    pattern: r"D:\Archives\*".to_owned(),
                    block: false,
                },
            ],
        };
        assert_eq!(Settings::parse(&settings.to_text()), settings);
    }

    #[test]
    fn new_fields_parse_clamp_and_fallback_on_broken_values() {
        let clamped = Settings::parse(
            "theme = LIGHT\n\
             auto_yield_on_battery = yes\n\
             instant_vacate = 1\n\
             shred_passes = 0\n\
             silent_confirm_max_bytes = 4096\n\
             silent_confirm_max_items = 42\n\
             notify_on_long_op = on\n\
             quarantine_remind_days = 9999\n\
             menu.background_contents = true\n\
             custom_protected.block = C:\\Secrets\n\
             custom_protected.confirm = D:\\Backups\n\
             custom_protected.block = \n",
        );
        assert_eq!(clamped.theme, ThemePreference::Light);
        assert!(clamped.auto_yield_on_battery);
        assert!(clamped.instant_vacate);
        assert_eq!(clamped.shred_passes, 1);
        assert_eq!(clamped.silent_confirm_max_bytes, 4096);
        assert_eq!(clamped.silent_confirm_max_items, 42);
        assert!(clamped.notify_on_long_op);
        assert_eq!(clamped.quarantine_remind_days, 365);
        assert!(clamped.menu.show_background_contents);
        assert_eq!(
            clamped.custom_protected,
            vec![
                CustomProtectedEntry {
                    pattern: r"C:\Secrets".to_owned(),
                    block: true,
                },
                CustomProtectedEntry {
                    pattern: r"D:\Backups".to_owned(),
                    block: false,
                },
            ]
        );

        let upper_clamped = Settings::parse("shred_passes = 99\nquarantine_remind_days = 0\n");
        assert_eq!(upper_clamped.shred_passes, 35);
        assert_eq!(upper_clamped.quarantine_remind_days, 1);

        let broken = Settings::parse(
            "theme = neon\n\
             auto_yield_on_battery = maybe\n\
             instant_vacate = nope\n\
             shred_passes = abc\n\
             silent_confirm_max_bytes = -1\n\
             silent_confirm_max_items = many\n\
             notify_on_long_op = 2\n\
             quarantine_remind_days = never\n\
             menu.background_contents = huh\n\
             custom_protected.block = bad\0value\n\
             custom_protected.confirm =   \n",
        );
        assert_eq!(broken, Settings::default());

        let with_invalid_entries = Settings {
            shred_passes: 200,
            quarantine_remind_days: 0,
            custom_protected: vec![
                CustomProtectedEntry {
                    pattern: "  ".to_owned(),
                    block: true,
                },
                CustomProtectedEntry {
                    pattern: "line1\nline2".to_owned(),
                    block: true,
                },
                CustomProtectedEntry {
                    pattern: "valid/path".to_owned(),
                    block: false,
                },
            ],
            ..Settings::default()
        };
        let reparsed = Settings::parse(&with_invalid_entries.to_text());
        assert_eq!(reparsed.shred_passes, 35);
        assert_eq!(reparsed.quarantine_remind_days, 1);
        assert_eq!(
            reparsed.custom_protected,
            vec![CustomProtectedEntry {
                pattern: "valid/path".to_owned(),
                block: false,
            }]
        );
    }

    #[test]
    fn taskbar_position_roundtrips_and_unknown_modes_fall_back() {
        let settings = Settings::parse(
            "status.placement = taskbar\nstatus.x = 247\nstatus.taskbar_progress = off",
        );
        assert_eq!(settings.status.placement, StatusPlacement::Taskbar);
        assert!(!settings.status.taskbar_progress);
        assert_eq!(Settings::parse(&settings.to_text()), settings);
        assert_eq!(
            Settings::parse("status.placement = ?").status,
            StatusSettings::default()
        );
    }

    #[test]
    fn settings_presets_apply_and_detect_cleanly() {
        for preset in SettingsPreset::ALL {
            let mut s = Settings {
                language: Language::Russian,
                theme: ThemePreference::Dark,
                ..Settings::default()
            };
            preset.apply(&mut s);
            assert_eq!(SettingsPreset::detect(&s), Some(preset));
            assert_eq!(s.language, Language::Russian);
            assert_eq!(s.theme, ThemePreference::Dark);
        }
        let custom = Settings {
            threads: Some(7),
            ..Settings::default()
        };
        assert_eq!(SettingsPreset::detect(&custom), None);
    }

    #[test]
    fn tolerates_garbage_and_unknown_keys() {
        let parsed = Settings::parse(
            "# comment\nmenu.icons = off\nthreads = 999\nfuture.option = 1\nnot a line\nlanguage = xx\n",
        );
        let expected = Settings {
            menu: MenuSettings {
                icons: false,
                ..MenuSettings::default()
            },
            ..Settings::default()
        };
        assert_eq!(parsed, expected);
    }

    #[test]
    fn load_ignores_oversized_settings_file() {
        let root = std::env::temp_dir().join(format!(
            "zap-settings-oversized-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join("settings.ini");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&path, vec![b'x'; (MAX_SETTINGS_BYTES + 1) as usize]).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            MAX_SETTINGS_BYTES + 1
        );
        assert_eq!(Settings::load_from(&path), Settings::default());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(unix)]
    fn load_from_rejects_symlink_without_reading_target() {
        use std::os::unix::fs::symlink;

        let dir = std::env::temp_dir().join(format!(
            "zap-settings-link-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.ini");
        let link = dir.join("settings.ini");
        std::fs::write(&target, "language = ru\n").unwrap();
        symlink(&target, &link).unwrap();
        assert_eq!(Settings::load_from(&link), Settings::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_to_replaces_existing_file() {
        let root = std::env::temp_dir().join(format!(
            "zap-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = root.join("settings.ini");
        let first = Settings {
            language: Language::English,
            ..Settings::default()
        };
        first.save_to(&path).unwrap();
        let second = Settings {
            language: Language::Russian,
            ..Settings::default()
        };
        second.save_to(&path).unwrap();
        assert_eq!(
            Settings::parse(&std::fs::read_to_string(&path).unwrap()).language,
            Language::Russian
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn save_to_accepts_relative_path_without_parent_directory() {
        let path = PathBuf::from(format!(
            "zap-settings-relative-{}.ini",
            rand::random::<u64>()
        ));
        let settings = Settings::default();
        settings.save_to(&path).unwrap();
        assert!(path.is_file());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn concurrent_saves_do_not_corrupt_settings() {
        let root = std::env::temp_dir().join(format!(
            "zap-settings-concurrent-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("settings.ini");
        Settings::default().save_to(&path).unwrap();

        let workers: Vec<_> = (0..6usize)
            .map(|worker_id| {
                let path = path.clone();
                thread::spawn(move || {
                    for iter in 0..8usize {
                        let s = Settings {
                            language: match (worker_id + iter) % 2 {
                                0 => Language::English,
                                _ => Language::Russian,
                            },
                            theme: ThemePreference::ALL[(worker_id + iter) % 3],
                            shred_passes: ((worker_id + iter) % 10 + 1) as u8,
                            ..Settings::default()
                        };
                        s.save_to(&path).unwrap();
                    }
                })
            })
            .collect();

        for handle in workers {
            handle.join().unwrap();
        }

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("version = 1"));
        assert!(raw.contains("language = "));
        assert!(raw.contains("theme = "));
        let loaded = Settings::load_from(&path);
        assert!(matches!(
            loaded.language,
            Language::English | Language::Russian
        ));
        assert!((1..=10).contains(&loaded.shred_passes));
        assert!(!lock_path_for(&path).exists());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn update_at_preserves_concurrent_edits() {
        let root = std::env::temp_dir().join(format!(
            "zap-settings-merge-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let path = root.join("settings.ini");
        Settings::default().save_to(&path).unwrap();

        let p1 = path.clone();
        let t1 = thread::spawn(move || {
            Settings::update_at(&p1, |s| s.theme = ThemePreference::Dark).unwrap();
        });
        let p2 = path.clone();
        let t2 = thread::spawn(move || {
            Settings::update_at(&p2, |s| s.auto_yield_on_battery = true).unwrap();
        });
        let p3 = path.clone();
        let t3 = thread::spawn(move || {
            Settings::update_at(&p3, |s| s.instant_vacate = true).unwrap();
        });
        let p4 = path.clone();
        let t4 = thread::spawn(move || {
            Settings::update_at(&p4, |s| s.shred_passes = 9).unwrap();
        });

        t1.join().unwrap();
        t2.join().unwrap();
        t3.join().unwrap();
        t4.join().unwrap();

        let final_settings = Settings::load_from(&path);
        assert_eq!(final_settings.theme, ThemePreference::Dark);
        assert!(final_settings.auto_yield_on_battery);
        assert!(final_settings.instant_vacate);
        assert_eq!(final_settings.shred_passes, 9);
        assert!(!lock_path_for(&path).exists());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn stale_lock_file_is_recovered() {
        let root = std::env::temp_dir().join(format!(
            "zap-settings-stale-lock-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("settings.ini");
        let lock_path = lock_path_for(&path);
        std::fs::write(&lock_path, "999999\n").unwrap();

        {
            let _lock =
                SettingsLock::acquire_with(&path, Duration::from_secs(1), Duration::ZERO).unwrap();
            assert!(lock_path.exists());
        }
        assert!(!lock_path.exists());

        let _ = std::fs::remove_dir_all(root);
    }
}
