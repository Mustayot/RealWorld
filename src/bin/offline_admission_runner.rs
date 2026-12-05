#[cfg(not(feature = "g2-admission-offline"))]
fn main() {
    eprintln!("G2_ADMISSION_STOP_NO_POST_FEATURE_REQUIRED");
    std::process::exit(2);
}

#[cfg(feature = "g2-admission-offline")]
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(feature = "g2-admission-offline")]
fn identity(
    batch_id: &str,
    slot: &str,
    nonce: &str,
) -> realworld::provider_admission_ledger::G2AdmissionIdentity {
    realworld::provider_admission_ledger::G2AdmissionIdentity {
        approval_id: format!("offline-approval-{slot}"),
        approval_digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            .into(),
        approval_expires_at: 4_000_000_100,
        batch_id: batch_id.into(),
        slot: slot.into(),
        call_id: format!("offline-call-{slot}"),
        world_id: "g2-b03-offline-world".into(),
        branch_id: "g2-b03-offline-branch".into(),
        actor: "npc-b".into(),
        role: "ActorIntent".into(),
        head_digest: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            .into(),
        run_epoch: "epoch-20261124-01".into(),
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
        nonce: nonce.into(),
        prior_slot: None,
        prior_commit_digest: None,
    }
}

#[cfg(feature = "g2-admission-offline")]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use realworld::provider_admission_ledger::G2AdmissionLedger;
    use serde_json::json;
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    let mut args = env::args().skip(1);
    let mut output: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--output" => output = args.next().map(PathBuf::from),
            "--help" | "-h" => {
                println!("usage: offline-admission-runner --output <fresh-directory>");
                return Ok(());
            }
            _ => return Err(format!("unknown argument: {arg}").into()),
        }
    }
    let output = output.ok_or("--output is required")?;
    if output.exists() {
        return Err(format!(
            "output directory already exists; use a fresh path: {}",
            output.display()
        )
        .into());
    }
    fs::create_dir_all(&output)?;

    let positive_identity = identity(
        "g2-b03-offline-batch-20261124",
        "C0",
        "offline-synthetic-nonce-20261124",
    );
    let stable_ledger_path = output.join("g2_stable_once.sqlite");
    let stable_ledger = G2AdmissionLedger::open(&stable_ledger_path)?;
    stable_ledger.freeze_approval(&positive_identity)?;
    let mut forged = positive_identity.clone();
    forged.actor = "npc-forged".into();
    let identity_mismatch = stable_ledger
        .reserve_once(&forged, 4_000_000_000)
        .expect_err("mismatched identity must stop before reservation");
    let positive_reservation = stable_ledger.reserve_once(&positive_identity, 4_000_000_000)?;
    let duplicate_slot = stable_ledger
        .reserve_once(&positive_identity, 4_000_000_000)
        .expect_err("duplicate slot must stop");
    let stable_state = stable_ledger.state(&positive_identity.batch_id)?;
    let stable_slot_count = stable_ledger.slot_count()?;
    let stable_real_http_post_count = stable_ledger.real_http_post_count()?;
    drop(stable_ledger);

    let unknown_identity = identity(
        "g2-b03-offline-unknown-batch-20261124",
        "C1",
        "offline-synthetic-nonce-20261124-unknown",
    );
    let unknown_ledger_path = output.join("g2_outcome_unknown.sqlite");
    let unknown_ledger = G2AdmissionLedger::open(&unknown_ledger_path)?;
    unknown_ledger.freeze_approval(&unknown_identity)?;
    unknown_ledger.reserve_once(&unknown_identity, 4_000_000_000)?;
    unknown_ledger.mark_send_attempted(&unknown_identity)?;
    unknown_ledger.mark_outcome_unknown(&unknown_identity, None)?;
    let outcome_unknown_retry = unknown_ledger
        .reserve_once(&unknown_identity, 4_000_000_000)
        .expect_err("outcome unknown must freeze retry");
    let unknown_state = unknown_ledger.state(&unknown_identity.batch_id)?;
    let unknown_real_http_post_count = unknown_ledger.real_http_post_count()?;

    let report = json!({
        "schema": "g2.admission.offline-runner/2",
        "runner": "offline-admission-runner",
        "feature": "g2-admission-offline",
        "approval_effective": false,
        "live_authorization_effective": false,
        "status": "G2_LIVE_POST_NOT_AUTHORIZED",
        "real_http_post": 0,
        "external_requests": 0,
        "real_model_calls": 0,
        "positive_reservation": {
            "batch_id": positive_reservation.batch_id,
            "slot": positive_reservation.slot,
            "state": positive_reservation.state,
            "identity_digest": positive_reservation.identity_digest,
            "stable_ledger_state": stable_state,
            "slot_count": stable_slot_count,
            "real_http_post_count": stable_real_http_post_count,
        },
        "negative_stop_proofs": {
            "identity_mismatch_before_reservation": {
                "decision": "STOP",
                "error_code": identity_mismatch.code(),
                "ledger_slot_count_after": 0,
                "external_requests_after": 0,
            },
            "duplicate_slot": {
                "decision": "STOP",
                "error_code": duplicate_slot.code(),
                "ledger_slot_count_after": stable_slot_count,
            },
            "restart_after_outcome_unknown": {
                "decision": "STOP",
                "error_code": outcome_unknown_retry.code(),
                "ledger_state": unknown_state,
                "real_http_post_count": unknown_real_http_post_count,
            },
        },
        "identity_fields_bound": [
            "approval_id", "approval_digest", "approval_expires_at", "batch_id", "slot",
            "call_id", "world_id", "branch_id", "actor", "role", "head_digest",
            "run_epoch", "context_digest", "material_digest", "source_digest",
            "request_digest", "provider_alias", "endpoint_url", "model_alias", "nonce"
        ],
        "nonce_kind": "synthetic_offline_only_not_live_authorization",
        "ledger_files": ["g2_stable_once.sqlite", "g2_outcome_unknown.sqlite"],
    });
    fs::write(
        output.join("G2_ADMISSION_OFFLINE_REPORT.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(())
}
