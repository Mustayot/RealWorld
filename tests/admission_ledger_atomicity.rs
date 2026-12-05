#![cfg(feature = "g2-admission-offline")]

use realworld::provider_admission_ledger::{
    G2AdmissionFaultPoint, G2AdmissionIdentity, G2AdmissionLedger,
};
use std::path::PathBuf;

const NOW: u64 = 4_000_000_000;

fn identity(
    slot: &str,
    prior_slot: Option<&str>,
    prior_commit_digest: Option<&str>,
) -> G2AdmissionIdentity {
    G2AdmissionIdentity {
        approval_id: format!("approval-{slot}"),
        approval_digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        approval_expires_at: NOW + 100,
        batch_id: "g2-b03c-batch".into(),
        slot: slot.into(),
        call_id: format!("call-{slot}"),
        world_id: "g2-world".into(),
        branch_id: "g2-branch".into(),
        actor: "npc-a".into(),
        role: "ActorIntent".into(),
        head_digest: format!("sha256:{slot:0<64}"),
        run_epoch: "epoch-1".into(),
        context_digest: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            .into(),
        material_digest: "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
            .into(),
        source_digest: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
            .into(),
        request_digest: format!("sha256:{slot:0<64}"),
        provider_alias: "offline-spy".into(),
        endpoint_url: "http://127.0.0.1:1/v1/chat/completions".into(),
        model_alias: "g2-model".into(),
        nonce: "g2-b03c-nonce".into(),
        prior_slot: prior_slot.map(str::to_owned),
        prior_commit_digest: prior_commit_digest.map(str::to_owned),
    }
}

fn temp_db(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "g2-b03c-{label}-{}-{}.sqlite",
        std::process::id(),
        NOW
    ))
}

#[test]
fn simultaneous_caller_mutation_cannot_authorize_against_frozen_approval() {
    let ledger = G2AdmissionLedger::in_memory().expect("ledger");
    let approved = identity("C0", None, None);
    ledger.freeze_approval(&approved).expect("freeze");

    let mut forged = approved.clone();
    forged.actor = "npc-forged".into();
    forged.request_digest =
        "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into();
    let error = ledger
        .reserve_once(&forged, NOW)
        .expect_err("runtime facts must match the frozen record");
    assert_eq!(error.code(), "G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH");
    assert_eq!(ledger.slot_count().expect("slot count"), 0);
}

#[test]
fn prior_slot_commit_is_required_before_next_slot_reservation() {
    let ledger = G2AdmissionLedger::in_memory().expect("ledger");
    let first = identity("C0", None, None);
    let second = identity(
        "C1",
        Some("C0"),
        Some("sha256:1111111111111111111111111111111111111111111111111111111111111111"),
    );
    ledger.freeze_approval(&first).expect("freeze first");
    ledger.freeze_approval(&second).expect("freeze second");

    let blocked = ledger
        .reserve_once(&second, NOW)
        .expect_err("next slot must wait for an authoritative prior commit");
    assert_eq!(blocked.code(), "G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED");

    ledger.reserve_once(&first, NOW).expect("reserve first");
    ledger.mark_send_attempted(&first).expect("fence first");
    let error = ledger
        .commit_success(
            &first,
            "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
        )
        .expect_err("digest-only authority must stop");
    assert_eq!(error.code(), "G2_ADMISSION_STOP_AUTHORITY_WITNESS_REQUIRED");
    let blocked_after_digest_only = ledger
        .reserve_once(&second, NOW)
        .expect_err("prior slot remains uncommitted without a witness");
    assert_eq!(
        blocked_after_digest_only.code(),
        "G2_ADMISSION_STOP_BATCH_FROZEN"
    );
}

#[test]
fn unknown_in_one_slot_freezes_the_entire_batch() {
    let ledger = G2AdmissionLedger::in_memory().expect("ledger");
    let first = identity("C0", None, None);
    let second = identity(
        "C1",
        Some("C0"),
        Some("sha256:1111111111111111111111111111111111111111111111111111111111111111"),
    );
    ledger.freeze_approval(&first).expect("freeze first");
    ledger.freeze_approval(&second).expect("freeze second");
    ledger.reserve_once(&first, NOW).expect("reserve first");
    ledger.mark_send_attempted(&first).expect("fence first");
    ledger.mark_outcome_unknown(&first, None).expect("unknown");

    let blocked = ledger
        .reserve_once(&second, NOW)
        .expect_err("unknown in any slot must stop the batch");
    assert_eq!(blocked.code(), "G2_ADMISSION_STOP_BATCH_FROZEN");
}

#[test]
fn crash_between_unknown_updates_reopens_fail_closed() {
    let path = temp_db("crash-reopen");
    let first = identity("C0", None, None);
    let second = identity(
        "C1",
        Some("C0"),
        Some("sha256:1111111111111111111111111111111111111111111111111111111111111111"),
    );
    {
        let ledger = G2AdmissionLedger::open(&path).expect("ledger");
        ledger.freeze_approval(&first).expect("freeze first");
        ledger.freeze_approval(&second).expect("freeze second");
        ledger.reserve_once(&first, NOW).expect("reserve first");
        ledger.mark_send_attempted(&first).expect("fence first");
        let error = ledger
            .mark_outcome_unknown(
                &first,
                Some(G2AdmissionFaultPoint::AfterSlotUpdateBeforeBatchUpdate),
            )
            .expect_err("injected crash must surface");
        assert_eq!(error.code(), "G2_ADMISSION_SIMULATED_CRASH");
    }
    let reopened = G2AdmissionLedger::open(&path).expect("reopen");
    assert_eq!(
        reopened.state(&first.batch_id).expect("state"),
        "OUTCOME_UNKNOWN"
    );
    let blocked = reopened
        .reserve_once(&second, NOW)
        .expect_err("recovered uncertainty must stop the next slot");
    assert_eq!(blocked.code(), "G2_ADMISSION_STOP_BATCH_FROZEN");
    let _ = std::fs::remove_file(path);
}
