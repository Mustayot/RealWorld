//! The player, not an interpreter, names the entire local whisper audience.
use super::{ProductRunMode, ProductSession};
use crate::product_view::scene::Detail;
use crate::{Error, Result};
use serde_json::Value;

pub(super) const USAGE: &str = "离线低语：/whisper 角色全名 | 你要说的话\n多人低语：/aside \"全名一\" \"全名二\" | 你要说的话\n私下回应：/reply 听到的完整原话 | 回应";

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

    pub(super) fn player_reply(&mut self, command: &str, arguments: &str) -> Result<Value> {
        self.ensure_running()?;
        // Do not guess a different split when the quotation or reply itself
        // contains the delimiter. No part of the quotation is spoken for you.
        let mut parts = arguments.split(" | ");
        let quote = parts.next().unwrap_or_default();
        let words = parts.next().unwrap_or_default();
        if quote.trim().is_empty() || words.trim().is_empty() || parts.next().is_some() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if words.len() > 1024 {
            return Err(Error::new("LIMIT_REACHED"));
        }

        // Resolve across the player's entire witnessed dialogue *before*
        // checking locality. A departure must not turn ambiguous words into
        // a private reply to whichever namesake happens to remain nearby.
        let scene = self.scene()?;
        let heard = scene.observations.iter().flat_map(|row| &row.details);
        let mut speakers = heard.filter_map(|detail| match detail {
            Detail::Heard { speaker, text, .. } if super::presentation::inline(text) == quote => {
                Some(speaker)
            }
            _ => None,
        });
        let unavailable = || Error::new("INVALID_PRODUCT_AUDIENCE");
        let speaker = speakers.next().ok_or_else(unavailable)?;
        if speakers.any(|other| other != speaker)
            || !self.player_local_listeners()?.contains(speaker)
        {
            return Err(unavailable());
        }
        self.submit_player_speech(command, words, "whisper", vec![speaker.clone()])
    }

    pub(super) fn player_aside(&mut self, command: &str, arguments: &str) -> Result<Value> {
        self.ensure_running()?;
        let (names, words) = parse_aside(arguments).ok_or_else(|| Error::new("INVALID_SCHEMA"))?;
        self.whisper_to(command, &names, words)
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
