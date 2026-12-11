#![cfg(feature = "offline-admission")]

use realworld::provider_admission_ledger::AdmissionIdentity;
use realworld::research_vertical_slice::{
    execute_admission_offline, freeze_admission_offline, prepare_admission_offline,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn test_root(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "g2-b03f-prior-{label}-{}-{nonce}",
        std::process::id()
    ))
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn unchanged_during(path: &Path, exercise: impl FnOnce()) -> bool {
    let before = digest(&fs::read(path).expect("original bytes before exercise"));
    exercise();
    before == digest(&fs::read(path).expect("original bytes after exercise"))
}

#[test]
fn original_digest_oracle_distinguishes_unchanged_and_changed_bytes() {
    let root = test_root("digest-oracle");
    fs::create_dir_all(&root).expect("root");
    let inert = root.join("inert.txt");
    fs::write(&inert, b"first").unwrap();
    assert!(unchanged_during(&inert, || {}));
    assert!(!unchanged_during(&inert, || fs::write(&inert, b"second").unwrap()));
    fs::remove_dir_all(root).unwrap();
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("destination");
    for entry in fs::read_dir(source).expect("source directory") {
        let entry = entry.expect("directory entry");
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        if source_path.is_dir() {
            copy_tree(&source_path, &destination_path);
        } else {
            fs::copy(&source_path, &destination_path).expect("copy file");
        }
    }
}

fn approval_template(path: &Path, slot: &str, prior_commit: Option<&str>) {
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
        "prior_slot": if prior_commit.is_some() { Value::String("C0".into()) } else { Value::Null },
        "prior_commit_digest": prior_commit,
    });
    let value = json!({
        "schema_version": "g2.b03e.synthetic-approval/1",
        "status": "OFFLINE_SYNTHETIC_ONLY",
        "approval_id": format!("g2-b03f-approval-{slot}"),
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
        "user_authorization_evidence_ref": "offline-b03f-no-live-post",
        "review_attestation_refs": ["SOL_B03E_VERDICT_TO_LUNA"],
        "prior_slot": if prior_commit.is_some() { Value::String("C0".into()) } else { Value::Null },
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

fn build_c0(root: &Path) -> (PathBuf, String) {
    let template = root.join("c0-template.json");
    let prepared = root.join("c0-prepare");
    let frozen = root.join("c0-frozen");
    let executed = root.join("c0-execute");
    let full = root.join("c0-full.json");
    approval_template(&template, "C0", None);
    prepare_admission_offline(&prepared, &template, None).expect("c0 prepare");
    materialize_identity(&template, &prepared.join("candidate_identity.json"), &full);
    freeze_admission_offline(&frozen, &prepared, &full, None).expect("c0 freeze");
    execute_admission_offline(&executed, &frozen).expect("c0 execute");
    let witness: Value =
        serde_json::from_slice(&fs::read(executed.join("authority_witness.json")).unwrap())
            .unwrap();
    (
        executed,
        witness["authority_digest"].as_str().unwrap().to_string(),
    )
}

fn run_reject_case(
    root: &Path,
    label: &str,
    c0_execute: &Path,
    approval_prior: &str,
    mutate: impl FnOnce(&Path),
) {
    let tampered_c0 = root.join(format!("c0-tampered-{label}"));
    copy_tree(c0_execute, &tampered_c0);
    mutate(&tampered_c0);
    let ledger_before = digest(&fs::read(tampered_c0.join("ledger.sqlite")).unwrap());

    let template = root.join(format!("c1-{label}-template.json"));
    let prepared = root.join(format!("c1-{label}-prepare"));
    let frozen = root.join(format!("c1-{label}-frozen"));
    let full = root.join(format!("c1-{label}-full.json"));
    approval_template(&template, "C1", Some(approval_prior));
    prepare_admission_offline(&prepared, &template, Some(c0_execute)).expect("c1 prepare");
    materialize_identity(&template, &prepared.join("candidate_identity.json"), &full);

    let error = freeze_admission_offline(&frozen, &prepared, &full, Some(&tampered_c0))
        .expect_err("tampered prior must fail closed");
    assert!(
        error.code().starts_with("G2_ADMISSION_STOP_PRIOR")
            || error.code() == "CORRUPT_STATE"
            || error.code() == "STORAGE_ERROR",
        "unexpected {label} error: {}",
        error.code()
    );
    assert!(
        !frozen.join("ledger.sqlite").exists(),
        "{label} created a new C1 ledger"
    );
    assert_eq!(
        ledger_before,
        digest(&fs::read(tampered_c0.join("ledger.sqlite")).unwrap()),
        "{label} changed the prior ledger"
    );
    assert_eq!(
        fs::read_dir(&frozen)
            .ok()
            .map(|entries| entries.count())
            .unwrap_or(0),
        0,
        "{label} left freeze output that could hide a slot"
    );
}

#[test]
fn prior_binding_rejects_coherent_witness_approval_substitution() {
    let root = test_root("coherent-substitution");
    fs::create_dir_all(&root).expect("root");
    let (c0_execute, prior_commit) = build_c0(&root);
    let forged_commit = "sha256:1111111111111111111111111111111111111111111111111111111111111111";

    let original_ledger = c0_execute.join("ledger.sqlite");
    assert!(
        unchanged_during(&original_ledger, || {
            run_reject_case(&root, "coherent", &c0_execute, forged_commit, |base| {
                let witness_path = base.join("authority_witness.json");
                let mut witness: Value =
                    serde_json::from_slice(&fs::read(&witness_path).unwrap()).unwrap();
                witness["authority_digest"] = Value::String(forged_commit.into());
                fs::write(witness_path, serde_json::to_vec_pretty(&witness).unwrap()).unwrap();
            });
        }),
        "original C0 ledger changed during the exercise"
    );
    assert!(!prior_commit.is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn prior_binding_rejects_stale_c0_world_database() {
    let root = test_root("stale-world");
    fs::create_dir_all(&root).expect("root");
    let (c0_execute, prior_commit) = build_c0(&root);
    run_reject_case(&root, "stale-world", &c0_execute, &prior_commit, |base| {
        fs::copy(base.join("open_before.sqlite"), base.join("open.sqlite")).expect("stale open");
    });
    let _ = fs::remove_dir_all(root);
}

#[test]
fn prior_binding_rejects_persisted_event_head_tamper() {
    let root = test_root("event-head-tamper");
    fs::create_dir_all(&root).expect("root");
    let (c0_execute, prior_commit) = build_c0(&root);
    run_reject_case(&root, "event-head", &c0_execute, &prior_commit, |base| {
        let connection = Connection::open(base.join("open.sqlite")).expect("open sqlite");
        connection
            .execute(
                "UPDATE open_v1_events
                 SET previous_event_digest=?1
                 WHERE seq=(SELECT MAX(CAST(seq AS INTEGER)) FROM open_v1_events)",
                ["sha256:2222222222222222222222222222222222222222222222222222222222222222"],
            )
            .expect("tamper prior event head");
    });
    let _ = fs::remove_dir_all(root);
}
