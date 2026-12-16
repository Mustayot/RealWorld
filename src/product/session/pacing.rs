//! The interactive console owns elapsed time, never a simulation cursor.
//! One deadline permits at most one step. Re-arm only after work and display.
use super::{
    ProductSession, ResponseWindow, StepStop, TRANSCRIPT_FILE, append_transcript,
    normalize_input_line,
};
use crate::{Error, Result};
use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

mod terminal;
#[cfg(test)]
mod tests;

pub(super) const HELP: &str = "/pace slow|normal|fast 调速（4、2、0.5 秒一步）；/pause 暂停；/resume 恢复；/silent 沉默一步，不替你回答。";

impl ProductSession {
    pub(super) fn asides_only<'a>(&self, ids: impl Iterator<Item = &'a str>) -> bool {
        let Some(ambient) = &self.aside_receipts else {
            return false;
        };
        let mut ids = ids.peekable();
        ids.peek().is_some() && ids.all(|id| ambient.contains(id))
    }
}

struct Clock {
    interval: Duration,
    next: Instant,
    held: bool,
    editing: bool,
}

impl Clock {
    fn new(now: Instant, held: bool) -> Self {
        let interval = Duration::from_secs(2);
        Self {
            interval,
            next: now + interval,
            held,
            editing: false,
        }
    }

    fn rearm(&mut self, now: Instant) {
        self.next = now + self.interval;
    }

    fn set_pace(&mut self, input: &str) -> String {
        match input.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["/pace", "slow"] => self.interval = Duration::from_secs(4),
            ["/pace", "normal"] => self.interval = Duration::from_secs(2),
            ["/pace", "fast"] => self.interval = Duration::from_millis(500),
            ["/pace"] => (),
            _ => return HELP.into(),
        }
        format!(
            "自动推进间隔：{} 毫秒。{}",
            self.interval.as_millis(),
            if self.held {
                "仍在等你回应。"
            } else {
                ""
            }
        )
    }

    fn line(
        &mut self,
        session: &mut ProductSession,
        line: &str,
    ) -> std::result::Result<(String, bool), (String, Error)> {
        self.editing = false;
        let input = normalize_input_line(line);
        let command = input.split_whitespace().next().unwrap_or_default();
        if command == "/pace" {
            let mut status = self.set_pace(input);
            if session.cursor.paused {
                status.push_str("已暂停。");
            }
            return Ok((status, false));
        }
        let (mut output, error, window) = session.handle_console_line(line);
        if let Some(error) = error {
            if command == "/whisper" && session.allows_directed_speech() {
                let hint = match error.code() {
                    "INVALID_SCHEMA" => Some(super::directed_speech::USAGE),
                    "INVALID_PRODUCT_AUDIENCE" => {
                        Some("无法确认唯一在场的听者。请用角色的完整名字。")
                    }
                    _ => None,
                };
                if let Some(hint) = hint {
                    return Ok((hint.into(), false));
                }
            }
            if matches!(command, "/pause" | "/resume" | "/quit") {
                if input == command {
                    return Err((output, error));
                }
                if error.code() == "UNSUPPORTED" {
                    return Ok((format!("{command} 不接受参数。"), false));
                }
            }
            if session.cursor.paused && error.code() == "WRITER_NOT_ACTIVE" {
                output.push_str("\n会话已暂停；输入 /resume 恢复后，再试一次。");
            }
            // A typo must not permanently stop a quiet clock. A failed
            // attempt that may have reached a writer is different.
            if !matches!(error.code(), "UNSUPPORTED" | "WRITER_NOT_ACTIVE") {
                self.held = true;
            }
        }
        if command == "/help" && session.allows_directed_speech() {
            output.push('\n');
            output.push_str(super::directed_speech::USAGE);
        }
        window.apply(&mut self.held);
        Ok((output, input == "/quit"))
    }

    fn tick(&mut self, session: &mut ProductSession, now: Instant) -> Result<Option<String>> {
        if now < self.next
            || self.held
            || self.editing
            || session.control_fenced
            || session.cursor.paused
            || session.runtime.is_paused()?
        {
            return Ok(None);
        }
        let (output, evidence) = match session.advance(1) {
            Ok(frame) => {
                if !session.asides_only(frame.receipts.iter().map(String::as_str)) {
                    ResponseWindow::after_step(&frame).apply(&mut self.held);
                }
                let display = frame.stop != StepStop::QuietBound || !frame.receipts.is_empty();
                let evidence = serde_json::to_string_pretty(&frame)
                    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                (display.then_some(frame.text), evidence)
            }
            Err(error) => {
                self.held = true;
                let message = format!("世界自动运行错误：{}", error.code());
                (Some(message.clone()), message)
            }
        };
        append_transcript(
            &session.root.join(TRANSCRIPT_FILE),
            "background_output",
            &evidence,
        )?;
        Ok(output)
    }
}

enum Input {
    Timeout,
    Editing,
    DraftDiscarded,
    FocusLost,
    Line(String),
    Closed,
}

enum Reader {
    Terminal(terminal::Terminal),
    Lines(Receiver<io::Result<String>>),
}

impl Reader {
    fn open(events: bool) -> io::Result<Self> {
        if events {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                return Err(io::ErrorKind::Unsupported.into());
            }
            return terminal::Terminal::open().map(Self::Terminal);
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self::Lines(receiver))
    }

    fn read(&mut self, timeout: Duration) -> io::Result<Input> {
        match self {
            Self::Terminal(terminal) => terminal.read(timeout),
            Self::Lines(receiver) => match receiver.recv_timeout(timeout) {
                Ok(line) => line.map(Input::Line),
                Err(RecvTimeoutError::Timeout) => Ok(Input::Timeout),
                Err(RecvTimeoutError::Disconnected) => Ok(Input::Closed),
            },
        }
    }

    fn show(&self, text: &str, quit: bool) -> io::Result<()> {
        let mut stdout = io::stdout().lock();
        match self {
            Self::Terminal(terminal) => terminal.show(&mut stdout, text, quit)?,
            Self::Lines(_) => {
                writeln!(stdout, "\n{text}")?;
                if !quit {
                    write!(stdout, "> ")?;
                }
            }
        }
        stdout.flush()
    }
}

pub(super) fn play(session: ProductSession, events: bool) -> Result<()> {
    play_console(session, events, false)
}

pub(super) fn return_visit(session: ProductSession, events: bool) -> Result<()> {
    play_console(session, events, true)
}

fn play_console(mut session: ProductSession, events: bool, returning: bool) -> Result<()> {
    // Both event and ordinary line readers can serve a real terminal.
    // Snapshot both ends before rendering the opening, including a cold return.
    session.interactive_terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
    session.aside_receipts = Some(Default::default());
    let banner = session.banner();
    let (opening, held) = if returning {
        session.return_opening(&banner)?
    } else {
        session.opening(&banner)?
    };
    let mut reader = Reader::open(events).map_err(|_| Error::new("UNSUPPORTED"))?;
    let mode = if events {
        "按键时停止自动推进，Esc 放弃草稿。收到失焦信号后须 /resume。"
    } else {
        "只读取整行；输入前或离开前请 /pause。支持的终端可用 --terminal xterm。"
    };
    let io_error = |_: io::Error| Error::new("STORAGE_ERROR");
    let directed = if session.allows_directed_speech() {
        format!("{}\n", super::directed_speech::USAGE)
    } else {
        String::new()
    };
    reader
        .show(&format!("{opening}\n{HELP}\n{directed}{mode}"), false)
        .map_err(io_error)?;
    append_transcript(
        &session.root.join(TRANSCRIPT_FILE),
        "output",
        &banner.to_string(),
    )?;
    let mut clock = Clock::new(Instant::now(), held);
    loop {
        let timeout = clock.next.saturating_duration_since(Instant::now());
        match reader.read(timeout).map_err(io_error)? {
            Input::Closed => {
                session.dispatch("/quit")?;
                break;
            }
            Input::Line(line) => {
                let (output, quit) = match clock.line(&mut session, &line) {
                    Ok(reply) => reply,
                    Err((output, error)) => {
                        // Keep the command result visible before the top-level
                        // error terminates play. A failed display cannot mask it.
                        let _ = reader.show(&output, true);
                        return Err(error);
                    }
                };
                if normalize_input_line(&line) == "/resume"
                    && let Reader::Terminal(terminal) = &mut reader
                {
                    clock.editing = terminal.restore_draft();
                }
                reader.show(&output, quit).map_err(io_error)?;
                if quit {
                    break;
                }
            }
            Input::Editing => clock.editing = true,
            Input::DraftDiscarded => clock.editing = false,
            Input::FocusLost => {
                session.handle_event(super::PlayEvent::FocusLost)?;
                reader
                    .show(
                        "已失焦并暂停。输入 /resume 恢复，未提交的草稿会重新显示。",
                        false,
                    )
                    .map_err(io_error)?;
            }
            Input::Timeout => {
                if let Some(output) = clock.tick(&mut session, Instant::now())? {
                    reader.show(&output, false).map_err(io_error)?;
                }
            }
        }
        clock.rearm(Instant::now());
    }
    Ok(())
}
