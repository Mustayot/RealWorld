//! Reducer-version, canonical identity and historical replay controls.
use super::*;
use crate::{AuthContext, OpenRuntime, WorldPackSnapshot, WorldRule};
use serde_json::{Value, json};

fn position(key: &str, subject: &str, location: &str) -> Value {
    json!({"op":"fact_assert","op_key":key,"source_refs":["world:test"],
        "subject_ref":subject,"predicate":"position","object":{"kind":"text","value":location},
        "qualifiers":{}})
}

fn actor(label: &str) -> Value {
    json!({"op":"entity_create","op_key":"actor","source_refs":["world:test"],
        "local_ref":"$actor","semantic_kind":"actor","label":label,"profile_text":"fixture"})
}

fn commit(runtime: &mut OpenRuntime, name: &str, changes: Vec<Value>) {
    let job = runtime
        .submit_text(AuthContext::Npc("writer".into()), name)
        .unwrap();
    let proposal = json!({"schema_version":"r1.open/1.0","job_ref":job.job_id,
        "candidate_id":name,"candidate_kind":"actor_outcome","disposition":"propose",
        "reasoning_summary":name,"evidence_refs":["world:test"],"unknowns":[],"changes":changes});
    let result = runtime
        .mock_return(&job.job_id, &serde_json::to_vec(&proposal).unwrap())
        .unwrap();
    assert!(result.event.is_some());
}

fn positions(projection: &OpenProjection) -> BTreeSet<&str> {
    projection
        .current_facts
        .values()
        .filter(|fact| !fact.retired && fact.predicate == "position")
        .map(|fact| fact.object.value.as_str())
        .collect()
}

#[test]
fn moves_of_distinct_namesakes_and_preexisting_alias_survive_cold_replay() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("rw-position-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let db = directory.join("world.sqlite");
    let pack = WorldPackSnapshot::new(
        "identity",
        "1",
        vec![WorldRule::public("world:test", "fixture")],
    )
    .unwrap();
    let mut runtime = OpenRuntime::create(&db, pack.clone()).unwrap();
    commit(&mut runtime, "first actor", vec![actor("Taylor")]);
    let first = runtime
        .projection()
        .unwrap()
        .entities
        .keys()
        .next()
        .unwrap()
        .clone();
    commit(
        &mut runtime,
        "initial by id",
        vec![position("one", &first, "hall")],
    );
    commit(
        &mut runtime,
        "update by unique alias",
        vec![position("two", "Taylor", "garden")],
    );
    assert_eq!(
        positions(&runtime.projection().unwrap()),
        BTreeSet::from(["garden"])
    );

    // The earlier textual alias belonged to the first actor when it was used.
    commit(&mut runtime, "second actor", vec![actor("Taylor")]);
    let second = runtime
        .projection()
        .unwrap()
        .entities
        .into_keys()
        .find(|id| id != &first)
        .unwrap();
    commit(
        &mut runtime,
        "position of namesake",
        vec![position("three", &second, "desk")],
    );
    assert_eq!(
        positions(&runtime.projection().unwrap()),
        BTreeSet::from(["garden", "desk"])
    );
    commit(
        &mut runtime,
        "move first",
        vec![position("four", &first, "library")],
    );
    let projected = runtime.projection().unwrap();
    assert_eq!(positions(&projected), BTreeSet::from(["library", "desk"]));
    assert!(
        projected
            .current_facts
            .values()
            .any(|fact| fact.subject_ref == "Taylor"
                && fact.object.value == "garden"
                && fact.retired)
    );
    assert!(unique_subject_alias(&projected.entities, "Taylor").is_none());
    assert!(
        runtime
            .events()
            .unwrap()
            .iter()
            .all(|e| e.reducer_version == "open-reducer/2")
    );
    assert_eq!(runtime.replay_offline().unwrap(), projected);
    drop(runtime);
    assert_eq!(
        OpenRuntime::open(&db, pack)
            .unwrap()
            .replay_offline()
            .unwrap(),
        projected
    );
    std::fs::remove_dir_all(&directory).unwrap();
}

fn archived_chain() -> (LegacyAnchor, Vec<OpenAcceptedEvent>) {
    let events: Vec<OpenAcceptedEvent> = serde_json::from_slice(include_bytes!(
        "../../../tests/fixtures/open-reducer-v1/equal-labels.json"
    ))
    .unwrap();
    let first = &events[0];
    let initial_projection =
        OpenProjection::new(&first.world_id, &first.branch_id, &first.pack_digest);
    (
        LegacyAnchor {
            world_id: first.world_id.clone(),
            branch_id: first.branch_id.clone(),
            head_seq: 0,
            head_digest: initial_projection.head_digest.clone(),
            schema_version: first.schema_version.clone(),
            reducer_version: V1_OPEN_REDUCER_VERSION.into(),
            initial_projection,
        },
        events,
    )
}

#[test]
fn version_policy_validates_empty_lineage_and_rejects_downgrades() {
    let (anchor, events) = archived_chain();
    let mut wrong = anchor.clone();
    wrong.reducer_version = "open-reducer/99".into();
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&wrong, &[])
            .unwrap_err()
            .code(),
        "UNSUPPORTED_VERSION"
    );
    let mut upgraded = anchor.clone();
    upgraded.reducer_version = OPEN_REDUCER_VERSION.into();
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&upgraded, &events)
            .unwrap_err()
            .code(),
        "UNSUPPORTED_VERSION"
    );
    let mut wrong_events = events.clone();
    wrong_events[0].reducer_version = "open-reducer/99".into();
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&anchor, &wrong_events)
            .unwrap_err()
            .code(),
        "UNSUPPORTED_VERSION"
    );
}

#[test]
fn mixed_history_starts_from_exact_v1_projection_and_preserves_prior_rows() {
    let (anchor, mut events) = archived_chain();
    let old_bytes = serde_json::to_vec(&events).unwrap();
    let old = DeterministicOpenReplay
        .replay_from(&anchor, &events)
        .unwrap();
    let mut fact = old
        .current_facts
        .values()
        .find(|fact| fact.object.value == "library")
        .unwrap()
        .clone();
    fact.fact_id = "test-fact-3".into();
    fact.object.value = "courtyard".into();
    let mut next = super::tests::position_event(&old, 3, &old.head_digest, &fact);
    next.reducer_version = OPEN_REDUCER_VERSION.into();
    let mut after = old.clone();
    apply_event(&mut after, &next, &mut V1SubjectBindings::new()).unwrap();
    next.post_state_digest = after.semantic_digest().unwrap();
    next.event_digest = event_digest(&next).unwrap();
    events.push(next);
    let mixed = DeterministicOpenReplay
        .replay_from(&anchor, &events)
        .unwrap();
    assert_eq!(positions(&mixed), BTreeSet::from(["courtyard"]));
    assert_eq!(old_bytes, serde_json::to_vec(&events[..2]).unwrap());
    // Explicitly retain strict digest validation for mixed histories.
    let mut wrong = events.clone();
    wrong[2].post_state_digest = old.semantic_digest().unwrap();
    wrong[2].event_digest = event_digest(&wrong[2]).unwrap();
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&anchor, &wrong)
            .unwrap_err()
            .code(),
        "CORRUPT_STATE"
    );
    let mut downgrade = super::tests::position_event(&mixed, 4, &mixed.head_digest, &fact);
    downgrade.reducer_version = V1_OPEN_REDUCER_VERSION.into();
    events.push(downgrade);
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&anchor, &events)
            .unwrap_err()
            .code(),
        "UNSUPPORTED_VERSION"
    );
}

#[test]
fn archived_v1_genesis_is_readable_without_rewriting_lineage() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "rw-old-lineage-{}-{nonce}.sqlite",
        std::process::id()
    ));
    let pack = WorldPackSnapshot::new(
        "legacy-genesis",
        "1",
        vec![WorldRule::public("world:test", "fixture")],
    )
    .unwrap();
    drop(OpenRuntime::create(&path, pack.clone()).unwrap());
    // A zero-event v1 database can be constructed without re-signing any event.
    // Very old, unforked genesis saves predate explicit lineage metadata.
    for explicit in [true, false] {
        let conn = rusqlite::Connection::open(&path).unwrap();
        if explicit {
            conn.execute("UPDATE open_v1_meta SET value='open-reducer/1' WHERE key='lineage_reducer_version'", []).unwrap();
        } else {
            conn.execute(
                "DELETE FROM open_v1_meta WHERE key='lineage_reducer_version'",
                [],
            )
            .unwrap();
        }
        drop(conn);
        let snapshot = crate::OpenStore::read_replay_snapshot(&path, &pack, "branch-open").unwrap();
        assert_eq!(snapshot.projection.seq, 0);
        let conn = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM open_v1_meta WHERE key='lineage_reducer_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, i64::from(explicit));
    }
    let rt = OpenRuntime::open(&path, pack).unwrap();
    assert_eq!(rt.replay_offline().unwrap().seq, 0);
    drop(rt);
    let conn =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let actual: String = conn
        .query_row(
            "SELECT value FROM open_v1_meta WHERE key='lineage_reducer_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(actual, V1_OPEN_REDUCER_VERSION);
    drop(conn);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn version_two_retirement_keeps_separate_commitment_units() {
    let (anchor, events) = archived_chain();
    let mut state = DeterministicOpenReplay
        .replay_from(&anchor, &events)
        .unwrap();
    let mut fact = state.current_facts.values().next().unwrap().clone();
    fact.predicate = "commitment_status".into();
    fact.retired = false;
    for (seq, unit) in [(3, "invoice"), (4, "ticket"), (5, "invoice")] {
        fact.qualifiers.insert("unit_id".into(), unit.into());
        fact.fact_id = format!("commitment-{seq}");
        let mut event = super::tests::position_event(&state, seq, &state.head_digest, &fact);
        event.reducer_version = OPEN_REDUCER_VERSION.into();
        apply_event(&mut state, &event, &mut V1SubjectBindings::new()).unwrap();
    }
    let active = state
        .current_facts
        .values()
        .filter(|f| f.predicate == "commitment_status" && !f.retired)
        .map(|f| f.fact_id.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(active, BTreeSet::from(["commitment-4", "commitment-5"]));
}

#[test]
fn first_v2_namesake_cannot_steal_a_unique_v1_alias() {
    // Two accepted v1 rows from the original binary: create Taylor, then
    // assert "Taylor" is in the garden using the unique textual alias.
    let mut events: Vec<OpenAcceptedEvent> = serde_json::from_slice(include_bytes!(
        "../../../tests/fixtures/open-reducer-v1/unique-alias.json"
    ))
    .unwrap();
    let (anchor, _) = archived_chain();
    let (mut state, mut v1_bindings) = DeterministicOpenReplay
        .replay_with_v1_bindings(&anchor, &events)
        .unwrap();
    assert_eq!(positions(&state), BTreeSet::from(["garden"]));
    let first_id = state.entities.keys().next().unwrap().clone();
    let old_fact = state.current_facts.values().next().unwrap().clone();
    assert_eq!(old_fact.subject_ref, "Taylor");
    let mut create = events[0].normalized_changes[0].clone();
    create.data["entity_id"] = json!("new-namesake");
    create
        .resolved_refs
        .insert("entity_id".into(), "new-namesake".into());
    let mut move_first = events[1].normalized_changes[0].clone();
    move_first.data["subject_ref"] = json!(first_id);
    move_first.data["fact_id"] = json!("new-position");
    move_first.data["object"]["value"] = json!("library");
    move_first
        .resolved_refs
        .insert("fact_id".into(), "new-position".into());
    for change in [create, move_first] {
        let mut next =
            super::tests::position_event(&state, state.seq + 1, &state.head_digest, &old_fact);
        next.reducer_version = OPEN_REDUCER_VERSION.into();
        next.resolved_refs = change.resolved_refs.clone();
        next.normalized_changes = vec![change];
        apply_event(&mut state, &next, &mut v1_bindings).unwrap();
        next.post_state_digest = state.semantic_digest().unwrap();
        next.event_digest = event_digest(&next).unwrap();
        state.head_digest = next.event_digest.clone();
        events.push(next);
    }
    assert_eq!(positions(&state), BTreeSet::from(["library"]));
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&anchor, &events)
            .unwrap(),
        state
    );
}

#[test]
fn v1_namesake_does_not_erase_an_earlier_proven_alias() {
    // Three real v1 events: create Taylor, assert garden, then add a
    // namesake while still writing v1. The cutover snapshot alone is ambiguous.
    let mut events: Vec<OpenAcceptedEvent> = serde_json::from_slice(include_bytes!(
        "../../../tests/fixtures/open-reducer-v1/alias-before-namesake.json"
    ))
    .unwrap();
    let old_bytes = serde_json::to_vec(&events).unwrap();
    let (anchor, _) = archived_chain();
    let (before, mut bindings) = DeterministicOpenReplay
        .replay_with_v1_bindings(&anchor, &events)
        .unwrap();
    assert!(before.bound_fact_subjects.is_none());
    assert_eq!(positions(&before), BTreeSet::from(["garden"]));
    assert!(unique_subject_alias(&before.entities, "Taylor").is_none());
    let alias = before.current_facts.values().next().unwrap();
    let owner = &events[0].resolved_refs["entity_id"];
    assert_eq!(&bindings[&alias.fact_id], owner);
    let mut canonical = alias.clone();
    canonical.fact_id = "new-position".into();
    canonical.subject_ref = owner.to_owned();
    canonical.object.value = "library".into();
    let mut next = super::tests::position_event(&before, 4, &before.head_digest, &canonical);
    next.reducer_version = OPEN_REDUCER_VERSION.into();
    let mut after = before.clone();
    apply_event(&mut after, &next, &mut bindings).unwrap();
    next.post_state_digest = after.semantic_digest().unwrap();
    next.event_digest = event_digest(&next).unwrap();
    after.head_digest = next.event_digest.clone();
    events.push(next);
    assert_eq!(positions(&after), BTreeSet::from(["library"]));
    assert_eq!(old_bytes, serde_json::to_vec(&events[..3]).unwrap());
    assert_eq!(
        DeterministicOpenReplay
            .replay_from(&anchor, &events)
            .unwrap(),
        after
    );
    // The same fact copied from an anchor is not assertion-time evidence.
    let snapshot_only = LegacyAnchor {
        head_seq: before.seq,
        head_digest: before.head_digest.clone(),
        initial_projection: before,
        ..anchor
    };
    let (mut state, mut empty_bindings) = DeterministicOpenReplay
        .replay_with_v1_bindings(&snapshot_only, &[])
        .unwrap();
    apply_event(&mut state, events.last().unwrap(), &mut empty_bindings).unwrap();
    assert_eq!(positions(&state), BTreeSet::from(["garden", "library"]));
}

#[test]
fn v2_handoff_does_not_guess_unresolved_v1_subjects() {
    // Facts asserted after the two Taylor labels are present cannot prove
    // which canonical entity they described, even with their event retained.
    let (anchor, events) = archived_chain();
    let (mut state, mut bindings) = DeterministicOpenReplay
        .replay_with_v1_bindings(&anchor, &events)
        .unwrap();
    assert!(unique_subject_alias(&state.entities, "Taylor").is_none());
    let first_id = state.entities.keys().next().unwrap().clone();
    let mut fact = state
        .current_facts
        .values()
        .find(|f| !f.retired)
        .unwrap()
        .clone();
    for (id, subject) in [("ambiguous", "Taylor"), ("opaque", "no-known-entity")] {
        fact.fact_id = id.into();
        fact.subject_ref = subject.into();
        let next = super::tests::position_event(&state, state.seq + 1, &state.head_digest, &fact);
        apply_event(&mut state, &next, &mut bindings).unwrap();
        assert!(!bindings.contains_key(id));
    }
    fact.fact_id = "next".into();
    fact.subject_ref = first_id;
    let mut next = super::tests::position_event(&state, state.seq + 1, &state.head_digest, &fact);
    next.reducer_version = OPEN_REDUCER_VERSION.into();
    apply_event(&mut state, &next, &mut bindings).unwrap();
    assert_eq!(state.bound_fact_subjects, Some(BTreeMap::new()));
    assert!(!state.current_facts["ambiguous"].retired);
    assert!(!state.current_facts["opaque"].retired);
}
