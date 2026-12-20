#[path = "outcome.rs"]
pub mod outcome;
#[path = "palette.rs"]
pub mod palette;
#[path = "path_entry.rs"]
pub mod path_entry;
#[path = "report_rows.rs"]
pub mod report_rows;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Preview,
    Recycle,
    Delete,
    Shred,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Preview, Self::Recycle, Self::Delete, Self::Shred];
    pub fn from_flags(dry: bool, bin: bool, shred: bool) -> Self {
        if dry {
            Self::Preview
        } else if bin {
            Self::Recycle
        } else if shred {
            Self::Shred
        } else {
            Self::Delete
        }
    }
    pub fn plain_enter(self) -> bool {
        matches!(self, Self::Preview | Self::Recycle)
    }
    pub fn choose(self, running: bool, locked: bool) -> Option<(bool, bool, bool)> {
        (!running && !locked).then_some(match self {
            Self::Preview => (true, false, false),
            Self::Recycle => (false, true, false),
            Self::Delete => (false, false, false),
            Self::Shred => (false, false, true),
        })
    }
}

pub fn button_activation_enabled(allow_keyboard: bool, pointer: bool, key: bool) -> bool {
    pointer || (allow_keyboard && key)
}

/// The queue visible to the user when an activation was dispatched.
/// Generation also catches replacement by an equally large selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Review {
    pub mode: Mode,
    pub roots: usize,
    pub generation: u64,
    pub confirmed: bool,
}
impl Review {
    pub fn accepts(self, visible: Option<Self>, enabled: bool) -> bool {
        enabled && self.roots != 0 && visible == Some(self)
    }
    pub fn enter_shortcut(self, queue_has_focus: bool) -> bool {
        queue_has_focus && self.mode.plain_enter()
    }
}

pub fn selected_after_removal(
    len: usize,
    selected: Option<usize>,
    removed: usize,
) -> Option<usize> {
    let last = len.checked_sub(1)?;
    selected.map(|old| if removed < old { old - 1 } else { old }.min(last))
}

// Reserve additional space for broad glyphs in the narrowest column. A
// fixed character count alone loses the suffix for emoji and CJK names.
fn column_width(c: char) -> usize {
    if c as u32 >= 0x2e80
        || matches!(
            c,
            'W' | 'M'
                | 'm'
                | 'Ж'
                | 'Ш'
                | 'Щ'
                | 'Ю'
                | 'Ф'
                | 'Ы'
                | 'ж'
                | 'ш'
                | 'щ'
                | 'ю'
                | '@'
                | '%'
        )
    {
        2
    } else {
        1
    }
}
fn prefix_bytes(text: &str, mut cells: usize) -> usize {
    for (i, c) in text.char_indices() {
        let width = column_width(c);
        if width > cells {
            return i;
        }
        cells -= width;
    }
    text.len()
}
fn suffix_start(text: &str, mut cells: usize) -> usize {
    for (i, c) in text.char_indices().rev() {
        let width = column_width(c);
        if width > cells {
            return i + c.len_utf8();
        }
        cells -= width;
    }
    0
}

/// Keep both ends, in particular the extension, without a filesystem call.
pub fn file_caption(name: &str) -> String {
    if prefix_bytes(name, 31) == name.len() {
        return name.to_owned();
    }
    format!(
        "{}…{}",
        &name[..prefix_bytes(name, 17)],
        &name[suffix_start(name, 13)..]
    )
}
pub fn folder_caption(path: &std::path::Path, budget: usize) -> String {
    let text = path.to_string_lossy();
    if suffix_start(&text, budget) == 0 {
        return text.into_owned();
    }
    format!(
        "…{}",
        &text[suffix_start(&text, budget.saturating_sub(1))..]
    )
}

/// Late additions require their own acknowledgement even if Ctrl+Enter repeats.
pub fn can_commit(mode: Mode, selection_changed: bool, eligible: bool) -> bool {
    eligible && (mode == Mode::Preview || !selection_changed)
}

pub fn full_path_display(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    // Leave room for full-width ideographs and emoji in the narrow path sheet.
    let mut used = 0;
    // Prefer a break after a word or a path component, not in a word or an
    // OS error number. Long unbroken filenames still need a hard line limit.
    let cells = |ch: char| if ch as u32 >= 0x2e80 { 2usize } else { 1 };
    for token in path.split_inclusive([' ', '\\', '/', '-', '\n']) {
        let width = token.chars().map(cells).sum::<usize>();
        if used != 0 && width <= 40 && used + width > 40 {
            out.push('\n');
            used = 0;
        }
        for ch in token.chars() {
            if ch == '\n' {
                out.push(ch);
                used = 0;
                continue;
            }
            if used + cells(ch) > 40 {
                out.push('\n');
                used = 0;
            }
            out.push(ch);
            used += cells(ch);
        }
    }
    out
}

pub fn adjust_offset(value: i32, delta: isize) -> i32 {
    (value.clamp(0, 16384) + (delta.signum() as i32) * 16).clamp(0, 16384)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hud_offsets_stay_bounded_even_for_imported_outliers() {
        for (value, delta, expected) in [
            (0, -1, 0),
            (123, 1, 139),
            (i32::MIN, 1, 16),
            (i32::MAX, -1, 16368),
            (16380, 1, 16384),
        ] {
            assert_eq!(adjust_offset(value, delta), expected);
        }
    }
    #[test]
    fn mode_lock_and_keyboard_policy() {
        for mode in Mode::ALL {
            assert_eq!(mode.choose(true, false), None);
            assert_eq!(mode.choose(false, true), None);
            let (a, b, c) = mode.choose(false, false).unwrap();
            assert_eq!(Mode::from_flags(a, b, c), mode);
            assert_eq!(mode.plain_enter(), a || b);
        }
    }

    #[test]
    fn irreversible_buttons_have_no_implicit_keyboard_click() {
        assert!(button_activation_enabled(false, true, false));
        assert!(!button_activation_enabled(false, false, true));
        assert!(!button_activation_enabled(false, false, false));
        assert!(button_activation_enabled(true, false, true));
        assert!(!button_activation_enabled(true, false, false));
    }

    #[test]
    fn enter_is_not_a_queue_shortcut_while_a_button_owns_focus() {
        for mode in Mode::ALL {
            let intent = Review {
                mode,
                roots: 1,
                generation: 0,
                confirmed: false,
            };
            assert!(!intent.enter_shortcut(false));
            assert_eq!(
                intent.enter_shortcut(true),
                matches!(mode, Mode::Preview | Mode::Recycle)
            );
        }
    }
    #[test]
    fn late_targets_require_a_new_acknowledgement() {
        for mode in Mode::ALL {
            assert!(!can_commit(mode, true, false));
            assert!(!can_commit(mode, false, false));
            assert_eq!(can_commit(mode, true, true), mode == Mode::Preview);
            assert!(can_commit(mode, false, true));
        }
    }

    #[test]
    fn activation_rejects_stale_mode_consent_selection_and_empty_list() {
        let old = Review {
            mode: Mode::Recycle,
            roots: 5,
            generation: 1,
            confirmed: true,
        };
        for changed in [
            Review {
                mode: Mode::Delete,
                ..old
            },
            Review {
                mode: Mode::Shred,
                ..old
            },
            Review {
                generation: 2,
                ..old
            },
            Review { roots: 6, ..old },
            Review {
                confirmed: false,
                ..old
            },
        ] {
            assert!(!changed.accepts(Some(old), true))
        }
        let empty = Review { roots: 0, ..old };
        assert!(!empty.accepts(Some(empty), true));
        assert!(!old.accepts(None, true));
        assert!(!old.accepts(Some(old), false));
        assert!(old.accepts(Some(old), true));
    }

    #[test]
    fn removal_tracks_the_selected_target_or_nearest_survivor() {
        assert_eq!(selected_after_removal(4, Some(3), 1), Some(2));
        assert_eq!(selected_after_removal(3, Some(1), 1), Some(1));
        assert_eq!(selected_after_removal(2, Some(2), 2), Some(1));
        assert_eq!(selected_after_removal(0, Some(0), 0), None);
    }

    #[test]
    fn row_caption_preserves_suffix_and_short_names() {
        assert_eq!(file_caption("счёт.pdf"), "счёт.pdf");
        let name = format!("{}-фото.пример.png", "📁".repeat(50));
        let clipped = file_caption(&name);
        assert!(clipped.starts_with("📁📁"));
        assert!(clipped.ends_with("пример.png"));
        assert!(clipped.chars().map(column_width).sum::<usize>() <= 31);
        let long = std::path::Path::new("Контейнер/Проверка повторного запуска/Временные файлы");
        let parent = folder_caption(long, 34);
        assert!(parent.starts_with('…') && parent.ends_with("Временные файлы"));
        assert!(parent.chars().map(column_width).sum::<usize>() <= 34);
        assert_eq!(folder_caption(std::path::Path::new("Бюро"), 34), "Бюро");
    }
    #[test]
    fn wrap_prefers_word_and_directory_boundaries() {
        let msg = "The process cannot access the file (os error 32)";
        let wrapped = full_path_display(msg);
        assert!(wrapped.contains("error 32)"));
        assert_eq!(wrapped.replace('\n', ""), msg);
        let path = r"C:\Projects\January\ProjectOne\Meeting notes.txt";
        assert_eq!(full_path_display(path).replace('\n', ""), path);
    }
    #[test]
    fn long_path_is_wrapped_without_losing_unicode() {
        let raw = format!(r"\\?\UNC\сервер\{}\文件.txt", "Ю🔒".repeat(75));
        let display = full_path_display(&raw);
        assert_eq!(display.replace('\n', ""), raw);
        assert!(display.lines().all(|line| line
            .chars()
            .map(|c| if c as u32 >= 0x2e80 { 2 } else { 1 })
            .sum::<usize>()
            <= 40));
    }
}
