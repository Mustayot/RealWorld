//! A wall-clock-free host boundary. A signal is not a second writer.
use super::*;
use std::sync::{Arc, atomic::AtomicBool};

#[derive(Clone, Default)]
pub struct PauseSignal(pub(super) Arc<AtomicBool>);
impl PauseSignal {
    pub fn request(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub(super) fn requested(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub enum PlayEvent<'a> {
    InputStarted,
    FocusLost,
    Submit(&'a str),
    Advance(usize),
    Observe,
    Resume,
}
#[derive(Debug, PartialEq, Eq, Serialize)]
pub enum StepStop {
    Paused,
    Visible,
    QuietBound,
    Submitted,
    Observed,
    Resumed,
}
#[derive(Debug, Serialize)]
pub struct PlayerFrame {
    pub stop: StepStop,
    pub text: String,
    pub receipts: Vec<String>,
}

impl ProductSession {
    pub fn pause_signal(&self) -> PauseSignal {
        self.pause_signal.clone()
    }
    pub fn handle_event(&mut self, event: PlayEvent<'_>) -> Result<PlayerFrame> {
        if self.control_fenced {
            return Err(Error::new("OPEN_BLOCKED"));
        }
        let stop = match event {
            PlayEvent::Advance(bound) => return self.advance(bound),
            PlayEvent::Observe => StepStop::Observed,
            PlayEvent::InputStarted | PlayEvent::FocusLost => {
                self.pause_signal.request();
                if !self.cursor.paused {
                    self.dispatch("/pause")?;
                }
                StepStop::Paused
            }
            PlayEvent::Resume => {
                self.dispatch("/resume")?;
                StepStop::Resumed
            }
            PlayEvent::Submit(input) => {
                let input = normalize_input_line(input);
                if input.starts_with('/') || input.is_empty() || self.pause_signal.requested() {
                    return Err(Error::new("UNSUPPORTED"));
                }
                let result = self.dispatch(input)?;
                return Ok(PlayerFrame {
                    stop: StepStop::Submitted,
                    text: render_console_output(self.fixture.player_vocabulary(), input, &result),
                    receipts: Vec::new(),
                });
            }
        };
        let view = read_product_player(&self.runtime, &self.fixture)?;
        let value = serde_json::to_value(&view).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
        Ok(PlayerFrame {
            stop,
            text: render_player_view(
                self.fixture.player_vocabulary(),
                &value,
                Some(self.mode.label()),
            ),
            receipts: vec![],
        })
    }

    pub(super) fn advance(&mut self, bound: usize) -> Result<PlayerFrame> {
        if bound == 0 || bound > 64 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        if self.control_fenced {
            return Err(Error::new("OPEN_BLOCKED"));
        }
        if self.pause_signal.requested() || self.cursor.paused {
            return self.handle_event(PlayEvent::FocusLost);
        }
        self.ensure_running()?;
        let before = self.runtime.projection()?.seq;
        for _ in 0..bound {
            // The durable allocation, not a second scheduler cursor, owns progress.
            let actors = self.fixture.npc_ids();
            let next = self
                .slots
                .slots
                .values()
                .filter_map(|s| {
                    actors
                        .iter()
                        .position(|a| *a == s.actor_id)
                        .map(|idx| (s.step_index, idx))
                })
                .max()
                .map_or(0, |(_, idx)| (idx + 1) % actors.len());
            let actor = actors[next].to_owned();
            let outcome = self.run_decisions(Some(&actor));
            if self.pause_signal.requested() {
                return self.handle_event(PlayEvent::FocusLost);
            }
            outcome?;
            let view = read_product_player(&self.runtime, &self.fixture)?;
            let mut receipts = Vec::new();
            let mut lines = Vec::new();
            let mut record = |r: &crate::product_view::ProductReceiptRef, text: String| {
                if r.event_id
                    .strip_prefix("open-event-")
                    .and_then(|s| s.parse::<u64>().ok())
                    .is_some_and(|n| n > before)
                {
                    receipts.push(r.receipt_id.clone());
                    lines.push(text);
                }
            };
            for m in view.received_messages {
                let value = serde_json::to_value(&m).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
                record(
                    &m.receipt,
                    render_received_message(self.fixture.player_vocabulary(), &value),
                );
            }
            for d in view.deliveries {
                record(&d.receipt, format!("收到 {}", d.item_id));
            }
            if !lines.is_empty() {
                return Ok(PlayerFrame {
                    stop: StepStop::Visible,
                    text: lines.join("\n"),
                    receipts,
                });
            }
        }
        Ok(PlayerFrame {
            stop: StepStop::QuietBound,
            text: "暂无新的可见消息。".into(),
            receipts: vec![],
        })
    }
}
