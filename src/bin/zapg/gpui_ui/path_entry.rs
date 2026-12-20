//! Single-path editor independent of any native window. Offsets passed by the
//! Windows input method are UTF-16; String editing always uses UTF-8 boundaries.
use std::ops::Range;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Empty,
    Multiple,
    Absolute,
    Unsafe,
    Missing,
    Denied,
    Unsupported,
    Clipboard,
    TooLong,
    QueueLimit,
}
#[derive(Default, Debug, PartialEq, Eq)]
pub enum State {
    #[default]
    Editing,
    Checking,
    Rejected(Issue),
    Ready {
        path: PathBuf,
        folder: bool,
    },
}

#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
    pub marked: Option<Range<usize>>,
    pub state: State,
    pub revision: u64,
}
impl Draft {
    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }
    pub fn move_to(&mut self, byte: usize, extend: bool) {
        let mut pos = byte.min(self.text.len());
        while !self.text.is_char_boundary(pos) {
            pos -= 1;
        }
        self.cursor = pos;
        if !extend {
            self.anchor = pos;
        }
    }
    pub fn horizontal(&mut self, right: bool, extend: bool) {
        let range = self.selection();
        let pos = if !extend && !range.is_empty() {
            if right {
                range.end
            } else {
                range.start
            }
        } else if right {
            self.cursor
                + self.text[self.cursor..]
                    .chars()
                    .next()
                    .map_or(0, char::len_utf8)
        } else {
            self.text[..self.cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i)
        };
        self.move_to(pos, extend);
    }
    pub fn erase(&mut self, right: bool) {
        if self.selection().is_empty() {
            self.horizontal(right, true);
        }
        self.replace(None, "", None, false);
    }
    pub fn utf16(&self, index: usize) -> usize {
        self.text[..index].encode_utf16().count()
    }
    pub fn bytes(&self, r: Range<usize>) -> Range<usize> {
        byte_pos(&self.text, r.start)..byte_pos(&self.text, r.end.max(r.start))
    }
    pub fn invalidate(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.state = State::Editing;
        self.marked = None;
    }
    pub fn reset(&mut self) {
        self.invalidate();
        self.text.clear();
        self.move_to(0, false);
    }
    pub fn reject(&mut self, error: Issue) {
        self.invalidate();
        self.state = State::Rejected(error);
    }
    pub fn replace(
        &mut self,
        range: Option<Range<usize>>,
        src: &str,
        composition: Option<Range<usize>>,
        mark: bool,
    ) {
        let range = range
            .map(|r| self.bytes(r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        self.invalidate();
        if src.len() > 131068 || self.text.len() - range.len() + src.len() > 131068 {
            self.reject(Issue::TooLong);
            return;
        }
        if src.chars().any(|ch| ch.is_control()) {
            self.reject(Issue::Multiple);
            return;
        }
        let start = range.start;
        self.text.replace_range(range, src);
        if let Some(sel) = composition {
            self.anchor = start + byte_pos(src, sel.start);
            self.cursor = start + byte_pos(src, sel.end);
        } else {
            self.move_to(start + src.len(), false);
        }
        if mark && !src.is_empty() {
            self.marked = Some(start..start + src.len());
        }
    }
    pub fn paste(&mut self, text: Option<String>) {
        self.reset();
        match text {
            Some(s) => self.replace(None, s.trim_end_matches(['\r', '\n']), None, false),
            None => self.reject(Issue::Clipboard),
        }
    }
    pub fn begin_check(&mut self) -> Option<(u64, PathBuf)> {
        if self.marked.is_some() || self.state == State::Checking {
            return None;
        }
        self.invalidate();
        match absolute_path(&self.text) {
            Ok(path) => {
                self.state = State::Checking;
                Some((self.revision, path))
            }
            Err(code) => {
                self.state = State::Rejected(code);
                None
            }
        }
    }
    pub fn finish_check(&mut self, revision: u64, result: Result<(PathBuf, bool), Issue>) {
        if self.revision != revision || self.state != State::Checking {
            return;
        }
        self.state = match result {
            Ok((path, folder)) => State::Ready { path, folder },
            Err(issue) => State::Rejected(issue),
        };
    }
}

fn byte_pos(text: &str, offset: usize) -> usize {
    let mut n = 0;
    for (byte, ch) in text.char_indices() {
        n += ch.len_utf16();
        if n > offset {
            return byte;
        }
    }
    text.len()
}

pub fn absolute_path(text: &str) -> Result<PathBuf, Issue> {
    if text.trim().is_empty() {
        return Err(Issue::Empty);
    }
    if text.encode_utf16().count() > 32767 {
        return Err(Issue::TooLong);
    }
    if text.chars().any(|c| c.is_control()) {
        return Err(Issue::Multiple);
    }
    let text = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(text);
    let b = text.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || !matches!(b[2], b'/' | b'\\') {
        return Err(Issue::Absolute);
    }
    let rest = &text[3..];
    if rest.contains(['*','?','"','<','>','|',':']) ||
        rest.chars().any(|ch|matches!(ch,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}')){
        return Err(Issue::Unsafe);
    }
    for part in rest.trim_end_matches(['\\', '/']).split(['\\', '/']) {
        if part.is_empty() || part.ends_with([' ', '.']) {
            return Err(Issue::Unsafe);
        }
        let head = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        if matches!(
            head.as_str(),
            "CON" | "NUL" | "AUX" | "PRN" | "CONIN$" | "CONOUT$"
        ) || ["LPT", "COM"]
            .iter()
            .filter_map(|prefix| head.strip_prefix(prefix))
            .any(|s| {
                s.chars().count() == 1 && s.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c))
            })
        {
            return Err(Issue::Unsafe);
        }
    }
    Ok(PathBuf::from(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_path_and_unicode_are_preserved_exactly() {
        let expected = PathBuf::from(r"C:\данные\文件 2026.xlsx");
        assert_eq!(
            absolute_path(r#""C:\данные\文件 2026.xlsx""#).unwrap(),
            expected
        );
        assert_eq!(absolute_path(""), Err(Issue::Empty));
        assert_eq!(absolute_path(r"local\relative"), Err(Issue::Absolute));
        assert_eq!(absolute_path(r"C:\d\*.txt"), Err(Issue::Unsafe));
        assert_eq!(absolute_path(&"a".repeat(32768)), Err(Issue::TooLong));
    }
    #[test]
    fn roots_devices_streams_unc_relative_and_multiline_blocked_before_io() {
        for raw in [
            r"C:\",
            r"C:\foo\..",
            r"C:tmp",
            r"\\server\share\file.txt",
            r"\\.\physicaldrive0",
            r"C:\tmp\NUL.txt",
            r"C:\tmp\lpt1",
            r"C:\tmp\CoM²",
            r"C:\x:stream",
            r"C:\space ",
            r"C:\x. ",
            "C:\\ok\nD:\\not-ok",
            "C:\\a\u{202e}txt.exe",
            r#"C:\a" "D:\b"#,
        ] {
            assert!(absolute_path(raw).is_err(), "unexpectedly accepted {raw}");
        }
    }
    #[test]
    fn deleting_a_surrogate_pair_preserves_other_letters_and_clears_validation() {
        let mut d = Draft::default();
        d.paste(Some("C:\\文🔒.txt".into()));
        assert_eq!(d.bytes(4..6), 6..10);
        assert_eq!(d.utf16(10), 6);
        let (rev, path) = d.begin_check().unwrap();
        d.finish_check(rev, Ok((path, false)));
        assert!(matches!(d.state, State::Ready { .. }));
        d.move_to(10, false);
        d.erase(false);
        assert_eq!(d.text, "C:\\文.txt");
        assert_eq!(d.state, State::Editing);
        d.horizontal(false, true);
        d.erase(true);
        assert_eq!(d.text, "C:\\.txt");
    }
    #[test]
    fn stale_validation_after_edit_paste_or_close_is_ignored() {
        let mut d = Draft::default();
        d.paste(Some("C:\\sample\r\n".into()));
        let (n, p) = d.begin_check().unwrap();
        d.replace(None, "1", None, false);
        d.finish_check(n, Ok((p, false)));
        assert_eq!(d.state, State::Editing);
        let (n, p) = d.begin_check().unwrap();
        d.reset();
        d.finish_check(n, Ok((p, false)));
        assert_eq!(d.state, State::Editing);
        d.paste(None);
        assert_eq!(d.state, State::Rejected(Issue::Clipboard));
        d.paste(Some("C:\\a\nD:\\b".into()));
        assert_eq!(d.state, State::Rejected(Issue::Multiple));
        d.paste(Some("C:\\file".into()));
        let (n, _) = d.begin_check().unwrap();
        d.finish_check(n, Err(Issue::Missing));
        assert_eq!(d.state, State::Rejected(Issue::Missing));
        let (n, _) = d.begin_check().unwrap();
        d.finish_check(n, Err(Issue::Denied));
        assert_eq!(d.state, State::Rejected(Issue::Denied));
        let (n, _) = d.begin_check().unwrap();
        d.finish_check(n, Err(Issue::Unsupported));
        assert_eq!(d.state, State::Rejected(Issue::Unsupported));
    }
    #[test]
    fn full_queue_supersedes_an_in_flight_path_check() {
        let mut draft = Draft::default();
        draft.paste(Some(r"C:\Folder\file".into()));
        let (rev, path) = draft.begin_check().unwrap();
        draft.reject(Issue::QueueLimit);
        draft.finish_check(rev, Ok((path, false)));
        assert_eq!(draft.state, State::Rejected(Issue::QueueLimit));
    }

    #[test]
    fn composition_and_selection_replace_only_the_marked_text() {
        let mut d = Draft::default();
        d.replace(None, r"C:\", None, false);
        d.replace(None, "わ", Some(0..1), true);
        assert_eq!(d.marked, Some(3..6));
        assert!(d.begin_check().is_none());
        d.replace(None, "私", None, false);
        assert_eq!(d.text, "C:\\私");
        assert!(d.marked.is_none());
        d.replace(Some(3..4), "🌍", None, false);
        assert_eq!(d.text, "C:\\🌍");
        d.move_to(0, false);
        d.horizontal(true, false);
        assert_eq!(d.cursor, 1);
    }
}
