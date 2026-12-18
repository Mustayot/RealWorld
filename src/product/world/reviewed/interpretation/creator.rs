//! Local authoring only. The existing source reviewer is the sole compiler.
//! No text is a role, rule, route or instruction by virtue of being imported.
use super::super::{Actor, Location, Profile, Provenance, Statement, Unit, check_text};
use super::{Assertion, Decision, Entry, Interpretation, interpret, invalid, sha};
use crate::{Error, Result};
use serde_json::Value;
use std::collections::BTreeSet;

pub(crate) struct Passage {
    pub source: usize,
    pub local: usize,
    pub text: String,
    line: usize,
}

pub(crate) struct Draft {
    source: String,
    pub passages: Vec<Passage>,
    entry: Entry,
    assertions: Vec<Assertion>,
}

pub(crate) struct Reading {
    pub passage: usize,
    pub quote: String,
    pub kind: &'static str,
    pub speaker: Option<usize>,
    pub scope: Audience,
    pub via: Option<String>,
    pub dates: Option<Dates>,
}

/// Source disclosure is editorial metadata, not the witness's clock.
pub(crate) struct Dates {
    pub effective_ms: u64,
    pub until_ms: Option<u64>,
    pub revealed_ms: u64,
    pub learned_ms: Option<u64>,
}

pub(crate) enum Audience {
    Hidden,
    Public,
    Person(usize),
}

pub(crate) enum Resolution {
    Independent,
    KeepPrior(usize),
    Replace(usize),
}

pub(crate) enum ReviewChoice {
    Confirm,
    Select(usize),
    ReplaceInventory(Vec<InitialHolding>),
    ReviseSetup(StartSetup),
}

pub(crate) struct StartSetup {
    pub offered_roles: Option<Vec<usize>>,
    pub placements: Vec<(usize, usize)>,
}

pub(crate) struct InitialHolding {
    pub owner: usize,
    pub basis: usize,
    pub label: String,
}

impl Draft {
    pub fn new(sources: &[String], origin_ms: u64) -> Result<Self> {
        let mut source = String::new();
        let mut passages = vec![];
        let mut line = 0;
        for (i, text) in sources.iter().enumerate() {
            if text.trim().is_empty() || text.contains('\0') {
                return Err(invalid());
            }
            // Record boundaries by exact byte length and revision, not an
            // editable filename or a delimiter recognized inside the prose.
            source.push_str(&format!(
                "source {} {} {}\n",
                i + 1,
                text.len(),
                sha(text.as_bytes())
            ));
            line += 1;
            for (j, fragment) in text.split('\n').enumerate() {
                line += 1;
                if !fragment.trim().is_empty() {
                    passages.push(Passage {
                        source: i + 1,
                        local: j + 1,
                        line,
                        text: fragment.trim().to_owned(),
                    });
                }
            }
            source.push_str(text);
            source.push('\n');
        }
        Ok(Self {
            source,
            passages,
            entry: Entry {
                id: "start".into(),
                world_id: String::new(),
                origin_ms,
                locations: vec![],
                actors: vec![],
                routes: vec![],
                units: vec![],
                playable_roles: None,
            },
            assertions: vec![],
        })
    }

    fn check_name(&self, name: &str) -> Result<()> {
        check_text(name)?;
        if !self.passages.iter().any(|p| p.text.contains(name)) {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn add_place(&mut self, name: String, description: String) -> Result<()> {
        self.check_name(&name)?;
        check_text(&description)?;
        let locations = &mut self.entry.locations;
        if locations.len() >= 28 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        locations.push(Location {
            id: format!("place-{}", locations.len() + 1),
            name,
            aliases: vec![],
            description,
        });
        Ok(())
    }

    pub fn places(&self) -> impl Iterator<Item = &str> {
        self.entry.locations.iter().map(|p| p.name.as_str())
    }

    fn place(&self, n: usize) -> Result<String> {
        Ok(self.entry.locations.get(n).ok_or_else(invalid)?.id.clone())
    }

    pub fn connect(&mut self, from: usize, to: usize) -> Result<()> {
        if self.entry.routes.len() >= 64 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let pair = (self.place(from)?, self.place(to)?);
        if from == to || self.entry.routes.contains(&pair) {
            return Err(invalid());
        }
        self.entry.routes.push(pair);
        Ok(())
    }

    pub fn add_person(
        &mut self,
        name: String,
        role: String,
        place: usize,
        goal: String,
    ) -> Result<()> {
        self.check_name(&name)?;
        check_text(&role)?;
        check_text(&goal)?;
        let location = self.place(place)?;
        if self.entry.locations.len() + 2 * (self.entry.actors.len() + 1) > 32 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        self.entry.actors.push(Actor {
            id: format!("person-{}", self.entry.actors.len() + 1),
            name,
            role,
            location,
            profile: Some(Profile {
                goal,
                knowledge: "Not specified.".into(),
                disposition: "Not specified.".into(),
                secret: None,
            }),
        });
        Ok(())
    }

    pub fn people(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entry
            .actors
            .iter()
            .map(|a| (a.name.as_str(), a.role.as_str()))
    }

    fn actor(&self, n: usize) -> Result<String> {
        Ok(self.entry.actors.get(n).ok_or_else(invalid)?.id.clone())
    }

    pub fn offer(&mut self, people: &[usize]) -> Result<()> {
        self.entry.playable_roles = Some(
            people
                .iter()
                .map(|&n| self.actor(n))
                .collect::<Result<_>>()?,
        );
        Ok(())
    }

    pub fn active(&self) -> impl Iterator<Item = (usize, &str)> {
        self.assertions
            .iter()
            .enumerate()
            .filter(|(_, a)| a.decision == Decision::Keep && a.statement.kind != "development")
            .map(|(i, a)| (i, a.statement.text.as_str()))
    }

    pub fn add_reading(&mut self, reading: Reading, resolution: Resolution) -> Result<()> {
        let passage = self.passages.get(reading.passage).ok_or_else(invalid)?;
        check_text(&reading.quote)?;
        if !passage.text.contains(&reading.quote) {
            return Err(invalid());
        }
        if self.assertions.len() >= 64 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        let id = format!("claim-{}", self.assertions.len() + 1);
        let scope = match reading.scope {
            Audience::Hidden => "hidden".into(),
            Audience::Public => "public".into(),
            Audience::Person(n) => format!("private:{}", self.actor(n)?),
        };
        let dates = reading.dates.unwrap_or(Dates {
            effective_ms: self.entry.origin_ms,
            until_ms: None,
            revealed_ms: self.entry.origin_ms,
            learned_ms: (scope != "hidden").then_some(self.entry.origin_ms),
        });
        // Check the authored observation even if every selected entry
        // precedes it and the compiler therefore withholds its details.
        match (scope.as_str(), dates.learned_ms, &reading.via) {
            ("hidden", None, None) => {}
            (_, Some(t), Some(via))
                if scope != "hidden"
                    && t >= dates.effective_ms
                    && dates.until_ms.is_none_or(|end| t < end) =>
            {
                check_text(via)?
            }
            _ => return Err(invalid()),
        }
        let statement = Statement {
            id: id.clone(),
            kind: reading.kind.into(),
            text: reading.quote,
            scope,
            effective_ms: dates.effective_ms,
            attributed_to: reading.speaker.map(|n| self.actor(n)).transpose()?,
        };
        let (slot, decision) = match resolution {
            Resolution::Independent => (id.clone(), Decision::Keep),
            Resolution::KeepPrior(n) | Resolution::Replace(n) => {
                let prior = self.assertions.get_mut(n).ok_or_else(invalid)?;
                if prior.decision != Decision::Keep
                    || prior.statement.kind == "development"
                    || reading.kind == "development"
                {
                    return Err(invalid());
                }
                let decision = if matches!(resolution, Resolution::Replace(_)) {
                    prior.decision = Decision::Exclude;
                    Decision::Keep
                } else {
                    Decision::Exclude
                };
                (prior.evidence.slot.clone(), decision)
            }
        };
        self.assertions.push(Assertion {
            statement,
            evidence: Provenance {
                assertion: id,
                slot,
                line: passage.line,
                revealed_ms: dates.revealed_ms,
                learned_ms: dates.learned_ms,
                via: reading.via,
            },
            until_ms: dates.until_ms,
            decision,
        });
        Ok(())
    }

    pub fn review(
        self,
        later: &[u64],
        mut approve: impl FnMut(&Value) -> Result<ReviewChoice>,
    ) -> Result<Edition> {
        if self.active().next().is_none() {
            return Err(invalid());
        }
        // Preserve the single-start digest input. Each additional entry has
        // its own identity, but every acceptance binds the whole dossier.
        let mut entries = Vec::new();
        for (i, &time) in std::iter::once(&self.entry.origin_ms)
            .chain(later)
            .enumerate()
        {
            let mut entry = self.entry.clone();
            if i != 0 {
                entry.id = format!("start-{}", i + 1);
                entry.origin_ms = time;
            }
            entries.push(entry);
        }
        let mut input = Interpretation {
            schema_version: "realworld.source-review/2".into(),
            source: self.source,
            entries,
            assertions: self.assertions,
        };
        'review: loop {
            for entry in &mut input.entries {
                // Rebind each origin to the same unbound entry and revised
                // judgments. A previous origin ID is never a hash input.
                entry.world_id.clear();
                let bytes = serde_json::to_vec(&(&input.source, &*entry, &input.assertions))
                    .map_err(|_| invalid())?;
                entry.world_id = format!("reviewed-{}", &sha(&bytes)[..32]);
            }
            let dossier = serde_json::to_vec(&input).map_err(|_| invalid())?;
            if dossier.len() > 1_048_576 {
                return Err(Error::new("LIMIT_REACHED"));
            }
            let mut origins = Vec::new();
            for (i, entry) in input.entries.iter().enumerate() {
                let preview = review_entry(&dossier, i, entry)?;
                match approve(&preview)? {
                    ReviewChoice::Confirm => {
                        let token = preview["accept"]
                            .as_str()
                            .ok_or_else(|| Error::new("UNRESOLVED_SOURCE_REVIEW"))?;
                        origins.push(interpret(&dossier, &entry.id, Some(token))?);
                    }
                    ReviewChoice::Select(index) => {
                        select_alternative(&mut input.assertions, index)?;
                        // Discard approvals and compiled bytes for the entire
                        // edition; no file has been published by this loop.
                        continue 'review;
                    }
                    ReviewChoice::ReviseSetup(setup) => {
                        revise_setup(&mut input.entries[i], setup)?;
                        // The normal edition-wide review and digest bind the
                        // new setup before any compiled files can be published.
                        continue 'review;
                    }
                    ReviewChoice::ReplaceInventory(holdings) => {
                        let units = inventory(entry, &input.assertions, holdings)?;
                        input.entries[i].units = units;
                        // Changing even one start invalidates the dossier-wide
                        // approval; previously compiled bytes are discarded.
                        continue 'review;
                    }
                }
            }
            return Ok(Edition { dossier, origins });
        }
    }
}

fn revise_setup(entry: &mut Entry, setup: StartSetup) -> Result<()> {
    let ids = setup
        .offered_roles
        .map(|indices| {
            let mut seen = BTreeSet::new();
            if indices.is_empty() {
                return Err(invalid());
            }
            indices
                .into_iter()
                .map(|index| {
                    let actor = entry.actors.get(index).ok_or_else(invalid)?;
                    if !seen.insert(index) {
                        return Err(invalid());
                    }
                    Ok(actor.id.clone())
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?;
    if ids.is_none() && entry.playable_roles.is_none() {
        return Err(invalid());
    }
    // Starting placement belongs to the existing cast, not the subset
    // offered to the player. Both edits still require edition-wide review.
    let mut seen = BTreeSet::new();
    let positions = setup
        .placements
        .into_iter()
        .map(|(index, place)| {
            entry.actors.get(index).ok_or_else(invalid)?;
            let location = entry.locations.get(place).ok_or_else(invalid)?;
            if !seen.insert(index) {
                return Err(invalid());
            }
            Ok((index, location.id.clone()))
        })
        .collect::<Result<Vec<_>>>()?;

    if let Some(roles) = ids {
        entry.playable_roles = Some(roles);
    }
    for (index, position) in positions {
        entry.actors[index].location = position;
    }
    Ok(())
}

fn inventory(
    entry: &Entry,
    assertions: &[Assertion],
    holdings: Vec<InitialHolding>,
) -> Result<Vec<Unit>> {
    holdings
        .into_iter()
        .enumerate()
        .map(|(i, holding)| {
            check_text(&holding.label)?;
            let owner = entry.actors.get(holding.owner).ok_or_else(invalid)?;
            let claim = &assertions.get(holding.basis).ok_or_else(invalid)?.statement;
            if claim.kind != "fact" || !claim.text.contains(&holding.label) {
                return Err(invalid());
            }
            Ok(Unit {
                id: format!("unit-{}", i + 1),
                description: holding.label,
                owner: owner.id.clone(),
                basis: claim.id.clone(),
                deadline: None,
            })
        })
        .collect()
}

/// A changed reading can invalidate a drafted holding. Obtain an editor
/// preview without the units only if they caused the failure. Restore the
/// authored list for display and never offer a token for that preview.
fn review_entry(dossier: &[u8], index: usize, entry: &Entry) -> Result<Value> {
    let preview = |bytes: &[u8]| {
        serde_json::from_str::<Value>(&interpret(bytes, &entry.id, None)?).map_err(|_| invalid())
    };
    match preview(dossier) {
        Err(original)
            if !entry.units.is_empty()
                && matches!(original.code(), "INVALID_PRODUCT_FIXTURE" | "LIMIT_REACHED") =>
        {
            let mut editable = serde_json::from_slice::<Value>(dossier).map_err(|_| invalid())?;
            let units = std::mem::replace(
                &mut editable["entries"][index]["units"],
                serde_json::json!([]),
            );
            let editable = serde_json::to_vec(&editable).map_err(|_| invalid())?;
            let mut view = preview(&editable).map_err(|_| original)?;
            view["entry"]["units"] = units;
            view["accept"] = Value::Null;
            view["inventory_needs_review"] = Value::Bool(true);
            Ok(view)
        }
        result => result,
    }
}

/// Only a fully resolved, explicitly authored conflict can be reselected.
/// Keep the old assertion and its provenance in the review.
fn select_alternative(assertions: &mut [Assertion], index: usize) -> Result<()> {
    let selected = assertions.get(index).ok_or_else(invalid)?;
    if selected.statement.kind == "development" {
        return Err(invalid());
    }
    let mut winner = None;
    let mut alternatives = false;
    for (i, assertion) in assertions.iter().enumerate() {
        if assertion.evidence.slot != selected.evidence.slot {
            continue;
        }
        if assertion.statement.kind == "development" {
            return Err(invalid());
        }
        match assertion.decision {
            Decision::Keep if winner.is_none() => winner = Some(i),
            Decision::Exclude => alternatives = true,
            _ => return Err(Error::new("UNRESOLVED_SOURCE_REVIEW")),
        }
    }
    let winner = winner.ok_or_else(|| Error::new("UNRESOLVED_SOURCE_REVIEW"))?;
    if !alternatives {
        return Err(invalid());
    }
    assertions[winner].decision = Decision::Exclude;
    assertions[index].decision = Decision::Keep;
    Ok(())
}

pub(crate) struct Edition {
    pub dossier: Vec<u8>,
    pub origins: Vec<String>,
}
