//! Private authoring workspace. No save, request or reducer reads this file.
mod comparison;
pub(crate) mod creator;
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    world_id: String,
    origin_ms: u64,
    locations: Vec<Location>,
    actors: Vec<Actor>,
    routes: Vec<(String, String)>,
    units: Vec<Unit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playable_roles: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history_coverage: Vec<super::history::Coverage>,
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
    let version = match input.schema_version.as_str() {
        "realworld.source-review/1" => 1,
        "realworld.source-review/2" => 2,
        "realworld.source-review/3" => 3,
        _ => return Err(invalid()),
    };
    if input.entries.iter().any(|e| {
        e.playable_roles.is_some() != (version >= 2)
            || (version < 3 && !e.history_coverage.is_empty())
    }) || input.source.trim().is_empty()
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
    let digest = sha(format!("source-review/{version}:{}:{entry}", sha(raw)).as_bytes());
    if acceptance.is_some_and(|s| s != digest) {
        return Err(Error::new("STALE_SOURCE_REVIEW"));
    }
    let lines: Vec<_> = input.source.lines().collect();
    super::history::validate_review(
        &start.history_coverage,
        &start.actors,
        start.origin_ms,
        &lines,
    )?;
    let mut ids = BTreeSet::new();
    let mut material = vec![];
    let mut evidence = vec![];
    let mut conflicts = BTreeSet::new();
    let mut slots = BTreeSet::new();
    let mut review = Vec::new();
    let mut passages = std::collections::BTreeMap::new();
    for c in &start.history_coverage {
        if acceptance.is_none() {
            let (number, line) = c.review_passage(&lines)?;
            passages.insert(number.to_string(), line);
        }
    }
    for assertion in input.assertions {
        let m = &assertion.statement;
        if start
            .history_coverage
            .iter()
            .any(|scope| scope.source_line == assertion.evidence.line)
        {
            // Coverage is a private review provenance line, never an in-world source claim.
            return Err(invalid());
        }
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
        let withheld = p.learned_ms.is_some_and(|t| t > start.origin_ms);
        if acceptance.is_none() {
            // Index a passage once even when many claims cite the same line.
            passages.insert(p.line.to_string(), *line);
            let scope = (disposition == "active").then_some(if withheld {
                "hidden"
            } else {
                m.scope.as_str()
            });
            review.push(json!({"claim":assertion,"disposition":disposition,"entry_scope":scope}));
        }
        if disposition == "active" {
            let mut statement = assertion.statement;
            let mut provenance = assertion.evidence;
            if withheld {
                // A true cause need not yet have a witness. Neither the future
                // audience nor its mechanism of discovery belongs to the save.
                if statement.scope != "public"
                    && !statement
                        .scope
                        .strip_prefix("private:")
                        .is_some_and(|id| start.actors.iter().any(|a| a.id == id))
                {
                    return Err(invalid());
                }
                super::check_text(provenance.via.as_deref().ok_or_else(invalid)?)?;
                statement.scope = "hidden".into();
                provenance.learned_ms = None;
                provenance.via = None;
            }
            material.push(statement);
            evidence.push(provenance);
        }
    }
    let preview = if acceptance.is_none() {
        let preview: Value = json!({"entry":start,"source_sha256":sha(input.source.as_bytes()),
            "passages":passages,"index":review,"unresolved":conflicts,
            "accept":conflicts.is_empty().then_some(&digest)});
        Some(serde_json::to_string_pretty(&preview).map_err(|_| invalid())?)
    } else {
        None
    };
    if !conflicts.is_empty() {
        return preview.ok_or_else(|| Error::new("UNRESOLVED_SOURCE_REVIEW"));
    }
    let world = ReviewedWorld {
        schema_version: if !start.history_coverage.is_empty() {
            "realworld.reviewed-world/4"
        } else if version >= 2 {
            "realworld.reviewed-world/3"
        } else {
            "realworld.reviewed-world/2"
        }
        .into(),
        casting: start.playable_roles.map(|playable| super::Casting {
            playable,
            selected: None,
        }),
        bound_origin: None,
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
            history_coverage: start.history_coverage,
        }),
    };
    world.validate_entry()?;
    if let Some(output) = preview {
        return Ok(output);
    }
    String::from_utf8(world.canonical()?).map_err(|_| invalid())
}

impl super::ProductWorldFixture {
    /// An absent acceptance selects private inspection, never implicit compilation.
    pub(crate) fn interpret_source(
        path: &Path,
        entry: &str,
        acceptance: Option<&str>,
    ) -> Result<String> {
        interpret(&read_source(path)?, entry, acceptance)
    }
}

fn read_source(path: &Path) -> Result<Vec<u8>> {
    const LIMIT: u64 = 1_048_576;
    let mut input = Vec::new();
    File::open(path)
        .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut input))
        .map_err(|_| Error::new("STORAGE_ERROR"))?;
    if input.len() as u64 > LIMIT {
        return Err(Error::new("LIMIT_REACHED"));
    }
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    const INPUT: &str = include_str!("../../../../docs/examples/source-review.json");
    fn review(doc: &str, entry: &str) -> Value {
        serde_json::from_str(&interpret(doc.as_bytes(), entry, None).unwrap()).unwrap()
    }
    fn compile(doc: &str, entry: &str) -> Value {
        let token = review(doc, entry);
        serde_json::from_str(
            &interpret(
                doc.as_bytes(),
                entry,
                Some(token["accept"].as_str().unwrap()),
            )
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn approval_binds_material_and_start_while_revelation_does_not_set_truth() {
        let preview = review(INPUT, "early");
        assert!(
            preview["passages"]["9"]
                .as_str()
                .unwrap()
                .contains("all along")
        );
        for (doc, entry) in [
            (INPUT.to_owned(), "late"),
            (INPUT.replace("at breakfast", "in the evening"), "early"),
        ] {
            assert_eq!(
                interpret(doc.as_bytes(), entry, preview["accept"].as_str())
                    .unwrap_err()
                    .code(),
                "STALE_SOURCE_REVIEW"
            );
        }
        let early = compile(INPUT, "early");
        let late = compile(INPUT, "late");
        assert_eq!(early["source_sha256"], late["source_sha256"]);
        for (world, yes, no) in [
            (&early, "old-charter", "new-charter"),
            (&late, "new-charter", "old-charter"),
        ] {
            let rows = world["material"].as_array().unwrap();
            assert!(rows.iter().any(|m| m["id"] == yes));
            assert!(
                !rows
                    .iter()
                    .any(|m| m["id"] == no || m["kind"] == "development")
            );
            assert_eq!(
                rows.iter()
                    .filter(|m| m["kind"] == "rumor" && m["attributed_to"].is_string())
                    .count(),
                2
            );
            assert!(
                rows.iter()
                    .any(|m| m["id"] == "hollow" && m["scope"] == "private:ina")
            );
        }
    }

    #[test]
    fn unresolved_conflicts_and_unfounded_constraints_cannot_publish() {
        let input: Value = serde_json::from_str(INPUT).unwrap();
        for edit in ["pending", "conflict"] {
            let mut doc = input.clone();
            if edit == "pending" {
                doc["assertions"][0]["decision"] = json!("pending");
            } else {
                doc["assertions"][0]["evidence"]["slot"] = json!("charter");
            }
            let bytes = doc.to_string();
            let index = review(&bytes, "early");
            assert!(index["accept"].is_null());
            assert!(!index["unresolved"].as_array().unwrap().is_empty());
            doc["assertions"][0]["decision"] = json!("exclude");
            assert!(
                !compile(&doc.to_string(), "early")
                    .to_string()
                    .contains("trains under Ina")
            );
        }
        for wrong in ["crack", "doubt", "new-charter", "return", "missing"] {
            let mut doc = input.clone();
            doc["entries"][0]["units"][0]["deadline"]["law"] = json!(wrong);
            assert!(interpret(doc.to_string().as_bytes(), "early", None).is_err());
        }
        for bad in [
            INPUT.replace("\"line\": 9", "\"line\": 0"),
            INPUT.replace("\"id\": \"green\"", "\"id\": \"blue\""),
            INPUT.replace("green-custody", "blue-custody"),
        ] {
            assert!(interpret(bad.as_bytes(), "early", None).is_err());
        }
        let mut world: ReviewedWorld = serde_json::from_value(compile(INPUT, "early")).unwrap();
        world.schema_version = "realworld.reviewed-world/1".into();
        assert!(world.pack().is_err());
    }
}

#[cfg(test)]
mod history_coverage_tests {
    use super::*;
    use crate::product_world::ProductWorldFixture;

    const FERRY: &str = include_str!("../../../../docs/examples/ferry-roles.json");

    #[test]
    fn an_explicit_reviewed_history_window_survives_role_binding_and_cold_origin() {
        let mut draft: Value = serde_json::from_str(FERRY).unwrap();
        draft["schema_version"] = json!("realworld.source-review/3");
        let source = draft["source"].as_str().unwrap();
        let line = source.lines().count() + 1;
        draft["source"] = json!(format!(
            "{source}\nReviewer counted the two apprentices' ferry lessons between daybreak and the first bell."
        ));
        draft["entries"][0]["history_coverage"] = json!([{
            "topic":"ferry-lessons", "participants":["liv","noor"],
            "from_ms":10, "through_ms":80, "source_line":line,
        }]);
        let text = draft.to_string();
        let preview: Value =
            serde_json::from_str(&interpret(text.as_bytes(), "dawn", None).unwrap()).unwrap();
        let token = preview["accept"].as_str().unwrap();
        assert_eq!(preview["entry"]["history_coverage"][0]["from_ms"], 10);
        assert!(
            preview["passages"][line.to_string()]
                .as_str()
                .unwrap()
                .contains("Reviewer counted")
        );
        let expected = interpret(text.as_bytes(), "dawn", Some(token)).unwrap();
        let mut world: ReviewedWorld = serde_json::from_str(&expected).unwrap();
        assert_eq!(world.schema_version, "realworld.reviewed-world/4");
        world.casting.as_mut().unwrap().selected = Some("liv".into());
        let fixture = ProductWorldFixture::compile_reviewed(world).unwrap();
        let super::super::Definition::Reviewed(bound) = &fixture.definition else {
            unreachable!()
        };
        let coverage = &bound.index.as_ref().unwrap().history_coverage[0];
        assert_eq!(coverage.participants, ["noor", "player"]);
        assert_eq!(coverage.from_ms..=coverage.through_ms, 10..=80);
        assert!(
            bound
                .public_material()
                .to_string()
                .find("ferry-lessons")
                .is_none()
        );
        assert!(
            !fixture.open_pack().rules.iter().any(
                |r| r.rule_ref.contains("ferry-lessons") || r.text.contains("Reviewer counted")
            )
        );
        let temp = std::env::temp_dir().join(format!(
            "rw-reviewed-history-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&temp).unwrap();
        fixture.save_origin(&temp).unwrap();
        let cold =
            ProductWorldFixture::resolve(&temp, fixture.world_id(), &fixture.open_pack().digest)
                .unwrap();
        let super::super::Definition::Reviewed(cold_bound) = &cold.definition else {
            unreachable!()
        };
        let coverage = &cold_bound.index.as_ref().unwrap().history_coverage[0];
        assert_eq!(coverage.source_line, line);
        assert_eq!(coverage.participants, ["noor", "player"]);
        std::fs::remove_dir_all(temp).unwrap();
        for (field, value) in [
            ("through_ms", json!(100)),
            ("source_line", json!(3)),
            ("participants", json!(["liv", "nobody"])),
        ] {
            let mut invalid = draft.clone();
            invalid["entries"][0]["history_coverage"][0][field] = value;
            assert!(
                interpret(invalid.to_string().as_bytes(), "dawn", None).is_err(),
                "{field}"
            );
        }
        draft["entries"][0]["history_coverage"][0]["through_ms"] = json!(79);
        assert_eq!(
            interpret(draft.to_string().as_bytes(), "dawn", Some(token))
                .unwrap_err()
                .code(),
            "STALE_SOURCE_REVIEW"
        );
    }
}
