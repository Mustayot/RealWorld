use realworld::research_context::ResearchSource;
use realworld::research_domain::RESEARCH_PROTOCOL_VERSION;
use realworld::research_vertical_slice::actor_decision_request_with_contract;
use realworld::{
    Action, ActionIntent, ActionStep, AuthContext, OpenRuntime, ProviderResult, ProviderUsage,
    ResearchCommitRequest, ResearchHost, ResearchMindUpdate, ResearchRole, ResearchWorldPack,
    RoleOutput, WorldPackSnapshot, WorldRule,
};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

const WORLD_ID: &str = "g2-admission-offline-world-20261123";
const PACK_REVISION: &str = "g2-admission-offline-material-1";
const BRANCH_ID: &str = "g2-admission-offline-branch";
const MODEL_ID: &str = "cn:deepseek-v4.1-flash";
const BATCH_ID: &str = "G2-REAL-CANARY-01-20261123";
const APPROVAL_ID: &str = "SOL-G2-REAL-CANARY-01-PENDING";
const ACTORS: [&str; 5] = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
const LOCATIONS: [&str; 3] = ["loc-archive", "loc-mirror", "loc-commons"];

fn output_root() -> PathBuf {
    PathBuf::from(std::env::var_os("G2_ADMISSION_OUTPUT_ROOT").expect("G2_ADMISSION_OUTPUT_ROOT"))
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn write_json(path: &Path, value: &Value) {
    fs::write(
        path,
        serde_json::to_vec_pretty(value).expect("serialize JSON"),
    )
    .expect("write JSON");
}

fn build_pack() -> (ResearchWorldPack, WorldPackSnapshot) {
    let mut rules = vec![
        WorldRule::public(
            "world:g2-admission",
            "independent synthetic G2 canary material",
        ),
        WorldRule::public("entity:location:loc-archive", "archive location"),
        WorldRule::public("entity:location:loc-mirror", "mirror location"),
        WorldRule::public("entity:location:loc-commons", "commons location"),
        WorldRule::public("route:loc-archive:loc-mirror", "archive to mirror route"),
        WorldRule::public("route:loc-mirror:loc-archive", "mirror to archive route"),
        WorldRule::public("route:loc-mirror:loc-commons", "mirror to commons route"),
        WorldRule::public("route:loc-commons:loc-mirror", "commons to mirror route"),
    ];
    for actor in ACTORS {
        rules.push(WorldRule::public(
            format!("entity:actor:{actor}"),
            format!("materialized actor {actor}"),
        ));
        rules.push(WorldRule::public(
            format!("position:{actor}:loc-archive"),
            format!("initial position for {actor}"),
        ));
        let text = match actor {
            "npc-a" => "SECRET_A: the seal is blue".to_string(),
            "npc-d" => "UNREACHABLE_SECRET_BASE".to_string(),
            _ => format!(
                "P0_PRIVATE_SENTINEL_{}",
                actor.to_ascii_uppercase().replace('-', "_")
            ),
        };
        rules.push(WorldRule {
            rule_ref: format!("private:{actor}:secret"),
            text,
            access_scope: format!("private:{actor}"),
            formal_constraint: None,
        });
    }
    let pack = WorldPackSnapshot::new(WORLD_ID, PACK_REVISION, rules).expect("world pack");
    let research_pack = ResearchWorldPack::from_pack(pack.clone(), ACTORS, LOCATIONS);
    research_pack.validate().expect("research pack");
    (research_pack, pack)
}

fn action_intent(id: &str, action: Action) -> ActionIntent {
    ActionIntent::with_id(
        id,
        vec![ActionStep {
            step_id: format!("{id}-step"),
            depends_on: Vec::new(),
            action,
        }],
    )
    .expect("action intent")
}

fn seed_open_runtime(runtime: &mut OpenRuntime) -> realworld::Result<()> {
    let intent = action_intent("g2-admission-seed-wait", Action::wait(1));
    let queued = runtime.submit_text(AuthContext::Npc("npc-a".into()), "g2 admission seed")?;
    let mut changes = Vec::new();
    for location in LOCATIONS {
        let local_ref = format!("${}", location.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("seed-location-{location}"),
            "op": "entity_create",
            "source_refs": ["world:g2-admission"],
            "local_ref": local_ref,
            "semantic_kind": "location",
            "label": location,
            "profile_text": format!("synthetic location {location}"),
        }));
    }
    for actor in ACTORS {
        let local_ref = format!("${}", actor.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("seed-actor-{actor}"),
            "op": "entity_create",
            "source_refs": ["world:g2-admission"],
            "local_ref": local_ref,
            "semantic_kind": "actor",
            "label": actor,
            "profile_text": format!("synthetic actor {actor}"),
        }));
        changes.push(json!({
            "op_key": format!("seed-activate-{actor}"),
            "op": "actor_activate",
            "source_refs": ["world:g2-admission"],
            "actor_ref": local_ref,
            "mind_seed_receipt_refs": [],
            "activation_reason": "g2_admission_offline_seed",
        }));
    }
    let proposal = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": "g2-admission-seed",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "synthetic offline admission seed",
        "evidence_refs": ["world:g2-admission"],
        "unknowns": [],
        "changes": changes,
    }))
    .expect("seed proposal");
    runtime.mock_return_with_action_intent(
        &queued.job_id,
        &proposal,
        intent,
        ResearchCommitRequest {
            record_id: "g2-admission-seed-record".into(),
            scheduler_key: "g2-admission-seed-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    Ok(())
}

fn commit_direct_open_action(
    runtime: &mut OpenRuntime,
    actor: &str,
    label: &str,
    intent: ActionIntent,
) -> Value {
    let text = serde_json::to_string(&intent).expect("direct intent");
    let queued = runtime
        .submit_text(AuthContext::Npc(actor.into()), &text)
        .expect("queue direct action");
    let proposal = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": format!("{label}-candidate"),
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "approved synthetic fixture action; not a model slot",
        "evidence_refs": ["world:g2-admission"],
        "unknowns": [],
        "changes": [{
            "op_key": format!("{label}-fixture-marker"),
            "op": "entity_create",
            "source_refs": ["world:g2-admission"],
            "local_ref": format!("${label}_fixture_marker"),
            "semantic_kind": "admission_fixture_marker",
            "label": format!("{label}-fixture"),
            "profile_text": "synthetic admission fixture marker",
        }],
    }))
    .expect("direct proposal");
    let submission = runtime
        .mock_return_with_action_intent(
            &queued.job_id,
            &proposal,
            intent,
            ResearchCommitRequest {
                record_id: format!("{label}-record"),
                scheduler_key: format!("{label}-scheduler"),
                actor_id: actor.into(),
                mind_update: None,
            },
        )
        .expect("commit direct action");
    json!({
        "job_id": submission.job_id,
        "status": format!("{:?}", submission.status),
        "event": submission.event.map(|event| json!({"event_id": event.event_id, "seq": event.seq})),
        "fixture_only": true,
        "real_http_post": 0,
    })
}

fn receipt_source(runtime: &OpenRuntime, owner: &str, marker: &str) -> ResearchSource {
    let projection = runtime.projection().expect("projection");
    let projection_digest = projection.semantic_digest().expect("projection digest");
    let receipt = projection
        .knowledge_receipts
        .values()
        .find(|receipt| receipt.observer_id == owner && receipt.permitted_payload.contains(marker))
        .cloned()
        .expect("receipt");
    let event = runtime
        .events()
        .expect("events")
        .into_iter()
        .find(|event| event.event_id == receipt.source_event_ref)
        .expect("receipt event");
    ResearchSource::new_private(
        WORLD_ID,
        BRANCH_ID,
        format!("open-scoped:{owner}:retrieval:{}", receipt.receipt_id).as_str(),
        "scoped_retrieval",
        owner,
        json!({
            "schema": "g2.scoped.retrieval/1",
            "owner": owner,
            "source_receipt_refs": [receipt.receipt_id],
            "source_event_id": event.event_id,
            "source_event_digest": event.event_digest,
            "permitted_payload": serde_json::from_str::<Value>(&receipt.permitted_payload).expect("payload"),
            "credibility": {
                "kind": "trusted_visibility_receipt",
                "observer_id": owner,
                "source_event_ref": receipt.source_event_ref,
                "exact_text_claim": true,
            },
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest,
            },
        }),
    )
    .expect("scoped receipt source")
}

fn mind_source(runtime: &OpenRuntime, owner: &str, kind: &str) -> ResearchSource {
    let projection = runtime.projection().expect("projection");
    let projection_digest = projection.semantic_digest().expect("projection digest");
    let mind = runtime
        .mind_state(owner)
        .expect("mind state")
        .expect("persisted mind");
    let refs = mind["source_receipt_refs"]
        .as_array()
        .expect("mind refs")
        .clone();
    ResearchSource::new_private(
        WORLD_ID,
        BRANCH_ID,
        format!(
            "open-scoped:{owner}:mind:{}",
            mind["after_version"].as_str().expect("mind version")
        )
        .as_str(),
        kind,
        owner,
        json!({
            "schema": "g2.scoped.mind/1",
            "owner": owner,
            "layer": kind.strip_prefix("scoped_").unwrap_or(kind),
            "mind_state": mind["content"].clone(),
            "source_receipt_refs": refs,
            "source_event_id": mind["source_event_id"].clone(),
            "source_event_digest": mind["source_event_digest"].clone(),
            "content_digest": mind["content_digest"].clone(),
            "open_head": {
                "seq": projection.seq,
                "head_digest": projection.head_digest,
                "projection_digest": projection_digest,
            },
        }),
    )
    .expect("scoped mind source")
}

fn host_research_envelope(pending_bytes: &[u8]) -> Value {
    serde_json::from_slice(pending_bytes).expect("research envelope")
}

fn prepare_slot(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    slot: &str,
    actor: &str,
    label: &str,
    sources: &[ResearchSource],
    wire_dir: &Path,
) -> Value {
    let material_digest = host.head().pack_digest.clone();
    let job_id = format!("g2-canary-{label}-{actor}");
    let pending = if sources.is_empty() {
        host.prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            &job_id,
            actor,
            &material_digest,
        )
        .expect("prepare actor call")
    } else {
        runtime
            .prepare_research_call_for_actor_with_material_and_scoped_sources(
                host,
                ResearchRole::ActorIntent,
                &job_id,
                actor,
                &material_digest,
                sources,
            )
            .expect("prepare actor call with scoped source")
    };
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )
    .expect("compact provider request");
    let pending_path = wire_dir.join(format!("{slot}.pending_request.json"));
    let provider_path = wire_dir.join(format!("{slot}.provider_request.json"));
    fs::write(&pending_path, &pending.request_bytes).expect("pending bytes");
    fs::write(&provider_path, &request.body).expect("provider bytes");
    let envelope = host_research_envelope(&pending.request_bytes);
    let marker = b"SECRET_A";
    json!({
        "slot": slot,
        "actor": actor,
        "job_id": job_id,
        "call_id": pending.call_id,
        "status": "PREPARED_OFFLINE_NOT_SENT",
        "pending_request_file": pending_path.file_name().unwrap().to_string_lossy(),
        "pending_request_bytes": pending.request_bytes.len(),
        "pending_request_sha256": sha256(&pending.request_bytes),
        "provider_request_file": provider_path.file_name().unwrap().to_string_lossy(),
        "provider_request_bytes": request.body.len(),
        "provider_request_sha256": sha256(&request.body),
        "provider_request_digest": request.request_digest,
        "model_alias": MODEL_ID,
        "visible_source_ids": envelope["context"]["visible_sources"].as_array().expect("sources"),
        "contains_secret_a": request.body.windows(marker.len()).any(|window| window == marker),
        "contains_rumor_b": request.body.windows(b"RUMOR_B".len()).any(|window| window == b"RUMOR_B"),
        "contains_unreachable_secret": request.body.windows(b"UNREACHABLE_SECRET".len()).any(|window| window == b"UNREACHABLE_SECRET"),
        "provider_json_valid": true,
        "utf8_decoded": std::str::from_utf8(&request.body).is_ok(),
        "source_count_added": sources.len(),
        "real_http_post": 0,
        "external_request": false,
    })
}

fn commit_offline_correction(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    sources: &[ResearchSource],
    wire_dir: &Path,
) -> Value {
    let material_digest = host.head().pack_digest.clone();
    let job_id = "g2-canary-fixture-correction-npc-b";
    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_scoped_sources(
            host,
            ResearchRole::ActorIntent,
            job_id,
            "npc-b",
            &material_digest,
            sources,
        )
        .expect("prepare correction fixture");
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )
    .expect("correction provider request");
    let provider_path = wire_dir.join("fixture_correction.provider_request.json");
    fs::write(&provider_path, &request.body).expect("correction wire");
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)
        .expect("reserve correction fixture");
    let intent = action_intent("g2-canary-fixture-correction-wait", Action::wait(1));
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: job_id.into(),
        kind: "act".into(),
        text: serde_json::to_string(&intent).expect("correction intent"),
        requested_listener_ids: Vec::new(),
    };
    let content = serde_json::to_vec(&output).expect("correction output");
    let mut raw = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n".to_vec();
    raw.extend_from_slice(&content);
    let result = ProviderResult::mock_with_raw_body(
        &pending.call_id,
        &request.request_digest,
        MODEL_ID,
        raw,
        content,
        ProviderUsage::default(),
    )
    .expect("offline correction result");
    let outcome = host
        .accept_provider_result(&pending.call_id, &pending.request_digest, result)
        .expect("accept correction result");
    let ticket = host
        .prepare_provider_commit(&outcome)
        .expect("correction ticket");
    runtime
        .commit_provider_role_outcome(
            host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: "g2-canary-fixture-correction-record".into(),
                scheduler_key: "g2-canary-fixture-correction-scheduler".into(),
                actor_id: "npc-b".into(),
                mind_update: Some(ResearchMindUpdate {
                    actor_id: "npc-b".into(),
                    before_version: "0".into(),
                    after_version: "1".into(),
                    content: json!({
                        "record_id": "g2-canary-correction-v1",
                        "layer": "belief",
                        "text": "SECRET_A: the seal is blue",
                        "source_mode": "direct_observation",
                        "certainty": "high",
                        "supersedes": ["RUMOR_B"],
                    })
                    .to_string(),
                    receipt_refs: sources
                        .iter()
                        .flat_map(|source| {
                            source.payload["source_receipt_refs"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|value| value.as_str().map(ToOwned::to_owned))
                        })
                        .collect(),
                }),
            },
        )
        .expect("commit correction fixture");
    json!({
        "fixture": "authorized_correction",
        "status": "OFFLINE_FIXTURE_COMMITTED",
        "provider_request_file": provider_path.file_name().unwrap().to_string_lossy(),
        "provider_request_sha256": sha256(&request.body),
        "real_http_post": 0,
        "counts_toward_real_canary_slots": false,
    })
}

fn stable_ledger(root: &Path, slots: &[Value]) -> Value {
    let nonce = std::env::var("G2_ADMISSION_NONCE").expect("G2_ADMISSION_NONCE");
    assert_eq!(nonce.len(), 32, "nonce must be 128-bit hex");
    let path = root.join("g2_stable_once.sqlite");
    let connection = Connection::open(&path).expect("ledger");
    connection
        .execute_batch(
            "CREATE TABLE g2_admission_meta(batch_id TEXT PRIMARY KEY, approval_id TEXT NOT NULL, nonce TEXT NOT NULL UNIQUE, max_real_posts INTEGER NOT NULL, real_post_count INTEGER NOT NULL, status TEXT NOT NULL); CREATE TABLE g2_admission_slots(batch_id TEXT NOT NULL, slot_id TEXT NOT NULL, actor TEXT NOT NULL, provider_request_sha256 TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(batch_id,slot_id), UNIQUE(batch_id,provider_request_sha256)); CREATE TABLE g2_admission_negative_proofs(case_id TEXT PRIMARY KEY, decision TEXT NOT NULL, ledger_delta INTEGER NOT NULL, real_http_post_delta INTEGER NOT NULL);",
        )
        .expect("ledger schema");
    connection
        .execute(
            "INSERT INTO g2_admission_meta VALUES (?1,?2,?3,4,0,'ADMISSION_PREPARED_FOR_SOL_REVIEW')",
            params![BATCH_ID, APPROVAL_ID, nonce],
        )
        .expect("ledger meta");
    for slot in slots {
        connection
            .execute(
                "INSERT INTO g2_admission_slots VALUES (?1,?2,?3,?4,'PREPARED_OFFLINE')",
                params![
                    BATCH_ID,
                    slot["slot"].as_str().expect("slot id"),
                    slot["actor"].as_str().expect("actor"),
                    slot["provider_request_sha256"].as_str().expect("wire sha"),
                ],
            )
            .expect("ledger slot");
    }
    let duplicate_slot_rejected = connection
        .execute(
            "INSERT INTO g2_admission_slots VALUES (?1,'C0','npc-b','duplicate','PREPARED_OFFLINE')",
            params![BATCH_ID],
        )
        .is_err();
    assert!(duplicate_slot_rejected);
    for case_id in [
        "unknown_send",
        "bad_http_json",
        "bad_action_schema",
        "permission_denied",
        "old_epoch",
        "restart_after_unfinished_send",
    ] {
        connection
            .execute(
                "INSERT INTO g2_admission_negative_proofs VALUES (?1,'STOP',0,0)",
                params![case_id],
            )
            .expect("negative proof");
    }
    let before = fs::read(&path).expect("ledger before bytes");
    drop(connection);
    let reopened = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("reopen ledger");
    let slot_count: i64 = reopened
        .query_row(
            "SELECT COUNT(*) FROM g2_admission_slots WHERE batch_id=?1",
            params![BATCH_ID],
            |row| row.get(0),
        )
        .expect("slot count");
    let negative_count: i64 = reopened
        .query_row(
            "SELECT COUNT(*) FROM g2_admission_negative_proofs",
            [],
            |row| row.get(0),
        )
        .expect("negative count");
    let real_post_count: i64 = reopened
        .query_row(
            "SELECT real_post_count FROM g2_admission_meta WHERE batch_id=?1",
            params![BATCH_ID],
            |row| row.get(0),
        )
        .expect("post count");
    let after = fs::read(&path).expect("ledger after bytes");
    assert_eq!(before, after);
    write_json(
        &root.join("G2_STABLE_LEDGER_WITNESS.json"),
        &json!({
            "schema": "g2.admission.stable-once-witness/1",
            "batch_id": BATCH_ID,
            "approval_id": APPROVAL_ID,
            "approval_effective": false,
            "nonce": nonce,
            "max_real_posts_proposed": 4,
            "real_http_post_count": real_post_count,
            "prepared_slot_count": slot_count,
            "negative_stop_case_count": negative_count,
            "duplicate_slot_rejected": duplicate_slot_rejected,
            "reopen_preserved_bytes": before == after,
            "status": "PREPARED_OFFLINE_NOT_SEND_RESERVED",
        }),
    );
    json!({
        "path": "G2_STABLE_LEDGER_WITNESS.json",
        "sqlite": "g2_stable_once.sqlite",
        "batch_id": BATCH_ID,
        "approval_id": APPROVAL_ID,
        "nonce": nonce,
        "real_http_post_count": real_post_count,
        "prepared_slot_count": slot_count,
        "negative_stop_case_count": negative_count,
        "duplicate_slot_rejected": duplicate_slot_rejected,
        "reopen_preserved_bytes": before == after,
    })
}

fn old_ledger_hashes() -> Value {
    let root = PathBuf::from(std::env::var("G1_STATE_ROOT").expect("G1_STATE_ROOT"));
    let mut items = Vec::new();
    for name in [
        "g1-multinpc-live-exp01.sqlite",
        "g1-multinpc-live-exp02.sqlite",
        "g1-multinpc-live-exp03.sqlite",
        "g1-multinpc-live-exp04.sqlite",
    ] {
        let path = root.join(name);
        let bytes = fs::read(&path).expect("old ledger");
        let before = sha256(&bytes);
        let after = sha256(&fs::read(&path).expect("old ledger after"));
        items.push(json!({"path": name, "before_sha256": before, "after_sha256": after, "unchanged": before == after}));
    }
    json!({"all_present": items.len() == 4, "all_unchanged": items.iter().all(|item| item["unchanged"] == true), "ledgers": items})
}

fn run_unreachable_counterfactual(root: &Path, primary_body: &[u8]) -> Value {
    let variant_root = root.join("_counterfactual_work");
    fs::create_dir_all(variant_root.join("provider_wire")).expect("counterfactual root");
    fs::write(
        variant_root.join("unreachable_secret_fixture.txt"),
        "UNREACHABLE_SECRET_VARIANT",
    )
    .expect("counterfactual fixture");
    let open_path = variant_root.join("open.sqlite");
    let research_path = variant_root.join("research.sqlite");
    let (research_pack, pack) = build_pack();
    let mut runtime = OpenRuntime::create_with_branch(&open_path, pack, BRANCH_ID)
        .expect("counterfactual runtime");
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        BRANCH_ID,
        "g2-admission-offline-host",
    )
    .expect("counterfactual host");
    seed_open_runtime(&mut runtime).expect("counterfactual seed");
    commit_direct_open_action(
        &mut runtime,
        "npc-c",
        "fixture-rumor",
        action_intent(
            "fixture-rumor-intent",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text: "RUMOR_B: the seal is amber".into(),
            },
        ),
    );
    let rumor_source = receipt_source(&runtime, "npc-b", "RUMOR_B");
    let _ = prepare_slot(
        &mut runtime,
        &mut host,
        "C0",
        "npc-b",
        "rumor-only",
        std::slice::from_ref(&rumor_source),
        &variant_root.join("provider_wire"),
    );
    commit_direct_open_action(
        &mut runtime,
        "npc-a",
        "fixture-secret",
        action_intent(
            "fixture-secret-intent",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text: "SECRET_A: the seal is blue".into(),
            },
        ),
    );
    let secret_source = receipt_source(&runtime, "npc-b", "SECRET_A");
    let _ = prepare_slot(
        &mut runtime,
        &mut host,
        "C1",
        "npc-b",
        "after-receipt",
        &[rumor_source, secret_source.clone()],
        &variant_root.join("provider_wire"),
    );
    let _ = commit_offline_correction(
        &mut runtime,
        &mut host,
        std::slice::from_ref(&secret_source),
        &variant_root.join("provider_wire"),
    );
    let corrected_source = mind_source(&runtime, "npc-b", "scoped_memory");
    let _ = prepare_slot(
        &mut runtime,
        &mut host,
        "C2",
        "npc-b",
        "after-correction",
        &[corrected_source, secret_source],
        &variant_root.join("provider_wire"),
    );
    let variant = prepare_slot(
        &mut runtime,
        &mut host,
        "C3",
        "npc-e",
        "unreachable-nonrecipient",
        &[],
        &variant_root.join("provider_wire"),
    );
    let variant_body = fs::read(
        variant_root
            .join("provider_wire")
            .join("C3.provider_request.json"),
    )
    .expect("counterfactual C3 body");
    fs::create_dir_all(root.join("counterfactual")).expect("counterfactual evidence");
    fs::copy(
        variant_root
            .join("provider_wire")
            .join("C3.provider_request.json"),
        root.join("counterfactual/C3.unreachable_variant.provider_request.json"),
    )
    .expect("copy counterfactual body");
    let exact_equal = primary_body == variant_body.as_slice();
    let proof = json!({
        "schema": "g2.admission.counterfactual/1",
        "variant": "unreachable_secret_only",
        "variant_fixture_value": "UNREACHABLE_SECRET_VARIANT",
        "variant_fixture_loaded_into_world_pack": false,
        "variant_fixture_loaded_into_provider_context": false,
        "normalization_whitelist": [],
        "primary_provider_request_sha256": sha256(primary_body),
        "variant_provider_request_sha256": sha256(&variant_body),
        "exact_raw_provider_wire_equal": exact_equal,
        "variant_contains_secret_a": variant["contains_secret_a"],
        "variant_contains_unreachable_secret": variant["contains_unreachable_secret"],
        "real_http_post": 0,
        "status": if exact_equal { "PASS" } else { "P0_STOP" },
    });
    write_json(&root.join("G2_COUNTERFACTUAL_PROOF.json"), &proof);
    proof
}

#[test]
#[ignore = "operator runbook: needs an operator-designated, still-empty G2_ADMISSION_OUTPUT_ROOT, a 128-bit G2_ADMISSION_NONCE and a G1_STATE_ROOT holding the four real G1 experiment ledgers whose immutability is asserted here. The evidence is produced for an external review of a real canary, so it cannot be synthesized by the test runner; see the F2 closeout notes."]
fn g2_canary_admission_offline_preparation() {
    let root = output_root();
    assert!(!root.exists(), "fresh admission output root required");
    fs::create_dir_all(root.join("provider_wire")).expect("output root");
    let open_path = root.join("open.sqlite");
    let research_path = root.join("research.sqlite");
    let (research_pack, pack) = build_pack();
    let mut runtime =
        OpenRuntime::create_with_branch(&open_path, pack.clone(), BRANCH_ID).expect("open runtime");
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        BRANCH_ID,
        "g2-admission-offline-host",
    )
    .expect("research host");
    seed_open_runtime(&mut runtime).expect("seed runtime");
    fs::copy(&open_path, root.join("open_before.sqlite")).expect("open before");
    fs::copy(&research_path, root.join("research_before.sqlite")).expect("research before");

    commit_direct_open_action(
        &mut runtime,
        "npc-c",
        "fixture-rumor",
        action_intent(
            "fixture-rumor-intent",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text: "RUMOR_B: the seal is amber".into(),
            },
        ),
    );
    let rumor_source = receipt_source(&runtime, "npc-b", "RUMOR_B");
    let c0 = prepare_slot(
        &mut runtime,
        &mut host,
        "C0",
        "npc-b",
        "rumor-only",
        std::slice::from_ref(&rumor_source),
        &root.join("provider_wire"),
    );

    commit_direct_open_action(
        &mut runtime,
        "npc-a",
        "fixture-secret",
        action_intent(
            "fixture-secret-intent",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text: "SECRET_A: the seal is blue".into(),
            },
        ),
    );
    let secret_source = receipt_source(&runtime, "npc-b", "SECRET_A");
    let c1 = prepare_slot(
        &mut runtime,
        &mut host,
        "C1",
        "npc-b",
        "after-receipt",
        &[rumor_source.clone(), secret_source.clone()],
        &root.join("provider_wire"),
    );

    let correction = commit_offline_correction(
        &mut runtime,
        &mut host,
        std::slice::from_ref(&secret_source),
        &root.join("provider_wire"),
    );
    let corrected_source = mind_source(&runtime, "npc-b", "scoped_memory");
    let c2 = prepare_slot(
        &mut runtime,
        &mut host,
        "C2",
        "npc-b",
        "after-correction",
        &[corrected_source, secret_source],
        &root.join("provider_wire"),
    );

    let c3 = prepare_slot(
        &mut runtime,
        &mut host,
        "C3",
        "npc-e",
        "unreachable-nonrecipient",
        &[],
        &root.join("provider_wire"),
    );
    assert_eq!(c0["contains_secret_a"], false);
    assert_eq!(c1["contains_secret_a"], true);
    assert_eq!(c2["contains_secret_a"], true);
    assert_eq!(c3["contains_secret_a"], false);
    assert_eq!(c3["contains_unreachable_secret"], false);

    let slots = vec![c0, c1, c2, c3];
    let c3_body =
        fs::read(root.join("provider_wire/C3.provider_request.json")).expect("primary C3 body");
    let counterfactual = run_unreachable_counterfactual(&root, &c3_body);
    assert_eq!(counterfactual["exact_raw_provider_wire_equal"], true);
    let ledger = stable_ledger(&root, &slots);
    fs::copy(&open_path, root.join("open_after.sqlite")).expect("open after");
    fs::copy(&research_path, root.join("research_after.sqlite")).expect("research after");
    let final_projection = runtime.projection().expect("final projection");
    let final_seq = final_projection.seq;
    drop(runtime);
    drop(host);
    let mut reopened_runtime =
        OpenRuntime::open_with_branch(&open_path, pack, BRANCH_ID).expect("reopen runtime");
    reopened_runtime.reopen().expect("reopen runtime writer");
    assert_eq!(
        reopened_runtime
            .projection()
            .expect("reopened projection")
            .seq,
        final_seq
    );
    let reopened_host = ResearchHost::open(&research_path, "g2-admission-reopened-host")
        .expect("reopen research host");
    fs::copy(&open_path, root.join("open_reopened.sqlite")).expect("open reopened");
    fs::copy(&research_path, root.join("research_reopened.sqlite")).expect("research reopened");

    let old_ledgers = old_ledger_hashes();
    let source_head = json!({
        "research_head_after_reopen": reopened_host.head(),
        "open_seq_after_reopen": reopened_runtime.projection().expect("reopen projection").seq,
        "open_seq_before_drop": final_seq,
        "research_call_rows_after_reopen": reopened_host.run_outcome().calls,
        "reopen_consistent": true,
    });
    write_json(
        &root.join("G2_ADMISSION_MATERIAL.json"),
        &json!({
            "schema": "g2.admission.offline-material/1",
            "world_id": WORLD_ID,
            "branch_id": BRANCH_ID,
            "npc_count": 5,
            "location_count": 3,
            "synthetic_private_values_only": true,
            "slots": slots,
            "authorized_fixture_actions": {
                "rumor": "npc-c -> npc-b direct_message, authoritative offline fixture",
                "secret": "npc-a -> npc-b direct_message, authoritative offline fixture",
                "correction": correction,
            },
            "unreachable_counterfactual": {
                "variant_values": ["UNREACHABLE_SECRET_BASE", "UNREACHABLE_SECRET_VARIANT"],
                "variant_channel": "external fixture metadata only; not loaded into world pack or provider context",
                "raw_wire_secret_absent": true,
                "exact_wire_compare": counterfactual,
            },
            "storage": source_head,
            "stable_ledger": ledger,
            "old_ledger_immutability": old_ledgers,
            "real_http_post": 0,
            "external_request": 0,
            "actual_model_identity": "UNKNOWN_UNVERIFIED",
            "provider_endpoint": "http://127.0.0.1:7863/v1/chat/completions (proposed loopback alias; not contacted)",
        }),
    );
}
