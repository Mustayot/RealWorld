#![cfg(feature = "offline-admission")]

use realworld::provider_admission_ledger::AdmissionIdentity;
use realworld::research_vertical_slice::{
    execute_admission_offline, freeze_admission_offline, prepare_admission_offline,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn test_root(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("g2-b03e-{label}-{}-{nonce}", std::process::id()))
}

fn approval_template(
    path: &Path,
    slot: &str,
    prior_slot: Option<&str>,
    prior_commit: Option<&str>,
) {
    let empty_identity = json!({
        "approval_id": "",
        "approval_digest": "",
        "approval_expires_at": 0,
        "batch_id": "",
        "slot": "",
        "call_id": "",
        "world_id": "",
        "branch_id": "",
        "actor": "",
        "role": "",
        "head_digest": "",
        "run_epoch": "",
        "context_digest": "",
        "material_digest": "",
        "source_digest": "",
        "request_digest": "",
        "provider_alias": "",
        "endpoint_url": "",
        "model_alias": "",
        "nonce": "",
        "prior_slot": prior_slot,
        "prior_commit_digest": prior_commit,
    });
    let value = json!({
        "schema_version": "g2.b03e.synthetic-approval/1",
        "status": "OFFLINE_SYNTHETIC_ONLY",
        "approval_id": format!("g2-b03e-approval-{slot}"),
        "batch_id": "G2-B03E-CHAIN-01",
        "slot": slot,
        "nonce": "g2-b03e-chain-nonce",
        "world_id": "independent-g1-multinpc-world-20261122",
        "branch_id": "g1-multinpc-vertical-slice",
        "actor": "npc-a",
        "role": "ActorIntent",
        "material_digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "provider_alias": "g2-b03e-spy",
        "endpoint_url": "offline://g2-b03e-spy",
        "model_alias": "cn:deepseek-v4.1-flash",
        "valid_until": 4102444800u64,
        "implementation_manifest_digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "study_manifest_digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        "user_authorization_evidence_ref": "offline-b03e-no-live-authorization",
        "review_attestation_refs": ["SOL_B03E_VERDICT_TO_LUNA"],
        "prior_slot": prior_slot,
        "prior_commit_digest": prior_commit,
        "identity": empty_identity,
    });
    fs::write(path, serde_json::to_vec_pretty(&value).expect("json")).expect("write approval");
}

fn materialize_identity(template: &Path, candidate: &Path, output: &Path) {
    let mut approval: Value =
        serde_json::from_slice(&fs::read(template).expect("template")).expect("template json");
    let identity: AdmissionIdentity =
        serde_json::from_slice(&fs::read(candidate).expect("candidate")).expect("identity");
    approval["identity"] = serde_json::to_value(identity).expect("identity json");
    fs::write(
        output,
        serde_json::to_vec_pretty(&approval).expect("approval json"),
    )
    .expect("write full approval");
}

#[test]
fn prepare_has_no_ledger_or_transport_and_freeze_is_separate() {
    let root = test_root("separate");
    fs::create_dir_all(&root).expect("root");
    let template = root.join("c0-template.json");
    let prepared = root.join("c0-prepare");
    let frozen = root.join("c0-frozen");
    let executed = root.join("c0-execute");
    let full = root.join("c0-full.json");
    approval_template(&template, "C0", None, None);

    let prepared_result = prepare_admission_offline(&prepared, &template, None).expect("prepare");
    assert_eq!(prepared_result["status"], "CANDIDATE_PREPARED");
    assert!(prepared.join("candidate_identity.json").exists());
    assert!(prepared.join("open.sqlite").exists());
    assert!(prepared.join("research.sqlite").exists());
    assert!(!prepared.join("ledger.sqlite").exists());
    assert_eq!(prepared_result["transport_calls"], 0);

    materialize_identity(&template, &prepared.join("candidate_identity.json"), &full);
    let frozen_result = freeze_admission_offline(&frozen, &prepared, &full, None).expect("freeze");
    assert_eq!(frozen_result["status"], "FROZEN_IMPORTED");
    assert!(frozen.join("ledger.sqlite").exists());
    assert_eq!(frozen_result["transport_calls"], 0);

    let executed_result = execute_admission_offline(&executed, &frozen).expect("execute");
    assert_eq!(executed_result["status"], "OFFLINE_B03E_SLOT_COMMITTED");
    assert_eq!(executed_result["transport_calls"], 1);
    assert_eq!(executed_result["real_http_post_count"], 0);
    assert!(executed.join("authority_witness.json").exists());

    let _ = fs::remove_dir_all(root);
}

#[test]
fn c1_uses_a_fresh_head_call_and_real_prior_commit() {
    let root = test_root("chain");
    fs::create_dir_all(&root).expect("root");
    let c0_template = root.join("c0-template.json");
    let c0_prepared = root.join("c0-prepare");
    let c0_frozen = root.join("c0-frozen");
    let c0_executed = root.join("c0-execute");
    let c0_full = root.join("c0-full.json");
    approval_template(&c0_template, "C0", None, None);
    prepare_admission_offline(&c0_prepared, &c0_template, None).expect("c0 prepare");
    materialize_identity(
        &c0_template,
        &c0_prepared.join("candidate_identity.json"),
        &c0_full,
    );
    freeze_admission_offline(&c0_frozen, &c0_prepared, &c0_full, None).expect("c0 freeze");
    let c0_result = execute_admission_offline(&c0_executed, &c0_frozen).expect("c0 execute");
    let c0_witness: Value =
        serde_json::from_slice(&fs::read(c0_executed.join("authority_witness.json")).unwrap())
            .unwrap();
    let prior_commit = c0_witness["authority_digest"].as_str().unwrap();

    let c1_template = root.join("c1-template.json");
    let c1_prepared = root.join("c1-prepare");
    let c1_frozen = root.join("c1-frozen");
    let c1_executed = root.join("c1-execute");
    let c1_full = root.join("c1-full.json");
    approval_template(&c1_template, "C1", Some("C0"), Some(prior_commit));
    prepare_admission_offline(&c1_prepared, &c1_template, Some(&c0_executed)).expect("c1 prepare");
    materialize_identity(
        &c1_template,
        &c1_prepared.join("candidate_identity.json"),
        &c1_full,
    );
    freeze_admission_offline(&c1_frozen, &c1_prepared, &c1_full, Some(&c0_executed))
        .expect("c1 freeze");
    let c1_result = execute_admission_offline(&c1_executed, &c1_frozen).expect("c1 execute");

    assert_eq!(c0_result["slot"], "C0");
    assert_eq!(c1_result["slot"], "C1");
    assert_ne!(c0_result["call_id"], c1_result["call_id"]);
    assert_ne!(c0_result["head_digest"], c1_result["head_digest"]);
    assert_eq!(c1_result["prior_slot"], "C0");
    assert_eq!(c1_result["prior_commit_digest"], prior_commit);
    assert_eq!(c1_result["transport_calls"], 1);
    assert_eq!(c1_result["real_http_post_count"], 0);

    let _ = fs::remove_dir_all(root);
}
