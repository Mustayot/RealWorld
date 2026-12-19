//! Opt-in, single-line terminal adapter. Never interpret an escape sequence
//! or a multi-line paste as a batch of commands. Restore modes on normal
//! return, early error or unwind.
use super::Input;
use crossterm::cursor::MoveToColumn;
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange,
    Event, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{Clear, ClearType, disable_raw_mode, enable_raw_mode};
use std::io::{self, Write};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Terminal {
    draft: Draft,
}

#[derive(Default)]
struct Line {
    text: String,
    cursor: usize,
}

impl Line {
    fn seek(&mut self, cursor: usize) -> bool {
        let changed = cursor != self.cursor;
        self.cursor = cursor;
        changed
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    fn snap(&mut self, offset: usize) {
        // Inserting or removing bytes may join the neighboring graphemes.
        self.cursor = self
            .text
            .grapheme_indices(true)
            .find_map(|(start, _)| (start >= offset).then_some(start))
            .unwrap_or(self.text.len());
    }

    fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.snap(self.cursor + text.len());
    }

    fn backspace(&mut self) -> bool {
        let start = self.previous();
        if start == self.cursor {
            return false;
        }
        self.text.replace_range(start..self.cursor, "");
        self.snap(start);
        true
    }

    fn delete(&mut self) -> bool {
        let end = self.next();
        if end == self.cursor {
            return false;
        }
        self.text.replace_range(self.cursor..end, "");
        self.snap(self.cursor);
        true
    }
}

#[derive(Default)]
struct Draft {
    current: Line,
    parked: Option<Line>,
}

impl Draft {
    fn park(&mut self) {
        if self.parked.is_none() && !self.current.text.is_empty() {
            self.parked = Some(std::mem::take(&mut self.current));
        }
    }

    fn restore(&mut self) -> bool {
        if let Some(parked) = self.parked.take() {
            self.current = parked;
        }
        !self.current.text.is_empty()
    }

    fn discard(&mut self) {
        *self = Self::default();
    }

    fn paste(&mut self, text: &str) -> bool {
        if text.is_empty() || text.chars().any(char::is_control) {
            return false;
        }
        self.current.insert(text);
        true
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableFocusChange, DisableBracketedPaste);
        let _ = disable_raw_mode();
    }
}

impl Terminal {
    pub(super) fn open() -> io::Result<Self> {
        enable_raw_mode()?;
        let guard = Self::default();
        execute!(io::stdout(), EnableFocusChange, EnableBracketedPaste)?;
        Ok(guard)
    }

    pub(super) fn restore_draft(&mut self) -> bool {
        self.draft.restore()
    }

    fn prompt(&self, out: &mut impl Write) -> io::Result<()> {
        let columns = crossterm::terminal::size()
            .ok()
            .map(|(width, _)| usize::from(width))
            .filter(|w| *w != 0)
            .unwrap_or(40);
        let (text, cursor) = display_strip(&self.draft.current, columns);
        write!(out, "{text}")?;
        execute!(out, MoveToColumn(cursor as u16))
    }

    pub(super) fn show(&self, out: &mut impl Write, text: &str, quit: bool) -> io::Result<()> {
        write!(out, "\r\n{}\r\n", text.replace('\n', "\r\n"))?;
        if !quit {
            self.prompt(out)?;
        }
        Ok(())
    }

    fn repaint(&self) -> io::Result<()> {
        let mut out = io::stdout().lock();
        write!(out, "\r{}", Clear(ClearType::CurrentLine))?;
        self.prompt(&mut out)?;
        out.flush()
    }

    pub(super) fn read(&mut self, timeout: Duration) -> io::Result<Input> {
        let deadline = Instant::now() + timeout;
        while event::poll(deadline.saturating_duration_since(Instant::now()))? {
            match event::read()? {
                Event::FocusLost => {
                    self.draft.park();
                    return Ok(Input::FocusLost);
                }
                Event::Resize(_, _) => {
                    // Re-fit the current preview to the new width without
                    // treating a display change as player input.
                    self.repaint()?;
                    continue;
                }
                Event::Paste(text) => {
                    if !self.draft.paste(&text) {
                        if !text.is_empty() {
                            let mut out = io::stdout().lock();
                            self.show(&mut out, "仅接受单行文本，未粘贴。", false)?;
                            out.flush()?;
                        }
                        // Rejection changes neither the draft nor the host
                        // editing hold or the current read deadline.
                        continue;
                    }
                }
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if key.modifiers.contains(KeyModifiers::CONTROL) {
                        match key.code {
                            KeyCode::Char('c' | 'd') => return Ok(Input::Closed),
                            _ => continue,
                        }
                    }
                    let line = &mut self.draft.current;
                    let changed = match key.code {
                        KeyCode::Char(c) if !c.is_control() => {
                            line.insert(c.encode_utf8(&mut [0; 4]));
                            true
                        }
                        KeyCode::Left => line.seek(line.previous()),
                        KeyCode::Right => line.seek(line.next()),
                        KeyCode::Home => line.seek(0),
                        KeyCode::End => line.seek(line.text.len()),
                        KeyCode::Backspace => line.backspace(),
                        KeyCode::Delete => line.delete(),
                        KeyCode::Enter => {
                            return Ok(Input::Line(std::mem::take(line).text));
                        }
                        KeyCode::Esc => {
                            self.draft.discard();
                            self.repaint()?;
                            return Ok(Input::DraftDiscarded);
                        }
                        _ => false,
                    };
                    // Ineffective editing keys do not hold or re-arm the clock.
                    if !changed {
                        continue;
                    }
                }
                _ => continue,
            }
            self.repaint()?;
            return Ok(Input::Editing);
        }
        Ok(Input::Timeout)
    }
}

// Keep one cell clear to avoid wrapping, and never clip a grapheme.
// Only the visible viewport is shortened; Enter submits the exact line.
fn display_strip(line: &Line, columns: usize) -> (String, usize) {
    let usable = columns.saturating_sub(1);
    if usable < 3 {
        let prefix: String = "> ".chars().take(usable).collect();
        let cursor = prefix.len();
        return (prefix, cursor);
    }
    let mut remaining = usable - 2;
    let mut right = line.text[line.cursor..].graphemes(true).peekable();
    // Keep the next complete glyph under the edit cursor if it fits.
    // Otherwise (or at end of line) keep the original left-only budget.
    let under_cursor = right.peek().map_or(0, |glyph| glyph.width());
    let reserved = if under_cursor <= remaining {
        under_cursor
    } else {
        0
    };
    let mut start = line.cursor;
    for (index, glyph) in line.text[..line.cursor].grapheme_indices(true).rev() {
        let width = glyph.width();
        if width > remaining - reserved {
            break;
        }
        remaining -= width;
        start = index;
    }
    let cursor = usable - remaining;
    let mut end = line.cursor;
    for glyph in right {
        let width = glyph.width();
        if width > remaining {
            break;
        }
        remaining -= width;
        end += glyph.len();
    }
    let prefix = if start == 0 { "> " } else { "< " };
    (format!("{prefix}{}", &line.text[start..end]), cursor)
}

#[test]
fn preview_keeps_wide_text_on_one_row_without_splitting_unicode_clusters() {
    let mut line = Line::default();
    line.insert("Hello渡口🛶");
    assert_eq!(display_strip(&line, 9), ("< 渡口🛶".into(), 8));
    assert_eq!(display_strip(&line, 6), ("< 🛶".into(), 4));
    assert_eq!(display_strip(&line, 14), ("> Hello渡口🛶".into(), 13));
    assert_eq!(display_strip(&line, 1), (String::new(), 0));
    line.seek(5);
    assert_eq!(display_strip(&line, 10), ("> Hello渡".into(), 7));

    let mut line = Line::default();
    line.insert("e\u{0301}👩‍👩‍👧");
    line.seek(line.previous());
    assert_eq!(display_strip(&line, 6), ("> e\u{0301}👩‍👩‍👧".into(), 3));
    assert!(line.delete());
    assert!(line.backspace());
    assert!(line.text.is_empty());
}

#[test]
fn a_clipped_middle_keeps_the_entire_delete_target_visible() {
    for (text, offset, before, after, column) in [
        ("abcdefghij", 7, "< defgh", "< defgi", 6),
        ("abcdefgh👩‍👧雪k", 8, "< fgh👩‍👧", "< fgh雪", 5),
    ] {
        let mut line = Line::default();
        line.insert(text);
        line.seek(offset);
        assert_eq!(display_strip(&line, 8), (before.to_owned(), column));
        assert!(line.delete());
        assert_eq!(display_strip(&line, 8), (after.to_owned(), column));
    }

    // At this width the next double-width glyph cannot fit next to the
    // prompt and the no-wrap cell. Do not show half a glyph.
    let mut line = Line::default();
    line.insert("abcdefgh雪");
    line.seek(8);
    assert_eq!(display_strip(&line, 4), ("< h".into(), 3));
}

#[test]
fn editing_a_parked_middle_keeps_the_rest_of_the_journey_and_its_cursor() {
    let mut draft = Draft::default();
    assert!(draft.paste("去阅书览室"));
    let line = &mut draft.current;
    line.seek(line.previous());
    line.seek(line.previous());
    let cursor = line.cursor;
    draft.park();
    assert!(draft.current.text.is_empty());
    assert!(draft.restore());
    assert_eq!(draft.current.cursor, cursor);
    assert!(draft.current.backspace());
    assert_eq!(draft.current.text, "去阅览室");
    draft.current.seek(0);
    assert!(draft.paste("明天"));
    assert_eq!(draft.current.text, "明天去阅览室");
}

#[test]
fn inserting_a_joiner_does_not_leave_the_cursor_inside_a_cluster() {
    let mut line = Line::default();
    line.insert("👩👧家");
    line.seek("👩".len());
    line.insert("\u{200d}");
    assert_eq!(line.cursor, "👩‍👧".len());
    assert!(line.backspace());
    assert_eq!(line.text, "家");
    assert_eq!(line.cursor, 0);
}

#[test]
fn backspace_only_edits_current_nonempty_input() {
    let mut draft = Draft::default();
    assert!(!draft.current.backspace());

    assert!(draft.paste("parked"));
    draft.park();
    assert!(!draft.current.backspace());
    assert!(draft.restore());
    assert_eq!(draft.current.text, "parked");

    draft.discard();
    assert!(draft.paste("雪灯"));
    assert!(draft.current.backspace());
    assert_eq!(draft.current.text, "雪");
    assert!(draft.current.backspace());
    assert!(draft.current.text.is_empty());
    assert!(!draft.current.backspace());
}

#[test]
fn discard_clears_parked_and_current_unsubmitted_input() {
    let mut draft = Draft::default();
    assert!(draft.paste("wait near the door"));
    draft.park();
    assert!(draft.current.text.is_empty());
    assert!(draft.paste("unsubmitted replacement"));
    draft.discard();
    assert!(draft.current.text.is_empty());
    assert!(!draft.restore());
    assert!(draft.parked.is_none());
}

#[test]
fn rejected_paste_preserves_idle_current_and_parked_input() {
    let mut draft = Draft::default();
    assert!(!draft.paste(""));
    assert!(!draft.paste("two\nlines"));
    assert!(!draft.restore());

    assert!(draft.paste("ask about the garden"));
    draft.park();
    assert!(draft.paste("unfinished"));
    assert!(!draft.paste("replace\nthis"));
    assert_eq!(draft.current.text, "unfinished");
    assert!(draft.restore());
    assert_eq!(draft.current.text, "ask about the garden");
}
