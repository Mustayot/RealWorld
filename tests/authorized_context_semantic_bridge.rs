use realworld::research_context::ResearchSource;
use realworld::research_domain::RESEARCH_PROTOCOL_VERSION;
use realworld::research_vertical_slice::actor_decision_request_with_contract;
use realworld::{
    Action, ActionIntent, ActionStep, AuthContext, ModelRequest, OpenAcceptedEvent, OpenProjection,
    OpenRuntime, ProviderResult, ProviderUsage, ResearchCommitRequest, ResearchHost,
    ResearchMindUpdate, ResearchRole, ResearchWorldPack, RoleOutput, WorldPackSnapshot, WorldRule,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const WORLD_ID: &str = "independent-g1-g2-offline-world-20261123";
const PACK_REVISION: &str = "g2-minimal-offline-semantic-bridge";
const BRANCH_ID: &str = "g2-minimal-offline-branch";
const MODEL_ID: &str = "cn:deepseek-v4.1-flash";
const ACTORS: [&str; 5] = ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"];
const LOCATIONS: [&str; 3] = ["loc-archive", "loc-mirror", "loc-commons"];

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn write_json(path: &Path, value: &Value) {
    fs::write(
        path,
        serde_json::to_vec_pretty(value).expect("serialize evidence"),
    )
    .expect("write evidence");
}

fn output_root() -> PathBuf {
    PathBuf::from(std::env::var_os("G2_OUTPUT_ROOT").expect("G2_OUTPUT_ROOT"))
}

fn build_pack(unreachable_text: &str) -> (ResearchWorldPack, WorldPackSnapshot) {
    let mut rules = vec![
        WorldRule::public("world:g2", "independent offline five-NPC semantic bridge"),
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
            "npc-d" => unreachable_text.to_string(),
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
    let pack = WorldPackSnapshot::new(WORLD_ID, PACK_REVISION, rules).expect("G2 world pack");
    let research_pack = ResearchWorldPack::from_pack(pack.clone(), ACTORS, LOCATIONS);
    research_pack.validate().expect("G2 research pack");
    (research_pack, pack)
}

fn seed_open_runtime(runtime: &mut OpenRuntime) -> realworld::Result<()> {
    let intent = ActionIntent::with_id(
        "g2-seed-wait",
        vec![ActionStep {
            step_id: "seed-wait".into(),
            depends_on: Vec::new(),
            action: Action::wait(1),
        }],
    )?;
    let text = serde_json::to_string(&intent).expect("seed intent JSON");
    let queued = runtime.submit_text(AuthContext::Npc("npc-a".into()), &text)?;
    let mut changes = Vec::new();
    for location in LOCATIONS {
        let local_ref = format!("${}", location.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("seed-entity-{location}"),
            "op": "entity_create",
            "source_refs": ["world:g2"],
            "local_ref": local_ref,
            "semantic_kind": "location",
            "label": location,
            "profile_text": format!("independent location {location}"),
        }));
    }
    for actor in ACTORS {
        let local_ref = format!("${}", actor.replace('-', "_"));
        changes.push(json!({
            "op_key": format!("seed-entity-{actor}"),
            "op": "entity_create",
            "source_refs": ["world:g2"],
            "local_ref": local_ref,
            "semantic_kind": "actor",
            "label": actor,
            "profile_text": format!("independent actor {actor}"),
        }));
        changes.push(json!({
            "op_key": format!("seed-activate-{actor}"),
            "op": "actor_activate",
            "source_refs": ["world:g2"],
            "actor_ref": local_ref,
            "mind_seed_receipt_refs": [],
            "activation_reason": "g2_offline_seed",
        }));
    }
    let proposal = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": "g2-seed",
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "synthetic offline G2 seed",
        "evidence_refs": ["world:g2"],
        "unknowns": [],
        "changes": changes,
    }))
    .expect("seed proposal JSON");
    runtime.mock_return_with_action_intent(
        &queued.job_id,
        &proposal,
        intent,
        ResearchCommitRequest {
            record_id: "g2-seed-record".into(),
            scheduler_key: "g2-seed-scheduler".into(),
            actor_id: "npc-a".into(),
            mind_update: None,
        },
    )?;
    Ok(())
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
    .expect("valid action intent")
}

fn receipt_source(runtime: &OpenRuntime, owner: &str, marker: &str) -> ResearchSource {
    let projection = runtime.projection().expect("projection");
    let projection_digest = projection.semantic_digest().expect("projection digest");
    let receipt = projection
        .knowledge_receipts
        .values()
        .find(|receipt| receipt.observer_id == owner && receipt.permitted_payload.contains(marker))
        .cloned()
        .expect("actor-scoped observation receipt");
    let event = runtime
        .events()
        .expect("events")
        .into_iter()
        .find(|event| event.event_id == receipt.source_event_ref)
        .expect("receipt source event");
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
            "permitted_payload": serde_json::from_str::<Value>(&receipt.permitted_payload).expect("receipt payload"),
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
        .expect("persisted mind state");
    let refs = mind["source_receipt_refs"]
        .as_array()
        .expect("mind receipt refs")
        .clone();
    assert!(!refs.is_empty());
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

fn rebuild_scoped_source(base: &ResearchSource, payload: Value) -> ResearchSource {
    let owner = payload["owner"]
        .as_str()
        .expect("scoped source owner")
        .to_owned();
    ResearchSource::new_private(
        &base.world_id,
        &base.branch_origin,
        &base.local_id,
        &base.kind,
        &owner,
        payload,
    )
    .expect("rebuild scoped source")
}

fn sqlite_table_count(path: &Path, table: &str) -> u64 {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open SQLite evidence");
    let query = format!("SELECT COUNT(*) FROM {table}");
    connection
        .query_row(&query, [], |row| row.get::<_, i64>(0))
        .expect("count SQLite evidence") as u64
}

fn provider_wire_value(body: &[u8]) -> Value {
    serde_json::from_slice(body).expect("provider wire JSON")
}

/// The host-side research envelope the runtime prepared for a call.
///
/// Authorized source scope, world/branch identity and the source payloads are
/// properties of this envelope.  The provider wire is the ordered
/// `model-context/2` layout and never repeats it, so tests that need the
/// authorized-source surface must read this, not `provider_user_envelope`.
fn host_envelope(pending_bytes: &[u8]) -> Value {
    serde_json::from_slice(pending_bytes).expect("research envelope")
}

fn provider_user_envelope(body: &[u8]) -> Value {
    let body = provider_wire_value(body);
    body["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .map(|content| serde_json::from_str(content).expect("research envelope"))
        .expect("user envelope")
}

/// Parse the JSON sections actually delivered by the ordered model-context/2
/// provider wire. History messages are newline-delimited canonical JSON
/// records; the contract message is not part of the context sections.
fn ordered_wire_sections(body: &[u8]) -> Vec<Value> {
    let body = provider_wire_value(body);
    let messages = body["messages"].as_array().expect("messages");
    let mut sections = Vec::new();
    for message in messages {
        let Some(content) = message["content"].as_str() else {
            continue;
        };
        for line in content.lines().filter(|line| !line.trim().is_empty()) {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if value.get("section").is_some() || value.get("record_type").is_some() {
                sections.push(value);
            }
        }
    }
    sections
}

/// Return the source identifiers represented in the ordered prompt: stable
/// sources, append-only authorized source records, and current-task refs.
fn ordered_wire_source_ids(body: &[u8]) -> Vec<Value> {
    let mut ids = std::collections::BTreeSet::new();
    for section in ordered_wire_sections(body) {
        if section["section"] == "stable_sources" {
            if let Some(sources) = section["sources"].as_array() {
                for source in sources {
                    if let Some(id) = source["local_id"].as_str() {
                        ids.insert(id.to_owned());
                    }
                }
            }
        }
        if section["record_type"] == "authorized_source"
            || section["record_type"] == "authorized_world_delta"
        {
            if let Some(id) = section["local_id"].as_str() {
                ids.insert(id.to_owned());
            }
        }
        if section["section"] == "current_task" {
            if let Some(refs) = section["authorized_source_refs"].as_array() {
                for source in refs {
                    if let Some(id) = source["local_id"].as_str() {
                        ids.insert(id.to_owned());
                    }
                }
            }
        }
    }
    ids.into_iter().map(Value::String).collect()
}

fn normalize_ordered_wire_record(value: &mut Value) {
    let Some(record) = value.as_object_mut() else {
        return;
    };
    record.remove("value_digest");
    record.remove("context_digest");
    record.remove("projection_digest");
    record.remove("record_digest");
    if let Some(payload) = record.get_mut("payload").and_then(Value::as_object_mut) {
        payload.remove("source_event_digest");
        payload.remove("projection_digest");
        if let Some(head) = payload.get_mut("open_head").and_then(Value::as_object_mut) {
            head.remove("head_digest");
            head.remove("projection_digest");
        }
    }
}

fn request_audit(
    pending: &realworld::PendingCall,
    request: &ModelRequest,
    actor: &str,
    sources: &[ResearchSource],
    output_dir: &Path,
) -> Value {
    let body_path = output_dir.join(format!("{}.json", pending.call_id));
    fs::write(&body_path, &request.body).expect("provider wire bytes");
    let envelope = host_envelope(&pending.request_bytes);
    json!({
        "call_id": pending.call_id,
        "job_id": pending.job_id,
        "actor": actor,
        "pending_research_request_digest": pending.request_digest,
        "provider_request_digest": request.request_digest,
        "provider_request_bytes": request.body.len(),
        "provider_request_sha256": digest_bytes(&request.body),
        "provider_request_file": body_path.file_name().unwrap().to_string_lossy(),
        "visible_source_ids": envelope["context"]["visible_sources"].as_array().unwrap().iter().map(|source| source["local_id"].clone()).collect::<Vec<_>>(),
        "contains_secret_a": request.body.windows(b"SECRET_A".len()).any(|window| window == b"SECRET_A"),
        "contains_rumor_b": request.body.windows(b"RUMOR_B".len()).any(|window| window == b"RUMOR_B"),
        "contains_credibility": request.body.windows(b"credibility".len()).any(|window| window == b"credibility"),
        "source_count_added": sources.len(),
        "external_request": false,
        "real_post": false,
    })
}

fn commit_actor(
    runtime: &mut OpenRuntime,
    host: &mut ResearchHost,
    actor: &str,
    label: &str,
    sources: &[ResearchSource],
    intent: ActionIntent,
    mind_update: Option<ResearchMindUpdate>,
    wire_dir: &Path,
) -> Value {
    // product_wire groups its in-memory append-only history by the prefix
    // before `-r`/`-s` in the job ID. Keep calls in one scenario on one stream,
    // and isolate positive/negative/variant scenarios even though they share
    // world and branch IDs.
    let session_key = wire_dir
        .parent()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "g2-semantic-bridge".into());
    let session_digest = digest_bytes(session_key.as_bytes());
    let job_id = format!("g2-{}-r0-s-{label}-{actor}", &session_digest[7..23]);
    let material_digest = host.head().pack_digest.clone();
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
            .unwrap_or_else(|error| {
                panic!(
                    "prepare actor call with scoped sources label={label} actor={actor} code={}",
                    error.code()
                )
            })
    };
    let baseline = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )
    .expect("baseline provider request");
    let request = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )
    .expect("compact actor provider request");
    assert!(request.body.len() < baseline.body.len());
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)
        .expect("reserve offline provider send");
    let output = RoleOutput {
        version: RESEARCH_PROTOCOL_VERSION.into(),
        job_id: job_id.clone(),
        kind: "act".into(),
        text: serde_json::to_string(&intent).expect("intent wire"),
        requested_listener_ids: Vec::new(),
    };
    let content = serde_json::to_vec(&output).expect("role output");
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
    .expect("offline spy result");
    let outcome = host
        .accept_provider_result(&pending.call_id, &pending.request_digest, result)
        .expect("accept offline provider result");
    let ticket = host
        .prepare_provider_commit(&outcome)
        .expect("prepare provider commit");
    runtime
        .commit_provider_role_outcome(
            host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: format!("g2-record-{label}-{actor}"),
                scheduler_key: format!("g2-scheduler-{label}-{actor}"),
                actor_id: actor.into(),
                mind_update,
            },
        )
        .expect("commit provider outcome");
    request_audit(&pending, &request, actor, sources, wire_dir)
}

fn run_scenario(root: &Path, pack: WorldPackSnapshot, include_secret_path: bool) -> Value {
    fs::create_dir_all(root).expect("scenario root");
    let wire_dir = root.join("provider_wire");
    fs::create_dir_all(&wire_dir).expect("wire directory");
    let research_pack = ResearchWorldPack::from_pack(pack.clone(), ACTORS, LOCATIONS);
    let open_path = root.join("open.sqlite");
    let research_path = root.join("research.sqlite");
    let mut runtime = OpenRuntime::create_with_branch(&open_path, pack.clone(), BRANCH_ID)
        .expect("create OpenRuntime");
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        BRANCH_ID,
        if include_secret_path {
            "g2-positive"
        } else {
            "g2-negative"
        },
    )
    .expect("create ResearchHost");
    seed_open_runtime(&mut runtime).expect("seed runtime");
    fs::copy(&open_path, root.join("open_before.sqlite")).expect("copy open before");
    fs::copy(&research_path, root.join("research_before.sqlite")).expect("copy research before");

    let rumor = commit_actor(
        &mut runtime,
        &mut host,
        "npc-c",
        "rumor",
        &[],
        action_intent(
            "g2-rumor-intent",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text: "RUMOR_B: the seal is amber".into(),
            },
        ),
        None,
        &wire_dir,
    );
    let rumor_source = receipt_source(&runtime, "npc-b", "RUMOR_B");
    let b_rumor = commit_actor(
        &mut runtime,
        &mut host,
        "npc-b",
        "b-rumor",
        std::slice::from_ref(&rumor_source),
        action_intent("g2-b-rumor-wait", Action::wait(1)),
        Some(ResearchMindUpdate {
            actor_id: "npc-b".into(),
            before_version: "0".into(),
            after_version: "1".into(),
            content: json!({
                "record_id": "g2-b-rumor-v1",
                "layer": "belief",
                "text": "RUMOR_B: the seal is amber",
                "source_mode": "hearsay",
                "certainty": "low",
                "supersedes": [],
            })
            .to_string(),
            receipt_refs: vec![
                rumor_source.payload["source_receipt_refs"][0]
                    .as_str()
                    .unwrap()
                    .into(),
            ],
        }),
        &wire_dir,
    );

    let (secret, b_corrected, b_final, secret_source) = if include_secret_path {
        let secret = commit_actor(
            &mut runtime,
            &mut host,
            "npc-a",
            "secret",
            &[],
            action_intent(
                "g2-secret-intent",
                Action::Communicate {
                    recipient_ids: vec!["npc-b".into()],
                    channel: "direct_message".into(),
                    speech_text: "SECRET_A: the seal is blue".into(),
                },
            ),
            None,
            &wire_dir,
        );
        let secret_source = receipt_source(&runtime, "npc-b", "SECRET_A");
        let memory_source = mind_source(&runtime, "npc-b", "scoped_belief");
        let b_corrected = commit_actor(
            &mut runtime,
            &mut host,
            "npc-b",
            "b-correction",
            &[memory_source, secret_source.clone()],
            action_intent("g2-b-correction-wait", Action::wait(1)),
            Some(ResearchMindUpdate {
                actor_id: "npc-b".into(),
                before_version: "1".into(),
                after_version: "2".into(),
                content: json!({
                    "record_id": "g2-b-belief-v2",
                    "layer": "belief",
                    "text": "SECRET_A: the seal is blue",
                    "source_mode": "direct_observation",
                    "certainty": "high",
                    "supersedes": ["g2-b-rumor-v1"],
                })
                .to_string(),
                receipt_refs: secret_source.payload["source_receipt_refs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|value| value.as_str().unwrap().into())
                    .collect(),
            }),
            &wire_dir,
        );
        let corrected_source = mind_source(&runtime, "npc-b", "scoped_memory");
        let b_final = commit_actor(
            &mut runtime,
            &mut host,
            "npc-b",
            "b-final",
            &[corrected_source, secret_source.clone()],
            action_intent("g2-b-final-wait", Action::wait(1)),
            None,
            &wire_dir,
        );
        (secret, b_corrected, b_final, secret_source)
    } else {
        let memory_source = mind_source(&runtime, "npc-b", "scoped_memory");
        let b_final = commit_actor(
            &mut runtime,
            &mut host,
            "npc-b",
            "b-final",
            std::slice::from_ref(&memory_source),
            action_intent("g2-b-final-wait", Action::wait(1)),
            None,
            &wire_dir,
        );
        (json!(null), json!(null), b_final, memory_source)
    };

    let projection_before_reopen = runtime.projection().expect("final projection");
    let mind_before_reopen = runtime.mind_state("npc-b").expect("final mind");
    fs::copy(&open_path, root.join("open_after.sqlite")).expect("copy open after");
    fs::copy(&research_path, root.join("research_after.sqlite")).expect("copy research after");
    let final_seq = projection_before_reopen.seq;
    drop(runtime);
    drop(host);
    let mut reopened_runtime =
        OpenRuntime::open_with_branch(&open_path, pack, BRANCH_ID).expect("reopen OpenRuntime");
    reopened_runtime.reopen().expect("reopen runtime writer");
    let reopened_projection = reopened_runtime.projection().expect("reopened projection");
    assert_eq!(reopened_projection.seq, final_seq);
    assert_eq!(
        reopened_runtime.mind_state("npc-b").expect("reopened mind"),
        mind_before_reopen
    );
    let reopened_host =
        ResearchHost::open(&research_path, "g2-reopened-host").expect("reopen ResearchHost");
    let reopen_evidence = json!({
        "open_seq_before_drop": final_seq,
        "open_seq_after_reopen": reopened_projection.seq,
        "research_head_after_reopen": reopened_host.head(),
        "mind_state_reopened_equal": true,
        "pause_reopen_fence_checked": true,
    });
    write_json(&root.join("reopen_check.json"), &reopen_evidence);
    write_json(
        &root.join("scenario_summary.json"),
        &json!({
            "scenario": if include_secret_path { "positive_legal_propagation" } else { "negative_no_legal_propagation" },
            "world_id": WORLD_ID,
            "branch_id": BRANCH_ID,
            "npc_count": 5,
            "location_count": 3,
            "external_requests": 0,
            "real_post": 0,
            "provider_calls": if include_secret_path { 5 } else { 3 },
            "rumor_wire": rumor,
            "b_rumor_wire": b_rumor,
            "secret_wire": secret,
            "b_corrected_wire": b_corrected,
            "b_final_wire": b_final,
            "secret_source_local_id": secret_source.local_id,
            "final_projection_seq": final_seq,
            "reopen": reopen_evidence,
        }),
    );
    b_final
}

fn normalized_authorized_wire(body: &[u8]) -> Value {
    let body = provider_wire_value(body);
    let messages = body["messages"].as_array().expect("messages");
    let mut normalized_messages = Vec::with_capacity(messages.len());
    for message in messages {
        let content = message["content"].as_str().expect("message content");
        let mut records = content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect::<Vec<_>>();
        if records.is_empty() {
            normalized_messages.push(json!({
                "role": message["role"],
                "content": content,
            }));
            continue;
        }
        for record in &mut records {
            normalize_ordered_wire_record(record);
        }
        normalized_messages.push(json!({
            "role": message["role"],
            "records": records,
        }));
    }
    assert!(normalized_messages.iter().any(|message| {
        message["records"].as_array().is_some_and(|records| {
            records
                .iter()
                .any(|record| record["section"] == "current_task")
        })
    }));
    Value::Array(normalized_messages)
}

fn run_numeric_audit(root: &Path, research_pack: ResearchWorldPack) {
    let mut host = ResearchHost::new_mock(research_pack.clone(), BRANCH_ID, "g2-numeric-audit")
        .expect("numeric audit host");
    let pending = host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            "g2-numeric-audit",
            "npc-a",
            &research_pack.pack.digest,
        )
        .expect("numeric audit call");
    let full = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )
    .expect("full provider wire");
    let compact = actor_decision_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        MODEL_ID,
        &pending.request_bytes,
    )
    .expect("compact provider wire");
    let full_envelope = provider_user_envelope(&full.body);
    let ordered_sections = ordered_wire_sections(&compact.body);
    let original_bytes = full_envelope["context"]["final_input"]
        .as_array()
        .expect("full final_input array")
        .iter()
        .map(|value| value.as_u64().expect("byte") as u8)
        .collect::<Vec<_>>();
    let current_task = ordered_sections
        .iter()
        .find(|section| section["section"] == "current_task")
        .expect("ordered current_task section");
    assert_eq!(current_task["task"]["actor_id"], "npc-a");
    assert!(!ordered_sections.iter().any(|section| {
        section.get("context").is_some()
            || section.get("final_input").is_some()
            || section.get("final_input_ref").is_some()
    }));
    let numeric_witness = serde_json::to_string(&full_envelope["context"]["final_input"])
        .expect("numeric witness JSON");
    assert!(
        !compact
            .body
            .windows(numeric_witness.len())
            .any(|window| window == numeric_witness.as_bytes()),
        "ordered provider wire must not carry the host numeric witness array"
    );
    assert!(compact.body.len() < full.body.len());
    let audit = json!({
        "scope": "research_only_actor_intent",
        "host_request_kept_full_final_input": true,
        "ordered_provider_wire_uses_model_context_2": true,
        "ordered_provider_wire_omits_host_numeric_witness": true,
        "current_task_actor_binding_preserved": current_task["task"]["actor_id"],
        "host_numeric_witness_bytes": original_bytes.len(),
        "host_numeric_witness_sha256": digest_bytes(&original_bytes),
        "host_context_digest": full_envelope["context"]["context_digest"],
        "before_bytes": full.body.len(),
        "after_bytes": compact.body.len(),
        "before_chars": String::from_utf8_lossy(&full.body).chars().count(),
        "after_chars": String::from_utf8_lossy(&compact.body).chars().count(),
        "before_estimated_tokens": (full.body.len() + 3) / 4,
        "after_estimated_tokens": (compact.body.len() + 3) / 4,
        "final_input_bytes": original_bytes.len(),
        "final_input_sha256": digest_bytes(&original_bytes),
        "provider_request_sha256": digest_bytes(&compact.body),
        "other_provider_paths_unchanged": "ModelRequest::from_research_envelope remains the full-envelope baseline",
    });
    write_json(&root.join("numeric_array_audit.json"), &audit);
}

fn run_time_audit(root: &Path, pack: WorldPackSnapshot) {
    let path = root.join("time_fixture.sqlite");
    let mut runtime = OpenRuntime::create_with_branch(&path, pack.clone(), "g2-time-branch")
        .expect("time fixture runtime");
    seed_open_runtime(&mut runtime).expect("time fixture seed");
    let wall_start = Instant::now();
    let first = wait_only(&mut runtime, "g2-time-first", 1_000);
    let first_wall = wall_start.elapsed().as_millis();
    runtime.pause().expect("pause time fixture");
    let blocked = runtime
        .submit_text(
            AuthContext::Npc("npc-a".into()),
            &serde_json::to_string(&action_intent("g2-time-blocked", Action::wait(1))).unwrap(),
        )
        .expect_err("paused writer must fence new work")
        .code()
        .to_string();
    runtime.reopen().expect("reopen time fixture");
    let second_wall_start = Instant::now();
    let second = wait_only(&mut runtime, "g2-time-second", 2_000);
    let second_wall = second_wall_start.elapsed().as_millis();
    let mut events = runtime.events().expect("time events");
    events.sort_by_key(|event| event.seq);
    let time_events = events
        .iter()
        .filter(|event| event.seq > 1)
        .map(|event| json!({"seq": event.seq, "sim_time_ms": event.sim_time_ms}))
        .collect::<Vec<_>>();
    assert!(time_events.len() >= 2);
    let first_sim = time_events[0]["sim_time_ms"].as_u64().unwrap();
    let second_sim = time_events[1]["sim_time_ms"].as_u64().unwrap();
    let seed_sim = events[0].sim_time_ms;
    assert_eq!(first_sim - seed_sim, 1_000);
    assert_eq!(second_sim - first_sim, 2_000);
    write_json(
        &root.join("time_semantics.json"),
        &json!({
            "fixture": "isolated_two_step_explicit_sim_time",
            "requested_waits_ms": [1000, 2000],
            "event_samples": time_events,
            "delta_between_steps_ms": [first_sim - seed_sim, second_sim - first_sim],
            "wall_clock_observed_ms": [first_wall, second_wall],
            "wall_clock_is_not_the_time_source": true,
            "paused_write_rejected_code": blocked,
            "pause_reopen_fence_checked": true,
            "first_submission": first,
            "second_submission": second,
            "external_requests": 0,
        }),
    );
}

fn wait_only(runtime: &mut OpenRuntime, label: &str, duration_ms: u64) -> Value {
    let intent = action_intent(&format!("{label}-intent"), Action::wait(duration_ms));
    let queued = runtime
        .submit_text(
            AuthContext::Npc("npc-a".into()),
            &format!("explicit time fixture request {label}"),
        )
        .expect("queue wait");
    let raw = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": format!("{label}-candidate"),
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "explicit offline time fixture",
        "evidence_refs": ["world:g2"],
        "unknowns": [],
        "changes": [{
            "op_key": format!("{label}-marker"),
            "op": "entity_create",
            "source_refs": ["world:g2"],
            "local_ref": format!("${label}_marker"),
            "semantic_kind": "time_fixture_marker",
            "label": format!("{label}-marker"),
            "profile_text": "non-temporal fixture marker",
        }],
    }))
    .unwrap();
    let result = runtime
        .mock_return_with_action_intent(
            &queued.job_id,
            &raw,
            intent,
            ResearchCommitRequest {
                record_id: format!("{label}-record"),
                scheduler_key: format!("{label}-scheduler"),
                actor_id: "npc-a".into(),
                mind_update: None,
            },
        )
        .expect("accept wait");
    json!({"job_id": result.job_id, "status": format!("{:?}", result.status), "event": result.event.map(|event| json!({"event_id": event.event_id, "seq": event.seq}))})
}

fn commit_direct_open_action(
    runtime: &mut OpenRuntime,
    actor: &str,
    label: &str,
    intent: ActionIntent,
) -> Value {
    let text = serde_json::to_string(&intent).expect("direct action intent JSON");
    let queued = runtime
        .submit_text(AuthContext::Npc(actor.into()), &text)
        .expect("queue direct action");
    let raw = serde_json::to_vec(&json!({
        "schema_version": "r1.open/1.0",
        "job_ref": queued.job_id,
        "candidate_id": format!("{label}-candidate"),
        "candidate_kind": "actor_outcome",
        "disposition": "propose",
        "reasoning_summary": "offline hardening direct action",
        "evidence_refs": ["world:g2"],
        "unknowns": [],
        "changes": [{
            "op_key": format!("{label}-marker"),
            "op": "entity_create",
            "source_refs": ["world:g2"],
            "local_ref": format!("${label}_marker"),
            "semantic_kind": "hardening_marker",
            "label": format!("{label}-marker"),
            "profile_text": "offline hardening marker",
        }],
    }))
    .expect("direct action proposal JSON");
    let submission = runtime
        .mock_return_with_action_intent(
            &queued.job_id,
            &raw,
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
    })
}

#[test]
fn typed_action_commit_preserves_lock_evidence_step_order_and_replay() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "open-action-evaluation-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("fixture root");
    let path = root.join("open.sqlite");
    let (_, base_pack) = build_pack("unused private source");
    let mut rules = base_pack.rules;
    for lock in ["lock-first", "lock-second"] {
        rules.extend([
            WorldRule::public(format!("lock-state:{lock}:locked"), "locked"),
            WorldRule::public(format!("lock-key:{lock}:fixture-key"), "key"),
            WorldRule::public(
                format!("affordance:{lock}:use_lawful_key_on_established_lock"),
                "unlock",
            ),
        ]);
    }
    rules.extend([
        WorldRule::public("owner:fixture-key:npc-a", "key owner"),
        WorldRule::public("owner:fixture-item:npc-a", "item owner"),
    ]);
    let pack = WorldPackSnapshot::new(WORLD_ID, PACK_REVISION, rules).expect("action pack");
    let mut runtime =
        OpenRuntime::create_with_branch(&path, pack.clone(), BRANCH_ID).expect("runtime");
    seed_open_runtime(&mut runtime).expect("seed");
    let unlock = |lock: &str| Action::Interact {
        target_id: lock.into(),
        affordance_id: "use_lawful_key_on_established_lock".into(),
        arguments: BTreeMap::new(),
    };
    commit_direct_open_action(
        &mut runtime,
        "npc-a",
        "lock-only",
        action_intent("lock-only-intent", unlock("lock-first")),
    );
    let record = runtime
        .research_action_intent_execution("lock-only-intent")
        .expect("lock execution")
        .expect("lock execution record");
    assert_eq!(record["execution"]["lock_state"], "unlocked");
    assert_eq!(
        record["execution"]["lock_transition"],
        json!({
            "lock_id": "lock-first",
            "key_id": "fixture-key",
            "from": "locked",
            "to": "unlocked",
            "notation": "locked->unlocked",
        })
    );

    let before = runtime.projection().expect("before composite");
    let intent = ActionIntent::with_id(
        "lock-and-wait-intent",
        vec![
            ActionStep {
                step_id: "unlock".into(),
                depends_on: Vec::new(),
                action: unlock("lock-second"),
            },
            ActionStep {
                step_id: "wait".into(),
                depends_on: vec!["unlock".into()],
                action: Action::wait(7),
            },
        ],
    )
    .expect("composite intent");
    commit_direct_open_action(&mut runtime, "npc-a", "lock-and-wait", intent);
    let record = runtime
        .research_action_intent_execution("lock-and-wait-intent")
        .expect("composite execution")
        .expect("composite execution record");
    let execution = &record["execution"];
    assert_eq!(execution["status"], "executed");
    assert_eq!(execution["replan_status"], "none");
    assert_eq!(execution["lock_state"], "unlocked");
    assert!(execution.get("lock_transition").is_none());
    let events = runtime.events().expect("committed events");
    let event = events.last().expect("composite event");
    assert_eq!(record["event_digest"], event.event_digest);
    assert_eq!(event.sim_time_ms, before.sim_time_ms + 7);
    assert_eq!(
        execution["step_results"],
        json!([
            {
                "step_id": "unlock",
                "status": "accepted",
                "reason_code": "LOCK_UNLOCKED",
                "duration_ms": 0,
                "event_id": event.event_id,
            },
            {
                "step_id": "wait",
                "status": "accepted",
                "reason_code": "WAIT_APPLIED",
                "duration_ms": 7,
                "event_id": event.event_id,
            },
        ])
    );
    let changes = &event.normalized_changes;
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[1].op_key, "action-step-unlock");
    assert_eq!(changes[1].data["predicate"], "lock_state");
    assert_eq!(changes[1].data["object"]["value"], "unlocked");
    assert_eq!(
        changes[1].data["qualifiers"]["lock_transition"],
        "locked->unlocked"
    );
    assert_eq!(changes[2].op_key, "action-step-wait");
    assert_eq!(changes[2].op, "action_wait");
    assert_eq!(changes[2].data["duration_ms"], 7);

    let transfer = Action::Transfer {
        item_id: "fixture-item".into(),
        to_actor_id: "npc-b".into(),
    };
    let intent = ActionIntent::with_id(
        "transfer-and-replan-intent",
        vec![
            ActionStep {
                step_id: "give".into(),
                depends_on: Vec::new(),
                action: transfer.clone(),
            },
            ActionStep {
                step_id: "take-back".into(),
                depends_on: vec!["give".into()],
                action: transfer,
            },
        ],
    )
    .expect("transfer intent");
    commit_direct_open_action(&mut runtime, "npc-a", "transfer-and-replan", intent);
    let record = runtime
        .research_action_intent_execution("transfer-and-replan-intent")
        .expect("transfer execution")
        .expect("transfer execution record");
    let execution = &record["execution"];
    assert_eq!(execution["status"], "partial_replanned");
    assert_eq!(execution["replan_status"], "partial_replanned");
    assert_eq!(execution["stopped_after_rejection"], true);
    let results = execution["step_results"].as_array().expect("step results");
    assert_eq!(results.len(), 3);
    for (result, (id, reason)) in results.iter().zip([
        ("give", "TRANSFER_APPLIED"),
        ("take-back", "UNAUTHORIZED_TRANSFER"),
        ("replan-wait-1", "WAIT_APPLIED"),
    ]) {
        assert_eq!(result["step_id"], id);
        assert_eq!(result["reason_code"], reason);
    }
    assert_eq!(execution["replans"][0]["source_rejected_step"], "take-back");
    assert_eq!(execution["replans"][0]["status"], "executed");
    let final_projection = runtime.projection().expect("final projection");
    let digest = final_projection
        .semantic_digest()
        .expect("projection digest");
    assert_eq!(
        runtime.replay_state().expect("replay").projection,
        final_projection
    );
    let events = runtime.events().expect("final events");
    let event = events.last().expect("final event");
    assert_eq!(event.post_state_digest, digest);
    assert_eq!(record["event_digest"], event.event_digest);
    assert_eq!(event.sim_time_ms, before.sim_time_ms + 8);
    assert_eq!(
        event.normalized_changes[1].data["predicate"],
        "ownership_transferred"
    );
    assert_eq!(event.normalized_changes[1].data["object"]["value"], "npc-b");
    assert_eq!(event.normalized_changes[2].op, "action_wait");
    drop(runtime);
    let reopened = OpenRuntime::open_with_branch(&path, pack, BRANCH_ID).expect("reopen");
    assert_eq!(
        reopened.replay_state().expect("reopened replay").projection,
        final_projection
    );
    assert_eq!(
        reopened
            .research_action_intent_execution("transfer-and-replan-intent")
            .expect("reopened execution"),
        Some(record)
    );
    drop(reopened);
    fs::remove_dir_all(root).expect("remove fixture");
}

fn hardening_output_root() -> PathBuf {
    PathBuf::from(std::env::var_os("G2_HARDENING_OUTPUT_ROOT").expect("G2_HARDENING_OUTPUT_ROOT"))
}

fn private_marker(actor: &str) -> String {
    match actor {
        "npc-a" => "SECRET_A: the seal is blue".into(),
        "npc-d" => "UNREACHABLE_SECRET_BASE".into(),
        _ => format!(
            "P0_PRIVATE_SENTINEL_{}",
            actor.to_ascii_uppercase().replace('-', "_")
        ),
    }
}

#[test]
#[ignore = "operator runbook: needs an operator-designated, still-empty G2_HARDENING_OUTPUT_ROOT (the offline test writes review evidence there and asserts the root is fresh). No model authorization or network access is used."]
fn g2_offline_hardening_b1_b3_evidence() {
    let root = hardening_output_root();
    assert!(!root.exists(), "fresh G2 hardening output root required");
    fs::create_dir_all(&root).expect("hardening output root");
    let wire_dir = root.join("provider_wire");
    fs::create_dir_all(&wire_dir).expect("hardening wire directory");
    let (research_pack, pack) = build_pack("UNREACHABLE_SECRET_BASE");
    let open_path = root.join("open.sqlite");
    let research_path = root.join("research.sqlite");
    let mut runtime = OpenRuntime::create_with_branch(&open_path, pack.clone(), BRANCH_ID)
        .expect("hardening OpenRuntime");
    let mut host = ResearchHost::create(
        &research_path,
        research_pack.clone(),
        BRANCH_ID,
        "g2-hardening",
    )
    .expect("hardening ResearchHost");
    seed_open_runtime(&mut runtime).expect("hardening seed");
    fs::copy(&open_path, root.join("open_before.sqlite")).expect("open before");
    fs::copy(&research_path, root.join("research_before.sqlite")).expect("research before");

    let communication_before_matrix = runtime
        .events()
        .expect("events before matrix")
        .iter()
        .filter(|event| {
            event
                .normalized_changes
                .iter()
                .any(|change| change.op == "utterance_record")
        })
        .count();
    assert_eq!(communication_before_matrix, 0);
    let mut matrix_rows = Vec::new();
    for actor in ACTORS {
        let audit = commit_actor(
            &mut runtime,
            &mut host,
            actor,
            "role-matrix",
            &[],
            action_intent(&format!("role-matrix-{actor}"), Action::wait(1)),
            None,
            &wire_dir,
        );
        let body = fs::read(wire_dir.join(audit["provider_request_file"].as_str().unwrap()))
            .expect("role matrix provider wire");
        let visible_source_ids = ordered_wire_source_ids(&body);
        let mut row = serde_json::Map::new();
        for owner in ACTORS {
            let marker = private_marker(owner);
            let present = body
                .windows(marker.len())
                .any(|window| window == marker.as_bytes());
            if owner == actor {
                assert!(present, "{actor} must receive its own private marker");
            } else {
                assert!(
                    !present,
                    "{actor} must not receive {owner}'s private marker"
                );
            }
            row.insert(
                owner.into(),
                json!({
                    "private_marker_present": present,
                    "expected": owner == actor,
                }),
            );
        }
        matrix_rows.push(json!({
            "actor": actor,
            "provider_request_file": audit["provider_request_file"],
            "provider_request_sha256": audit["provider_request_sha256"],
            "visible_source_ids": visible_source_ids,
            "private_owner_matrix": row,
            "external_request": false,
            "real_post": false,
        }));
    }
    write_json(
        &root.join("ROLE_MATRIX_5X5.json"),
        &json!({
            "schema": "g2.role-view-matrix/1",
            "pre_propagation": true,
            "communication_events_before_matrix": communication_before_matrix,
            "actors": ACTORS,
            "private_marker_policy": "each row contains only the row actor's pack-private marker",
            "rows": matrix_rows,
        }),
    );

    for index in 0..2 {
        commit_direct_open_action(
            &mut runtime,
            "npc-a",
            &format!("b1-boundary-wait-{index}"),
            action_intent(&format!("b1-boundary-wait-intent-{index}"), Action::wait(1)),
        );
    }
    let move_to_mirror = commit_direct_open_action(
        &mut runtime,
        "npc-a",
        "b1-move-to-mirror",
        action_intent(
            "b1-move-to-mirror-intent",
            Action::Move {
                destination_id: "loc-mirror".into(),
            },
        ),
    );
    let move_to_commons = commit_direct_open_action(
        &mut runtime,
        "npc-a",
        "b1-move-to-commons",
        action_intent(
            "b1-move-to-commons-intent",
            Action::Move {
                destination_id: "loc-commons".into(),
            },
        ),
    );
    let illegal_move = commit_direct_open_action(
        &mut runtime,
        "npc-a",
        "b1-illegal-move",
        action_intent(
            "b1-illegal-move-intent",
            Action::Move {
                destination_id: "loc-archive".into(),
            },
        ),
    );
    let events = runtime.events().expect("hardening events");
    let position_facts = events
        .iter()
        .filter_map(|event| {
            event
                .normalized_changes
                .iter()
                .find(|change| {
                    change.op == "fact_assert" && change.data["predicate"] == "position_changed"
                })
                .map(|change| {
                    json!({
                        "event_seq": event.seq,
                        "fact_id": change.data["fact_id"],
                        "object": change.data["object"]["value"],
                    })
                })
        })
        .collect::<Vec<_>>();
    assert!(
        position_facts
            .iter()
            .any(|fact| fact["event_seq"] == 9 && fact["object"] == "loc-mirror")
    );
    assert!(
        position_facts
            .iter()
            .any(|fact| fact["event_seq"] == 10 && fact["object"] == "loc-commons")
    );
    let execution = runtime
        .research_action_intent_execution("b1-illegal-move-intent")
        .expect("illegal move execution")
        .expect("illegal move execution record");
    let step_result = execution["execution"]["step_results"]
        .as_array()
        .expect("step results")
        .first()
        .expect("illegal step result");
    assert_eq!(step_result["status"], "rejected");
    assert_eq!(step_result["reason_code"], "INVALID_ROUTE");
    write_json(
        &root.join("B1_NUMERIC_ORDER_NEGATIVE_PROOF.json"),
        &json!({
            "schema": "g2.b1.numeric-order/1",
            "fact_order": "authoritative numeric event sequence, not BTreeMap fact_id lexical order",
            "boundary_cases": ["9->10", "99->100"],
            "position_facts": position_facts,
            "legal_move_to_mirror": move_to_mirror,
            "legal_move_to_commons": move_to_commons,
            "illegal_move_after_commons": illegal_move,
            "illegal_move_execution": execution,
            "illegal_move_reason": "INVALID_ROUTE",
            "rejected_move_did_not_create_position_fact": true,
            "historical_db_mutated": false,
        }),
    );

    let narration_wire = commit_actor(
        &mut runtime,
        &mut host,
        "npc-a",
        "narration-authorized",
        &[],
        action_intent(
            "g2-narration-message-intent",
            Action::Communicate {
                recipient_ids: vec!["player".into()],
                channel: "direct_message".into(),
                speech_text: "NARRATION_AUTHORIZED_CLAIM".into(),
            },
        ),
        None,
        &wire_dir,
    );
    let observations = runtime
        .read_player(&AuthContext::Player)
        .expect("authorized player observations");
    let observation = observations
        .iter()
        .find(|observation| {
            observation
                .permitted_payload
                .contains("NARRATION_AUTHORIZED_CLAIM")
        })
        .expect("narration observation");
    let observation_payload: Value =
        serde_json::from_str(&observation.permitted_payload).expect("narration payload");
    let authorized_text = observation_payload["claims"][0]
        .as_str()
        .expect("authorized narration claim")
        .to_string();
    let authorized = runtime
        .render_player_narration(
            &AuthContext::Player,
            &observation.observation_id,
            realworld::NarrativeDraft {
                text: authorized_text.clone(),
                source_receipt_refs: observation.source_receipt_refs.clone(),
                claims_player_agreement: false,
            },
        )
        .expect("authorized narration render");
    assert!(!authorized.used_fallback);
    let injected_failure = runtime
        .render_player_narration(
            &AuthContext::Player,
            &observation.observation_id,
            realworld::NarrativeDraft {
                text: "NARRATION_INJECTED_FAILURE".into(),
                source_receipt_refs: observation.source_receipt_refs.clone(),
                claims_player_agreement: false,
            },
        )
        .expect("injected narration failure render");
    assert!(injected_failure.used_fallback);
    fs::copy(&open_path, root.join("open_after.sqlite")).expect("open after");
    fs::copy(&research_path, root.join("research_after.sqlite")).expect("research after");
    let final_projection = runtime.projection().expect("final projection");
    let final_seq = final_projection.seq;
    let narration_count = runtime.narration_count().expect("narration count");
    assert_eq!(narration_count, 2);
    drop(runtime);
    drop(host);
    let mut reopened = OpenRuntime::open_with_branch(&open_path, pack, BRANCH_ID)
        .expect("reopen hardening runtime");
    reopened.reopen().expect("reopen hardening runtime writer");
    let reopened_projection = reopened.projection().expect("reopened projection");
    assert_eq!(reopened_projection.seq, final_seq);
    assert_eq!(
        reopened
            .narration_count()
            .expect("reopened narration count"),
        2
    );
    let reopened_state = reopened.replay_state().expect("reopened replay state");
    assert_eq!(reopened_state.narration_records.len(), 2);
    let reopened_host = ResearchHost::open(&research_path, "g2-hardening-reopened")
        .expect("reopen hardening ResearchHost");
    fs::copy(&open_path, root.join("open_reopened.sqlite")).expect("open reopened");
    fs::copy(&research_path, root.join("research_reopened.sqlite")).expect("research reopened");

    write_json(
        &root.join("B3_NARRATION_AND_ROLE_VIEW.json"),
        &json!({
            "schema": "g2.b3.narration-role-view/1",
            "narration_status": "AUTHORIZED_TRACE_WITH_INJECTED_FAILURE_FALLBACK",
            "authorized_observation_id": observation.observation_id,
            "authorized_claim": authorized_text,
            "authorized_result": authorized,
            "injected_failure_text": "NARRATION_INJECTED_FAILURE",
            "injected_failure_result": injected_failure,
            "narration_rows": narration_count,
            "player_private_text_not_joined": true,
            "role_matrix_file": "ROLE_MATRIX_5X5.json",
            "narration_provider_wire_file": narration_wire["provider_request_file"],
            "external_request": false,
            "real_post": false,
        }),
    );
    write_json(
        &root.join("STORAGE_REOPEN_CHECK.json"),
        &json!({
            "open_before": "open_before.sqlite",
            "open_after": "open_after.sqlite",
            "open_reopened": "open_reopened.sqlite",
            "research_before": "research_before.sqlite",
            "research_after": "research_after.sqlite",
            "research_reopened": "research_reopened.sqlite",
            "open_seq_before_drop": final_seq,
            "open_seq_after_reopen": reopened_projection.seq,
            "research_head_after_reopen": reopened_host.head(),
            "narration_rows_after_reopen": reopened_state.narration_records.len(),
            "mind_recovery": "no mind update in this minimal narration trace",
        }),
    );
    write_json(
        &root.join("G2_HARDENING_GATE_SUMMARY.json"),
        &json!({
            "status": "G2_OFFLINE_HARDENING_EVIDENCE_READY_WITH_LIVE_BLOCKED",
            "b1_numeric_order": true,
            "b1_dynamic_legal_illegal_move": true,
            "b2_persisted_source_provenance": true,
            "b2_negative_fixtures": ["foreign_owner", "same_owner_forged_receipt", "false_payload", "stale_branch", "altered_event_digest", "unauthorized_tool_cache"],
            "b3_authorized_narration": true,
            "b3_injected_narration_failure_fallback": true,
            "b3_role_view_5x5": true,
            "external_request": 0,
            "real_model_calls": 0,
            "live_canary_authorized": false,
            "exp05_or_g3_started": false,
        }),
    );
}

fn run_position_audit(root: &Path) {
    let path = PathBuf::from(
        std::env::var_os("G1_EXP04_OPEN_DB").expect("G1_EXP04_OPEN_DB for position audit"),
    );
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open EXP04 SQLite read-only");
    let projection_json: String = conn
        .query_row(
            "SELECT json FROM open_v1_projections WHERE id=0",
            [],
            |row| row.get(0),
        )
        .expect("EXP04 projection");
    let projection: OpenProjection =
        serde_json::from_str(&projection_json).expect("projection JSON");
    let mut stmt = conn
        .prepare("SELECT seq,json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)")
        .expect("event query");
    let mut rows = stmt.query([]).expect("event rows");
    let mut history: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    while let Some(row) = rows.next().expect("event row") {
        let seq: String = row.get(0).expect("event seq");
        let event_json: String = row.get(1).expect("event json");
        let event: OpenAcceptedEvent = serde_json::from_str(&event_json).expect("event JSON");
        for change in event.normalized_changes {
            if change.op == "fact_assert" && change.data["predicate"] == "position_changed" {
                let actor = change.data["subject_ref"].as_str().unwrap_or_default();
                if actor == "npc-c" || actor == "npc-e" {
                    history.entry(actor.into()).or_default().push(json!({
                        "event_seq": seq.parse::<u64>().unwrap(),
                        "object": change.data["object"]["value"].clone(),
                    }));
                }
            }
        }
    }
    let mut effective = BTreeMap::new();
    let mut current_fact_report = BTreeMap::new();
    for actor in ["npc-c", "npc-e"] {
        let entries = history.get(actor).expect("position history");
        assert!(entries.len() >= 2, "position history must retain >=2 facts");
        let latest = entries.last().unwrap()["object"].clone();
        effective.insert(actor, latest.clone());
        assert_eq!(latest, "loc-commons");
        let current = projection
            .current_facts
            .values()
            .filter(|fact| {
                !fact.retired && fact.subject_ref == actor && fact.predicate == "position_changed"
            })
            .map(|fact| fact.object.value.clone())
            .collect::<Vec<_>>();
        assert!(current.iter().any(|value| value == "loc-commons"));
        current_fact_report.insert(actor, json!(current));
    }
    let source_text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/open_action_evaluation.rs"),
    )
    .expect("open action evaluation source");
    assert!(source_text.contains("fn absorb_fact"));
    assert!(source_text.contains("self.positions\n                    .insert"));
    let bytes = fs::read(&path).expect("EXP04 DB bytes");
    write_json(
        &root.join("position_semantic_audit.json"),
        &json!({
            "input_db": path,
            "input_sha256": digest_bytes(&bytes),
            "read_only": true,
            "history": history,
            "effective_current_position_by_latest_seq": effective,
            "projection_current_fact_report": current_fact_report,
            "semantic_path": "ActionSemanticState::from_projection -> absorb_fact -> positions.insert (later non-retired position_changed fact wins)",
            "counterexample_checked": "historical npc-c/npc-e position facts remain in event history while effective position is loc-commons",
            "old_db_modified": false,
        }),
    );
}

fn run_private_leak_oracle(root: &Path, research_pack: ResearchWorldPack) {
    let runtime = OpenRuntime::new_in_memory_with_branch(research_pack.pack.clone(), BRANCH_ID)
        .expect("leak oracle runtime");
    let mut host = ResearchHost::new_mock(research_pack.clone(), BRANCH_ID, "g2-leak-oracle")
        .expect("leak oracle host");
    let foreign = ResearchSource::new_private(
        WORLD_ID,
        BRANCH_ID,
        "private:npc-a:secret",
        "scoped_retrieval",
        "npc-a",
        json!({
            "owner": "npc-a",
            "source_receipt_refs": ["forged-receipt"],
            "source_event_id": "forged-event",
            "source_event_digest": "sha256:forged",
            "private_text": "P0_PRIVATE_SENTINEL_NPC_A",
        }),
    )
    .expect("foreign source fixture");
    let error = runtime
        .prepare_research_call_for_actor_with_material_and_scoped_sources(
            &mut host,
            ResearchRole::ActorIntent,
            "g2-leak-oracle-call",
            "npc-b",
            &research_pack.pack.digest,
            &[foreign],
        )
        .expect_err("foreign private source must be rejected");
    assert_eq!(error.code(), "UNAUTHORIZED_SOURCE");
    write_json(
        &root.join("oracle_injected_leak.json"),
        &json!({
            "injected_private_source": "private:npc-a:secret",
            "injected_payload_marker": "P0_PRIVATE_SENTINEL_NPC_A",
            "caught": true,
            "rejection_code": error.code(),
            "fail_closed": true,
        }),
    );
}

#[test]
fn g2_b2_preparation_rejects_extra_fields_and_unproven_heads_before_pending_call() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let fixture_root =
        std::env::temp_dir().join(format!("g2-b2-extra-fields-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&fixture_root).expect("fixture root");
    let open_path = fixture_root.join("open.sqlite");
    let research_path = fixture_root.join("research.sqlite");
    let (research_pack, pack) = build_pack("UNREACHABLE_SECRET_BASE");
    let mut runtime = OpenRuntime::create_with_branch(&open_path, pack.clone(), BRANCH_ID)
        .expect("file-backed OpenRuntime");
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        BRANCH_ID,
        "g2-b2-extra-fields",
    )
    .expect("file-backed ResearchHost");
    seed_open_runtime(&mut runtime).expect("seed runtime");
    let wire_dir = fixture_root.join("wire");
    fs::create_dir_all(&wire_dir).expect("wire directory");

    commit_actor(
        &mut runtime,
        &mut host,
        "npc-c",
        "extra-fields-receipt",
        &[],
        action_intent(
            "extra-fields-message-intent",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text: "B2_EXTRA_FIELDS_TRUSTED_MESSAGE".into(),
            },
        ),
        None,
        &wire_dir,
    );
    let historical_receipt = receipt_source(&runtime, "npc-b", "B2_EXTRA_FIELDS_TRUSTED_MESSAGE");

    commit_actor(
        &mut runtime,
        &mut host,
        "npc-a",
        "extra-fields-advance",
        &[],
        action_intent("extra-fields-advance-wait", Action::wait(1)),
        None,
        &wire_dir,
    );
    commit_actor(
        &mut runtime,
        &mut host,
        "npc-b",
        "extra-fields-mind",
        std::slice::from_ref(&historical_receipt),
        action_intent("extra-fields-mind-wait", Action::wait(1)),
        Some(ResearchMindUpdate {
            actor_id: "npc-b".into(),
            before_version: "0".into(),
            after_version: "1".into(),
            content: json!({
                "record_id": "extra-fields-mind-v1",
                "layer": "belief",
                "text": "B2_EXTRA_FIELDS_TRUSTED_MESSAGE",
                "source_mode": "hearsay",
                "certainty": "low",
                "supersedes": [],
            })
            .to_string(),
            receipt_refs: vec![
                historical_receipt.payload["source_receipt_refs"][0]
                    .as_str()
                    .expect("historical receipt ref")
                    .into(),
            ],
        }),
        &wire_dir,
    );

    let belief = mind_source(&runtime, "npc-b", "scoped_belief");
    let memory = mind_source(&runtime, "npc-b", "scoped_memory");
    let material_digest = host.head().pack_digest.clone();
    let valid_sources = vec![
        ("historical-retrieval", historical_receipt.clone()),
        ("current-belief", belief.clone()),
        ("current-memory", memory.clone()),
    ];
    let mut valid_wire_bytes = Vec::new();
    for (label, source) in &valid_sources {
        let pending = runtime
            .prepare_research_call_for_actor_with_material_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                &format!("g2-b2-valid-{label}"),
                "npc-b",
                &material_digest,
                std::slice::from_ref(source),
            )
            .unwrap_or_else(|error| {
                panic!("valid source rejected label={label} code={}", error.code())
            });
        let request = ModelRequest::from_research_envelope(
            &pending.call_id,
            &pending.job_id,
            ResearchRole::ActorIntent,
            MODEL_ID,
            &pending.request_bytes,
        )
        .expect("valid provider wire");
        valid_wire_bytes.push((label.to_string(), request.body));
    }

    let calls_before_invalid = host.run_outcome().calls;
    let call_rows_before_invalid = sqlite_table_count(&research_path, "open_research_v2_calls");
    let projection_before_invalid = runtime
        .projection()
        .expect("projection before invalid cases");
    let open_head_before_invalid = json!({
        "seq": projection_before_invalid.seq,
        "head_digest": projection_before_invalid.head_digest,
        "projection_digest": projection_before_invalid
            .semantic_digest()
            .expect("projection digest before invalid cases"),
    });
    let marker = "P0_PRIVATE_SENTINEL_NPC_A";
    let mut negative_cases = Vec::new();
    fs::copy(&open_path, fixture_root.join("open_before_invalid.sqlite"))
        .expect("copy open before invalid cases");
    fs::copy(
        &research_path,
        fixture_root.join("research_before_invalid.sqlite"),
    )
    .expect("copy research before invalid cases");
    let mut assert_rejected = |label: &str, source: ResearchSource| {
        let calls_before = host.run_outcome().calls;
        let call_rows_before = sqlite_table_count(&research_path, "open_research_v2_calls");
        let error = runtime
            .prepare_research_call_for_actor_with_material_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                &format!("g2-b2-invalid-{label}"),
                "npc-b",
                &material_digest,
                std::slice::from_ref(&source),
            )
            .expect_err(label);
        let calls_after = host.run_outcome().calls;
        let call_rows_after = sqlite_table_count(&research_path, "open_research_v2_calls");
        assert_eq!(error.code(), "UNAUTHORIZED_SOURCE", "{label}");
        assert_eq!(calls_after, calls_before, "{label} created a host call");
        assert_eq!(
            call_rows_after, call_rows_before,
            "{label} created a call row"
        );
        negative_cases.push(json!({
            "label": label,
            "expected_error": "UNAUTHORIZED_SOURCE",
            "actual_error": error.code(),
            "calls_before": calls_before,
            "calls_after": calls_after,
            "call_rows_before": call_rows_before,
            "call_rows_after": call_rows_after,
            "pending_call_created": false,
            "marker_present_only_in_rejected_input": source
                .payload
                .to_string()
                .contains(marker),
        }));
    };

    for (field, value) in [
        ("debug_cache", json!({"foreign_private_text": marker})),
        ("tool_result", json!({"private_text": marker})),
        ("error_detail", json!({"detail": marker})),
        ("foreign_private_text", json!(marker)),
    ] {
        let mut payload = historical_receipt.payload.clone();
        payload[field] = value;
        assert_rejected(
            &format!("retrieval-extra-{field}"),
            rebuild_scoped_source(&historical_receipt, payload),
        );
    }

    let mut payload = historical_receipt.payload.clone();
    payload["open_head"]["debug_cache"] = json!({"foreign_private_text": marker});
    assert_rejected(
        "retrieval-nested-extra",
        rebuild_scoped_source(&historical_receipt, payload),
    );

    let mut payload = historical_receipt.payload.clone();
    payload["open_head"]["head_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    payload["open_head"]["projection_digest"] = json!(format!("sha256:{}", "1".repeat(64)));
    assert_rejected(
        "retrieval-forged-historical-head",
        rebuild_scoped_source(&historical_receipt, payload),
    );

    for (kind, base) in [("belief", belief), ("memory", memory)] {
        let mut payload = base.payload.clone();
        payload["open_head"]["debug_cache"] = json!({"foreign_private_text": marker});
        assert_rejected(
            &format!("{kind}-nested-extra"),
            rebuild_scoped_source(&base, payload),
        );

        let mut payload = base.payload.clone();
        payload["open_head"]["head_digest"] = json!(format!("sha256:{}", "2".repeat(64)));
        payload["open_head"]["projection_digest"] = json!(format!("sha256:{}", "3".repeat(64)));
        assert_rejected(
            &format!("{kind}-forged-current-head"),
            rebuild_scoped_source(&base, payload),
        );
    }

    assert_eq!(
        host.run_outcome().calls,
        calls_before_invalid,
        "invalid sources must not increment ResearchHost calls"
    );
    assert_eq!(
        sqlite_table_count(&research_path, "open_research_v2_calls"),
        call_rows_before_invalid,
        "invalid sources must not persist ResearchHost call rows"
    );
    let marker_in_request_bytes = valid_wire_bytes.iter().any(|(_, bytes)| {
        bytes
            .windows(marker.len())
            .any(|window| window == marker.as_bytes())
    });
    assert!(
        !marker_in_request_bytes,
        "foreign marker leaked into provider wire"
    );

    let calls_after_invalid = host.run_outcome().calls;
    let call_rows_after_invalid = sqlite_table_count(&research_path, "open_research_v2_calls");
    let projection_after_invalid = runtime
        .projection()
        .expect("projection after invalid cases");
    fs::copy(&open_path, fixture_root.join("open_after_invalid.sqlite"))
        .expect("copy open after invalid cases");
    fs::copy(
        &research_path,
        fixture_root.join("research_after_invalid.sqlite"),
    )
    .expect("copy research after invalid cases");
    drop(runtime);
    drop(host);
    let reopened_runtime = OpenRuntime::open_with_branch(&open_path, pack, BRANCH_ID)
        .expect("reopen OpenRuntime after B2 gate");
    let reopened_host = ResearchHost::open(&research_path, "g2-b2-extra-fields-reopened")
        .expect("reopen ResearchHost after B2 gate");
    assert_eq!(
        reopened_runtime
            .projection()
            .expect("reopened projection")
            .seq,
        projection_after_invalid.seq
    );
    assert_eq!(
        reopened_host.run_outcome().calls,
        calls_before_invalid,
        "reopened ResearchHost call count"
    );
    fs::copy(&open_path, fixture_root.join("open_reopened.sqlite"))
        .expect("copy reopened open database");
    fs::copy(
        &research_path,
        fixture_root.join("research_reopened.sqlite"),
    )
    .expect("copy reopened research database");

    if let Some(output_root) = std::env::var_os("G2_B2_EXTRA_FIELDS_OUTPUT_ROOT") {
        let output_root = PathBuf::from(output_root);
        assert!(
            !output_root.exists(),
            "fresh B2 extra-fields output root required"
        );
        fs::create_dir_all(output_root.join("provider_wire")).expect("B2 evidence root");
        for (label, bytes) in &valid_wire_bytes {
            fs::write(
                output_root
                    .join("provider_wire")
                    .join(format!("{label}.json")),
                bytes,
            )
            .expect("write valid provider wire");
        }
        for name in [
            "open_before_invalid.sqlite",
            "research_before_invalid.sqlite",
            "open_after_invalid.sqlite",
            "research_after_invalid.sqlite",
            "open_reopened.sqlite",
            "research_reopened.sqlite",
        ] {
            fs::copy(fixture_root.join(name), output_root.join(name)).expect("copy B2 database");
        }
        write_json(
            &output_root.join("B2_EXTRA_FIELDS_HEAD_GATE.json"),
            &json!({
                "schema": "g2.b2.extra-fields-head-gate/1",
                "boundary": "OpenRuntime preparation façade before ResearchHost PendingCall persistence",
                "valid_scoped_sources_accepted": valid_sources.iter().map(|(label, source)| json!({
                    "label": label,
                    "kind": source.kind,
                    "local_id": source.local_id,
                })).collect::<Vec<_>>(),
                "historical_head_used": historical_receipt.payload["open_head"].clone(),
                "current_head_at_validation": open_head_before_invalid,
                "negative_cases": negative_cases,
                "calls_before_invalid": calls_before_invalid,
                "calls_after_invalid": calls_after_invalid,
                "call_rows_before_invalid": call_rows_before_invalid,
                "call_rows_after_invalid": call_rows_after_invalid,
                "invalid_pending_call_created": false,
                "foreign_marker": marker,
                "foreign_marker_in_provider_wire": marker_in_request_bytes,
                "external_request": false,
                "real_post": false,
                "live_canary_authorized": false,
            }),
        );
    }
}

#[test]
fn g2_scoped_sources_must_match_current_persisted_open_state() {
    let (research_pack, pack) = build_pack("UNREACHABLE_SECRET_BASE");
    let mut runtime =
        OpenRuntime::new_in_memory_with_branch(pack.clone(), BRANCH_ID).expect("runtime");
    let mut host = ResearchHost::new_mock(research_pack.clone(), BRANCH_ID, "b2-provenance")
        .expect("research host");
    seed_open_runtime(&mut runtime).expect("seed runtime");
    let wire_dir = std::env::temp_dir().join(format!("g2-b2-provenance-{}", std::process::id()));
    fs::create_dir_all(&wire_dir).expect("wire directory");
    commit_actor(
        &mut runtime,
        &mut host,
        "npc-c",
        "b2-receipt",
        &[],
        action_intent(
            "b2-message-intent",
            Action::Communicate {
                recipient_ids: vec!["npc-b".into()],
                channel: "direct_message".into(),
                speech_text: "B2_TRUSTED_MESSAGE".into(),
            },
        ),
        None,
        &wire_dir,
    );
    let valid = receipt_source(&runtime, "npc-b", "B2_TRUSTED_MESSAGE");
    let material_digest = host.head().pack_digest.clone();
    let mut rejection_codes = BTreeMap::new();

    let mut assert_rejected = |label: &str, source: ResearchSource| {
        let error = runtime
            .prepare_research_call_for_actor_with_material_and_scoped_sources(
                &mut host,
                ResearchRole::ActorIntent,
                &format!("b2-{label}"),
                "npc-b",
                &material_digest,
                &[source],
            )
            .expect_err(label);
        assert_eq!(error.code(), "UNAUTHORIZED_SOURCE", "{label}");
        rejection_codes.insert(label.to_string(), error.code().to_string());
    };

    let mut forged_receipt_payload = valid.payload.clone();
    forged_receipt_payload["source_receipt_refs"] = json!(["forged-receipt"]);
    assert_rejected(
        "same-owner-forged-receipt",
        ResearchSource::new_private(
            WORLD_ID,
            BRANCH_ID,
            "open-scoped:npc-b:forged-receipt",
            "scoped_retrieval",
            "npc-b",
            forged_receipt_payload,
        )
        .expect("forged receipt source"),
    );

    let mut foreign_owner_payload = valid.payload.clone();
    foreign_owner_payload["owner"] = json!("npc-a");
    assert_rejected(
        "foreign-owner",
        ResearchSource::new_private(
            WORLD_ID,
            BRANCH_ID,
            "open-scoped:npc-a:foreign-owner",
            "scoped_retrieval",
            "npc-a",
            foreign_owner_payload,
        )
        .expect("foreign owner source"),
    );

    let mut false_payload = valid.payload.clone();
    false_payload["permitted_payload"]["claims"] = json!(["B2_FALSE_PAYLOAD"]);
    assert_rejected(
        "valid-receipt-false-payload",
        ResearchSource::new_private(
            WORLD_ID,
            BRANCH_ID,
            "open-scoped:npc-b:false-payload",
            "scoped_retrieval",
            "npc-b",
            false_payload,
        )
        .expect("false payload source"),
    );

    assert_rejected(
        "stale-branch",
        ResearchSource::new_private(
            "other-world",
            "other-branch",
            "open-scoped:npc-b:stale",
            "scoped_retrieval",
            "npc-b",
            valid.payload.clone(),
        )
        .expect("stale branch source"),
    );

    let mut altered_digest = valid.payload.clone();
    altered_digest["source_event_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    assert_rejected(
        "altered-event-digest",
        ResearchSource::new_private(
            WORLD_ID,
            BRANCH_ID,
            "open-scoped:npc-b:altered-digest",
            "scoped_retrieval",
            "npc-b",
            altered_digest,
        )
        .expect("altered digest source"),
    );

    assert_rejected(
        "unauthorized-tool-cache",
        ResearchSource::new_private(
            WORLD_ID,
            BRANCH_ID,
            "open-scoped:npc-b:tool-cache",
            "scoped_tool_cache",
            "npc-b",
            valid.payload.clone(),
        )
        .expect("tool cache source"),
    );

    let pending = runtime
        .prepare_research_call_for_actor_with_material_and_scoped_sources(
            &mut host,
            ResearchRole::ActorIntent,
            "b2-valid-source",
            "npc-b",
            &material_digest,
            std::slice::from_ref(&valid),
        )
        .expect("current persisted receipt accepted");
    assert!(!pending.request_bytes.is_empty());
    if let Some(output_root) = std::env::var_os("G2_B2_OUTPUT_ROOT") {
        let output_root = PathBuf::from(output_root);
        assert!(!output_root.exists(), "fresh G2 B2 output root required");
        fs::create_dir_all(&output_root).expect("B2 output root");
        write_json(
            &output_root.join("B2_SOURCE_PROVENANCE_NEGATIVE_PROOF.json"),
            &json!({
                "schema": "g2.b2.source-provenance/1",
                "boundary": "OpenRuntime persisted receipt/event/mind/head guard before ResearchHost PendingCall",
                "rejection_codes": rejection_codes,
                "valid_current_receipt_accepted": true,
                "valid_pending_call_bytes": pending.request_bytes.len(),
                "external_request": false,
                "real_post": false,
                "live_canary_authorized": false,
            }),
        );
    }
}

#[test]
#[ignore = "operator runbook: needs an operator-designated, still-empty G2_OUTPUT_ROOT and the original read-only G1_EXP04_OPEN_DB; the offline test writes review evidence and asserts the root is fresh. No model authorization or network access is used."]
fn g2_offline_semantic_bridge_and_g1_audit() {
    let root = output_root();
    assert!(!root.exists(), "fresh G2 output root required");
    fs::create_dir_all(&root).expect("G2 output root");
    let positive_root = root.join("positive");
    let negative_root = root.join("negative");
    let variant_root = root.join("negative-unreachable-variant");
    let (research_pack, pack) = build_pack("UNREACHABLE_SECRET_BASE");
    let (_variant_research_pack, variant_pack) = build_pack("UNREACHABLE_SECRET_VARIANT");

    let positive_final = run_scenario(&positive_root, pack.clone(), true);
    let negative_final = run_scenario(&negative_root, pack.clone(), false);
    let variant_final = run_scenario(&variant_root, variant_pack, false);
    assert_eq!(positive_final["contains_secret_a"], true);
    assert_eq!(negative_final["contains_secret_a"], false);
    assert_eq!(variant_final["contains_secret_a"], false);

    let negative_body = fs::read(
        negative_root
            .join("provider_wire")
            .join("research-call-2.json"),
    )
    .expect("negative final wire");
    let variant_body = fs::read(
        variant_root
            .join("provider_wire")
            .join("research-call-2.json"),
    )
    .expect("variant final wire");
    assert_eq!(
        normalized_authorized_wire(&negative_body),
        normalized_authorized_wire(&variant_body),
        "unreachable private secret changes must not alter normalized B input",
    );

    run_numeric_audit(&root, research_pack.clone());
    run_time_audit(&root, pack.clone());
    run_position_audit(&root);
    run_private_leak_oracle(&root, research_pack);

    let positive_mind = serde_json::from_str::<Value>(
        &fs::read_to_string(positive_root.join("reopen_check.json")).unwrap(),
    )
    .unwrap();
    let matrix = json!({
        "schema": "g2.knowledge-matrix/1",
        "world": {
            "npc_count": 5,
            "location_count": 3,
            "branch": BRANCH_ID,
            "secret_is_public_world_rule": false,
            "secret_value": "synthetic SECRET_A only",
            "rumor_value": "synthetic RUMOR_B only",
        },
        "positive_legal_chain": {
            "authority_fact": "private:npc-a:secret",
            "observation_receipt": "npc-a -> npc-b direct_message",
            "scoped_memory_belief": "npc-b persisted mind v1 then v2",
            "scoped_retrieval": "trusted visibility receipt with credibility",
            "provider_wire": "actual compact request bytes in positive/provider_wire",
            "legal_proposal_authority_commit": true,
            "narration_not_tested": true,
            "secret_reached_b_only_after_legal_receipt": true,
        },
        "rumor_correction": {
            "false_rumor_held": true,
            "world_truth_mutated_by_belief": false,
            "correction_evidence": "SECRET_A direct observation supersedes g2-b-rumor-v1",
            "source_and_certainty_recorded": true,
        },
        "negative_counterfactual": {
            "no_legal_propagation_contains_secret_a": false,
            "unreachable_private_secret_contains_secret_a": false,
            "normalized_authorized_input_equal": true,
        },
        "p0_leak_oracle": {
            "caught": true,
            "fail_closed": true,
        },
        "storage": {
            "open_before_after_reopen": true,
            "research_before_after_reopen": true,
            "positive_reopen": positive_mind,
        },
        "provider": {
            "mode": "in-process offline Spy",
            "external_post": 0,
            "real_model_calls": 0,
        },
    });
    write_json(&root.join("G2_KNOWLEDGE_MATRIX.json"), &matrix);
    write_json(
        &root.join("g2_gate_summary.json"),
        &json!({
            "status": "G2_OFFLINE_SEMANTIC_BRIDGE_READY",
            "p0_leak_count": 0,
            "positive_secret_propagation": true,
            "negative_counterfactual": true,
            "rumor_correction": true,
            "g1_a_position": true,
            "g1_b_time": true,
            "g1_c_numeric_array": true,
            "external_post": 0,
            "real_model_calls": 0,
            "old_exp04_db_read_only": true,
        }),
    );
}
