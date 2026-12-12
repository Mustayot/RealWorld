//! Private authoring workspace. No save, request or reducer reads this file.
use super::{
    Actor, Error, IndexedOrigin, Location, Provenance, Result, ReviewedWorld, Statement, Unit,
    invalid, valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Interpretation {
    schema_version: String,
    source: String,
    entries: Vec<Entry>,
    assertions: Vec<Assertion>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    world_id: String,
    origin_ms: u64,
    locations: Vec<Location>,
    actors: Vec<Actor>,
    routes: Vec<(String, String)>,
    units: Vec<Unit>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Assertion {
    statement: Statement,
    evidence: Provenance,
    until_ms: Option<u64>,
    decision: Decision,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Pending,
    Keep,
    Exclude,
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn interpret(raw: &[u8], entry: &str, acceptance: Option<&str>) -> Result<String> {
    let input: Interpretation = serde_json::from_slice(raw).map_err(|_| invalid())?;
    let mut entry_ids = BTreeSet::new();
    if input.schema_version != "realworld.source-review/1"
        || input.source.trim().is_empty()
        || input
            .entries
            .iter()
            .any(|e| !valid_id(&e.id) || !entry_ids.insert(&e.id))
    {
        return Err(invalid());
    }
    let start = input
        .entries
        .into_iter()
        .find(|e| e.id == entry)
        .ok_or_else(invalid)?;
    let digest = sha(format!("source-review/1:{}:{entry}", sha(raw)).as_bytes());
    if acceptance.is_some_and(|s| s != digest) {
        return Err(Error::new("STALE_SOURCE_REVIEW"));
    }
    let lines: Vec<_> = input.source.lines().collect();
    let mut ids = BTreeSet::new();
    let mut material = vec![];
    let mut evidence = vec![];
    let mut conflicts = BTreeSet::new();
    let mut slots = BTreeSet::new();
    let mut review = Vec::new();
    for assertion in input.assertions {
        let m = &assertion.statement;
        let p = &assertion.evidence;
        let line = p
            .line
            .checked_sub(1)
            .and_then(|i| lines.get(i))
            .ok_or_else(invalid)?;
        if line.trim().is_empty()
            || !valid_id(&m.id)
            || !ids.insert(m.id.clone())
            || m.id != p.assertion
            || assertion.until_ms.is_some_and(|end| end <= m.effective_ms)
        {
            return Err(invalid());
        }
        let disposition = if m.kind == "development" {
            "comparison_only"
        } else if assertion.decision == Decision::Exclude {
            "excluded"
        } else if m.effective_ms > start.origin_ms
            || assertion.until_ms.is_some_and(|t| t <= start.origin_ms)
        {
            "outside_interval"
        } else if assertion.decision == Decision::Pending {
            conflicts.insert(m.id.clone());
            "pending"
        } else {
            if !slots.insert(p.slot.clone()) {
                conflicts.insert(p.slot.clone());
            }
            "active"
        };
        if acceptance.is_none() {
            review.push(json!({"passage":line,"claim":assertion,"disposition":disposition}));
        }
        if disposition == "active" {
            material.push(assertion.statement);
            evidence.push(assertion.evidence);
        }
    }
    if acceptance.is_none() {
        let preview: Value = json!({"entry":start,"source_sha256":sha(input.source.as_bytes()),
            "index":review,"unresolved":conflicts,
            "accept":conflicts.is_empty().then_some(digest)});
        return serde_json::to_string_pretty(&preview).map_err(|_| invalid());
    }
    if !conflicts.is_empty() {
        return Err(Error::new("UNRESOLVED_SOURCE_REVIEW"));
    }
    let world = ReviewedWorld {
        schema_version: "realworld.reviewed-world/2".into(),
        source_sha256: sha(input.source.as_bytes()),
        world_id: start.world_id,
        origin_ms: start.origin_ms,
        locations: start.locations,
        actors: start.actors,
        routes: start.routes,
        material,
        index: Some(IndexedOrigin {
            entry_id: start.id,
            review_sha256: digest,
            evidence,
            units: start.units,
        }),
    };
    world.pack()?;
    String::from_utf8(world.canonical()?).map_err(|_| invalid())
}

impl super::ProductWorldFixture {
    /// An absent acceptance selects private inspection, never implicit compilation.
    pub(crate) fn interpret_source(
        path: &Path,
        entry: &str,
        acceptance: Option<&str>,
    ) -> Result<String> {
        const LIMIT: u64 = 1_048_576;
        let mut input = Vec::new();
        File::open(path)
            .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut input))
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        if input.len() as u64 > LIMIT {
            return Err(Error::new("LIMIT_REACHED"));
        }
        interpret(&input, entry, acceptance)
    }
}
