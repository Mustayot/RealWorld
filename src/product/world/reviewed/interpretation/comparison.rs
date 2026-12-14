//! A private, read-only delta over two previews of one captured dossier.
use super::{Interpretation, Result, interpret, invalid, read_source};
use crate::{Error, product_world::ProductWorldFixture};
use serde_json::{Value, json};
use std::path::Path;

impl ProductWorldFixture {
    pub(crate) fn compare_source(path: &Path, starts: [&str; 2]) -> Result<String> {
        let invalid_start = || Error::new("INVALID_SCHEMA");
        let number = |text: &str| {
            text.parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .ok_or_else(invalid_start)
        };
        let from_number = number(starts[0])?;
        let to_number = number(starts[1])?;
        let bytes = read_source(path)?;
        let input: Interpretation = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let preview = |number: usize| -> Result<Value> {
            let entry = input.entries.get(number).ok_or_else(invalid_start)?;
            serde_json::from_str(&interpret(&bytes, &entry.id, None)?).map_err(|_| invalid())
        };
        let from = preview(from_number)?;
        let to = if from_number == to_number {
            from.clone()
        } else {
            preview(to_number)?
        };
        let report = difference(&from, from_number + 1, &to, to_number + 1)?;
        serde_json::to_string_pretty(&report).map_err(|_| invalid())
    }
}

fn state(preview: &Value, row: &Value) -> Result<Value> {
    let time = preview["entry"]["origin_ms"].as_u64().ok_or_else(invalid)?;
    let disposition = row["disposition"].as_str().ok_or_else(invalid)?;
    let provenance = &row["claim"]["evidence"];
    let disclosed = if disposition == "comparison_only" {
        None
    } else {
        Some(provenance["revealed_ms"].as_u64().ok_or_else(invalid)? <= time)
    };
    // A withheld or expired reading does not establish what someone does
    // not know. A conflict-free preview may compare the authored learning
    // date only for an active reading, not infer a person's belief.
    let learned = if disposition == "active" && preview["accept"].is_string() {
        provenance["learned_ms"].as_u64().map(|date| date <= time)
    } else {
        None
    };
    Ok(json!({
        "disposition": disposition,
        "entry_scope": row["entry_scope"],
        "source_disclosed_by_start": disclosed,
        "recorded_learning_by_start": learned,
    }))
}

fn difference(from: &Value, from_number: usize, to: &Value, to_number: usize) -> Result<Value> {
    let before = from["index"].as_array().ok_or_else(invalid)?;
    let after = to["index"].as_array().ok_or_else(invalid)?;
    if before.len() != after.len() || from["source_sha256"] != to["source_sha256"] {
        return Err(invalid());
    }
    let mut assertions_changed = Vec::new();
    for (first, second) in before.iter().zip(after) {
        let claim = &first["claim"];
        if claim != &second["claim"] {
            return Err(invalid());
        }
        let former = state(from, first)?;
        let latter = state(to, second)?;
        if former == latter {
            continue;
        }
        let statement = &claim["statement"];
        let evidence = &claim["evidence"];
        let source_line = evidence["line"].as_u64().ok_or_else(invalid)?;
        let line_key = source_line.to_string();
        let source_passage = from["passages"][line_key.as_str()]
            .as_str()
            .ok_or_else(invalid)?;
        assertions_changed.push(json!({
            "assertion_id": statement["id"],
            "kind": statement["kind"],
            "statement_text": statement["text"],
            "source_line": source_line,
            "source_passage": source_passage,
            "authored_audience": statement["scope"],
            "attributed_to": statement["attributed_to"],
            "effective_ms": statement["effective_ms"],
            "until_ms": claim["until_ms"],
            "revealed_ms": evidence["revealed_ms"],
            "learned_ms": evidence["learned_ms"],
            "from": former,
            "to": latter,
        }));
    }

    let settings_changed: Vec<_> = ["locations", "actors", "routes", "units", "playable_roles"]
        .into_iter()
        .filter_map(|section| {
            let first = &from["entry"][section];
            let second = &to["entry"][section];
            (first != second).then(|| json!({"section":section,"from":first,"to":second}))
        })
        .collect();
    let start = |number, preview: &Value| {
        json!({
            "number": number,
            "entry_id": preview["entry"]["id"],
            "origin_ms": preview["entry"]["origin_ms"],
            "unresolved": preview["unresolved"],
        })
    };
    Ok(json!({
        "source_sha256": from["source_sha256"],
        "from": start(from_number, from),
        "to": start(to_number, to),
        "settings_changed": settings_changed,
        "assertions_unchanged": before.len() - assertions_changed.len(),
        "assertions_changed": assertions_changed,
    }))
}
