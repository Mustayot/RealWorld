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
    draft: Draft,
}

#[derive(Default)]
struct Draft {
    current: String,
    parked: Option<String>,
}

impl Draft {
    fn park(&mut self) {
        if self.parked.is_none() && !self.current.is_empty() {
            self.parked = Some(std::mem::take(&mut self.current));
        }
    }

    fn restore(&mut self) -> bool {
        if let Some(parked) = self.parked.take() {
            self.current = parked;
        }
        !self.current.is_empty()
    }

    fn backspace(&mut self) -> bool {
        self.current.pop().is_some()
    }

    fn discard(&mut self) {
        self.current.clear();
        self.parked = None;
    }

    fn paste(&mut self, text: &str) -> bool {
        if text.is_empty() || text.chars().any(char::is_control) {
            return false;
        }
        self.current.push_str(text);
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
        write!(out, "{}", display_strip(&self.draft.current, columns))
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
                    match key.code {
                        KeyCode::Char(c) if !c.is_control() => self.draft.current.push(c),
                        KeyCode::Backspace => {
                            // A blank prompt is not an editing event. Preserve
                            // any existing hold and the current read deadline.
                            if !self.draft.backspace() {
                                continue;
                            }
                        }
                        KeyCode::Enter => {
                            return Ok(Input::Line(std::mem::take(&mut self.draft.current)));
                        }
                        KeyCode::Esc => {
                            self.draft.discard();
                            self.repaint()?;
                            return Ok(Input::DraftDiscarded);
                        }
                        _ => continue,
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

#[test]
fn backspace_only_edits_current_nonempty_input() {
    let mut draft = Draft::default();
    assert!(!draft.backspace());

    assert!(draft.paste("parked"));
    draft.park();
    assert!(!draft.backspace());
    assert!(draft.restore());
    assert_eq!(draft.current, "parked");

    draft.discard();
    assert!(draft.paste("雪灯"));
    assert!(draft.backspace());
    assert_eq!(draft.current, "雪");
    assert!(draft.backspace());
    assert!(draft.current.is_empty());
    assert!(!draft.backspace());
}

#[test]
fn discard_clears_parked_and_current_unsubmitted_input() {
    let mut draft = Draft::default();
    assert!(draft.paste("wait near the door"));
    draft.park();
    assert!(draft.current.is_empty());
    assert!(draft.paste("unsubmitted replacement"));
    draft.discard();
    assert!(draft.current.is_empty());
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
    assert_eq!(draft.current, "unfinished");
    assert!(draft.restore());
    assert_eq!(draft.current, "ask about the garden");
}
