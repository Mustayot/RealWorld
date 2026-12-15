//! A player-owned reply to one exact, already-local listener. This does
//! not ask an interpreter to choose the listener or change the audience rule.
use super::{ProductRunMode, ProductSession};
use crate::{Error, Result};
use serde_json::Value;

pub(super) const USAGE: &str = "离线低语：/whisper 角色全名 | 你要说的话";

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
        if words.len() > 1024 {
            return Err(Error::new("LIMIT_REACHED"));
        }

        // Start with exactly the recipients /say can already address.
        // Names elsewhere, logical IDs, and private actor profiles cannot
        // select or disambiguate a target. Do not report candidate names.
        let names = self.fixture.player_vocabulary();
        let recipients = self.player_local_listeners()?;
        let mut matched = recipients
            .into_iter()
            .filter(|id| names.actor_name(id).is_some_and(|public| public == name));
        let Some(target) = matched.next().filter(|_| matched.next().is_none()) else {
            return Err(Error::new("INVALID_PRODUCT_AUDIENCE"));
        };
        self.submit_player_speech(command, words, "whisper", vec![target])
    }
}
