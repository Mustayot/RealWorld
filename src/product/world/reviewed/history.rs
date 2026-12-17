//! Reviewed, affirmative coverage for one narrowly indexed pre-entry topic.
//! These private records bind what was reviewed, not the truth of any contribution.
use super::{Actor, Result, invalid, valid_id};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Coverage {
    pub(super) topic: String,
    pub(super) participants: [String; 2],
    pub(super) from_ms: u64,
    pub(super) through_ms: u64,
    pub(super) source_line: usize,
}

impl Coverage {
    pub(super) fn review_passage<'a>(&self, source: &[&'a str]) -> Result<(usize, &'a str)> {
        let text = self
            .source_line
            .checked_sub(1)
            .and_then(|i| source.get(i))
            .copied()
            .filter(|line| !line.trim().is_empty())
            .ok_or_else(invalid)?;
        Ok((self.source_line, text))
    }

    pub(super) fn bind(&mut self, logical_role: &str) {
        for id in &mut self.participants {
            if id == logical_role {
                *id = "player".to_owned();
            }
        }
        self.participants.sort();
    }
}

pub(super) fn validate(coverage: &[Coverage], cast: &[Actor], origin: u64) -> Result<()> {
    if coverage.len() > 8 {
        return Err(invalid());
    }
    let mut keys = BTreeSet::new();
    for c in coverage {
        if !valid_id(&c.topic)
            || c.from_ms > c.through_ms
            || c.through_ms >= origin
            || c.source_line == 0
            || c.participants[0] >= c.participants[1]
            || !c
                .participants
                .iter()
                .all(|id| cast.iter().any(|actor| actor.id == *id))
            || !keys.insert((&c.topic, &c.participants))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn validate_review(
    coverage: &[Coverage],
    cast: &[Actor],
    origin: u64,
    source: &[&str],
) -> Result<()> {
    validate(coverage, cast, origin)?;
    for c in coverage {
        c.review_passage(source)?;
    }
    Ok(())
}
