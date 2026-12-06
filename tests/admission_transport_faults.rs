#![cfg(feature = "offline-admission")]

use realworld::provider_live_admission::AdmissionTransportFaultPoint;
use realworld::research_vertical_slice::{
    execute_admission_offline_with_fault, freeze_admission_offline, prepare_admission_offline,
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
    std::env::temp_dir().join(format!(
        "g2-b03f-fault-{label}-{}-{nonce}",
        std::process::id()
    ))
}

fn approval_template(path: &Path) {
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
        "prior_slot": null,
        "prior_commit_digest": null,
    });
    let value = json!({
        "schema_version": "g2.b03e.synthetic-approval/1",
        "status": "OFFLINE_SYNTHETIC_ONLY",
        "approval_id": "g2-b03f-fault-approval-c0",
        "batch_id": "G2-B03F-FAULT-CHAIN",
        "slot": "C0",
        "nonce": "g2-b03f-fault-nonce",
        "world_id": "independent-g1-multinpc-world-20261122",
        "branch_id": "g1-multinpc-vertical-slice",
        "actor": "npc-a",
        "role": "ActorIntent",
        "material_digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "provider_alias": "g2-b03f-spy",
        "endpoint_url": "offline://g2-b03e-spy",
        "model_alias": "cn:deepseek-v4.1-flash",
        "valid_until": 4102444800u64,
        "implementation_manifest_digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "study_manifest_digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        "user_authorization_evidence_ref": "offline-b03f-fault-test",
        "review_attestation_refs": ["SOL_B03E_VERDICT_TO_LUNA"],
        "prior_slot": null,
        "prior_commit_digest": null,
        "identity": empty_identity,
    });
    fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
}

fn materialize_identity(template: &Path, candidate: &Path, output: &Path) {
    let mut approval: Value = serde_json::from_slice(&fs::read(template).unwrap()).unwrap();
    approval["identity"] = serde_json::from_slice(&fs::read(candidate).unwrap()).unwrap();
    fs::write(output, serde_json::to_vec_pretty(&approval).unwrap()).unwrap();
}

fn build_frozen(root: &Path) -> PathBuf {
    let template = root.join("approval-template.json");
    let prepared = root.join("prepare");
    let frozen = root.join("frozen");
    let full = root.join("approval-full.json");
    approval_template(&template);
    prepare_admission_offline(&prepared, &template, None).expect("prepare");
    materialize_identity(&template, &prepared.join("candidate_identity.json"), &full);
    freeze_admission_offline(&frozen, &prepared, &full, None).expect("freeze");
    frozen
}

#[test]
fn integration_faults_use_the_real_path_and_reopen_fail_closed() {
    let root = test_root("matrix");
    fs::create_dir_all(&root).unwrap();
    let frozen = build_frozen(&root);
    let cases = [
        (
            "before-spy",
            AdmissionTransportFaultPoint::AfterSendAttemptedBeforeSpy,
            0_u64,
            0_u64,
            "G2_B03F_SIMULATED_CRASH_AFTER_SEND_ATTEMPTED",
        ),
        (
            "after-spy",
            AdmissionTransportFaultPoint::AfterSpyBeforeResearchStore,
            1_u64,
            0_u64,
            "G2_B03F_SIMULATED_CRASH_AFTER_SPY",
        ),
        (
            "after-world",
            AdmissionTransportFaultPoint::AfterWorldCommitBeforeLedgerCommit,
            1_u64,
            1_u64,
            "G2_B03F_SIMULATED_CRASH_AFTER_WORLD_COMMIT",
        ),
    ];

    for (label, fault, expected_calls, expected_event_delta, expected_error) in cases {
        let output = root.join(label);
        let error = execute_admission_offline_with_fault(&output, &frozen, Some(fault))
            .expect_err("fault must stop execution");
        assert_eq!(error.code(), expected_error);
        for file in [
            "open_before.sqlite",
            "research_before.sqlite",
            "ledger_before.sqlite",
            "open_fault.sqlite",
            "research_fault.sqlite",
            "ledger_fault.sqlite",
            "open_reopened.sqlite",
            "research_reopened.sqlite",
            "ledger_reopened.sqlite",
        ] {
            assert!(output.join(file).exists(), "missing {label}/{file}");
        }
        let evidence: Value =
            serde_json::from_slice(&fs::read(output.join("b03f_fault_stop.json")).unwrap())
                .unwrap();
        assert_eq!(evidence["status"], "STOP_NO_RETRY_AFTER_REOPEN");
        assert_eq!(evidence["measured"]["transport_calls"], expected_calls);
        assert_eq!(evidence["measured"]["spy_request_count"], expected_calls);
        assert_eq!(
            evidence["measured"]["open_v1_event_delta"],
            expected_event_delta
        );
        assert_eq!(
            evidence["measured"]["ledger_fault"]["slot_state"],
            "SEND_ATTEMPTED"
        );
        assert_eq!(
            evidence["measured"]["slot_reopened_state"],
            "OUTCOME_UNKNOWN"
        );
        assert_eq!(
            evidence["measured"]["ledger_reopened_state"],
            "OUTCOME_UNKNOWN"
        );
        assert_eq!(evidence["measured"]["slot_reopened_count"], 1);
        assert_eq!(
            evidence["assertions"]["no_second_spy_call_after_reopen"],
            true
        );
        assert_eq!(
            evidence["assertions"]["next_slot_blocked_by_reopened_outcome_unknown"],
            true
        );
        if label == "after-spy" {
            assert_eq!(
                evidence["measured"]["research_fault"]["call_state"],
                "send_reserved"
            );
        }
        if label == "after-world" {
            assert_ne!(
                evidence["measured"]["research_fault"]["call_state"],
                "send_reserved"
            );
        }
    }
    if std::env::var_os("G2_B03F_KEEP_EVIDENCE").is_none() {
        let _ = fs::remove_dir_all(root);
    } else {
        println!("b03f_fault_evidence_root={}", root.display());
    }
}
