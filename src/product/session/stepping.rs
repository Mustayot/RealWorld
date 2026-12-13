//! A wall-clock-free host boundary. A signal is not a second writer.
mod calendar;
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
                return self.player_result(&result);
            }
        };
        self.scene_frame(stop)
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
        for step in 1..=bound {
            let scheduled = !self.command_stream
                && !self.player_silent_control
                && self.meta.matched_study.is_none();
            let actor = if scheduled {
                let next = self.next_opportunity()?;
                if self.pause_signal.requested() {
                    return self.handle_event(PlayEvent::FocusLost);
                }
                let Some(actor) = next else {
                    return self.new_observations(before);
                };
                actor
            } else {
                // Frozen controls retain the original durable allocation order.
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
                actors[next].to_owned()
            };
            let outcome = self.run_selected(Some(&actor), scheduled);
            if self.pause_signal.requested() {
                return self.handle_event(PlayEvent::FocusLost);
            }
            let result = outcome?;
            let mut frame = self.new_observations(before)?;
            frame.report_incomplete(&result);
            if frame.stop == StepStop::Visible || step == bound {
                return Ok(frame);
            }
        }
        Err(Error::new("LIMIT_REACHED"))
    }
}

// Ordinary rounds retain recoverable technical failures as data. A later
// success must not hide an earlier failure (or vice versa). Do not disclose
// the actor, diagnostics or private update to the player.
pub(super) fn incomplete_round(round: &Value) -> bool {
    round["actor_outcomes"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|actor| {
            actor["error"].is_string()
                || (actor["authority"].is_object()
                    && actor["authority"]["event_id"].is_null()
                    && actor["scheduled_yield"] != true)
                || actor["mind_update"]["error"].is_string()
                || actor["mind_update"]["status"] == "failed"
                || actor["mind_update"]["reason"] == "call_budget_exhausted"
        })
}

impl PlayerFrame {
    pub(super) fn report_incomplete(&mut self, result: &Value) {
        if incomplete_round(result) {
            self.stop = StepStop::Visible;
            self.text.push_str("\n有判断未完成，已停止自动推进。");
        }
    }
}
