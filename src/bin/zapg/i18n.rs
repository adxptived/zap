//! Minimal two-language support for the dialog. Strings live at their call
//! sites as `(english, russian)` pairs, which keeps them readable in context
//! and makes a missing translation impossible.

use zap::settings::Language;

/// Pick the string for `lang` (already resolved, never `Auto`).
#[inline]
pub fn pick(lang: Language, en: &'static str, ru: &'static str) -> &'static str {
    match lang {
        Language::Russian => ru,
        _ => en,
    }
}

pub use zap::messages::{localize as localize_error, plural};
use zap::parallelism::Impact;
use zap::settings::DefaultMode;

#[cfg_attr(not(all(windows, feature = "gpui")), allow(dead_code))]
pub fn language_label(setting: Language, ui_lang: Language) -> &'static str {
    match setting {
        Language::Auto => pick(ui_lang, "Auto (System)", "Авто (система)"),
        Language::English => "English",
        Language::Russian => "Русский",
    }
}

#[cfg_attr(not(all(windows, feature = "gpui")), allow(dead_code))]
pub fn impact_label(impact: Impact, ui_lang: Language) -> &'static str {
    match impact {
        Impact::Low => pick(ui_lang, "Low", "Низкая"),
        Impact::Balanced => pick(ui_lang, "Balanced", "Баланс"),
        Impact::Fast => pick(ui_lang, "Max", "Макс"),
    }
}

#[cfg_attr(not(all(windows, feature = "gpui")), allow(dead_code))]
pub fn mode_label(mode: DefaultMode, ui_lang: Language) -> &'static str {
    match mode {
        DefaultMode::Delete => pick(ui_lang, "Quick delete", "Быстрое удаление"),
        DefaultMode::Recycle => pick(ui_lang, "Recycle Bin", "В корзину"),
        DefaultMode::Shred => pick(ui_lang, "Shred", "Затирание"),
    }
}

/// "item"/"items" in English; "элемент"/"элемента"/"элементов" in Russian.
pub fn items_word(lang: Language, n: u64) -> &'static str {
    plural(
        lang,
        n,
        ["item", "items"],
        ["элемент", "элемента", "элементов"],
    )
}

pub fn files_word(lang: Language, n: u64) -> &'static str {
    plural(lang, n, ["file", "files"], ["файл", "файла", "файлов"])
}

pub fn folders_word(lang: Language, n: u64) -> &'static str {
    plural(lang, n, ["folder", "folders"], ["папка", "папки", "папок"])
}

pub fn links_word(lang: Language, n: u64) -> &'static str {
    plural(lang, n, ["link", "links"], ["ссылка", "ссылки", "ссылок"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_plurals() {
        let ru = |n| items_word(Language::Russian, n);
        assert_eq!(ru(1), "элемент");
        assert_eq!(ru(3), "элемента");
        assert_eq!(ru(5), "элементов");
        assert_eq!(ru(11), "элементов");
        assert_eq!(ru(12), "элементов");
        assert_eq!(ru(21), "элемент");
        assert_eq!(ru(104), "элемента");
        assert_eq!(items_word(Language::English, 1), "item");
        assert_eq!(items_word(Language::English, 2), "items");
        assert_eq!(files_word(Language::Russian, 22), "файла");
        assert_eq!(folders_word(Language::Russian, 1), "папка");
        assert_eq!(folders_word(Language::English, 0), "folders");
    }
}
