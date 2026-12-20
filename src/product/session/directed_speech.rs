//! The player, not an interpreter, names the entire local whisper audience.
use super::{ProductRunMode, ProductSession, presentation::inline, read_product_player};
use crate::{Error, Result};
use serde_json::Value;

pub(super) const USAGE: &str = concat!(
    "离线低语：/whisper 角色全名 | 你要说的话\n",
    "多人低语：/aside \"全名一\" \"全名二\" | 你要说的话\n",
    "引用听过的整句，私下回复在场的原说话人：/reply \"原话\" | 回复",
);

/// Quoting each name keeps spaces and punctuation literal. Never split the
/// words after the separator or treat any of them as additional listeners.
fn parse_aside(mut rest: &str) -> Option<(Vec<&str>, &str)> {
    let mut names = Vec::new();
    while let Some(after_quote) = rest.strip_prefix('"') {
        let (name, tail) = after_quote.split_once('"')?;
        // Match the existing COMMUNICATE recipient bound.
        if names.len() == 16 || name.trim().is_empty() || name != name.trim() {
            return None;
        }
        names.push(name);
        rest = tail.strip_prefix(char::is_whitespace)?.trim_start();
    }
    let words = rest.strip_prefix('|')?.trim();
    (names.len() >= 2 && !words.is_empty()).then_some((names, words))
}

impl ProductSession {
    pub(super) fn allows_directed_speech(&self) -> bool {
        !self.command_stream
            && !self.player_silent_control
            && self.meta.matched_study.is_none()
            && matches!(self.mode, ProductRunMode::OfflineFixture)
    }

    pub(super) fn player_whisper(&mut self, command: &str, arguments: &str) -> Result<Value> {
        self.ensure_running()?;
        let (name, words) = arguments
            .split_once('|')
            .map(|(name, words)| (name.trim(), words.trim()))
            .filter(|(name, words)| !name.is_empty() && !words.is_empty())
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        self.whisper_to(command, &[name], words)
    }

    pub(super) fn player_aside(&mut self, command: &str, arguments: &str) -> Result<Value> {
        self.ensure_running()?;
        let (names, words) = parse_aside(arguments).ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        self.whisper_to(command, &names, words)
    }

    pub(super) fn player_reply(&mut self, command: &str, arguments: &str) -> Result<Value> {
        self.ensure_running()?;
        if command.len() > 20_000 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        // A quoted string has a definite end even when the quotation
        // contains a pipe or an escaped quote. Reply words stay literal.
        let mut quoted = serde_json::Deserializer::from_str(arguments).into_iter::<String>();
        let quote = quoted.next().and_then(std::result::Result::ok);
        let words = arguments[quoted.byte_offset()..]
            .trim_start()
            .strip_prefix('|');
        let (quote, words) = quote
            .zip(words.map(str::trim))
            .filter(|(quote, words)| !quote.trim().is_empty() && !words.is_empty())
            .ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        if words.len() > 1024 {
            return Err(Error::new("LIMIT_REACHED"));
        }

        // Match the same displayed words the player can read. Check all
        // witnessed speakers before checking locality: a departure cannot
        // turn an ambiguous quotation into an address for someone else.
        let view = read_product_player(&self.runtime, &self.fixture)?;
        let mut speaker = None;
        let mut heard_here = false;
        for message in &view.received_messages {
            if message.receipt.seed_not_live || inline(&message.text) != quote {
                continue;
            }
            if speaker.is_some_and(|id| id != message.speaker_id) {
                return Err(Error::new("INVALID_PRODUCT_AUDIENCE"));
            }
            speaker = Some(message.speaker_id.as_str());
            heard_here |= !message.receipt.event_digest.starts_with("fork-origin:");
        }
        let target = speaker
            .filter(|_| heard_here)
            .ok_or_else(|| Error::new("INVALID_PRODUCT_AUDIENCE"))?;
        let local =
            crate::product_view::listeners(&self.runtime.projection()?, &self.fixture, &view)?;
        if !local.iter().any(|id| id == target) {
            return Err(Error::new("INVALID_PRODUCT_AUDIENCE"));
        }
        self.submit_player_speech(command, words, "whisper", vec![target.to_owned()])
    }

    fn whisper_to(&mut self, command: &str, names: &[&str], words: &str) -> Result<Value> {
        if words.len() > 1024 {
            return Err(Error::new("LIMIT_REACHED"));
        }

        // All names must resolve uniquely in the same local audience as /say.
        // Do not use private profiles, expose candidates or send a partial list.
        let vocabulary = self.fixture.player_vocabulary();
        let local = self.player_local_listeners()?;
        let mut targets = Vec::new();
        for &name in names {
            let mut matched = local
                .iter()
                .filter(|id| vocabulary.actor_name(id) == Some(name));
            let Some(target) = matched.next().filter(|_| matched.next().is_none()) else {
                return Err(Error::new("INVALID_PRODUCT_AUDIENCE"));
            };
            if targets.contains(target) {
                return Err(Error::new("INVALID_PRODUCT_AUDIENCE"));
            }
            targets.push(target.clone());
        }
        self.submit_player_speech(command, words, "whisper", targets)
    }
}
