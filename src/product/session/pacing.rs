//! The interactive console owns elapsed time, never a simulation cursor.
//! One deadline permits at most one step. Re-arm only after work and display.
use super::{
    ProductSession, ResponseWindow, StepStop, TRANSCRIPT_FILE, append_transcript,
    normalize_input_line,
};
use crate::product_view::scene::{Detail, Observation, Scene};
use crate::{Error, Result};
use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

mod preference;
mod terminal;
use preference::Pace;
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
    pace: Pace,
    next: Instant,
    held: bool,
    editing: bool,
}

impl Clock {
    fn new(now: Instant, held: bool, pace: Pace) -> Self {
        Self {
            pace,
            next: now + pace.interval(),
            held,
            editing: false,
        }
    }

    fn rearm(&mut self, now: Instant) {
        self.next = now + self.pace.interval();
    }

    fn set_pace(&mut self, session: &ProductSession, input: &str) -> String {
        let chosen = match input.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["/pace", "slow"] => Some(Pace::Slow),
            ["/pace", "normal"] => Some(Pace::Normal),
            ["/pace", "fast"] => Some(Pace::Fast),
            ["/pace"] => None,
            _ => return HELP.into(),
        };
        let mut notice = "";
        if let Some(pace) = chosen {
            if preference::supported(session)
                && (session.control_fenced || preference::save(&session.root, pace).is_err())
            {
                notice = "未能保存调速，保持原速度。";
            } else {
                self.pace = pace;
            }
        }
        format!(
            "{notice}自动推进间隔：{} 毫秒。{}",
            self.pace.interval().as_millis(),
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
            let mut status = self.set_pace(session, input);
            if session.cursor.paused {
                status.push_str("已暂停。");
            }
            return Ok((status, false));
        }
        let (mut output, error, window) = session.handle_console_line(line);
        if let Some(error) = error {
            if matches!(command, "/whisper" | "/aside" | "/reply")
                && session.allows_directed_speech()
            {
                let hint = match error.code() {
                    "INVALID_SCHEMA" => Some(super::directed_speech::USAGE),
                    "INVALID_PRODUCT_AUDIENCE" if command == "/reply" => {
                        Some("未发送。请引用你亲耳听到的完整原话；须能确定唯一且仍在场的说话人。")
                    }
                    "INVALID_PRODUCT_AUDIENCE" if command == "/aside" => {
                        Some("未发送。请逐一填写在场听者的完整名字，不能重名或重复。")
                    }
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

// Read only a small tail of the Scene already loaded for this opening.
// Don't search past a newer informative or ambiguous observation.
const RETURN_SPEECH_WINDOW: usize = 16;

pub(super) fn cold_return_speech_cue(
    session: &ProductSession,
    scene: &Scene,
    visible_tail: usize,
) -> Option<String> {
    if session.command_stream
        || session.player_silent_control
        || session.meta.matched_study.is_some()
        || !matches!(session.mode, super::ProductRunMode::OfflineFixture)
        || !session.interactive_terminal
    {
        return None;
    }
    let text = public_speech_before_waits(&scene.observations, visible_tail)?;
    Some(format!(
        "等待前你说过：「{}」。",
        super::presentation::inline(text)
    ))
}

fn public_speech_before_waits(observations: &[Observation], visible_tail: usize) -> Option<&str> {
    let mut waits = 0;
    for row in observations.iter().rev().take(RETURN_SPEECH_WINDOW) {
        if row.order_unknown
            || row.receipt.seed_not_live
            || row.receipt.event_digest.starts_with("fork-origin:")
        {
            return None;
        }
        if !row.details.is_empty() && row.details.iter().all(|d| matches!(d, Detail::Wait(_))) {
            waits += 1;
            continue;
        }
        return match row.details.as_slice() {
            [
                Detail::Said {
                    audience,
                    channel,
                    text,
                },
            ] if waits >= visible_tail
                && channel == "speech"
                && !audience.is_empty()
                && !text.trim().is_empty() =>
            {
                Some(text.as_str())
            }
            _ => None,
        };
    }
    None
}

pub(super) fn play(session: ProductSession, events: bool) -> Result<()> {
    play_console(session, events, false)
}

pub(super) fn return_visit(session: ProductSession, events: bool) -> Result<()> {
    play_console(session, events, true)
}

fn pause_ordinary_terminal_entry(session: &mut ProductSession) -> Result<()> {
    // A directly opened save can still be running after an abrupt exit,
    // or when a fork is first opened. Let the player read before time moves.
    // Pipes and study controls retain their scripted starting state.
    if session.interactive_terminal
        && !session.command_stream
        && !session.player_silent_control
        && session.meta.matched_study.is_none()
        && !session.cursor.paused
    {
        session.pause()?;
    }
    Ok(())
}

fn play_console(mut session: ProductSession, events: bool, returning: bool) -> Result<()> {
    // Both event and ordinary line readers can serve a real terminal.
    // Snapshot both ends before rendering the opening, including a cold return.
    session.interactive_terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
    pause_ordinary_terminal_entry(&mut session)?;
    session.aside_receipts = Some(Default::default());
    let banner = session.banner();
    let (opening, held) = if returning {
        session.return_opening(&banner)?
    } else {
        session.opening(&banner)?
    };
    let mut reader = Reader::open(events).map_err(|_| Error::new("UNSUPPORTED"))?;
    let mode = if events {
        "按键时停止自动推进。←/→、Home/End 可移动光标，Delete 删除后一个字，Esc 放弃草稿。收到失焦信号后须 /resume。"
    } else {
        "只读取整行；输入前或离开前请 /pause。支持的终端可用 --terminal xterm。"
    };
    let io_error = |_: io::Error| Error::new("STORAGE_ERROR");
    let directed = if session.allows_directed_speech() {
        format!("{}\n", super::directed_speech::USAGE)
    } else {
        String::new()
    };
    let (pace, pace_notice) = if preference::supported(&session) {
        match preference::load(&session.root) {
            Ok(pace) => (pace, ""),
            Err(_) => (Pace::Normal, "\n未能读取保存的推进速度，本次暂用 normal。"),
        }
    } else {
        (Pace::Normal, "")
    };
    reader
        .show(
            &format!("{opening}\n{HELP}{pace_notice}\n{directed}{mode}"),
            false,
        )
        .map_err(io_error)?;
    append_transcript(
        &session.root.join(TRANSCRIPT_FILE),
        "output",
        &banner.to_string(),
    )?;
    let mut clock = Clock::new(Instant::now(), held, pace);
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

#[cfg(test)]
mod cold_return_tests {
    use super::*;
    use crate::product_view::ProductReceiptRef;

    fn row(detail: Detail) -> Observation {
        Observation {
            receipt: ProductReceiptRef {
                observation_id: "observation".into(),
                receipt_id: "receipt".into(),
                event_id: "open-event-1".into(),
                event_digest: "sha256:current".into(),
                source_refs: vec![],
                seed_not_live: false,
            },
            seq: 1,
            details: vec![detail],
            order_unknown: false,
        }
    }

    fn speech(channel: &str) -> Observation {
        row(Detail::Said {
            audience: vec!["other".into()],
            channel: channel.into(),
            text: "I will bring the chart.".into(),
        })
    }

    fn waits(count: usize) -> impl Iterator<Item = Observation> {
        (0..count).map(|_| row(Detail::Wait(1)))
    }

    #[test]
    fn return_cue_only_fills_the_exact_displaced_tail_inside_the_local_window() {
        let mut observations = vec![speech("speech")];
        observations.extend(waits(4));
        assert_eq!(public_speech_before_waits(&observations, 5), None);
        observations.extend(waits(1));
        assert_eq!(
            public_speech_before_waits(&observations, 5),
            Some("I will bring the chart.")
        );
        observations.extend(waits(RETURN_SPEECH_WINDOW - 1 - 5));
        assert_eq!(
            public_speech_before_waits(&observations, 5),
            Some("I will bring the chart.")
        );
        observations.extend(waits(1));
        assert_eq!(public_speech_before_waits(&observations, 5), None);
    }

    #[test]
    fn return_cue_does_not_search_behind_other_private_or_inherited_actions() {
        let mut anchored = speech("speech");
        anchored.receipt.event_digest = "fork-origin:earlier".into();
        let mut unordered = speech("speech");
        unordered.order_unknown = true;
        for stop in [
            row(Detail::Heard {
                speaker: "other".into(),
                channel: "speech".into(),
                text: "Later words".into(),
            }),
            row(Detail::Entity {
                label: "Another place".into(),
                description: "Already witnessed".into(),
            }),
            speech("whisper"),
            anchored,
            unordered,
        ] {
            let observations: Vec<_> = [speech("speech"), stop]
                .into_iter()
                .chain(waits(5))
                .collect();
            assert_eq!(public_speech_before_waits(&observations, 5), None);
        }
    }
}
