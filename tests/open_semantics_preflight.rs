//! Synthetic mechanical controls for open semantics. No semantic judgment or live transport.
use realworld::{
    AcceptedOpenEventRef, AuthContext, HostContextPlan, NarrativeDraft, OPEN_SCHEMA_VERSION,
    OpenEntity, OpenRuntime, OpenSubmissionStatus, WorldPackSnapshot, WorldRule,
    product_view::{product_actor_sources, product_player_sources},
    product_world::{ProductWorldFixture, seed_open_runtime},
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

struct RunDir(PathBuf);
impl RunDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("rw-sem-{label}-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn accept(
    runtime: &mut OpenRuntime,
    actor: AuthContext,
    input: &str,
    source: &str,
    changes: Value,
) -> AcceptedOpenEventRef {
    let job = runtime.submit_text(actor, input).unwrap().job_id;
    let raw = response(&job, source, changes, &[]);
    let result = runtime.mock_return(&job, &raw).unwrap();
    assert_eq!(result.status, OpenSubmissionStatus::Accepted);
    result.event.unwrap()
}

fn response(job: &str, source: &str, changes: Value, unknowns: &[&str]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schema_version": OPEN_SCHEMA_VERSION, "job_ref": job, "candidate_id": format!("fixture-{job}"),
        "candidate_kind": "semantic_outcome", "disposition": "propose", "reasoning_summary": "synthetic control",
        "evidence_refs": [source], "unknowns": unknowns, "changes": changes
    })).unwrap()
}

fn entity(key: &str, label: &str, source: &str) -> Value {
    json!({"op":"entity_create","op_key":key,"local_ref":format!("${key}"),"semantic_kind":"artifact",
           "label":label,"profile_text":"offline fixture","source_refs":[source]})
}

#[test]
fn later_product_source_supplies_the_canonical_id_for_an_independent_open_job() {
    let dir = RunDir::new("detail");
    let db = dir.0.join("world.db");
    let fixture = ProductWorldFixture::new().unwrap();
    let pack = fixture.open_pack();
    let mut world = OpenRuntime::create(&db, pack.clone()).unwrap();
    seed_open_runtime(&mut world, &fixture).unwrap();
    // Ground this fixture in the player's actual receipt-backed starting location.
    let initial = product_player_sources(&world, &fixture).unwrap().view;
    let rule = format!("position:player:{}", initial.location_id.unwrap());
    let first = accept(
        &mut world,
        AuthContext::Player,
        "Fold the unusual marker.",
        &rule,
        json!([entity("fold", "crease gauge", &rule),
        {"op":"fact_assert","op_key":"first-mark","source_refs":[rule],"subject_ref":"$fold","predicate":"has_inscription",
         "object":{"kind":"text","value":"third notch"},"qualifiers":{}}]),
    );
    let original = world.events().unwrap();
    drop(world);

    let mut world = OpenRuntime::open(&db, pack.clone()).unwrap();
    let retrieval = product_player_sources(&world, &fixture)
        .unwrap()
        .scoped_sources;
    let source = retrieval
        .iter()
        .find(|r| r.payload["source_event_id"] == first.event_id)
        .unwrap();
    assert_eq!(source.payload["source_event_digest"], first.event_digest);
    let claims: Vec<Value> = source.payload["permitted_payload"]["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| serde_json::from_str(c.as_str().unwrap()).unwrap())
        .collect();
    let detail: OpenEntity = claims
        .iter()
        .find_map(|c| serde_json::from_value(c.clone()).ok())
        .unwrap();
    assert_eq!(detail.label, "crease gauge");
    assert_ne!(detail.entity_id, "$fold");
    assert_eq!(detail.source_refs, [rule.as_str()]);
    assert!(claims.iter().any(|c| c["subject_ref"] == detail.entity_id
        && c["predicate"] == "has_inscription"
        && c["object"]["value"] == "third notch"));
    let other = product_actor_sources(&world, &fixture, fixture.npc_ids()[0]).unwrap();
    assert!(
        !other
            .scoped_sources
            .iter()
            .any(|s| s.payload["source_event_id"] == first.event_id)
    );

    // The second synthetic decision learns the ID from the authorized *later* product
    // source, not by guessing its assigned value or reading the runtime projection.
    let second = accept(
        &mut world,
        AuthContext::Player,
        "Record the artifact used for measurement.",
        &rule,
        json!([{"op":"fact_assert","op_key":"used","source_refs":[rule],"subject_ref":"player","predicate":"measured_with",
        "object":{"kind":"ref","value":detail.entity_id},"qualifiers":{}}]),
    );
    let events = world.events().unwrap();
    assert_eq!(&events[..original.len()], original);
    let followup = events.last().unwrap();
    assert_ne!(followup.job_ref, original.last().unwrap().job_ref);
    assert_eq!(second.seq, first.seq + 1);
    assert_eq!(followup.event_digest, second.event_digest);
    let projection = world.projection().unwrap();
    assert!(projection.current_facts.values().any(|f| !f.retired
        && f.predicate == "measured_with"
        && f.subject_ref == "player"
        && f.object.value == detail.entity_id
        && f.source_refs == [rule.as_str()]));
    drop(world);
    let reopened = OpenRuntime::open(&db, pack.clone()).unwrap();
    assert_eq!(reopened.events().unwrap(), events);
    assert_eq!(reopened.replay_offline().unwrap(), projection);
    assert_eq!(reopened.model_call_count(), 0);
}

fn scoped_precedents(runtime: &mut OpenRuntime, actor: &str, scope: &str) -> Vec<Value> {
    let key = format!("precedent-scope:{scope}");
    let job = runtime
        .submit_text_with_host_context(
            AuthContext::Npc(actor.into()),
            "Inspect the local procedure.",
            HostContextPlan::for_read_keys([&key]),
        )
        .unwrap()
        .job_id;
    let envelope = runtime.host_context_envelope(&job).unwrap().unwrap();
    let source = envelope.sources.iter().find(|s| s.read_key == key).unwrap();
    assert!(envelope.unknown_dependencies.is_empty());
    let rows = source.payload.as_array().unwrap().clone();
    runtime
        .cancel_job(&job, "read-only fixture observation complete")
        .unwrap();
    rows
}

#[test]
fn common_checkpoint_forks_keep_local_precedents_scoped_without_changing_pack_rules() {
    let dir = RunDir::new("rule");
    let pack = WorldPackSnapshot::new(
        "workshop",
        "1",
        vec![
            WorldRule::public(
                "charter",
                "The keeper may record a station-specific local procedure.",
            ),
            WorldRule::private(
                "private:keeper",
                "The keeper witnessed a sealed calibration trial.",
            ),
        ],
    )
    .unwrap();
    let mut origin = OpenRuntime::new_in_memory(pack.clone()).unwrap();
    accept(
        &mut origin,
        AuthContext::Player,
        "Place the two calibration stations.",
        "charter",
        json!([
            entity("east", "east station", "charter"),
            entity("west", "west station", "charter")
        ]),
    );
    let checkpoint = origin.projection().unwrap();
    let station_id = |label| {
        checkpoint
            .entities
            .values()
            .find(|e| e.label == label)
            .unwrap()
            .entity_id
            .as_str()
    };
    let east = station_id("east station");
    let west = station_id("west station");
    // Only the prospective local judgment changes, not the engine, pack text or formal reject flag.
    for (branch, judgment) in [
        ("clockwise", "turn clockwise"),
        ("reverse", "turn counterclockwise"),
    ] {
        let path = dir.0.join(branch);
        let mut child = OpenRuntime::create_fork_from_projection(
            &path,
            pack.clone(),
            &checkpoint,
            branch,
            "before-ruling",
        )
        .unwrap();
        assert_eq!(
            child.branch_origin().unwrap().unwrap()["source_head_digest"],
            checkpoint.head_digest
        );
        assert!(scoped_precedents(&mut child, "keeper", east).is_empty());
        let source = "private:keeper";
        let ruling = accept(
            &mut child,
            AuthContext::Npc("keeper".into()),
            "Record the station procedure.",
            source,
            json!([{"op":"precedent_add","op_key":"station-ruling","source_refs":[source],"scope_refs":[east],
            "conditions_text":"dial at zero","result_text":judgment,"evidence_refs":[source],"exclusions_text":"other stations"}]),
        );
        drop(child);
        let mut child = OpenRuntime::open_with_branch(&path, pack.clone(), branch).unwrap();
        let rows = scoped_precedents(&mut child, "keeper", east);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["conditions_text"], "dial at zero");
        assert_eq!(rows[0]["result_text"], judgment);
        assert_eq!(rows[0]["scope_refs"], json!([east]));
        assert_eq!(rows[0]["evidence_refs"], json!([source]));
        assert!(scoped_precedents(&mut child, "keeper", west).is_empty());
        assert!(scoped_precedents(&mut child, "visitor", east).is_empty());
        assert_eq!(
            child.replay_offline().unwrap().head_digest,
            ruling.event_digest
        );
        assert_eq!(child.model_call_count(), 0);
    }
    assert_eq!(origin.projection().unwrap(), checkpoint);
    assert!(scoped_precedents(&mut origin, "keeper", east).is_empty());
}

#[test]
fn unresolved_drafts_never_replace_displayed_history_and_a_correction_appends() {
    let dir = RunDir::new("display");
    let path = dir.0.join("world.db");
    let rule = "inspection";
    let pack = WorldPackSnapshot::new(
        "workshop",
        "1",
        vec![
            WorldRule::public(rule, "Record the observed dye."),
            WorldRule::formal_reject("protected", "Protected originals cannot be marked."),
        ],
    )
    .unwrap();
    let mut world = OpenRuntime::create(&path, pack.clone()).unwrap();
    let color = |source: &str, value: &str| {
        json!({"op":"fact_assert","op_key":"tone","source_refs":[source],
        "subject_ref":"player","predicate":"observed_dye","object":{"kind":"text","value":value},"qualifiers":{}})
    };
    let first = accept(
        &mut world,
        AuthContext::Player,
        "Report the observed dye.",
        rule,
        json!([color(rule, "blue")]),
    );
    let old_events = world.events().unwrap();
    let obs = world
        .read_player(&AuthContext::Player)
        .unwrap()
        .into_iter()
        .find(|o| o.source_event_refs == [first.event_id.as_str()])
        .unwrap();
    let receipt_payload: Value = serde_json::from_str(&obs.permitted_payload).unwrap();
    let claim = receipt_payload["claims"][0].as_str().unwrap();
    let fact: realworld::OpenFact = serde_json::from_str(claim).unwrap();
    let narrate = |text: &str, refs: Vec<String>| {
        world
            .render_player_narration(
                &AuthContext::Player,
                &obs.observation_id,
                NarrativeDraft {
                    text: text.to_owned(),
                    source_receipt_refs: refs,
                    claims_player_agreement: false,
                },
            )
            .unwrap()
    };
    let ungrounded = "The dye was red.";
    for fallback in [
        narrate(ungrounded, obs.source_receipt_refs.clone()),
        narrate(claim, vec![]),
    ] {
        assert!(fallback.used_fallback);
        assert!(!fallback.text.is_empty());
        assert!(!fallback.text.contains(ungrounded) && !fallback.text.contains(claim));
        assert!(fallback.source_receipt_refs.is_empty());
    }
    let shown = narrate(claim, obs.source_receipt_refs.clone());
    assert!(!shown.used_fallback && shown.text == claim);
    assert_eq!(fact.object.value, "blue");

    // A formal prohibition and disclosed uncertainty are mechanical controls, not
    // evidence that a model identified a contradiction or chose the right outcome.
    let prohibited = world
        .submit_text(AuthContext::Player, "Mark the protected original.")
        .unwrap()
        .job_id;
    assert_eq!(
        world
            .mock_return(
                &prohibited,
                &response(
                    &prohibited,
                    "protected",
                    json!([color("protected", "red")]),
                    &[]
                )
            )
            .unwrap()
            .status,
        OpenSubmissionStatus::Rejected
    );
    let uncertain = world
        .submit_text(
            AuthContext::Player,
            "Is the apparent red mark on this sample?",
        )
        .unwrap()
        .job_id;
    let unresolved = response(
        &uncertain,
        rule,
        json!([color(rule, "red")]),
        &["sample identity is unresolved"],
    );
    assert_eq!(
        world.mock_return(&uncertain, &unresolved).unwrap().status,
        OpenSubmissionStatus::Rejudge
    );
    assert_eq!(
        world.mock_return(&uncertain, &unresolved).unwrap().status,
        OpenSubmissionStatus::Clarify
    );
    assert_eq!(
        world
            .mock_return(&uncertain, &unresolved)
            .unwrap_err()
            .code(),
        "PRECONDITION_FAILED"
    );
    assert_eq!(world.events().unwrap(), old_events);

    let correction = accept(
        &mut world,
        AuthContext::Player,
        "Record the second inspection as a correction.",
        rule,
        json!([
            {"op":"fact_retire","op_key":"correct-original","source_refs":[rule],"fact_ref":fact.fact_id,"reason":"reinspection"},
            color(rule,"red")
        ]),
    );
    drop(world);
    let world = OpenRuntime::open(&path, pack).unwrap();
    let events = world.events().unwrap();
    assert_eq!(&events[..old_events.len()], old_events);
    assert_eq!(events.len(), old_events.len() + 1);
    assert_eq!(events.last().unwrap().event_digest, correction.event_digest);
    let replay = world.replay_offline().unwrap();
    assert!(replay.current_facts[&fact.fact_id].retired);
    assert!(
        replay
            .current_facts
            .values()
            .any(|f| !f.retired && f.predicate == "observed_dye" && f.object.value == "red")
    );
    let original_display = world
        .read_player(&AuthContext::Player)
        .unwrap()
        .into_iter()
        .find(|o| o.observation_id == obs.observation_id)
        .unwrap();
    assert_eq!(original_display.permitted_payload, obs.permitted_payload);
    assert_eq!(world.narration_count().unwrap(), 3);
    assert_eq!(world.model_call_count(), 0);
}

#[test]
fn product_control_changes_are_atomic_and_never_self_attesting() {
    let fixture = ProductWorldFixture::new().unwrap();
    let mut world = OpenRuntime::new_in_memory(fixture.open_pack().clone()).unwrap();
    seed_open_runtime(&mut world, &fixture).unwrap();
    let source = "entity:actor:player";
    accept(
        &mut world,
        AuthContext::Player,
        "same label",
        source,
        json!([
            entity("first", "loan-tag", source),
            entity("second", "loan-tag", source)
        ]),
    );
    let before = world.projection().unwrap();
    let fact = before
        .current_facts
        .values()
        .find(|f| f.subject_ref == "note-paper" && f.predicate == "ownership_transferred")
        .unwrap();
    let transfer = json!({"op":"fact_assert","op_key":"gift","source_refs":[source],"subject_ref":"note-paper","predicate":"ownership_transferred","object":{"kind":"ref","value":"npc-a"},"qualifiers":{}});
    let retire = json!({"op":"fact_retire","op_key":"discard","source_refs":[source],"fact_ref":fact.fact_id,"reason":"discard"});
    let mut forged = transfer.clone();
    forged["qualifiers"] = json!({"domain_result":"identity_handoff"});
    let mut control = transfer.clone();
    control["predicate"] = json!("owner");
    let mut alias = transfer.clone();
    alias["subject_ref"] = json!("loan-tag");
    for change in [retire, forged, control, alias] {
        let job = world
            .submit_text(AuthContext::Player, "mixed proposal")
            .unwrap()
            .job_id;
        let raw = response(
            &job,
            source,
            json!([entity("novel", "private decoy", source), change]),
            &[],
        );
        assert_eq!(
            world.mock_return(&job, &raw).unwrap().status,
            OpenSubmissionStatus::Rejected
        );
        assert_eq!(
            world.projection().unwrap().semantic_digest().unwrap(),
            before.semantic_digest().unwrap()
        );
    }
    let npc_source = "entity:actor:npc-a";
    let remote_job = world
        .submit_npc_speech(AuthContext::Npc("npc-a".into()), "not local")
        .unwrap()
        .job_id;
    let remote = json!({"op":"utterance_record","op_key":"remote","source_refs":[npc_source],"speaker_ref":"npc-a","speaker_job_ref":remote_job,"listener_refs":["npc-c"],"channel":"speech","exact_text":"not local"});
    let mut speech: Value =
        serde_json::from_slice(&response(&remote_job, npc_source, json!([remote]), &[])).unwrap();
    speech["candidate_kind"] = json!("npc_utterance");
    let result = world
        .mock_return(&remote_job, &serde_json::to_vec(&speech).unwrap())
        .unwrap();
    assert_eq!(result.status, OpenSubmissionStatus::Rejected);
    assert_eq!(
        world.projection().unwrap().semantic_digest().unwrap(),
        before.semantic_digest().unwrap()
    );
    let stale = world
        .submit_text(AuthContext::Player, "concurrent handoff")
        .unwrap()
        .job_id;
    world.pause().unwrap();
    let lost = world
        .mock_return(&stale, &response(&stale, source, json!([transfer]), &[]))
        .unwrap_err();
    assert_eq!(lost.code(), "STALE_EPOCH");
    world.reopen().unwrap();
    world.cancel_job(&stale, "withdraw stale handoff").unwrap();
    assert_eq!(
        world.projection().unwrap().semantic_digest().unwrap(),
        before.semantic_digest().unwrap()
    );
    let job = world
        .submit_text(AuthContext::Player, "gift")
        .unwrap()
        .job_id;
    let raw = response(
        &job,
        source,
        json!([entity("novel", "private decoy", source), transfer]),
        &[],
    );
    let accepted = world.mock_return(&job, &raw).unwrap();
    assert_eq!(accepted.status, OpenSubmissionStatus::Accepted);
    assert_eq!(
        world.mock_return(&job, &raw).unwrap().status,
        OpenSubmissionStatus::IdempotentReplay
    );
    let after = world.projection().unwrap();
    let received = product_actor_sources(&world, &fixture, "npc-a").unwrap();
    assert_eq!(received.view.deliveries.len(), 1);
    assert!(received.view.deliveries[0].currently_held);
    assert!(received.view.deliveries[0].receipt.source_refs.is_empty());
    assert!(
        !serde_json::to_string(&received.scoped_sources)
            .unwrap()
            .contains("private decoy")
    );
    assert!(
        product_actor_sources(&world, &fixture, "npc-b")
            .unwrap()
            .view
            .deliveries
            .is_empty()
    );
    assert_eq!(after.seq, before.seq + 1);
    assert_eq!(after.sim_time_ms, before.sim_time_ms);
    let job = world
        .submit_text(AuthContext::Player, "gift again")
        .unwrap()
        .job_id;
    let raw = response(&job, source, json!([transfer]), &[]);
    assert_eq!(
        world.mock_return(&job, &raw).unwrap().status,
        OpenSubmissionStatus::Rejected
    );
    assert_eq!(world.projection().unwrap(), after);
}
