#![cfg(feature = "offline-admission")]

use realworld::provider_admission_ledger::{G2AdmissionIdentity, G2AdmissionLedger};

const NOW: u64 = 4_000_000_000;

fn identity(slot: &str) -> G2AdmissionIdentity {
    G2AdmissionIdentity {
        approval_id: format!("approval-{slot}"),
        approval_digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        approval_expires_at: NOW + 100,
        batch_id: "g2-b03c-runner-batch".into(),
        slot: slot.into(),
        call_id: format!("call-{slot}"),
        world_id: "g2-world".into(),
        branch_id: "g2-branch".into(),
        actor: "npc-b".into(),
        role: "ActorIntent".into(),
        head_digest: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            .into(),
        run_epoch: "epoch-1".into(),
        context_digest: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
            .into(),
        material_digest: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
            .into(),
        source_digest: "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
            .into(),
        request_digest: "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
            .into(),
        provider_alias: "offline-synthetic-provider".into(),
        endpoint_url: "http://127.0.0.1:1/v1/chat/completions".into(),
        model_alias: "offline-synthetic-model".into(),
        nonce: "offline-synthetic-nonce".into(),
        prior_slot: None,
        prior_commit_digest: None,
    }
}

#[test]
fn every_runtime_identity_field_is_checked_against_frozen_approval() {
    let base = identity("C0");
    let mutations: [(&str, Box<dyn Fn(&mut G2AdmissionIdentity)>); 12] = [
        (
            "approval_id",
            Box::new(|value| value.approval_id.push_str("-forged")),
        ),
        (
            "approval_digest",
            Box::new(|value| {
                value.approval_digest =
                    "sha256:1111111111111111111111111111111111111111111111111111111111111111".into()
            }),
        ),
        (
            "batch_id",
            Box::new(|value| value.batch_id.push_str("-forged")),
        ),
        ("slot", Box::new(|value| value.slot.push_str("-forged"))),
        (
            "call_id",
            Box::new(|value| value.call_id.push_str("-forged")),
        ),
        ("actor", Box::new(|value| value.actor.push_str("-forged"))),
        (
            "head_digest",
            Box::new(|value| {
                value.head_digest =
                    "sha256:1111111111111111111111111111111111111111111111111111111111111111".into()
            }),
        ),
        (
            "context_digest",
            Box::new(|value| {
                value.context_digest =
                    "sha256:1111111111111111111111111111111111111111111111111111111111111111".into()
            }),
        ),
        (
            "material_digest",
            Box::new(|value| {
                value.material_digest =
                    "sha256:1111111111111111111111111111111111111111111111111111111111111111".into()
            }),
        ),
        (
            "source_digest",
            Box::new(|value| {
                value.source_digest =
                    "sha256:1111111111111111111111111111111111111111111111111111111111111111".into()
            }),
        ),
        (
            "request_digest",
            Box::new(|value| {
                value.request_digest =
                    "sha256:1111111111111111111111111111111111111111111111111111111111111111".into()
            }),
        ),
        ("nonce", Box::new(|value| value.nonce.push_str("-forged"))),
    ];
    for (field, mutate) in mutations {
        let ledger = G2AdmissionLedger::in_memory().expect("ledger");
        ledger.freeze_approval(&base).expect("freeze");
        let mut forged = base.clone();
        mutate(&mut forged);
        let error = ledger.reserve_once(&forged, NOW).expect_err(field);
        assert!(error.code().starts_with("G2_ADMISSION_STOP_"));
        assert_eq!(ledger.slot_count().expect("slot count"), 0);
    }
}

#[test]
fn stable_once_blocks_duplicate_and_outcome_unknown_reuse() {
    let expected = identity("C0");
    let ledger = G2AdmissionLedger::in_memory().expect("ledger");
    ledger.freeze_approval(&expected).expect("freeze");
    let receipt = ledger
        .reserve_once(&expected, NOW)
        .expect("first reservation");
    assert_eq!(receipt.state, "RESERVED");
    assert_eq!(ledger.real_http_post_count().expect("post count"), 0);
    let duplicate = ledger
        .reserve_once(&expected, NOW)
        .expect_err("duplicate must stop");
    assert_eq!(duplicate.code(), "G2_ADMISSION_STOP_DUPLICATE_SLOT");
    assert_eq!(ledger.slot_count().expect("slot count"), 1);
    ledger.mark_send_attempted(&expected).expect("send fence");
    ledger
        .mark_outcome_unknown(&expected, None)
        .expect("mark unknown");
    let retry = ledger
        .reserve_once(&expected, NOW)
        .expect_err("unknown outcome must stop reuse");
    assert_eq!(retry.code(), "G2_ADMISSION_STOP_BATCH_FROZEN");
    assert_eq!(ledger.real_http_post_count().expect("post count"), 0);
}

#[test]
fn offline_runner_report_uses_semantic_identity() {
    let root = std::env::temp_dir().join(format!(
        "realworld-offline-admission-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_offline-admission-runner"))
        .args(["--output", root.to_str().expect("temporary path")])
        .output()
        .expect("run offline admission runner");
    assert!(
        output.status.success(),
        "runner failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("G2_ADMISSION_OFFLINE_REPORT.json")).expect("runner report"),
    )
    .expect("runner report JSON");
    assert_eq!(report["schema"], "g2.admission.offline-runner/2");
    assert_eq!(report["runner"], "offline-admission-runner");
    assert_eq!(report["feature"], "offline-admission");
    let _ = std::fs::remove_dir_all(root);
}
