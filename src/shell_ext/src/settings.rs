//! Lightweight settings reader for the in-proc shell extension DLL.
//!
//! Mirrors the menu keys from `%APPDATA%\zap\settings.ini` without pulling any
//! third-party dependencies into `explorer.exe`.

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Auto,
    English,
    Russian,
}

impl Language {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "en" => Some(Self::English),
            "ru" => Some(Self::Russian),
            _ => None,
        }
    }

    pub fn resolve(self) -> Self {
        match self {
            Self::Auto => system_language(),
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
    // SAFETY: GetUserDefaultUILanguage takes no parameters and returns a LANGID.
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
    #[default]
    Submenu,
    Flat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Dialog,
    Recycle,
    QuickDelete,
}

impl MenuAction {
    pub fn canonical_verb(self) -> &'static str {
        match self {
            Self::Dialog => "zap_dialog",
            Self::Recycle => "zap_recycle",
            Self::QuickDelete => "zap_delete",
        }
    }

    pub fn from_verb(verb: &str) -> Option<Self> {
        match verb {
            "zap_dialog" => Some(Self::Dialog),
            "zap_recycle" => Some(Self::Recycle),
            "zap_delete" => Some(Self::QuickDelete),
            _ => None,
        }
    }

    /// Pure dispatch contract; building it never creates the handoff or runs a process.
    pub fn launch(self) -> Launch {
        match self {
            Self::Dialog => Launch {
                executable: "zapg.exe",
                args: &["--consume-paths-file"],
                windowless: false,
            },
            Self::Recycle => Launch {
                executable: "zapw.exe",
                args: &["--yes", "--recycle", "--consume-paths-file"],
                windowless: true,
            },
            Self::QuickDelete => Launch {
                executable: "zapw.exe",
                args: &["--yes", "--consume-paths-file"],
                windowless: true,
            },
        }
    }

    pub fn label(self, lang: Language, layout: MenuLayout) -> &'static str {
        match (lang.resolve(), layout, self) {
            (Language::Russian, MenuLayout::Submenu, Self::Dialog) => "Удалить с подтверждением…",
            (Language::Russian, MenuLayout::Submenu, Self::Recycle) => "Переместить в корзину",
            (Language::Russian, MenuLayout::Submenu, Self::QuickDelete) => {
                "Удалить навсегда (без подтверждения)"
            }
            (Language::Russian, MenuLayout::Flat, Self::Dialog) => "Zap: удалить с подтверждением…",
            (Language::Russian, MenuLayout::Flat, Self::Recycle) => "Zap: переместить в корзину",
            (Language::Russian, MenuLayout::Flat, Self::QuickDelete) => {
                "Zap: удалить навсегда (без подтверждения)"
            }
            (_, MenuLayout::Submenu, Self::Dialog) => "Delete with confirmation…",
            (_, MenuLayout::Submenu, Self::Recycle) => "Move to Recycle Bin",
            (_, MenuLayout::Submenu, Self::QuickDelete) => "Delete permanently (no confirmation)",
            (_, MenuLayout::Flat, Self::Dialog) => "Zap: Delete with confirmation…",
            (_, MenuLayout::Flat, Self::Recycle) => "Zap: Move to Recycle Bin",
            (_, MenuLayout::Flat, Self::QuickDelete) => "Zap: Delete permanently (no confirmation)",
        }
    }

    pub fn help_text(self, lang: Language) -> &'static str {
        match (lang.resolve(), self) {
            (Language::Russian, Self::Dialog) => "Открыть окно подтверждения Zap",
            (Language::Russian, Self::Recycle) => {
                "Переместить выбранные объекты в корзину через Zap"
            }
            (Language::Russian, Self::QuickDelete) => {
                "Удалить выбранные объекты навсегда, без подтверждения"
            }
            (_, Self::Dialog) => "Open Zap confirmation dialog for selected items",
            (_, Self::Recycle) => "Move selected items to the Recycle Bin using Zap",
            (_, Self::QuickDelete) => "Permanently delete selected items without confirmation",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub executable: &'static str,
    pub args: &'static [&'static str],
    pub windowless: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellMenuConfig {
    pub language: Language,
    pub enabled: bool,
    pub layout: MenuLayout,
    pub icons: bool,
    pub show_dialog: bool,
    pub show_recycle: bool,
    pub show_quick_delete: bool,
    pub shift_only: bool,
}

impl Default for ShellMenuConfig {
    fn default() -> Self {
        Self {
            language: Language::Auto,
            enabled: true,
            layout: MenuLayout::Submenu,
            icons: true,
            show_dialog: true,
            show_recycle: true,
            show_quick_delete: true,
            shift_only: false,
        }
    }
}

pub fn settings_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("zap").join("settings.ini")
}

impl ShellMenuConfig {
    pub fn load() -> Self {
        std::fs::read_to_string(settings_path())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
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
                "language" => cfg.language = Language::parse(value).unwrap_or(cfg.language),
                "menu.enabled" => cfg.enabled = flag.unwrap_or(cfg.enabled),
                "menu.layout" => {
                    cfg.layout = match value {
                        "flat" => MenuLayout::Flat,
                        "submenu" => MenuLayout::Submenu,
                        _ => cfg.layout,
                    }
                }
                "menu.icons" => cfg.icons = flag.unwrap_or(cfg.icons),
                "menu.dialog" => cfg.show_dialog = flag.unwrap_or(cfg.show_dialog),
                "menu.recycle" => cfg.show_recycle = flag.unwrap_or(cfg.show_recycle),
                "menu.quick_delete" => {
                    cfg.show_quick_delete = flag.unwrap_or(cfg.show_quick_delete)
                }
                "menu.shift_only" => cfg.shift_only = flag.unwrap_or(cfg.shift_only),
                _ => {}
            }
        }
        cfg
    }

    pub fn visible(&self, has_selection: bool, flags: u32) -> bool {
        const CMF_DEFAULTONLY: u32 = 0x0001;
        const CMF_NOVERBS: u32 = 0x0008;
        const CMF_EXTENDEDVERBS: u32 = 0x0100;
        self.enabled
            && has_selection
            && (flags & (CMF_DEFAULTONLY | CMF_NOVERBS)) == 0
            && (!self.shift_only || (flags & CMF_EXTENDEDVERBS) != 0)
    }

    /// Actions to display in menu order, each paired with `separator_before`.
    pub fn build_actions(&self) -> Vec<(MenuAction, bool)> {
        let mut actions = Vec::with_capacity(3);
        if self.show_dialog {
            actions.push((MenuAction::Dialog, false));
        }
        if self.show_recycle {
            actions.push((MenuAction::Recycle, false));
        }
        if self.show_quick_delete {
            let sep = self.layout == MenuLayout::Submenu && !actions.is_empty();
            actions.push((MenuAction::QuickDelete, sep));
        }
        actions
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_defaults_and_overrides() {
        let cfg = ShellMenuConfig::parse(
            "language = ru\nmenu.layout = flat\nmenu.icons = off\nmenu.recycle = false\nmenu.shift_only = yes\nunknown = 123\n",
        );
        assert_eq!(cfg.language, Language::Russian);
        assert_eq!(cfg.layout, MenuLayout::Flat);
        assert!(!cfg.icons);
        assert!(cfg.show_dialog);
        assert!(!cfg.show_recycle);
        assert!(cfg.show_quick_delete);
        assert!(cfg.shift_only);

        let actions = cfg.build_actions();
        assert_eq!(
            actions,
            vec![
                (MenuAction::Dialog, false),
                (MenuAction::QuickDelete, false)
            ]
        );
    }

    #[test]
    fn submenu_adds_separator_before_quick_delete_when_preceded() {
        let cfg = ShellMenuConfig::default();
        assert_eq!(
            cfg.build_actions(),
            vec![
                (MenuAction::Dialog, false),
                (MenuAction::Recycle, false),
                (MenuAction::QuickDelete, true),
            ]
        );

        let only_quick = ShellMenuConfig {
            show_dialog: false,
            show_recycle: false,
            show_quick_delete: true,
            ..ShellMenuConfig::default()
        };
        assert_eq!(
            only_quick.build_actions(),
            vec![(MenuAction::QuickDelete, false)]
        );
    }
}
