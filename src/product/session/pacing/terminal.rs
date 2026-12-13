//! Opt-in, single-line terminal adapter. Never interpret an escape sequence
//! or a multi-line paste as a batch of commands. Restore modes on normal
//! return, early error or unwind.
use super::Input;
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange,
    Event, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{Clear, ClearType, disable_raw_mode, enable_raw_mode};
use std::io::{self, Write};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Terminal {
    draft: String,
    parked: Option<String>,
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
        if let Some(draft) = self.parked.take() {
            self.draft = draft;
        }
        !self.draft.is_empty()
    }

    fn prompt(&self, out: &mut impl Write) -> io::Result<()> {
        let columns = crossterm::terminal::size()
            .ok()
            .map(|(width, _)| usize::from(width))
            .filter(|w| *w != 0)
            .unwrap_or(40);
        write!(out, "{}", display_strip(&self.draft, columns))
    }

    pub(super) fn show(&self, out: &mut impl Write, text: &str, quit: bool) -> io::Result<()> {
        write!(out, "\r\n{}\r\n", text.replace('\n', "\r\n"))?;
        if !quit {
            self.prompt(out)?;
        }
        Ok(())
    }

    pub(super) fn read(&mut self, timeout: Duration) -> io::Result<Input> {
        let deadline = Instant::now() + timeout;
        while event::poll(deadline.saturating_duration_since(Instant::now()))? {
            match event::read()? {
                Event::FocusLost => {
                    if self.parked.is_none() && !self.draft.is_empty() {
                        self.parked = Some(std::mem::take(&mut self.draft));
                    }
                    return Ok(Input::FocusLost);
                }
                Event::Paste(text) => {
                    if text.chars().any(char::is_control) {
                        self.show(&mut io::stdout(), "仅接受单行文本，未粘贴。", false)?;
                    } else {
                        self.draft.push_str(&text);
                    }
                }
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if key.modifiers.contains(KeyModifiers::CONTROL) {
                        match key.code {
                            KeyCode::Char('c' | 'd') => return Ok(Input::Closed),
                            _ => continue,
                        }
                    }
                    match key.code {
                        KeyCode::Char(c) if !c.is_control() => self.draft.push(c),
                        KeyCode::Backspace => {
                            self.draft.pop();
                        }
                        KeyCode::Enter => return Ok(Input::Line(std::mem::take(&mut self.draft))),
                        KeyCode::Esc => {
                            self.draft.clear();
                            return Ok(Input::Line(String::new()));
                        }
                        _ => continue,
                    }
                }
                _ => continue,
            }
            let mut out = io::stdout().lock();
            write!(out, "\r{}", Clear(ClearType::CurrentLine))?;
            self.prompt(&mut out)?;
            out.flush()?;
            return Ok(Input::Editing);
        }
        Ok(Input::Timeout)
    }
}

// Leave the last cell free to avoid auto-wrap. Reserve two cells for
// every non-ASCII scalar, even if a terminal renders it more narrowly.
// Only the preview is clipped; Enter submits the original UTF-8 string.
fn display_strip(draft: &str, columns: usize) -> String {
    if columns < 4 {
        return "> ".chars().take(columns.saturating_sub(1)).collect();
    }
    let mut available = columns - 3;
    let mut start = draft.len();
    for (index, ch) in draft.char_indices().rev() {
        let width = if ch.is_ascii() { 1 } else { 2 };
        if width > available {
            break;
        }
        available -= width;
        start = index;
    }
    let prefix = if start == 0 { "> " } else { "< " };
    format!("{prefix}{}", &draft[start..])
}

#[test]
fn preview_keeps_wide_text_on_one_row_without_splitting_utf8() {
    let words = "Hello渡口🛶";
    assert_eq!(display_strip(words, 9), "< 渡口🛶");
    assert_eq!(display_strip(words, 6), "< 🛶");
    assert_eq!(display_strip(words, 14), "> Hello渡口🛶");
    assert_eq!(display_strip(words, 1), "");
}
