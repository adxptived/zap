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
use zap::risk::RiskBadge;
use zap::settings::{DefaultMode, ThemePreference};

#[cfg_attr(not(windows), allow(dead_code))]
pub fn language_label(setting: Language, ui_lang: Language) -> &'static str {
    match setting {
        Language::Auto => pick(ui_lang, "Auto (System)", "Авто (система)"),
        Language::English => "English",
        Language::Russian => "Русский",
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn impact_label(impact: Impact, ui_lang: Language) -> &'static str {
    match impact {
        Impact::Low => pick(ui_lang, "Low", "Низкая"),
        Impact::Balanced => pick(ui_lang, "Balanced", "Баланс"),
        Impact::Fast => pick(ui_lang, "Max", "Макс"),
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn mode_label(mode: DefaultMode, ui_lang: Language) -> &'static str {
    match mode {
        DefaultMode::Delete => pick(ui_lang, "Permanent delete", "Удалить навсегда"),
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

#[cfg_attr(not(windows), allow(dead_code))]
pub fn theme_label(theme: ThemePreference, ui_lang: Language) -> &'static str {
    match theme {
        ThemePreference::System => pick(ui_lang, "System", "Системная"),
        ThemePreference::Light => pick(ui_lang, "Light", "Светлая"),
        ThemePreference::Dark => pick(ui_lang, "Dark", "Тёмная"),
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn risk_badge_label(badge: &RiskBadge, ui_lang: Language) -> String {
    match badge {
        RiskBadge::CloudFile => pick(ui_lang, "Cloud", "Облако").to_owned(),
        RiskBadge::GitRepo => pick(ui_lang, "Git repo", "Git-репозиторий").to_owned(),
        RiskBadge::NetworkPath => pick(ui_lang, "Network", "Сеть").to_owned(),
        RiskBadge::HardLinkedShred { links } => format!(
            "{} ({links})",
            pick(ui_lang, "Hard links", "Жёсткие ссылки")
        ),
        RiskBadge::AlternateDataStreams { count } => {
            format!("{} ({count})", pick(ui_lang, "ADS", "Потоки ADS"))
        }
        RiskBadge::VerbatimBrokenName => pick(ui_lang, "Special path", "Особый путь").to_owned(),
        RiskBadge::CustomProtectedConfirm { pattern } => {
            format!("{}: {pattern}", pick(ui_lang, "Protected", "Защищено"))
        }
        RiskBadge::CustomProtectedBlock { pattern } => {
            format!("{}: {pattern}", pick(ui_lang, "Blocked", "Заблокировано"))
        }
    }
}

// Navigation / secondary tools
#[cfg_attr(not(windows), allow(dead_code))]
pub fn nav_journal(lang: Language) -> &'static str {
    pick(lang, "History", "История")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn nav_sweep(lang: Language) -> &'static str {
    pick(lang, "Cleanup", "Очистка")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn nav_recipes(lang: Language) -> &'static str {
    pick(lang, "Recipes", "Рецепты")
}

// Journal
#[cfg_attr(not(windows), allow(dead_code))]
pub fn journal_errors_only(lang: Language) -> &'static str {
    pick(lang, "Errors only", "Только ошибки")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn journal_empty(lang: Language) -> &'static str {
    pick(
        lang,
        "No operations yet.",
        "Здесь появятся завершённые операции.",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn journal_30d_header(lang: Language) -> &'static str {
    pick(lang, "Last 30 days", "За последние 30 дней")
}

// Sweep
#[cfg_attr(not(windows), allow(dead_code))]
pub fn sweep_scan(lang: Language) -> &'static str {
    pick(lang, "Scan artifacts", "Найти лишние файлы")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn sweep_scanning(lang: Language) -> &'static str {
    pick(lang, "Scanning…", "Сканирование…")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn sweep_queue_selected(lang: Language) -> &'static str {
    pick(lang, "Queue selected", "В очередь")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn sweep_empty(lang: Language) -> &'static str {
    pick(
        lang,
        "No build artifacts found.",
        "Артефакты сборки не найдены.",
    )
}

// Recipes
#[cfg_attr(not(windows), allow(dead_code))]
pub fn recipes_reload(lang: Language) -> &'static str {
    pick(lang, "Reload", "Обновить")
}

// Queue filters & modes
#[cfg_attr(not(windows), allow(dead_code))]
pub fn filters_title(lang: Language) -> &'static str {
    pick(lang, "Filters", "Фильтры")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn filter_include_label(lang: Language) -> &'static str {
    pick(lang, "Include", "Включить")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn filter_min_size_label(lang: Language) -> &'static str {
    pick(lang, "Min size", "Мин. размер")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn filter_older_than_label(lang: Language) -> &'static str {
    pick(lang, "Older than", "Старше")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn filter_preview_button(lang: Language) -> &'static str {
    pick(lang, "Preview filter", "Проверить фильтр")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn contents_only_label(lang: Language) -> &'static str {
    pick(lang, "Empty contents only", "Очистить только содержимое")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn prune_empty_label(lang: Language) -> &'static str {
    pick(lang, "Prune empty folders", "Удалять пустые папки")
}

// Lock recovery & reboot scheduling
#[cfg_attr(not(windows), allow(dead_code))]
pub fn locked_by_label(lang: Language) -> &'static str {
    pick(lang, "Locked by", "Занято процессом")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn watch_and_retry(lang: Language) -> &'static str {
    pick(lang, "Watch & Retry", "Ждать освобождения")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn stop_watching(lang: Language) -> &'static str {
    pick(lang, "Stop watching", "Остановить ожидание")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn watching_locks(lang: Language) -> &'static str {
    pick(
        lang,
        "Watching locked files…",
        "Ожидание освобождения файлов…",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn schedule_on_reboot(lang: Language) -> &'static str {
    pick(lang, "Delete on reboot", "Удалить при перезагрузке")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn scheduled_on_reboot_summary(lang: Language, scheduled: usize, failed: usize) -> String {
    if failed == 0 {
        format!(
            "{}: {scheduled}",
            pick(
                lang,
                "Scheduled for reboot",
                "Запланировано на перезагрузку"
            )
        )
    } else {
        format!(
            "{}: {scheduled}, {}: {failed}",
            pick(
                lang,
                "Scheduled for reboot",
                "Запланировано на перезагрузку"
            ),
            pick(lang, "failed", "ошибок")
        )
    }
}

// Operation timings
#[cfg_attr(not(windows), allow(dead_code))]
pub fn timings_label(lang: Language) -> &'static str {
    pick(lang, "Timings", "Время выполнения")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn timings_summary(
    lang: Language,
    scan_ms: u64,
    delete_ms: u64,
    total_ms: u64,
    profile: &str,
) -> String {
    format!(
        "{}: {scan_ms} ms · {}: {delete_ms} ms · {}: {total_ms} ms ({profile})",
        pick(lang, "Scan", "Скан"),
        pick(lang, "Delete", "Удаление"),
        pick(lang, "Total", "Всего"),
    )
}

// Settings additions
#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_theme(lang: Language) -> &'static str {
    pick(lang, "Theme", "Тема")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_auto_yield(lang: Language) -> &'static str {
    pick(lang, "Auto-yield on battery", "Снижать нагрузку от батареи")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_auto_yield_hint(lang: Language) -> &'static str {
    pick(
        lang,
        "Lower worker priority and threads when unplugged.",
        "Снижать приоритет и число потоков при работе от аккумулятора.",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_instant_vacate(lang: Language) -> &'static str {
    pick(lang, "Instant vacate", "Мгновенное освобождение пути")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_instant_vacate_hint(lang: Language) -> &'static str {
    pick(
        lang,
        "Rename folder aside first so the path is free immediately.",
        "Сначала переименовать папку, чтобы сразу освободить имя.",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_shred_passes(lang: Language) -> &'static str {
    pick(lang, "Shred passes", "Сколько раз перезаписывать данные")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_escalation_threshold(lang: Language) -> &'static str {
    pick(
        lang,
        "Silent delete safety limit",
        "Порог подтверждения тихого удаления",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_escalation_hint(lang: Language) -> &'static str {
    pick(
        lang,
        "Open confirmation dialog if silent delete exceeds size or item count.",
        "Открывать окно подтверждения при превышении размера или числа файлов.",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_notify_long_op(lang: Language) -> &'static str {
    pick(
        lang,
        "Notify after long operations",
        "Уведомлять после долгих операций",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_custom_protected(lang: Language) -> &'static str {
    pick(
        lang,
        "Custom protected paths",
        "Пользовательские защищённые пути",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_custom_protected_add(lang: Language) -> &'static str {
    pick(lang, "Add rule", "Добавить правило")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_custom_protected_block(lang: Language) -> &'static str {
    pick(lang, "Block", "Блокировать")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_custom_protected_confirm(lang: Language) -> &'static str {
    pick(lang, "Confirm", "Подтверждать")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn setting_background_contents(lang: Language) -> &'static str {
    pick(
        lang,
        "Empty this folder… (background menu)",
        "Очистить содержимое папки… (фон папки)",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn copy_tc_command(lang: Language) -> &'static str {
    pick(
        lang,
        "Copy Total Commander command",
        "Копировать команду для Total Commander",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn copy_everything_command(lang: Language) -> &'static str {
    pick(
        lang,
        "Copy Everything command",
        "Копировать команду для Everything",
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn copied_label(lang: Language) -> &'static str {
    pick(lang, "Copied", "Скопировано")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn check_for_updates(lang: Language) -> &'static str {
    pick(lang, "Check for updates", "Проверить обновления")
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
