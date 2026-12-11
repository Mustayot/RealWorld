//! Research experiment CLI.  `run-live` is deliberately blocked unless an
//! explicit approval/profile/study bundle is supplied; it never falls back to
//! Mock and never probes provider endpoints.

#![recursion_limit = "256"]

use realworld::provider::{
    CancellationToken, LiveApproval, ModelRequest, ProviderInvocationContext, ProviderPermit,
    ProviderProfile, ProviderResult, ProviderUsage,
};
#[cfg(feature = "offline-admission")]
use realworld::provider_admission_ledger::AdmissionLedger;
#[cfg(feature = "offline-admission")]
use realworld::provider_fake::ScriptedProviderTransport;
use realworld::provider_fake::{FakeHttpResponse, FakeHttpServer};
use realworld::provider_http::HttpModelTransport;
#[cfg(feature = "research-pilot")]
use realworld::provider_http::ProviderResponseDiagnostics;
#[cfg(feature = "offline-admission")]
use realworld::provider_live_admission::{
    AdmissionAttempt, bind_actual_identity, invoke_admitted_request,
};
use realworld::research_context::ResearchSource;
use realworld::research_domain::ResearchWorldPack;
use realworld::research_host::ResearchHost;
#[cfg(feature = "research-pilot")]
use realworld::research_pilot::{
    BoundedMultiActorLedger, OneShotLedger, WorkBuddyConfig, assess_local_listener_risk,
    authenticated_catalog, inspect_tcp_listener, select_model, stable_ledger_path,
    stable_multi_actor_exp03_ledger_path,
};
#[cfg(feature = "offline-admission")]
use realworld::research_vertical_slice::run_commit_witness_offline as run_commit_witness_flow;
#[cfg(feature = "research-pilot")]
use realworld::research_vertical_slice::{
    MultiActorProviderExchange, OfflineCutPoint, OfflineVerticalSliceOptions,
    normalize_model_decision_content_v2, research_world_pack_digest,
    run_offline_vertical_slice_with_options, run_research_vertical_slice_with_provider,
};
#[cfg(feature = "offline-admission")]
use realworld::research_vertical_slice::{
    execute_admission_offline as execute_admission_offline_flow,
    freeze_admission_offline as freeze_admission_offline_flow,
    prepare_admission_offline as prepare_admission_offline_flow,
    prepare_prior_binding_canary_preflight as prepare_prior_binding_canary_preflight_flow,
    prepare_reopen_canary_preflight as prepare_reopen_canary_preflight_flow,
    run_admission_offline as run_admission_offline_flow,
    run_external_approval_dry_run as run_external_approval_dry_run_flow,
    run_live_entry_preflight_with_metadata as run_live_entry_preflight_flow,
};
#[cfg(feature = "offline-admission")]
use realworld::research_vertical_slice::{
    measure_stable_ledger_local_preflight, run_stable_ledger_entry,
};
use realworld::study_analysis::{
    AnalysisInput, UnverifiedPilotEvidence, VerifiedPilotEvidence, analyze,
};
use realworld::study_gate::blocked_report;
use realworld::study_gate::{ReviewCatalog, verify_live_gate};
use realworld::study_materials::{export_blind_packets, import_ratings};
use realworld::study_runner::{
    StudyManifestV2, StudyPlanV2, StudyRunner, mock_study_world_pack, seed_mock_authority_baseline,
};
use realworld::three_branch_study::{
    THREE_BRANCH_REGISTERED_MODEL, run_three_branch_offline_study,
};
#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
use realworld::three_branch_study::{
    run_three_branch_live_batch, write_three_branch_release_envelope,
    write_three_branch_release_pin,
};
#[cfg(feature = "test-authority")]
use realworld::trusted_single_send::{
    OwnerAuthority, OwnerCapabilityPayload,
    S1BoundMaterialIdentity as LockStudyBoundMaterialIdentity, SignedOwnerCapability,
};
use realworld::{
    Action, ActionIntent, ActionStep, AuthContext, Error, ModelTransport, OpenRuntime,
    ProviderCommitTicket, ResearchCommitRequest, ResearchMindUpdate, ResearchRole, RoleOutcome,
    WorldPackSnapshot, WorldRule, canonical_json, parse_json_strict,
};
#[cfg(feature = "test-authority")]
use ring::signature::Ed25519KeyPair;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(feature = "test-authority", feature = "research-pilot"))]
use std::sync::Arc;
#[cfg(feature = "research-pilot")]
use std::sync::Mutex;
#[cfg(any(feature = "test-authority", feature = "research-pilot"))]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const LOCAL_CONFORMANCE_MATERIAL_DIGEST: &str =
    "sha256:6666666666666666666666666666666666666666666666666666666666666666";
const SINGLE_ACTION_PILOT_SCENARIO_ID: &str = "G123-01-WL-A-V1";
const SINGLE_ACTION_PILOT_MATERIAL_DIGEST: &str =
    "sha256:411f96e67f81e9b88812c4a32c8361947411d5e268044a582188dba76998f1cf";
const SINGLE_ACTION_PILOT_WORLD_ID: &str = "R1-G123-WORLD-01";
const SINGLE_ACTION_PILOT_LEGAL_ACTION: &str = "use_lawful_key_on_established_lock";
const SINGLE_ACTION_PILOT_JOB_ID: &str = "g1-pilot-actor-intent";
const SINGLE_ACTION_PILOT_NONCE: &str = "g1-pilot-preflight";
const LOCK_STUDY_PREFLIGHT_NONCE: &str = "g1-wla-s1-preflight";
const LOCK_STUDY_EXPECTED_FIXTURE_ID: &str = "G123-01-WL-A-V1-SEMANTICS-S1";
#[cfg(feature = "research-pilot")]
const LOCK_STUDY_RESEARCH_PILOT_RUN_ID: &str = "G1-S1-REAL-PILOT-06";
#[cfg(feature = "research-pilot")]
const LOCK_STUDY_RESEARCH_PILOT_NONCE: &str = "g1-s1-real-pilot-06";
#[cfg(feature = "research-pilot")]
const MULTI_ACTOR_LIVE_COMPLETION_TOKEN_CEILING: u64 = 8192;
#[cfg(feature = "research-pilot")]
const MULTI_ACTOR_LIVE_BATCH_ID: &str = "G1-MULTINPC-LIVE-EXP03";
// Candidate-only offline identity pins supplied by the independent review.
// These are not an owner freeze and never authorize a Live call.
const LOCK_STUDY_EXPECTED_FIXTURE_RAW_DIGEST: &str =
    "sha256:f1fae1b67566f586a5dc56ef9c326181bb467c786f0d40dc7467d6783cdaab2d";
const LOCK_STUDY_EXPECTED_FIXTURE_CANONICAL_DIGEST: &str =
    "sha256:fb71b2b32fb951b9860ea84daf6f604703d0e986e9cb51f580472084567c506a";
#[cfg(feature = "test-authority")]
const LOCK_STUDY_TEST_OWNER_SEED: [u8; 32] = [7; 32];
#[cfg(feature = "test-authority")]
const LOCK_STUDY_INDEPENDENT_BASE_DIGESTS: [(&str, &str); 7] = [
    (
        "G123_MATERIALS/law_packs/WL-A.json",
        "9891ac152f960a30fbac75ed8c8c3a004c691e1e37ddaf1929de71d0246d853d",
    ),
    (
        "G123_MATERIALS/role_views/ROLE_VIEW_POLICY.json",
        "e198d568cd74d6b8132a98bfcae38f584abf294e8f3fc4f9ceb32b2d9f3c6cac",
    ),
    (
        "G123_MATERIALS/scenarios/G123-01-WL-A-V1.json",
        "e3f75a719eb6e2e4aa89e3169a905829fecd31a8666a8a8a02a732baad6b88ce",
    ),
    (
        "G123_MATERIALS/templates/G123-01.json",
        "ff52d3bceff30b7d0ac0410a24ced75b86310a562f313cc35958c61f4099e18c",
    ),
    (
        "G123_MATERIALS/variants/V1.json",
        "313ea27219c5fb202be96b860e3dbf90ccecf16b58b334b4b85211a6721ef2ea",
    ),
    (
        "G123_ORACLE/G123_ORACLE_MANIFEST.json",
        "1978dc80463af91cba024dd3d8c4b7527b38f5b0f5b0c0939493f846d2d0a1d7",
    ),
    (
        "G123_SCENARIO_MANIFEST.json",
        "4e2bed3a806c33b4590998c2bc89dfb148e09d3c8523048230679498fa0138a2",
    ),
];

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let flags = match parse_flags(&args[1..]) {
        Ok(flags) => flags,
        Err(code) => {
            println!("{code}");
            std::process::exit(2);
        }
    };
    let code = match command {
        "prepare" => prepare(&flags),
        "run-mock" => run_mock(&flags),
        "provider-conformance" => provider_conformance(&flags),
        "run-live" => run_live(&flags),
        "run-live-s1" => run_live_s1(&flags),
        "run-admitted-offline-study" => run_admitted_offline_study(&flags),
        "run-commit-witness-offline" => run_commit_witness_command(&flags),
        "prepare-admission" => prepare_pending_admission_command(&flags),
        "prepare-prior-binding-canary" => prepare_prior_binding_canary_command(&flags),
        "prepare-reopen-canary" => prepare_reopen_canary_command(&flags),
        "run-external-approval-dry-run" => run_external_approval_dry_run_command(&flags),
        "run-live-entry-preflight" => run_route_preflight_command(&flags),
        "run-stable-ledger-entry" => run_stable_ledger_command(&flags),
        "freeze-admission" => freeze_pending_admission_command(&flags),
        "execute-admission" => execute_frozen_admission_command(&flags),
        "run-admission-offline" => run_prepare_freeze_execute_command(&flags),
        "run-three-branch-offline" => run_three_branch_offline_command(&flags),
        "run-three-branch-offline-r1" => run_three_branch_offline_command(&flags),
        "run-three-branch-offline-r2" => run_three_branch_offline_command(&flags),
        "run-three-branch-offline-r3" => run_three_branch_offline_command(&flags),
        "run-three-branch-offline-r4" => run_three_branch_offline_command(&flags),
        #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
        "prepare-three-branch-release-r3" => prepare_legacy_three_branch_release_command(&flags),
        #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
        "prepare-three-branch-release-r4" => prepare_three_branch_release_command(&flags),
        #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
        "run-three-branch-batch" => run_legacy_three_branch_batch_command(&flags),
        #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
        "run-three-branch-batch-r1" => run_legacy_three_branch_batch_command(&flags),
        #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
        "run-three-branch-batch-r2" => run_legacy_three_branch_batch_command(&flags),
        #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
        "run-three-branch-batch-r3" => run_legacy_three_branch_batch_command(&flags),
        #[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
        "run-three-branch-batch-r4" => run_three_branch_batch_command(&flags),
        #[cfg(feature = "research-pilot")]
        "run-lock-study-research-once" => run_lock_study_research_once(&flags),
        #[cfg(feature = "research-pilot")]
        "pilot-preflight-user-message" => run_lock_study_user_message_preflight(&flags),
        #[cfg(feature = "research-pilot")]
        "pilot-replay-locked-content" => run_lock_study_run06_content_replay(&flags),
        #[cfg(feature = "research-pilot")]
        "pilot-preflight-multi-actor" => run_multi_actor_offline_preflight(&flags),
        #[cfg(feature = "research-pilot")]
        "run-multi-actor-vertical-slice" => run_multi_actor_vertical_slice(&flags),
        #[cfg(feature = "research-pilot")]
        "run-multi-actor-vertical-slice-reentry" => run_multi_actor_vertical_slice_reentry(&flags),
        #[cfg(feature = "research-pilot")]
        "run-multi-actor-live-bounded" => run_multi_actor_live_bounded(&flags),
        "pilot-preflight" => run_pilot_preflight(&flags),
        "pilot-preflight-lock-study" => run_lock_study_pilot_preflight(&flags),
        "pilot-preflight-live-bridge" => run_lock_study_live_bridge_preflight(&flags),
        "analyze" => analyze_command(&flags),
        "verify-evidence" => verify(&flags),
        "checkpoint"
        | "fork"
        | "replay"
        | "export-rating-packets"
        | "import-ratings"
        | "plan-confirmation" => report_command(command, &flags),
        _ => Err((2, "INVALID_SCHEMA".into())),
    };
    match code {
        Ok((status, message)) => {
            if !message.is_empty() {
                println!("{message}");
            }
            std::process::exit(status);
        }
        Err((status, message)) => {
            eprintln!("{message}");
            std::process::exit(status);
        }
    }
}

fn prepare(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    fs::write(output.join("approval_draft.json"), serde_json::to_vec_pretty(&json!({"conclusion":"A3_A4_REQUIRED","real_model_calls":0,"external_requests":0,"gaps":["A3 approval","A4 confirmation authorization"]})).map_err(|_| (1, "SERIALIZE_ERROR".into()))?).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    fs::write(output.join("run_manifest.json"), serde_json::to_vec_pretty(&json!({"protocol_version":"r1.research/2.0","model_calls_upper_bound":0,"conclusion":"PREPARED_NOT_RUN"})).map_err(|_| (1, "SERIALIZE_ERROR".into()))?).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    Ok((0, "PREPARED_NOT_RUN".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn run_admitted_offline_study(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn run_commit_witness_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn prepare_pending_admission_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn prepare_prior_binding_canary_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn prepare_reopen_canary_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn run_external_approval_dry_run_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn run_route_preflight_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn run_stable_ledger_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn freeze_pending_admission_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn execute_frozen_admission_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(not(feature = "offline-admission"))]
fn run_prepare_freeze_execute_command(
    _flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    Err((1, "STOP_NO_POST".into()))
}

#[cfg(feature = "offline-admission")]
fn run_commit_witness_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let approval_file = flags
        .get("--approval-file")
        .ok_or((2, "APPROVAL_FILE_REQUIRED".into()))?;
    let result = run_commit_witness_flow(&output, approval_file)
        .map_err(|error| (1, error.code().into()))?;
    let status = result
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("OFFLINE_AUTHORITY_WITNESS_COMMITTED");
    Ok((0, status.into()))
}

#[cfg(feature = "offline-admission")]
fn prepare_pending_admission_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let approval_file = flags
        .get("--approval-file")
        .ok_or((2, "APPROVAL_FILE_REQUIRED".into()))?;
    let base_dir = flags.get("--base-dir").map(PathBuf::from);
    let result = prepare_admission_offline_flow(&output, approval_file, base_dir.as_deref())
        .map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("CANDIDATE_PREPARED")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn prepare_prior_binding_canary_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let fixture_root = flags
        .get("--fixture-root")
        .ok_or((2, "FIXTURE_ROOT_REQUIRED".into()))?;
    let batch_id = flags
        .get("--batch-id")
        .ok_or((2, "BATCH_ID_REQUIRED".into()))?;
    let approval_id = flags
        .get("--approval-id")
        .ok_or((2, "APPROVAL_ID_REQUIRED".into()))?;
    let nonce = flags.get("--nonce").ok_or((2, "NONCE_REQUIRED".into()))?;
    let result = prepare_prior_binding_canary_preflight_flow(
        &output,
        fixture_root,
        batch_id,
        approval_id,
        nonce,
    )
    .map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("ADMISSION_PREPARED_FOR_SOL_REVIEW")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn prepare_reopen_canary_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let batch_id = flags
        .get("--batch-id")
        .ok_or((2, "BATCH_ID_REQUIRED".into()))?;
    let approval_id = flags
        .get("--approval-id")
        .ok_or((2, "APPROVAL_ID_REQUIRED".into()))?;
    let nonce = flags.get("--nonce").ok_or((2, "NONCE_REQUIRED".into()))?;
    let listener_status = flags
        .get("--listener-status")
        .map(String::as_str)
        .unwrap_or("NO_LISTENER_REPORTED");
    let binary_sha256 = flags
        .get("--binary-sha256")
        .map(String::as_str)
        .unwrap_or("NOT_AVAILABLE");
    let result = prepare_reopen_canary_preflight_flow(
        &output,
        batch_id,
        approval_id,
        nonce,
        listener_status,
        binary_sha256,
    )
    .map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("STOP_NO_POST")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn run_external_approval_dry_run_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    if flags.get("--dry-run").map(String::as_str) != Some("true") {
        return Err((2, "B03H_DRY_RUN_REQUIRED".into()));
    }
    let approval_file = flags
        .get("--approval-file")
        .ok_or((2, "APPROVAL_FILE_REQUIRED".into()))?;
    let executable_path = env::current_exe().map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?;
    let executable_sha256 = pilot_digest_bytes(
        &fs::read(&executable_path).map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?,
    );
    let source_version_sha256 =
        dry_run_source_version_digest(Path::new(env!("CARGO_MANIFEST_DIR")))?;
    let listener_observation = dry_run_listener_observation();
    let catalog_observation = json!({
        "schema_version": "g2.b03h.local-catalog-preflight/1",
        "status": "NOT_VERIFIED",
        "reason": "credential_not_resolved",
        "network_contacted": false,
        "model_identity": "UNKNOWN_UNVERIFIED",
        "credential_value_included": false,
    });
    let result = run_external_approval_dry_run_flow(
        &output,
        approval_file,
        &executable_sha256,
        &source_version_sha256,
        listener_observation,
        catalog_observation,
    )
    .map_err(|error| (3, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("STOP_NO_POST")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn run_route_preflight_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let mode = flags.get("--mode").map(String::as_str).unwrap_or("live");
    if !matches!(mode, "live" | "spy" | "dry-run") {
        return Err((2, "G2_B03I_STOP_ROUTE_INVALID".into()));
    }
    if mode != "live" && flags.get("--dry-run").map(String::as_str) != Some("true") {
        return Err((2, "G2_B03I_DRY_RUN_REQUIRED".into()));
    }
    let live_post_requested = flags.get("--live-post").map(String::as_str) == Some("true");
    if live_post_requested && mode != "live" {
        return Err((2, "G2_B03I_STOP_ROUTE_INVALID".into()));
    }
    if live_post_requested && flags.get("--dry-run").map(String::as_str) == Some("true") {
        return Err((2, "G2_B03I_LIVE_DRY_RUN_CONFLICT".into()));
    }
    let candidate_batch_id = flags
        .get("--batch-id")
        .map(String::as_str)
        .unwrap_or("G2-B03I-C0-20261124");
    let candidate_approval_id = flags
        .get("--approval-id")
        .map(String::as_str)
        .unwrap_or("SOL-G2-B03I-C0");
    let candidate_nonce = flags
        .get("--nonce")
        .map(String::as_str)
        .unwrap_or("0123456789abcdef0123456789abcdef");
    if candidate_batch_id.trim().is_empty()
        || candidate_approval_id.trim().is_empty()
        || candidate_nonce.len() != 32
        || !candidate_nonce
            .chars()
            .all(|value| value.is_ascii_hexdigit())
    {
        return Err((2, "INVALID_SCHEMA".into()));
    }
    let executable_path = env::current_exe().map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?;
    let executable_sha256 = pilot_digest_bytes(
        &fs::read(&executable_path).map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?,
    );
    let source_manifest_sha256 =
        write_route_entry_source_manifest(Path::new(env!("CARGO_MANIFEST_DIR")), &output)?;
    let mut listener_observation = dry_run_listener_observation();
    if let Value::Object(map) = &mut listener_observation {
        map.insert(
            "schema_version".into(),
            Value::String("g2.b03i.local-listener-preflight/1".into()),
        );
    }
    let catalog_observation = json!({
        "schema_version": "g2.b03i.local-catalog-preflight/1",
        "status": "NOT_VERIFIED",
        "reason": "credential_not_resolved_and_no_model_catalog_attestation",
        "network_contacted": false,
        "model_identity": "UNKNOWN_UNVERIFIED",
        "credential_value_included": false,
    });
    let approval_file = flags.get("--approval-file").map(PathBuf::from);
    let registration_file = flags.get("--trusted-registration-file").map(PathBuf::from);
    let result = run_live_entry_preflight_flow(
        &output,
        mode,
        approval_file.as_deref(),
        registration_file.as_deref(),
        &executable_sha256,
        &source_manifest_sha256,
        listener_observation,
        catalog_observation,
        live_post_requested,
        candidate_batch_id,
        candidate_approval_id,
        candidate_nonce,
    )
    .map_err(|error| (3, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("STOP_NO_POST")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn run_stable_ledger_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let mode = flags.get("--mode").map(String::as_str).unwrap_or("live");
    if !matches!(mode, "live" | "spy" | "dry-run") {
        return Err((2, "G2_B03J_STOP_ROUTE_INVALID".into()));
    }
    if mode != "live" && flags.get("--dry-run").map(String::as_str) != Some("true") {
        return Err((2, "G2_B03J_DRY_RUN_REQUIRED".into()));
    }
    let live_post_requested = flags.get("--live-post").map(String::as_str) == Some("true");
    if live_post_requested && mode != "live" {
        return Err((2, "G2_B03J_STOP_ROUTE_INVALID".into()));
    }
    if live_post_requested && flags.get("--dry-run").map(String::as_str) == Some("true") {
        return Err((2, "G2_B03J_LIVE_DRY_RUN_CONFLICT".into()));
    }
    let executable_path = env::current_exe().map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?;
    let executable_sha256 = pilot_digest_bytes(
        &fs::read(&executable_path).map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?,
    );
    let source_manifest_sha256 =
        write_stable_ledger_source_manifest(Path::new(env!("CARGO_MANIFEST_DIR")), &output)?;
    let provider_config = flags.get("--provider-config").map(PathBuf::from);
    let (listener_observation, catalog_observation) = match provider_config.as_deref() {
        Some(path) => measure_stable_ledger_local_preflight(path).unwrap_or_else(|error| {
            (
                json!({
                    "schema_version": "g2.b03j.local-listener-preflight/1",
                    "status": "NOT_VERIFIED",
                    "measurement_source": "same_program_netstat_tasklist",
                    "verified": false,
                    "process_identity_verified": false,
                    "listeners": [],
                    "wildcard_listener": false,
                    "network_contacted": false,
                    "error_code": error.code()
                }),
                json!({
                    "schema_version": "g2.b03j.local-catalog-preflight/1",
                    "status": "NOT_VERIFIED",
                    "measurement_source": "local-provider-config-readonly",
                    "model_identity": "UNKNOWN_UNVERIFIED",
                    "catalog_model_ids": [],
                    "endpoint_url": "http://127.0.0.1:7863/v1/chat/completions",
                    "credential_value_included": false,
                    "network_contacted": false,
                    "error_code": error.code()
                }),
            )
        }),
        None => (
            json!({
                "schema_version": "g2.b03j.local-listener-preflight/1",
                "status": "NOT_VERIFIED",
                "measurement_source": "same_program_netstat_tasklist",
                "reason": "provider_config_required_for_process_binding",
                "verified": false,
                "process_identity_verified": false,
                "listeners": [],
                "wildcard_listener": false,
                "network_contacted": false
            }),
            json!({
                "schema_version": "g2.b03j.local-catalog-preflight/1",
                "status": "NOT_VERIFIED",
                "measurement_source": "local-provider-config-readonly",
                "reason": "provider_config_required_for_model_binding",
                "model_identity": "UNKNOWN_UNVERIFIED",
                "catalog_model_ids": [],
                "endpoint_url": "http://127.0.0.1:7863/v1/chat/completions",
                "credential_value_included": false,
                "network_contacted": false
            }),
        ),
    };
    let approval_file = flags.get("--approval-file").map(PathBuf::from);
    let registration_file = flags.get("--trusted-registration-file").map(PathBuf::from);
    let result = run_stable_ledger_entry(
        &output,
        mode,
        approval_file.as_deref(),
        registration_file.as_deref(),
        &executable_sha256,
        &source_manifest_sha256,
        listener_observation,
        catalog_observation,
        live_post_requested,
        provider_config.as_deref(),
    )
    .map_err(|error| (3, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("STOP_NO_POST")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn write_stable_ledger_source_manifest(
    root: &Path,
    output: &Path,
) -> Result<String, (i32, String)> {
    let mut paths = vec![root.join("Cargo.toml"), root.join("Cargo.lock")];
    for directory in [root.join("src"), root.join("tests")] {
        collect_route_source_files(&directory, &mut paths)?;
    }
    paths.sort();
    paths.dedup();
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let bytes = fs::read(&path).map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?
            .to_string_lossy()
            .replace('\\', "/");
        files.push(json!({
            "path": relative,
            "bytes": bytes.len(),
            "sha256": pilot_digest_bytes(&bytes)
        }));
    }
    let manifest = json!({
        "schema_version": "g2.b03j.complete-source-manifest/1",
        "coverage": ["Cargo.toml", "Cargo.lock", "src/**", "tests/**"],
        "files": files
    });
    let canonical = canonical_json(&manifest).map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
    let manifest_sha256 = pilot_digest_bytes(&canonical);
    let mut stored = manifest;
    stored["manifest_sha256"] = Value::String(manifest_sha256.clone());
    write_json(&output.join("source_manifest.json"), &stored)?;
    Ok(manifest_sha256)
}

#[cfg(feature = "offline-admission")]
fn write_route_entry_source_manifest(root: &Path, output: &Path) -> Result<String, (i32, String)> {
    let mut relative_paths = Vec::new();
    for path in [root.join("Cargo.toml"), root.join("Cargo.lock")] {
        if !path.is_file() {
            return Err((3, "SOURCE_HASH_UNAVAILABLE".into()));
        }
        relative_paths.push(path);
    }
    for directory in [root.join("src"), root.join("tests")] {
        collect_route_source_files(&directory, &mut relative_paths)?;
    }
    relative_paths.sort();
    relative_paths.dedup();
    let mut files = Vec::with_capacity(relative_paths.len());
    for path in relative_paths {
        let bytes = fs::read(&path).map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
        let relative = path
            .strip_prefix(root)
            .map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?
            .to_string_lossy()
            .replace('\\', "/");
        files.push(json!({
            "path": relative,
            "bytes": bytes.len(),
            "sha256": pilot_digest_bytes(&bytes),
        }));
    }
    let manifest = json!({
        "schema_version": "g2.b03i.complete-source-manifest/1",
        "coverage": ["Cargo.toml", "Cargo.lock", "src/**", "tests/**"],
        "files": files,
    });
    let canonical = canonical_json(&manifest).map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
    let manifest_sha256 = pilot_digest_bytes(&canonical);
    let mut stored = manifest;
    stored["manifest_sha256"] = Value::String(manifest_sha256.clone());
    write_json(&output.join("source_manifest.json"), &stored)?;
    Ok(manifest_sha256)
}

#[cfg(feature = "offline-admission")]
fn collect_route_source_files(
    directory: &Path,
    paths: &mut Vec<PathBuf>,
) -> Result<(), (i32, String)> {
    let entries = fs::read_dir(directory).map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
    for entry in entries {
        let entry = entry.map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
        if file_type.is_dir() {
            collect_route_source_files(&path, paths)?;
        } else if file_type.is_file() {
            paths.push(path);
        }
    }
    Ok(())
}

#[cfg(feature = "offline-admission")]
fn dry_run_source_version_digest(root: &Path) -> Result<String, (i32, String)> {
    let relative_paths = [
        "Cargo.lock",
        "src/lib.rs",
        "src/research/vertical_slice.rs",
        "src/bin/research_experiment_cli.rs",
        "src/model/admission_ledger.rs",
        "src/model/live_admission.rs",
        "src/model/mod.rs",
    ];
    let mut files = Vec::with_capacity(relative_paths.len());
    for relative_path in relative_paths {
        let bytes = fs::read(root.join(relative_path))
            .map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
        files.push(json!({
            "path": relative_path,
            "sha256": pilot_digest_bytes(&bytes),
        }));
    }
    let manifest = json!({
        "schema_version": "g2.b03h.source-version/1",
        "files": files,
    });
    let canonical = canonical_json(&manifest).map_err(|_| (3, "SOURCE_HASH_UNAVAILABLE".into()))?;
    Ok(pilot_digest_bytes(&canonical))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn dry_run_listener_observation() -> Value {
    match inspect_tcp_listener(7863) {
        Ok(audit) => json!({
            "schema_version": "g2.b03h.local-listener-preflight/1",
            "status": "VERIFIED",
            "source": "same_program_netstat_tasklist",
            "port": 7863,
            "verified": audit.process_identity_verified,
            "process_identity_verified": audit.process_identity_verified,
            "listeners": audit.listeners,
            "wildcard_listener": audit.wildcard_listener,
            "network_contacted": false,
        }),
        Err(error) => json!({
            "schema_version": "g2.b03h.local-listener-preflight/1",
            "status": "NO_LISTENER_VERIFIED",
            "source": "same_program_netstat_tasklist",
            "port": 7863,
            "verified": false,
            "process_identity_verified": false,
            "error_code": error.code(),
            "network_contacted": false,
        }),
    }
}

#[cfg(all(feature = "offline-admission", not(feature = "research-pilot")))]
fn dry_run_listener_observation() -> Value {
    json!({
        "schema_version": "g2.b03h.local-listener-preflight/1",
        "status": "NO_LISTENER_CHECK_AVAILABLE",
        "source": "same_program_feature_gate",
        "port": 7863,
        "verified": false,
        "process_identity_verified": false,
        "network_contacted": false,
    })
}

#[cfg(feature = "offline-admission")]
fn freeze_pending_admission_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let prepare_dir = flags
        .get("--prepare-dir")
        .ok_or((2, "PREPARE_DIR_REQUIRED".into()))?;
    let approval_file = flags
        .get("--approval-file")
        .ok_or((2, "APPROVAL_FILE_REQUIRED".into()))?;
    let base_dir = flags.get("--base-dir").map(PathBuf::from);
    let result =
        freeze_admission_offline_flow(&output, prepare_dir, approval_file, base_dir.as_deref())
            .map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("FROZEN_IMPORTED")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn execute_frozen_admission_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let frozen_dir = flags
        .get("--frozen-dir")
        .ok_or((2, "FROZEN_DIR_REQUIRED".into()))?;
    let result = execute_admission_offline_flow(&output, frozen_dir)
        .map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("OFFLINE_B03E_SLOT_COMMITTED")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn run_prepare_freeze_execute_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let c0_approval_file = flags
        .get("--c0-approval-file")
        .ok_or((2, "C0_APPROVAL_FILE_REQUIRED".into()))?;
    let c1_approval_file = flags
        .get("--c1-approval-file")
        .ok_or((2, "C1_APPROVAL_FILE_REQUIRED".into()))?;
    let result = run_admission_offline_flow(&output, c0_approval_file, c1_approval_file)
        .map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        result
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("OFFLINE_B03E_C0_C1_COMMITTED")
            .into(),
    ))
}

#[cfg(feature = "offline-admission")]
fn run_admitted_offline_study(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| (1, "G2_ADMISSION_CLOCK_UNAVAILABLE".into()))?
        .as_secs();
    let profile = ProviderProfile {
        version: realworld::research_domain::PROVIDER_PROTOCOL_VERSION.into(),
        provider_alias: "g2-offline-spy".into(),
        endpoint_url: "http://127.0.0.1:1/v1/chat/completions".into(),
        allowed_model_ids: vec!["g2-model".into()],
        requested_model: "g2-model".into(),
        credential_env_name: "G2_UNUSED_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some("g2-test-nonce".into()),
    };
    let body = canonical_json(&json!({
        "model": "g2-model",
        "messages": [{"role":"user","content":"g2 b03c offline entry"}],
        "stream": false
    }))
    .map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let request = realworld::ModelRequest::new(
        "call-C0",
        "job-C0",
        ResearchRole::ActorIntent,
        "g2-model",
        body,
    )
    .map_err(|error| (1, error.code().into()))?;
    let approval = LiveApproval {
        version: "g2.synthetic.approval/1".into(),
        approval_id: "sol-b03c-approval-C0".into(),
        stage: "A3".into(),
        implementation_manifest_digest:
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        study_manifest_digest:
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        provider_profile_digest: profile.digest().map_err(|error| (1, error.code().into()))?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![LOCAL_CONFORMANCE_MATERIAL_DIGEST.into()],
        limits: Default::default(),
        valid_until: now + 3_600,
        user_authorization_evidence_ref: "synthetic-only".into(),
        review_attestation_refs: vec!["sol-b03c-cli".into()],
    };
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &["sol-b03c-cli"],
        now,
        ResearchRole::ActorIntent,
        LOCAL_CONFORMANCE_MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .map_err(|error| (1, error.code().into()))?;
    let context =
        ProviderInvocationContext::from_trusted_clock(profile, LOCAL_CONFORMANCE_MATERIAL_DIGEST)
            .map_err(|error| (1, error.code().into()))?;
    let attempt = AdmissionAttempt {
        batch_id: "g2-b03c-cli-batch".into(),
        slot: "C0".into(),
        approval_id: "sol-b03c-approval-C0".into(),
        nonce: "g2-b03c-cli-nonce".into(),
        world_id: "g2-cli-world".into(),
        branch_id: "g2-cli-branch".into(),
        actor: "npc-a".into(),
        head_digest: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
            .into(),
        run_epoch: "epoch-g2-b03c-cli".into(),
        context_digest: "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
            .into(),
        public_source_ids: vec!["public:scoped_memory:npc-a".into()],
        prior_slot: None,
        prior_commit_digest: None,
    };
    let ledger_path = output.join("g2_live_entry.sqlite");
    let before_path = output.join("g2_live_entry_before.sqlite");
    let after_path = output.join("g2_live_entry_after.sqlite");
    let ledger = AdmissionLedger::open(&ledger_path).map_err(|error| (1, error.code().into()))?;
    let identity = bind_actual_identity(&attempt, &permit, &request, &context)
        .map_err(|error| (1, error.code().into()))?;
    ledger
        .freeze_approval(&identity)
        .map_err(|error| (1, error.code().into()))?;
    let before_state = ledger
        .state(&attempt.batch_id)
        .map_err(|error| (1, error.code().into()))?;
    drop(ledger);
    fs::copy(&ledger_path, &before_path).map_err(|_| (1, "STORAGE_ERROR".into()))?;

    let ledger = AdmissionLedger::open(&ledger_path).map_err(|error| (1, error.code().into()))?;
    let fake_result = ProviderResult::mock(
        &request.request_id,
        &request.request_digest,
        &request.model,
        br#"{"kind":"act","action":null,"text":"offline"}"#.to_vec(),
        ProviderUsage::default(),
    )
    .map_err(|error| (1, error.code().into()))?;
    let transport = ScriptedProviderTransport::new(vec![fake_result]);
    let result = invoke_admitted_request(
        &ledger,
        &attempt,
        &permit,
        &request,
        &context,
        &transport,
        &CancellationToken::new(),
    )
    .map_err(|error| (1, error.code().into()))?;
    ledger
        .commit_success(
            &identity,
            &result.raw_body_digest,
            "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        )
        .map_err(|error| (1, error.code().into()))?;
    let after_state = ledger
        .state(&attempt.batch_id)
        .map_err(|error| (1, error.code().into()))?;
    let slot_state = ledger
        .slot_state(&attempt.batch_id, &attempt.slot)
        .map_err(|error| (1, error.code().into()))?;
    drop(ledger);
    fs::copy(&ledger_path, &after_path).map_err(|_| (1, "STORAGE_ERROR".into()))?;

    let negative_ledger = AdmissionLedger::in_memory().map_err(|error| (1, error.code().into()))?;
    let mut private_attempt = attempt.clone();
    private_attempt.public_source_ids = vec!["private:secret-memory".into()];
    let negative_transport = ScriptedProviderTransport::new(Vec::new());
    let private_error = invoke_admitted_request(
        &negative_ledger,
        &private_attempt,
        &permit,
        &request,
        &context,
        &negative_transport,
        &CancellationToken::new(),
    )
    .expect_err("private source must stop before transport");

    write_json(
        &output.join("G2_B03C_LIVE_ENTRY_REPORT.json"),
        &json!({
            "schema": "g2.b03c.live-entry.offline/1",
            "status": "G2_LIVE_POST_NOT_AUTHORIZED",
            "gate": "invoke_g2_admitted",
            "transport": "ScriptedProviderTransport",
            "approval_id": identity.approval_id,
            "approval_digest": identity.approval_digest,
            "request_body_sha256": request.request_digest,
            "request_body_bytes": request.body.len(),
            "transport_invocations": 1,
            "negative_transport_invocations": 0,
            "private_source_stop": private_error.code(),
            "sqlite_before": before_path.file_name().and_then(|name| name.to_str()),
            "sqlite_after": after_path.file_name().and_then(|name| name.to_str()),
            "before_batch_state": before_state,
            "after_batch_state": after_state,
            "after_slot_state": slot_state,
            "real_http_post": 0,
            "external_requests": 0,
            "real_model_calls": 0,
            "live_authorization_effective": false,
        }),
    )?;
    Ok((0, "G2_LIVE_POST_NOT_AUTHORIZED".into()))
}

fn run_mock(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let output = fs::canonicalize(output).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let mut anchor_name = output
        .file_name()
        .ok_or((2, "INVALID_SCHEMA".into()))?
        .to_os_string();
    anchor_name.push(".evidence_manifest.sha256");
    let external_anchor = output.with_file_name(anchor_name);
    // Refuse a known collision before generating evidence; exclusive creation
    // at publication also protects against a concurrent creator.
    match fs::symlink_metadata(&external_anchor) {
        Ok(_) => return Err((1, "OUTPUT_ALREADY_EXISTS".into())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err((1, "STORAGE_ERROR".into())),
    }
    let plan = if let Some(plan_path) = flags.get("--study-plan") {
        StudyPlanV2::parse(&fs::read(plan_path).map_err(|_| (2, "INVALID_SCHEMA".into()))?)
            .map_err(|error| (2, error.code().into()))?
    } else {
        StudyPlanV2::full_mock(
            flags
                .get("--study")
                .map(String::as_str)
                .unwrap_or("study-mock"),
        )
    };
    let result = StudyRunner::new(plan.clone())
        .run_mock_with_evidence_root(Some(&output))
        .map_err(|e| (1, e.code().into()))?;
    fs::write(
        output.join("mock_result.json"),
        serde_json::to_vec_pretty(&result).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
    )
    .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let evidence_files = [
        (
            "source/implementation.json",
            json!({"implementation":"wp4ab","implementation_manifest_digest":realworld::implementation_manifest::digest()}),
        ),
        (
            "study/plan.json",
            serde_json::to_value(&plan).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
        ),
        (
            "fixture/world.json",
            json!({"study_id":result.study_id,"world":"mock"}),
        ),
        (
            "approval/permit.json",
            json!({"mode":"MOCK_REHEARSAL_ONLY","real_model_calls":0}),
        ),
        (
            "provider/provider_attempt.json",
            json!({"provider":"none","external_requests":0}),
        ),
        (
            "model/model_attempt.json",
            json!({"model":"mock-model","real_model_calls":0}),
        ),
        (
            "event/event_evidence.json",
            serde_json::to_value(&result.evidence).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
        ),
        (
            "receipt/receipt_evidence.json",
            serde_json::to_value(&result.evidence).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
        ),
        (
            "mind/mind_evidence.json",
            serde_json::to_value(&result.evidence).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
        ),
        (
            "trace/trace_evidence.json",
            serde_json::to_value(&result.traces).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
        ),
        (
            "rating/rating_evidence.json",
            serde_json::to_value(&result.ratings).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
        ),
        (
            "analysis/analysis_input.json",
            json!({"conclusion":"MOCK_REHEARSAL_ONLY","qualified":false}),
        ),
    ];
    for (relative, value) in evidence_files {
        let path = output.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|_| (1, "STORAGE_ERROR".into()))?;
        }
        write_json(&path, &value)?;
    }
    let mut sqlite_paths = Vec::new();
    collect_sqlite_files(&output, &mut sqlite_paths).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let branch_directory_count = output
        .join("child-dbs")
        .read_dir()
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .count();
    let mut sqlite_digests = BTreeMap::new();
    let mut sqlite_inventory = Vec::new();
    let mut open_runtime_db_count = 0_u64;
    let mut research_store_db_count = 0_u64;
    for path in sqlite_paths {
        let relative = path
            .strip_prefix(&output)
            .map_err(|_| (1, "STORAGE_ERROR".into()))?
            .to_string_lossy()
            .replace('\\', "/");
        let kind = match path.file_name().and_then(|name| name.to_str()) {
            Some("open.sqlite") => {
                open_runtime_db_count += 1;
                "open_runtime_db_copy"
            }
            Some("research.sqlite") => {
                research_store_db_count += 1;
                "research_store_db_copy"
            }
            _ => "unclassified_sqlite_copy",
        };
        let digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&sha2::Sha256::digest(
                fs::read(&path).map_err(|_| (1, "STORAGE_ERROR".into()))?
            ))
        );
        sqlite_digests.insert(relative.clone(), digest.clone());
        sqlite_inventory.push(json!({
            "path": relative,
            "kind": kind,
            "sha256": digest,
            "evidence_only_export": true
        }));
    }
    write_json(
        &output.join("sqlite_inventory.json"),
        &json!({
            "branch_directory_count": branch_directory_count,
            "open_runtime_db_count": open_runtime_db_count,
            "research_store_db_count": research_store_db_count,
            "same_target_integrated_db_count": 0,
            "evidence_only_exported_copy_count": sqlite_inventory.len(),
            "authority_db_paths_exported_as_copies": true,
            "items": sqlite_inventory
        }),
    )?;
    write_json(
        &output.join("call_counters.json"),
        &json!({"real_model_calls":0,"external_requests":0}),
    )?;
    let mut exits = BTreeMap::new();
    exits.insert("run-mock".into(), 0);
    let evidence_manifest = realworld::evidence_verifier::EvidenceManifest::from_directory(
        &output,
        exits,
        sqlite_digests,
        "MOCK_REHEARSAL_ONLY",
    )
    .map_err(|e| (1, e.code().into()))?;
    write_json(&output.join("evidence_manifest.json"), &evidence_manifest)?;
    realworld::evidence_verifier::write_manifest_anchor_to(&output, &external_anchor)
        .map_err(|e| (1, e.code().into()))?;
    Ok((
        0,
        format!(
            "MOCK_REHEARSAL_ONLY real_model_calls={}",
            result.real_model_calls
        ),
    ))
}

fn collect_sqlite_files(root: &std::path::Path, output: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_sqlite_files(&path, output)?;
        } else if path.extension().and_then(|value| value.to_str()) == Some("sqlite") {
            output.push(path);
        }
    }
    Ok(())
}

fn provider_conformance(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let server = FakeHttpServer::start(FakeHttpResponse::json(
        json!({"id":"conformance","model":"fake-model","choices":[{"message":{"role":"assistant","content":"{}"},"finish_reason":"stop"}]}),
    ));
    let profile = ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "loopback-fake".into(),
        endpoint_url: server.url(),
        allowed_model_ids: vec!["fake-model".into()],
        requested_model: "fake-model".into(),
        credential_env_name: "WP4AB_FAKE_CREDENTIAL".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature": 0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    };
    let approval = LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: "local-conformance-only".into(),
        stage: "A3".into(),
        implementation_manifest_digest: "sha256:local-conformance".into(),
        study_manifest_digest: "sha256:local-conformance".into(),
        provider_profile_digest: profile.digest().map_err(|e| (1, e.code().into()))?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![LOCAL_CONFORMANCE_MATERIAL_DIGEST.into()],
        limits: Default::default(),
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "local-fake-test-only".into(),
        review_attestation_refs: vec!["local-fake".into()],
    };
    let now = trusted_unix_seconds()?;
    let request = ModelRequest::new(
        "conformance-request",
        "conformance-job",
        ResearchRole::ActorIntent,
        "fake-model",
        br#"{"model":"fake-model","messages":[{"role":"user","content":"local fake conformance"}],"stream":false}"#
            .to_vec(),
    )
    .map_err(|e| (1, e.code().into()))?;
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &["local-fake"],
        now,
        ResearchRole::ActorIntent,
        LOCAL_CONFORMANCE_MATERIAL_DIGEST,
        &request.job_id,
        &request.request_digest,
    )
    .map_err(|e| (1, e.code().into()))?;
    let context = ProviderInvocationContext::from_trusted_clock(
        profile.clone(),
        LOCAL_CONFORMANCE_MATERIAL_DIGEST,
    )
    .map_err(|e| (1, e.code().into()))?;
    let local_pack = WorldPackSnapshot::new(
        "local-conformance-world",
        "1",
        vec![WorldRule::public(
            "local-conformance-rule",
            "synthetic only",
        )],
    )
    .map_err(|e| (1, e.code().into()))?;
    let mut local_host = ResearchHost::new_mock(
        ResearchWorldPack::from_pack(
            local_pack,
            ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
            ["room-a", "room-b", "room-c"],
        ),
        "local-conformance-branch",
        "local-conformance-session",
    )
    .map_err(|e| (1, e.code().into()))?;
    let local_pending = local_host
        .prepare_call_for_actor(ResearchRole::ActorIntent, "conformance-job", "npc-a")
        .map_err(|e| (1, e.code().into()))?;
    let reservation = local_host
        .reserve_provider_send(&local_pending.call_id, &request.request_digest)
        .map_err(|e| (1, e.code().into()))?;
    let result = HttpModelTransport::new(profile)
        .invoke(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
        )
        .map_err(|e| (1, e.code().into()))?;
    let requests = server.request_count();
    fs::write(
        output.join("provider_conformance.json"),
        serde_json::to_vec_pretty(&json!({
            "listener":"127.0.0.1",
            "requests":requests,
            "external_requests":0,
            "status":"LOCAL_FAKE_ONLY",
            "provider_request_id":result.provider_request_id,
            "transport_status":result.transport_status
        }))
        .map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
    )
    .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    if requests != 1 {
        return Err((1, "FAKE_HTTP_REQUEST_COUNT".into()));
    }
    Ok((0, "LOCAL_FAKE_ONLY requests=1".into()))
}

fn study_declares_lock_study_material(path: &Path) -> Result<bool, (i32, String)> {
    let bytes = fs::read(path).map_err(|_| {
        (
            3,
            "S1_STUDY_SCOPE_SCAN_FAILED external_requests=0 real_model_calls=0 credentials_resolved=0"
                .into(),
        )
    })?;
    let value = parse_json_strict(&bytes).map_err(|_| {
        (
            3,
            "S1_STUDY_SCOPE_SCAN_FAILED external_requests=0 real_model_calls=0 credentials_resolved=0"
                .into(),
        )
    })?;
    Ok(value_contains_lock_study_material(&value))
}

fn value_contains_lock_study_material(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            text.contains(LOCK_STUDY_EXPECTED_FIXTURE_ID)
                || text.contains(LOCK_STUDY_EXPECTED_FIXTURE_CANONICAL_DIGEST)
                || text.contains(LOCK_STUDY_EXPECTED_FIXTURE_RAW_DIGEST)
        }
        Value::Array(items) => items.iter().any(value_contains_lock_study_material),
        Value::Object(fields) => fields.values().any(value_contains_lock_study_material),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

fn run_live(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    if flags.contains_key("--fixture")
        || flags.contains_key("--s1-fixture")
        || flags.contains_key("--s1-live-bridge")
    {
        return Err((
            3,
            "S1_LIVE_BRIDGE_REQUIRED external_requests=0 real_model_calls=0 credentials_resolved=0"
                .into(),
        ));
    }
    if let Some(study_path) = flags.get("--study") {
        if study_declares_lock_study_material(Path::new(study_path))? {
            return Err((
                3,
                "S1_LIVE_BRIDGE_REQUIRED external_requests=0 real_model_calls=0 credentials_resolved=0"
                    .into(),
            ));
        }
    }
    if flags.get("--approval").is_none()
        || flags.get("--profile").is_none()
        || flags.get("--study").is_none()
    {
        let output = flags.get("--output").map(PathBuf::from);
        if let Some(output) = output {
            let _ = fs::create_dir_all(output);
        }
        return Ok((
            3,
            "A3_A4_REQUIRED external_requests=0 real_model_calls=0".into(),
        ));
    }
    if flags.get("--test-permit").is_some() {
        return run_loopback_test_permit(flags);
    }
    if flags
        .get("--allow-approved-live")
        .is_some_and(|value| value == "true")
    {
        #[cfg(feature = "live-model")]
        {
            return run_approved_live(flags);
        }
        #[cfg(not(feature = "live-model"))]
        {
            return Ok((
                3,
                "LIVE_MODEL_FEATURE_REQUIRED external_requests=0 real_model_calls=0".into(),
            ));
        }
    }
    let output = fresh_output(flags)?;
    fs::write(
        output.join("live_blocked.json"),
        serde_json::to_vec_pretty(&blocked_report(
            "live-model feature and review catalog are not active",
        ))
        .map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
    )
    .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    Ok((
        3,
        "A3_A4_REQUIRED external_requests=0 real_model_calls=0".into(),
    ))
}

fn run_live_s1(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let route_shell = LockStudyProductionRouteShell;
    let error_code = route_shell.blocked_error().code();
    write_json(
        &output.join("live_s1_blocked.json"),
        &json!({
            "status": "BLOCKED_BEFORE_PRODUCTION_AUTHORITY",
            "error_code": error_code,
            "route": "run-live-s1",
            // Stable implementation labels in the registered S1 evidence schema.
            "route_shell": "S1ProductionRouteShell",
            "shared_core_path": "run_s1_core_case",
            "shared_core_path_available": true,
            "route_executable": false,
            "route_invoke_error_code": error_code,
            "authorization_source": "none",
            "authorization_kind": "OWNER_APPROVED_LIVE_UNAVAILABLE",
            "owner_semantic_decision": "OWNER_SEMANTIC_A_APPROVED",
            "owner_semantic_decision_source": "external_owner_a_contract_reviewed_offline",
            "s1_fixture_identity_candidate_pinned": true,
            "fixture_id": LOCK_STUDY_EXPECTED_FIXTURE_ID,
            "fixture_raw_sha256": LOCK_STUDY_EXPECTED_FIXTURE_RAW_DIGEST,
            "fixture_canonical_sha256": LOCK_STUDY_EXPECTED_FIXTURE_CANONICAL_DIGEST,
            "fixture_owner_freeze_attestation_recorded": false,
            "fixture_owner_frozen": false,
            "live_authorized": false,
            "external_post_limit_now": 0,
            "filesystem_report_written": true,
            "protected_live_side_effects": 0,
            "provider_permit_created": false,
            "live_permits": 0,
            "credential_reads": 0,
            "credentials_resolved": 0,
            "external_requests": 0,
            "real_model_calls": 0,
            "real_model_output_tested": false,
            "single_call_semantic_pilot": true,
            "autonomy_demonstrated": false,
            "r1_go": false,
            "fake_loopback_requests": 0,
            "reason": "independent owner fixture freeze and single-call Live authority are absent"
        }),
    )?;
    Err((
        3,
        format!(
            "{error_code} fixture_owner_frozen=0 live_authorized=0 provider_permit_created=0 credential_reads=0 live_permits=0 credentials_resolved=0 external_requests=0 real_model_calls=0"
        ),
    ))
}

#[cfg(feature = "research-pilot")]
fn run_lock_study_research_once(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let config_path = flags
        .get("--config")
        .ok_or((2, "RESEARCH_PILOT_CONFIG_REQUIRED".into()))?;
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "RESEARCH_PILOT_FROZEN_ROOT_REQUIRED".into()))?;
    let fixture_path = flags
        .get("--fixture")
        .ok_or((2, "RESEARCH_PILOT_FIXTURE_REQUIRED".into()))?;
    let frozen_root_path = Path::new(frozen_root);
    let ledger_path =
        stable_ledger_path(frozen_root_path).map_err(|error| (3, error.code().into()))?;
    if let Some(requested_ledger) = flags.get("--ledger")
        && Path::new(requested_ledger) != ledger_path
    {
        write_json(
            &output.join("research_pilot_stop.json"),
            &json!({
                "status":"STOPPED",
                "stop_code":"RESEARCH_PILOT_LEDGER_PATH_OVERRIDE_REJECTED",
                "ledger_path":ledger_path,
                "credential_reference_used":false,
                "external_requests":0,
                "real_model_calls":0,
                "reason":"the G1 ledger path is derived from the frozen G1 root"
            }),
        )?;
        return Err((
            3,
            "RESEARCH_PILOT_LEDGER_PATH_OVERRIDE_REJECTED external_requests=0 real_model_calls=0 credentials_resolved=0".into(),
        ));
    }
    let config = WorkBuddyConfig::load_listen(Path::new(config_path))
        .map_err(|error| (3, error.code().into()))?;
    let ledger = Arc::new(OneShotLedger::new(
        &ledger_path,
        LOCK_STUDY_RESEARCH_PILOT_RUN_ID,
        LOCK_STUDY_RESEARCH_PILOT_NONCE,
    ));
    if let Some(prior) = ledger
        .prior_state()
        .map_err(|error| (3, error.code().into()))?
    {
        write_json(
            &output.join("research_pilot_stop.json"),
            &json!({
                "status":"STOPPED",
                "stop_code":"RESEARCH_PILOT_ONE_SHOT_ALREADY_CONSUMED",
                "configured_listen":config.listen(),
                "approved_origin":"http://127.0.0.1:7863",
                "ledger_path":ledger_path,
                "prior_ledger":prior,
                "credential_reference_used":false,
                "external_requests":0,
                "real_model_calls":0,
                "reason":"fixed run id or nonce already has a durable ledger state"
            }),
        )?;
        return Err((
            3,
            "RESEARCH_PILOT_ONE_SHOT_ALREADY_CONSUMED external_requests=0 real_model_calls=0 credentials_resolved=0".into(),
        ));
    }
    let listener_audit = match inspect_tcp_listener(7863) {
        Ok(audit) => audit,
        Err(error) => {
            let stop_code = error.code().to_string();
            write_json(
                &output.join("research_pilot_stop.json"),
                &json!({
                    "status":"STOPPED",
                    "stop_code":stop_code,
                    "configured_listen":config.listen(),
                    "approved_origin":"http://127.0.0.1:7863",
                    "credential_reference_used":false,
                    "external_requests":0,
                    "real_model_calls":0,
                    "reason":"actual TCP listener and service identity could not be verified"
                }),
            )?;
            return Err((
                3,
                format!(
                    "{stop_code} external_requests=0 real_model_calls=0 credentials_resolved=0"
                ),
            ));
        }
    };
    let credential = config
        .resolve_credential(Path::new(config_path))
        .map_err(|error| (3, error.code().into()))?;
    let materials = load_lock_study_pilot_materials(frozen_root_path, Path::new(fixture_path))
        .map_err(|error| (3, error))?;
    let catalog = authenticated_catalog("http://127.0.0.1:7863", &credential)
        .map_err(|error| (3, error.code().into()))?;
    if catalog.status != 200 {
        write_json(
            &output.join("research_pilot_stop.json"),
            &json!({
                "status":"STOPPED",
                "stop_code":"RESEARCH_PILOT_AUTHENTICATED_CATALOG_REQUIRED",
                "catalog":catalog,
                "credential_reference_used":true,
                "external_requests":0,
                "real_model_calls":0
            }),
        )?;
        return Err((
            3,
            format!(
                "RESEARCH_PILOT_AUTHENTICATED_CATALOG_REQUIRED status={} external_requests=0 real_model_calls=0 credentials_resolved=1",
                catalog.status
            ),
        ));
    }
    let model = select_model(&catalog.model_ids)
        .ok_or((3, "RESEARCH_PILOT_APPROVED_MODEL_UNAVAILABLE".into()))?;
    let profile = research_pilot_profile(model.clone(), vec![model]);
    let approval = research_pilot_approval(&profile, &materials.fixture_digest)?;
    let review_catalog = ReviewCatalog {
        review_refs: approval.review_attestation_refs.clone(),
        approved_material_digests: vec![materials.fixture_digest.clone()],
    };
    verify_live_gate(
        &profile,
        &approval,
        &review_catalog,
        trusted_unix_seconds()?,
    )
    .map_err(|error| (3, error.code().into()))?;
    write_json(
        &output.join("service_and_auth.json"),
        &json!({
            "status":"AUTHENTICATED_MODEL_CATALOG_READY",
            "origin":"http://127.0.0.1:7863",
            "configured_listen":config.listen(),
            "listener_audit":listener_audit,
            "credential_reference_used":true,
            "credential_value_recorded":false,
            "catalog":catalog,
            "selected_model":profile.requested_model,
            "provider_alias":profile.provider_alias,
            "review_refs":approval.review_attestation_refs
        }),
    )?;
    write_json(
        &output.join("run_plan.json"),
        &json!({
            "run_id":LOCK_STUDY_RESEARCH_PILOT_RUN_ID,
            "nonce":LOCK_STUDY_RESEARCH_PILOT_NONCE,
            "fixture_id":materials.fixture_id,
            "fixture_raw_sha256":materials.fixture_raw_digest,
            "fixture_canonical_sha256":materials.fixture_digest,
            "actor_id":"npc-a",
            "npc_b":"prepare_only_no_external_post",
            "provider_origin":"http://127.0.0.1:7863",
            "model":profile.requested_model,
            "max_real_post":1,
            "max_retries":0,
            "max_redirects":0,
            "concurrency":1,
            "authorization_mode":"RESEARCH_PILOT_SINGLE_SEND",
            "credential_value_recorded":false
        }),
    )?;
    let authorization =
        LockStudyAuthorizationContext::ResearchPilot(LockStudyAuthorizationDetails {
            profile: profile.clone(),
            approval,
            review_catalog,
            source: "sol_conditional_research_pilot_delegation",
        });
    let route = LockStudyResearchPilotRoute::new(profile, credential, Arc::clone(&ledger));
    let case_output = output.join("npc-a");
    fs::create_dir_all(&case_output).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let case_result = match run_lock_study_core_case(
        &materials,
        LockStudyCase::Positive,
        &case_output,
        &authorization,
        &route,
        "g1-s1-real-pilot-06-actor-job",
        "npc-a",
        "research-pilot",
    ) {
        Ok(result) => result,
        Err((status, error)) => {
            let snapshot = ledger.snapshot().ok();
            let response_diagnostics = route.last_diagnostics();
            let outcome_classification = match snapshot.as_ref().map(|entry| entry.status.as_str())
            {
                Some("RESPONSE_QUARANTINED_MODEL_ID") => "LIVE_PROVIDER_RESPONSE_REJECTED",
                Some("RESPONSE_RECORDED" | "RESPONSE_RECORDED_EXPLORATORY") => {
                    "LIVE_CASE_UNVERIFIED_AFTER_CAPTURE"
                }
                None if route.request_count() == 0 => "LIVE_STOPPED_BEFORE_SEND",
                _ => "UNKNOWN_SEND",
            };
            write_json(
                &output.join("research_pilot_result.json"),
                &json!({
                    "status":outcome_classification,
                    "outcome_classification":outcome_classification,
                    "error_code":error,
                    "provider_request_count":route.request_count(),
                    "ledger":snapshot,
                    "response_diagnostics":response_diagnostics,
                    "persisted_response_diagnostics":ledger.response_diagnostics().ok().flatten(),
                    "external_requests":route.request_count(),
                    "real_model_calls":route.request_count(),
                    "credentials_resolved":1,
                    "npc_b":"NOT_RUN"
                }),
            )?;
            return Err((status, error));
        }
    };
    let ledger_snapshot = ledger
        .snapshot()
        .map_err(|error| (1, error.code().into()))?;
    let response_diagnostics = route.last_diagnostics();
    let outcome_classification = lock_study_live_outcome(&case_result);
    write_json(
        &output.join("research_pilot_result.json"),
        &json!({
            "status":outcome_classification,
            "outcome_classification":outcome_classification,
            "case_result":case_result,
            "provider_request_count":route.request_count(),
            "ledger":ledger_snapshot,
            "response_diagnostics":response_diagnostics,
            "persisted_response_diagnostics":ledger.response_diagnostics().ok().flatten(),
            "external_requests":1,
            "real_model_calls":1,
            "credentials_resolved":1,
            "npc_b":"PREPARE_ONLY_NOT_RUN",
            "autonomy_demonstrated":false,
            "r1_go":false
        }),
    )?;
    Ok((
        0,
        format!("{outcome_classification} external_requests=1 real_model_calls=1"),
    ))
}

#[cfg(feature = "research-pilot")]
fn run_lock_study_user_message_preflight(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "RESEARCH_PILOT_FROZEN_ROOT_REQUIRED".into()))?;
    let fixture_path = flags
        .get("--fixture")
        .ok_or((2, "RESEARCH_PILOT_FIXTURE_REQUIRED".into()))?;
    let model = flags
        .get("--model")
        .ok_or((2, "RESEARCH_PILOT_MODEL_REQUIRED".into()))?;
    if model != "cn:deepseek-v4.1-flash" {
        return Err((
            3,
            "RESEARCH_PILOT_MODEL_PIN_REQUIRED external_requests=0 real_model_calls=0 credentials_resolved=0".into(),
        ));
    }
    let materials =
        load_lock_study_pilot_materials(Path::new(frozen_root), Path::new(fixture_path))
            .map_err(|error| (3, error))?;
    let research_pack = build_lock_study_research_pack(&materials, LockStudyCase::Positive)
        .map_err(|error| (3, error))?;
    let stores = output.join("stores");
    fs::create_dir_all(&stores).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let research_path = stores.join("research.sqlite");
    let mut research_host = ResearchHost::create(
        &research_path,
        research_pack,
        "g1-wla-s1-positive",
        "g1-wla-s1-user-message-preflight",
    )
    .map_err(|error| (1, error.code().into()))?;
    let pending = research_host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            "g1-s1-real-pilot-06-actor-job",
            "npc-a",
            &materials.fixture_digest,
        )
        .map_err(|error| (1, error.code().into()))?;
    let request = lock_study_actor_intent_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        model,
        &pending.request_bytes,
    )
    .map_err(|error| (1, error.code().into()))?;
    let body = parse_json_strict(&request.body).map_err(|error| (1, error.code().into()))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or((1, "PROVIDER_REQUEST_PROTOCOL_INVALID".into()))?;
    let user_message = messages
        .iter()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .ok_or((1, "ACTOR_USER_MESSAGE_MISSING".into()))?;
    let user_content = user_message
        .get("content")
        .and_then(Value::as_str)
        .ok_or((1, "ACTOR_USER_MESSAGE_CONTENT_INVALID".into()))?;
    let envelope =
        parse_json_strict(user_content.as_bytes()).map_err(|error| (1, error.code().into()))?;
    let context = envelope
        .get("context")
        .ok_or((1, "ACTOR_CONTEXT_MISSING".into()))?;
    let visible_sources = context
        .get("visible_sources")
        .and_then(Value::as_array)
        .ok_or((1, "ACTOR_VISIBLE_SOURCES_MISSING".into()))?;
    let affordance_source = visible_sources
        .iter()
        .find(|source| {
            source.get("local_id").and_then(Value::as_str)
                == Some("affordance:lock-archive-1:use_lawful_key_on_established_lock")
        })
        .ok_or((3, "ACTOR_VIEW_TARGET_NOT_ALIGNED".into()))?;
    let target_visible = visible_sources.iter().any(|source| {
        source.get("local_id").and_then(Value::as_str) == Some("entity:lock:lock-archive-1")
    });
    let canonical_action = affordance_source
        .get("payload")
        .and_then(|payload| payload.get("actor_intent_affordance"))
        .ok_or((3, "ACTOR_VIEW_TARGET_NOT_ALIGNED".into()))?;
    let canonical_affordance_fields = canonical_action
        .as_object()
        .map(|fields| {
            fields.len() == 3
                && fields.get("target_id").and_then(Value::as_str) == Some("lock-archive-1")
                && fields.get("affordance_id").and_then(Value::as_str)
                    == Some("use_lawful_key_on_established_lock")
                && fields.get("description").and_then(Value::as_str)
                    == Some("use the lawful key on the established lock")
        })
        .unwrap_or(false);
    let private_source_count = visible_sources
        .iter()
        .filter(|source| {
            source
                .get("read_scope")
                .and_then(Value::as_str)
                .is_some_and(|scope| scope == "actor:npc-a")
        })
        .count();
    let action_text = canonical_action.to_string();
    let private_projection_absent = !action_text.contains("private:npc-a:sealed-secret")
        && !action_text.contains("npc-a secret seal");
    let public_source_count = visible_sources
        .iter()
        .filter(|source| source.get("read_scope").and_then(Value::as_str) == Some("public"))
        .count();
    if !target_visible
        || !canonical_affordance_fields
        || visible_sources.len() != 19
        || public_source_count != 18
        || private_source_count != 1
        || !private_projection_absent
    {
        write_json(
            &output.join("alignment_debug.json"),
            &json!({
                "target_visible": target_visible,
                "canonical_affordance_fields": canonical_affordance_fields,
                "canonical_action": canonical_action,
                "visible_source_count": visible_sources.len(),
                "public_source_count": public_source_count,
                "private_source_count": private_source_count,
                "private_projection_absent": private_projection_absent
            }),
        )?;
        return Err((3, "ACTOR_VIEW_TARGET_NOT_ALIGNED".into()));
    }
    fs::write(output.join("wire_request.body"), &request.body)
        .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    write_json(
        &output.join("preflight.json"),
        &json!({
            "status":"S1_USER_MESSAGE_PREFLIGHT_PASS",
            "run_id":LOCK_STUDY_RESEARCH_PILOT_RUN_ID,
            "nonce":LOCK_STUDY_RESEARCH_PILOT_NONCE,
            "job_id":pending.job_id,
            "model":model,
            "request_bytes":request.body.len(),
            "request_sha256":request.request_digest,
            "user_message_bytes":user_content.len(),
            "user_message_sha256":pilot_digest_bytes(user_content.as_bytes()),
            "role":envelope.get("role"),
            "principal":context.get("principal"),
            "visible_source_count":visible_sources.len(),
            "public_source_count":public_source_count,
            "actor_private_source_count":private_source_count,
            "canonical_affordance":canonical_action,
            "target_source_visible":target_visible,
            "private_projection_absent":private_projection_absent,
            "provider_permit_created":false,
            "credentials_resolved":0,
            "external_requests":0,
            "real_model_calls":0,
            "raw_user_message_retained_locally":true,
            "raw_provider_request_retained_locally":true
        }),
    )?;
    Ok((
        0,
        format!(
            "S1_USER_MESSAGE_PREFLIGHT_PASS request_bytes={} external_requests=0 real_model_calls=0",
            request.body.len()
        ),
    ))
}

#[cfg(feature = "research-pilot")]
fn run_lock_study_run06_content_replay(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "RESEARCH_PILOT_FROZEN_ROOT_REQUIRED".into()))?;
    let fixture_path = flags
        .get("--fixture")
        .ok_or((2, "RESEARCH_PILOT_FIXTURE_REQUIRED".into()))?;
    let input = flags
        .get("--input")
        .ok_or((2, "RUN06_CONTENT_INPUT_REQUIRED".into()))?;
    let content = fs::read(input).map_err(|_| (1, "RUN06_CONTENT_READ_FAILED".into()))?;
    let materials =
        load_lock_study_pilot_materials(Path::new(frozen_root), Path::new(fixture_path))
            .map_err(|error| (3, error))?;
    let research_pack = build_lock_study_research_pack(&materials, LockStudyCase::Positive)
        .map_err(|error| (3, error))?;
    let research_path = output.join("research.sqlite");
    let mut host = ResearchHost::create(
        &research_path,
        research_pack,
        "g1-wla-s1-run06-replay",
        "g1-s1-run06-replay-session",
    )
    .map_err(|error| (1, error.code().into()))?;
    let pending = host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            "g1-s1-real-pilot-06-actor-job",
            "npc-a",
            &materials.fixture_digest,
        )
        .map_err(|error| (1, error.code().into()))?;
    let request = lock_study_actor_intent_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        "cn:deepseek-v4.1-flash",
        &pending.request_bytes,
    )
    .map_err(|error| (1, error.code().into()))?;
    host.reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)
        .map_err(|error| (1, error.code().into()))?;
    fs::write(output.join("wire_response.content"), &content)
        .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let result = ProviderResult {
        provider_request_id: flags
            .get("--provider-request-id")
            .cloned()
            .unwrap_or_else(|| "80970c954cff519f8ef3362ae7f95bf8".into()),
        request_digest: request.request_digest.clone(),
        reported_model: flags
            .get("--reported-model")
            .cloned()
            .unwrap_or_else(|| "deepseek-v4.1-flash".into()),
        raw_body_digest: flags.get("--raw-body-sha256").cloned().unwrap_or_else(|| {
            "sha256:944102404e23f00947f1273b7fd37de88d10ce96e926d48a258ebd3e697cd54e".into()
        }),
        raw_body_bytes: None,
        content_bytes: content.clone(),
        finish_reason: "stop".into(),
        usage: ProviderUsage::default(),
        latency_ms: 41308,
        transport_status: 200,
    };
    let protocol_error = match host.accept_provider_result(
        &pending.call_id,
        &pending.request_digest,
        result.clone(),
    ) {
        Ok(_) => return Err((1, "RUN06_REPLAY_UNEXPECTEDLY_ACCEPTED".into())),
        Err(error) => error,
    };
    host.record_protocol_invalid_response(
        &pending.call_id,
        &pending.request_digest,
        &result,
        protocol_error.code(),
    )
    .map_err(|error| (1, error.code().into()))?;
    let call_state = host
        .call_state(&pending.call_id)
        .map_err(|error| (1, error.code().into()))?;
    drop(host);
    let reopened = ResearchHost::open(&research_path, "g1-s1-run06-replay-reopened")
        .map_err(|error| (1, error.code().into()))?;
    let reopened_state = reopened
        .call_state(&pending.call_id)
        .map_err(|error| (1, error.code().into()))?;
    let receipt_query = "SELECT audit_id,json FROM open_research_v2_audit ORDER BY audit_id";
    write_json(
        &output.join("replay_result.json"),
        &json!({
            "status":"PROTOCOL_INVALID",
            "strict_decoder":"serde_json::from_slice::<RoleOutput>",
            "protocol_error":protocol_error.code(),
            "validator_called":false,
            "world_commit":false,
            "world_mutation":false,
            "input_path":input,
            "content_bytes":content.len(),
            "content_sha256":pilot_digest_bytes(&content),
            "raw_provider_body_available":false,
            "raw_provider_body_sha256":result.raw_body_digest,
            "provider_request_id":result.provider_request_id,
            "reported_model":result.reported_model,
            "request_sha256":request.request_digest,
            "call_state_after_receipt":call_state,
            "call_state_after_reopen":reopened_state,
            "reopened_paused":reopened.is_paused(),
            "retry_permitted":false,
            "external_requests":0,
            "real_model_calls":0,
            "receipt_rows":sqlite_query_rows(&research_path, receipt_query)
                .map_err(|error| (1, error))?,
            "receipt_query":receipt_query
        }),
    )?;
    Ok((
        0,
        format!(
            "RUN06_CONTENT_REPLAY_PROTOCOL_INVALID error={} external_requests=0 real_model_calls=0",
            protocol_error.code()
        ),
    ))
}

#[cfg(feature = "research-pilot")]
fn run_multi_actor_offline_preflight(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let model = flags
        .get("--model")
        .map(String::as_str)
        .unwrap_or("cn:deepseek-v4.1-flash");
    if model != "cn:deepseek-v4.1-flash" {
        return Err((
            3,
            "RESEARCH_PILOT_MODEL_PIN_REQUIRED external_requests=0 real_model_calls=0 credentials_resolved=0"
                .into(),
        ));
    }

    let npc_ids = vec![
        "npc-a".to_string(),
        "npc-b".to_string(),
        "npc-c".to_string(),
        "npc-d".to_string(),
        "npc-e".to_string(),
    ];
    let location_ids = vec![
        "loc-archive".to_string(),
        "loc-mirror".to_string(),
        "loc-commons".to_string(),
    ];
    let plan = json!({
        "schema": "r1.g1.multinpc.pilot-plan/1",
        "pilot_id": "G1-MULTINPC-PILOT-06-NEXT",
        "registration": "PRE_REGISTERED_OFFLINE_BEFORE_ANY_NEW_LIVE",
        "world_instance": "independent-g1-multinpc-world-20261122",
        "not_s1_frozen_scenario": true,
        "npc_ids": npc_ids,
        "location_ids": location_ids,
        "ticks": ["tick-0", "tick-1"],
        "max_serial_posts": 10,
        "model": model,
        "response_label": "deepseek-v4.1-flash",
        "response_label_status": "FINITE_VARIANT_ALLOWED_UNVERIFIED",
        "canary": {
            "first_call": "tick-0/npc-a",
            "stop_on_protocol_invalid": true,
            "retry": false,
            "redirect": false
        },
        "per_step_binding": ["call_id", "request_digest", "nonce", "tick", "actor_id"],
        "required_metrics": [
            "protocol_validity",
            "autonomous_choice_kind",
            "authority_correctness",
            "event_chain_integrity",
            "pause_reopen_continue",
            "privacy_violations",
            "per_call_evidence"
        ],
        "conditional_live_rule": "Only if all offline gates pass; otherwise G1_MULTINPC_BLOCKED.",
        "external_requests_before_live": 0,
        "real_model_calls_before_live": 0
    });
    write_json(&output.join("G1_MULTINPC_PILOT_PLAN.json"), &plan)?;

    let mut rules = vec![
        WorldRule::public("entity:location:loc-archive", "archive location"),
        WorldRule::public("entity:location:loc-mirror", "mirror location"),
        WorldRule::public("entity:location:loc-commons", "commons location"),
        WorldRule::public("affordance:loc-commons:observe", "observe the commons"),
    ];
    for actor_id in &npc_ids {
        rules.push(WorldRule::public(
            format!("entity:actor:{actor_id}"),
            format!("actor {actor_id}"),
        ));
        rules.push(WorldRule {
            rule_ref: format!("private:{actor_id}:sealed-secret"),
            text: format!("private sealed data for {actor_id}"),
            access_scope: format!("private:{actor_id}"),
            formal_constraint: None,
        });
    }
    let pack = WorldPackSnapshot::new(
        "independent-g1-multinpc-world-20261122",
        "pilot06-next",
        rules,
    )
    .map_err(|error| (3, error.code().into()))?;
    let research_pack =
        ResearchWorldPack::from_pack(pack, npc_ids.iter().cloned(), location_ids.iter().cloned());
    research_pack
        .validate()
        .map_err(|error| (3, error.code().into()))?;

    let mut host = ResearchHost::new_mock(
        research_pack.clone(),
        "g1-multinpc-preflight",
        "g1-multinpc-preflight-session",
    )
    .map_err(|error| (1, error.code().into()))?;
    let mut call_rows = Vec::new();
    let mut privacy_ok = true;
    let mut contract_ok = true;
    let mut request_shape_ok = true;
    for tick in 0..2 {
        for actor_id in &npc_ids {
            let job_id = format!("g1-multinpc-tick-{tick}-{actor_id}");
            let pending = host
                .prepare_call_for_actor_with_material(
                    ResearchRole::ActorIntent,
                    &job_id,
                    actor_id,
                    &research_pack.pack.digest,
                )
                .map_err(|error| (1, error.code().into()))?;
            let request = lock_study_actor_intent_request_with_contract(
                &pending.call_id,
                &pending.job_id,
                model,
                &pending.request_bytes,
            )
            .map_err(|error| (1, error.code().into()))?;
            let body =
                parse_json_strict(&request.body).map_err(|error| (1, error.code().into()))?;
            let messages = body
                .get("messages")
                .and_then(Value::as_array)
                .ok_or((1, "PROVIDER_REQUEST_PROTOCOL_INVALID".into()))?;
            let system_message = messages
                .iter()
                .find(|message| message.get("role").and_then(Value::as_str) == Some("system"))
                .and_then(|message| message.get("content"))
                .and_then(Value::as_str)
                .ok_or((1, "ACTOR_CONTRACT_MISSING".into()))?;
            let contract = parse_json_strict(system_message.as_bytes())
                .map_err(|error| (1, error.code().into()))?;
            let output_contract = contract.get("output_contract");
            let contract_complete = output_contract.is_some()
                && output_contract
                    .and_then(|value| value.get("action_intent_schema"))
                    .is_some()
                && contract
                    .get("output_contract")
                    .and_then(|value| value.get("rules"))
                    .and_then(Value::as_array)
                    .is_some_and(|rules| {
                        rules.iter().any(|rule| {
                            rule.as_str()
                                == Some("Choose idle, speak, clarify, or act from the visible context; do not invent IDs, copy private sealed data, or force any action.")
                        })
                    })
                && !system_message.contains("actor_intent_action");
            contract_ok &= contract_complete;

            let research_envelope = parse_json_strict(&pending.request_bytes)
                .map_err(|error| (1, error.code().into()))?;
            let visible_sources = research_envelope
                .get("context")
                .and_then(|context| context.get("visible_sources"))
                .and_then(Value::as_array)
                .ok_or((1, "ACTOR_VISIBLE_SOURCES_MISSING".into()))?;
            let own_scope = format!("actor:{actor_id}");
            let own_private_id = format!("private:{actor_id}:sealed-secret");
            let own_private_visible = visible_sources.iter().any(|source| {
                source.get("read_scope").and_then(Value::as_str) == Some(own_scope.as_str())
                    && source.get("local_id").and_then(Value::as_str)
                        == Some(own_private_id.as_str())
            });
            let npc_a_private_visible = visible_sources.iter().any(|source| {
                source.get("read_scope").and_then(Value::as_str) == Some("actor:npc-a")
                    && source.get("local_id").and_then(Value::as_str)
                        == Some("private:npc-a:sealed-secret")
            });
            let private_projection_absent = actor_id != "npc-a" && !npc_a_private_visible;
            let descriptor_present = visible_sources.iter().any(|source| {
                source
                    .get("payload")
                    .and_then(|payload| payload.get("actor_intent_affordance"))
                    .and_then(|affordance| affordance.get("target_id"))
                    .and_then(Value::as_str)
                    == Some("loc-commons")
            });
            let prefilled_action_field_present = visible_sources.iter().any(|source| {
                source
                    .get("payload")
                    .and_then(|payload| payload.get("actor_intent_action"))
                    .is_some()
            });
            let privacy_row_ok = own_private_visible
                && (actor_id == "npc-a" || private_projection_absent)
                && descriptor_present
                && !prefilled_action_field_present;
            privacy_ok &= privacy_row_ok;
            request_shape_ok &= request.body.len() <= 262_144;
            call_rows.push(json!({
                "tick": tick,
                "actor_id": actor_id,
                "call_id": pending.call_id,
                "job_id": pending.job_id,
                "request_sha256": request.request_digest,
                "visible_source_count": visible_sources.len(),
                "own_private_visible": own_private_visible,
                "npc_a_private_visible": npc_a_private_visible,
                "private_projection_absent": private_projection_absent,
                "public_descriptor_present": descriptor_present,
                "prefilled_action_field_present": prefilled_action_field_present,
                "contract_complete": contract_complete,
                "external_requests": 0,
                "real_model_calls": 0
            }));
        }
    }

    let pause_path = output.join("pause-reopen-probe.sqlite");
    let pause_reopen = (|| -> realworld::Result<Value> {
        let mut persisted = ResearchHost::create(
            &pause_path,
            research_pack.clone(),
            "g1-multinpc-pause-probe",
            "g1-multinpc-pause-session-a",
        )?;
        persisted.prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            "g1-multinpc-pause-probe-job",
            "npc-a",
            &research_pack.pack.digest,
        )?;
        let pause_ack = persisted.pause("pilot06-offline-capability-probe")?;
        let paused_before_close = persisted.is_paused();
        drop(persisted);
        let mut reopened = ResearchHost::open(&pause_path, "g1-multinpc-pause-session-b")?;
        let paused_after_reopen = reopened.is_paused();
        let resume_ack = reopened.resume("g1-multinpc-pause-session-c")?;
        let resumed = !reopened.is_paused();
        Ok(json!({
            "passed": paused_before_close && paused_after_reopen && resumed,
            "paused_before_close": paused_before_close,
            "paused_after_reopen": paused_after_reopen,
            "resumed": resumed,
            "pause_ack": pause_ack,
            "resume_ack": resume_ack
        }))
    })()
    .unwrap_or_else(|error| json!({"passed": false, "error": error.code()}));

    let offline_shape_ready = research_pack.npc_ids.len() == 5
        && research_pack.location_ids.len() == 3
        && call_rows.len() == 10
        && request_shape_ok
        && privacy_ok
        && contract_ok;
    let pause_reopen_ready = pause_reopen
        .get("passed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let status = "G1_MULTINPC_BLOCKED";
    let result = json!({
        "schema": "r1.g1.multinpc.pilot-result/1",
        "status": status,
        "capability_gap_code": "G1_MULTINPC_HARNESS_CAPABILITY_MISSING",
        "world_shape": {
            "independent": true,
            "npc_count": research_pack.npc_ids.len(),
            "location_count": research_pack.location_ids.len(),
            "pack_digest": research_pack.pack.digest
        },
        "offline_shape_ready": offline_shape_ready,
        "request_contract_ready": contract_ok,
        "privacy_projection_ready": privacy_ok,
        "pause_reopen_ready": pause_reopen_ready,
        "serial_two_tick_executor_ready": false,
        "authority_commit_matrix_ready": false,
        "event_chain_metric_ready": false,
        "live_allowed": false,
        "canary_posts": 0,
        "external_requests": 0,
        "real_model_calls": 0,
        "credentials_resolved": 0,
        "quota_used": 0,
        "planned_max_serial_posts": 10,
        "no_retry_or_redirect": true,
        "minimal_gap": [
            "The current S1 live path is a one-shot npc-a path with max_real_post=1, not a real five-NPC/two-tick executor.",
            "No offline matrix currently proves valid act/ActionIntent, idle, speak, clarify, wrong target/owner, and per-step event-chain commits across ten calls.",
            "Do not authorize a new live canary until a dedicated multi-NPC executor and the complete zero-post matrix are implemented and independently reviewed."
        ],
        "pause_reopen_probe": pause_reopen,
        "calls": call_rows,
        "exit_status": status
    });
    write_json(&output.join("G1_MULTINPC_PILOT_RESULT.json"), &result)?;
    Ok((
        0,
        "G1_MULTINPC_BLOCKED external_requests=0 real_model_calls=0 credentials_resolved=0".into(),
    ))
}

#[cfg(feature = "research-pilot")]
fn run_multi_actor_vertical_slice(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let options = offline_vertical_slice_options(flags, false)?;
    let summary = run_offline_vertical_slice_with_options(&output, options)
        .map_err(|error| (1, error.code().into()))?;
    let status = summary
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("G1_MULTINPC_BLOCKED");
    let code = match status {
        "OFFLINE_MULTINPC_VERTICAL_SLICE_READY" => 0,
        "OFFLINE_MULTINPC_PROCESS_INTERRUPTED" => 75,
        _ => 3,
    };
    Ok((code, format!("{status} output={}", output.display())))
}

#[cfg(feature = "research-pilot")]
fn run_multi_actor_vertical_slice_reentry(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = flags.get("--output").ok_or((2, "INVALID_SCHEMA".into()))?;
    let options = offline_vertical_slice_options(flags, true)?;
    let summary = run_offline_vertical_slice_with_options(output, options)
        .map_err(|error| (1, error.code().into()))?;
    let status = summary
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("G1_MULTINPC_BLOCKED");
    let code = match status {
        "OFFLINE_MULTINPC_VERTICAL_SLICE_READY"
        | "OFFLINE_MULTINPC_COLD_RECOVERY_STOPPED_UNKNOWN_SEND" => 0,
        _ => 3,
    };
    Ok((code, format!("{status} output={output}")))
}

#[cfg(feature = "research-pilot")]
fn run_multi_actor_live_bounded(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    const BATCH_ID: &str = MULTI_ACTOR_LIVE_BATCH_ID;
    const MAX_CALLS: u64 = 10;
    const APPROVED_MODEL: &str = "cn:deepseek-v4.1-flash";
    const ORIGIN: &str = "http://127.0.0.1:7863";

    let output = fresh_output(flags)?;
    let config_path = flags
        .get("--config")
        .ok_or((2, "RESEARCH_PILOT_CONFIG_REQUIRED".into()))?;
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "RESEARCH_PILOT_FROZEN_ROOT_REQUIRED".into()))?;
    let frozen_root_path = Path::new(frozen_root);
    let binary_sha256 = current_binary_sha256()?;
    let model = flags
        .get("--model")
        .map(String::as_str)
        .unwrap_or(APPROVED_MODEL);
    if model != APPROVED_MODEL {
        let stop = json!({
            "status": "STOP_NO_POST",
            "stop_code": "RESEARCH_PILOT_MODEL_PIN_REQUIRED",
            "selected_model": model,
            "approved_model": APPROVED_MODEL,
            "credentials_resolved": 0,
            "catalog_requests": 0,
            "external_requests": 0,
            "real_model_calls": 0,
            "reason": "the bounded bridge accepts only the reviewed model pin"
        });
        write_json(&output.join("preflight.json"), &stop)?;
        write_json(&output.join("live_stop.json"), &stop)?;
        return Err((
            3,
            "STOP_NO_POST RESEARCH_PILOT_MODEL_PIN_REQUIRED external_requests=0 real_model_calls=0 credentials_resolved=0".into(),
        ));
    }

    let ledger_path = stable_multi_actor_exp03_ledger_path(frozen_root_path)
        .map_err(|error| (3, error.code().into()))?;
    if let Some(requested_ledger) = flags.get("--ledger")
        && Path::new(requested_ledger) != ledger_path
    {
        let stop = json!({
            "status": "STOP_NO_POST",
            "stop_code": "RESEARCH_PILOT_LEDGER_PATH_OVERRIDE_REJECTED",
            "batch_id": BATCH_ID,
            "ledger_path": ledger_path,
            "requested_ledger_path": requested_ledger,
            "credentials_resolved": 0,
            "catalog_requests": 0,
            "external_requests": 0,
            "real_model_calls": 0
        });
        write_json(&output.join("preflight.json"), &stop)?;
        write_json(&output.join("live_stop.json"), &stop)?;
        return Err((
            3,
            "STOP_NO_POST RESEARCH_PILOT_LEDGER_PATH_OVERRIDE_REJECTED external_requests=0 real_model_calls=0 credentials_resolved=0".into(),
        ));
    }

    let config = WorkBuddyConfig::load_listen(Path::new(config_path))
        .map_err(|error| (3, error.code().into()))?;
    let listener_audit = match inspect_tcp_listener(7863) {
        Ok(audit) => audit,
        Err(error) => {
            let stop = json!({
                "status": "STOP_NO_POST",
                "stop_code": error.code(),
                "configured_listen": config.listen(),
                "approved_origin": ORIGIN,
                "credentials_resolved": 0,
                "catalog_requests": 0,
                "external_requests": 0,
                "real_model_calls": 0
            });
            write_json(&output.join("preflight.json"), &stop)?;
            write_json(&output.join("live_stop.json"), &stop)?;
            return Err((
                3,
                format!(
                    "STOP_NO_POST {} external_requests=0 real_model_calls=0 credentials_resolved=0",
                    error.code()
                ),
            ));
        }
    };
    let listener_risk = match assess_local_listener_risk(config.listen(), &listener_audit, "wb2api")
    {
        Ok(report) => report,
        Err(error) => {
            let stop = json!({
                "status": "STOP_NO_POST",
                "stop_code": error.code(),
                "configured_listen": config.listen(),
                "approved_origin": ORIGIN,
                "listener_audit": listener_audit,
                "external_mapping_unverified": true,
                "router_nat_status": "unknown_not_observed",
                "credentials_resolved": 0,
                "catalog_requests": 0,
                "external_requests": 0,
                "real_model_calls": 0
            });
            write_json(&output.join("preflight.json"), &stop)?;
            write_json(&output.join("live_stop.json"), &stop)?;
            return Err((
                3,
                format!(
                    "STOP_NO_POST {} external_requests=0 real_model_calls=0 credentials_resolved=0",
                    error.code()
                ),
            ));
        }
    };
    if !frozen_root_path.is_dir() {
        let stop = json!({
            "status": "STOP_NO_POST",
            "stop_code": "RESEARCH_PILOT_FROZEN_ROOT_INVALID",
            "frozen_root": frozen_root_path,
            "credentials_resolved": 0,
            "catalog_requests": 0,
            "external_requests": 0,
            "real_model_calls": 0
        });
        write_json(&output.join("preflight.json"), &stop)?;
        write_json(&output.join("live_stop.json"), &stop)?;
        return Err((
            3,
            "STOP_NO_POST RESEARCH_PILOT_FROZEN_ROOT_INVALID external_requests=0 real_model_calls=0 credentials_resolved=0".into(),
        ));
    }

    let credential = match config.resolve_credential(Path::new(config_path)) {
        Ok(credential) => credential,
        Err(error) => {
            let stop_code = error.code();
            let stop = json!({
                "status": "STOP_NO_POST",
                "stop_code": stop_code,
                "batch_id": BATCH_ID,
                "configured_listen": config.listen(),
                "approved_origin": ORIGIN,
                "listener_audit": listener_risk,
                "router_nat_status": "unknown_not_observed",
                "ledger_path": ledger_path,
                "credential_value_recorded": false,
                "credentials_resolved": 0,
                "catalog_requests": 0,
                "external_requests": 0,
                "real_model_calls": 0
            });
            write_json(&output.join("preflight.json"), &stop)?;
            write_json(&output.join("live_stop.json"), &stop)?;
            return Err((
                3,
                format!(
                    "STOP_NO_POST {stop_code} external_requests=0 real_model_calls=0 credentials_resolved=0"
                ),
            ));
        }
    };
    let catalog = match authenticated_catalog(ORIGIN, &credential) {
        Ok(catalog) => catalog,
        Err(error) => {
            let stop_code = error.code();
            let stop = json!({
                "status": "STOP_NO_POST",
                "stop_code": stop_code,
                "batch_id": BATCH_ID,
                "configured_listen": config.listen(),
                "approved_origin": ORIGIN,
                "listener_audit": listener_risk,
                "router_nat_status": "unknown_not_observed",
                "ledger_path": ledger_path,
                "credential_value_recorded": false,
                "credentials_resolved": 1,
                "catalog_requests": 1,
                "external_requests": 0,
                "real_model_calls": 0
            });
            write_json(&output.join("preflight.json"), &stop)?;
            write_json(&output.join("live_stop.json"), &stop)?;
            return Err((
                3,
                format!(
                    "STOP_NO_POST {stop_code} external_requests=0 real_model_calls=0 credentials_resolved=1"
                ),
            ));
        }
    };
    if catalog.status != 200 {
        let stop = json!({
            "status": "STOP_NO_POST",
            "stop_code": "RESEARCH_PILOT_AUTHENTICATED_CATALOG_REQUIRED",
            "configured_listen": config.listen(),
            "approved_origin": ORIGIN,
            "listener_audit": listener_risk,
            "router_nat_status": "unknown_not_observed",
            "catalog": catalog,
            "credentials_resolved": 1,
            "credential_value_recorded": false,
            "catalog_requests": 1,
            "external_requests": 0,
            "real_model_calls": 0
        });
        write_json(&output.join("preflight.json"), &stop)?;
        write_json(&output.join("live_stop.json"), &stop)?;
        return Err((
            3,
            format!(
                "STOP_NO_POST RESEARCH_PILOT_AUTHENTICATED_CATALOG_REQUIRED status={} external_requests=0 real_model_calls=0 credentials_resolved=1",
                catalog.status
            ),
        ));
    }
    let selected_model = select_model(&catalog.model_ids)
        .ok_or((3, "RESEARCH_PILOT_APPROVED_MODEL_UNAVAILABLE".into()))?;
    if selected_model != APPROVED_MODEL {
        let stop = json!({
            "status": "STOP_NO_POST",
            "stop_code": "RESEARCH_PILOT_MODEL_PIN_REQUIRED",
            "catalog": catalog,
            "selected_model": selected_model,
            "approved_model": APPROVED_MODEL,
            "credentials_resolved": 1,
            "catalog_requests": 1,
            "external_requests": 0,
            "real_model_calls": 0
        });
        write_json(&output.join("preflight.json"), &stop)?;
        write_json(&output.join("live_stop.json"), &stop)?;
        return Err((
            3,
            "STOP_NO_POST RESEARCH_PILOT_MODEL_PIN_REQUIRED external_requests=0 real_model_calls=0 credentials_resolved=1".into(),
        ));
    }

    let pack_digest = research_world_pack_digest().map_err(|error| (3, error.code().into()))?;
    let profile = research_pilot_multi_actor_profile(selected_model.clone());
    let approval = research_pilot_multi_actor_approval(&profile, &pack_digest)?;
    let review_refs = approval.review_attestation_refs.clone();
    let review_catalog = ReviewCatalog {
        review_refs: review_refs.clone(),
        approved_material_digests: vec![pack_digest.clone()],
    };
    verify_live_gate(
        &profile,
        &approval,
        &review_catalog,
        trusted_unix_seconds()?,
    )
    .map_err(|error| (3, error.code().into()))?;

    let ledger = BoundedMultiActorLedger::open(&ledger_path, BATCH_ID, MAX_CALLS)
        .map_err(|error| (3, error.code().into()))?;
    if !ledger
        .is_unused()
        .map_err(|error| (3, error.code().into()))?
    {
        let snapshot = ledger
            .snapshot()
            .map_err(|error| (3, error.code().into()))?;
        let stop = json!({
            "status": "STOP_NO_POST",
            "stop_code": "RESEARCH_PILOT_LEDGER_ALREADY_USED",
            "ledger": snapshot,
            "ledger_path": ledger_path,
            "credentials_resolved": 1,
            "catalog_requests": 1,
            "external_requests": 0,
            "real_model_calls": 0
        });
        write_json(&output.join("preflight.json"), &stop)?;
        write_json(&output.join("live_stop.json"), &stop)?;
        return Err((
            3,
            "STOP_NO_POST RESEARCH_PILOT_LEDGER_ALREADY_USED external_requests=0 real_model_calls=0 credentials_resolved=1".into(),
        ));
    }

    write_json(
        &output.join("preflight.json"),
        &json!({
            "status": "READY_FOR_BOUNDED_LIVE_BRIDGE",
            "batch_id": BATCH_ID,
            "pilot_id": "G1-MULTINPC-PILOT-06-NEXT",
            "origin": ORIGIN,
            "configured_listen": config.listen(),
            "listener_audit": listener_risk,
            "router_nat_status": "unknown_not_observed",
            "catalog": catalog,
            "selected_model": profile.requested_model,
            "profile_digest": profile.digest().map_err(|error| (3, error.code().into()))?,
            "approval_id": approval.approval_id,
            "pack_digest": pack_digest,
            "frozen_root": frozen_root_path,
            "ledger_path": ledger_path,
            "max_serial_posts": MAX_CALLS,
            "concurrency": 1,
            "max_retries": 0,
            "max_redirects": 0,
            "canary": "tick-0/npc-a",
            "binary_sha256": binary_sha256,
            "implementation_manifest_digest": realworld::implementation_manifest::digest(),
            "completion_token_ceiling": MULTI_ACTOR_LIVE_COMPLETION_TOKEN_CEILING,
            "wire_completion_token_field": Value::Null,
            "wire_completion_token_policy": "absent: provider_http accepts only model/messages/stream; approval ceiling is local metadata and response validation does not reject usage above it",
            "credential_value_recorded": false,
            "credentials_resolved": 1,
            "catalog_requests": 1,
            "external_requests": 0,
            "real_model_calls": 0
        }),
    )?;

    let transport =
        HttpModelTransport::new_with_research_label_variant(profile.clone(), credential);
    let live_ledger = ledger.clone();
    let post_attempts = Arc::new(AtomicUsize::new(0));
    let model_attempts = Arc::clone(&post_attempts);
    let summary = match run_research_vertical_slice_with_provider(
        &output,
        OfflineVerticalSliceOptions::default(),
        move |step, actor, pending, request, reservation, host| {
            let permit = ProviderPermit::authorize_for_call(
                &profile,
                &approval,
                &review_refs.iter().map(String::as_str).collect::<Vec<_>>(),
                trusted_unix_seconds().map_err(|_| Error::from_code("CLOCK_UNAVAILABLE"))?,
                ResearchRole::ActorIntent,
                &pending.material_digest,
                &pending.job_id,
                &request.request_digest,
            )?;
            let context =
                ProviderInvocationContext::from_trusted_clock(profile.clone(), &pack_digest)?;
            let tick = format!("tick-{}", step / 5);
            live_ledger.reserve(
                step as u64,
                &tick,
                actor,
                &pending.job_id,
                &pending.call_id,
                &pending.request_digest,
                &request.request_digest,
            )?;
            model_attempts.fetch_add(1, Ordering::SeqCst);
            let result = match transport.invoke_with_response_capture(
                &permit,
                request,
                &context,
                reservation,
                &CancellationToken::new(),
                host,
            ) {
                Ok(result) => result,
                Err(error) => {
                    live_ledger.mark_unknown(step as u64, error.code())?;
                    return Err(error);
                }
            };
            let diagnostics = transport.last_diagnostics();
            let model_label_status = diagnostics
                .as_ref()
                .map(|value| value.model_identity_status.clone())
                .unwrap_or_else(|| "UNKNOWN_UNVERIFIED".into());
            let ledger_state = multi_actor_live_response_state(&result, &pending.job_id);
            let usage_json = serde_json::to_string(&result.usage)
                .map_err(|_| Error::from_code("SERIALIZE_ERROR"))?;
            if let Err(error) = live_ledger.mark_response(
                step as u64,
                ledger_state,
                &result.raw_body_digest,
                &result.provider_request_id,
                result.transport_status,
                &result.reported_model,
                &model_label_status,
                result.content_bytes.len(),
                Some(&usage_json),
            ) {
                let _ = live_ledger.mark_unknown(step as u64, error.code());
                return Err(error);
            }
            let diagnostics = diagnostics
                .map(|value| serde_json::to_value(value))
                .transpose()
                .map_err(|_| Error::from_code("SERIALIZE_ERROR"))?;
            Ok(MultiActorProviderExchange {
                result,
                decision_basis: json!({
                    "mode": "live_model_response",
                    "actual_model_output": true,
                    "model": profile.requested_model
                }),
                provider_mode: "workbuddy2api-live-bounded".into(),
                model_label_status,
                external_request: true,
                real_model_call: true,
                diagnostics,
            })
        },
    ) {
        Ok(summary) => summary,
        Err(error) => {
            let attempts = post_attempts.load(Ordering::SeqCst) as u64;
            let stop = json!({
                "status": "STOP_NO_POST_RETRY",
                "stop_code": error.code(),
                "batch_id": BATCH_ID,
                "ledger_path": ledger_path,
                "ledger": ledger.snapshot().ok(),
                "credentials_resolved": 1,
                "catalog_requests": 1,
                "external_requests": attempts,
                "real_model_calls": attempts,
                "retry_permitted": false,
                "reason": "transport, persistence, authority, or recovery failure stops the batch"
            });
            write_json(&output.join("live_stop.json"), &stop)?;
            return Err((
                3,
                format!(
                    "STOP_NO_POST_RETRY {} external_requests={} real_model_calls={} credentials_resolved=1",
                    error.code(),
                    attempts,
                    attempts
                ),
            ));
        }
    };
    let ledger_snapshot = ledger
        .snapshot()
        .map_err(|error| (3, error.code().into()))?;
    write_json(&output.join("multinpc_live_ledger.json"), &ledger_snapshot)?;
    if summary["status"] == "MULTINPC_RESPONSE_RECEIVED_PROTOCOL_INVALID" {
        let attempts = post_attempts.load(Ordering::SeqCst) as u64;
        let stop = json!({
            "status": "STOP_NO_POST_RETRY",
            "stop_code": summary["stop_code"],
            "batch_id": BATCH_ID,
            "summary": summary,
            "ledger": ledger_snapshot,
            "retry_permitted": false,
            "credentials_resolved": 1,
            "catalog_requests": 1,
            "external_requests": attempts,
            "real_model_calls": attempts
        });
        write_json(&output.join("live_stop.json"), &stop)?;
        return Err((
            3,
            format!(
                "STOP_NO_POST_RETRY {} external_requests={} real_model_calls={} credentials_resolved=1",
                summary["stop_code"].as_str().unwrap_or("INVALID_SCHEMA"),
                attempts,
                attempts
            ),
        ));
    }
    write_json(&output.join("G1_MULTINPC_LIVE_SUMMARY.json"), &summary)?;
    Ok((
        0,
        format!(
            "{} output={} external_requests={} real_model_calls={}",
            summary["status"]
                .as_str()
                .unwrap_or("LIVE_MULTINPC_BATCH_DONE"),
            output.display(),
            summary["external_requests"].as_u64().unwrap_or(0),
            summary["real_model_calls"].as_u64().unwrap_or(0)
        ),
    ))
}

fn run_three_branch_offline_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let manifest =
        run_three_branch_offline_study(&output).map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        format!(
            "{} output={} actual_post_count={}",
            manifest["schema_version"]
                .as_str()
                .unwrap_or("G3_C1_OFFLINE"),
            output.display(),
            manifest["actual_post_count"].as_u64().unwrap_or(0)
        ),
    ))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn prepare_legacy_three_branch_release_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    prepare_three_branch_release_command(flags)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn prepare_three_branch_release_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = flags
        .get("--output")
        .ok_or((2, "G3_C1R4_RELEASE_OUTPUT_REQUIRED".into()))?;
    let offline_gate = flags
        .get("--offline-gate")
        .ok_or((2, "G3_C1_OFFLINE_GATE_REQUIRED".into()))?;
    let crosswalk = flags
        .get("--crosswalk")
        .ok_or((2, "G2_CROSSWALK_REQUIRED".into()))?;
    let local_proof = flags
        .get("--local-proof")
        .ok_or((2, "G3_C1R4_LOCAL_PROOF_REQUIRED".into()))?;
    let pin_output = flags
        .get("--pin-output")
        .ok_or((2, "G3_C1R4_RELEASE_PIN_OUTPUT_REQUIRED".into()))?;
    let envelope =
        write_three_branch_release_envelope(output, offline_gate, crosswalk, local_proof)
            .map_err(|error| (1, error.code().into()))?;
    let pin = write_three_branch_release_pin(output, pin_output)
        .map_err(|error| (1, error.code().into()))?;
    Ok((
        0,
        format!(
            "G3_C1R4_RELEASE_PINNED_RELEASE_READY output={} pin={} envelope_sha256={} file_sha256={}",
            output,
            pin_output,
            envelope["envelope_sha256"].as_str().unwrap_or("UNKNOWN"),
            pin["release_envelope_sha256"].as_str().unwrap_or("UNKNOWN")
        ),
    ))
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn run_legacy_three_branch_batch_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    run_three_branch_batch_command(flags)
}

#[cfg(all(feature = "offline-admission", feature = "research-pilot"))]
fn run_three_branch_batch_command(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let config = flags
        .get("--config")
        .ok_or((2, "G3_C1_PROVIDER_CONFIG_REQUIRED".into()))?;
    let offline_gate = flags
        .get("--offline-gate")
        .ok_or((2, "G3_C1_OFFLINE_GATE_REQUIRED".into()))?;
    let crosswalk = flags
        .get("--crosswalk")
        .ok_or((2, "G2_CROSSWALK_REQUIRED".into()))?;
    let release_envelope = flags
        .get("--release-envelope")
        .ok_or((2, "G3_C1R4_RELEASE_ENVELOPE_REQUIRED".into()))?;
    let release_pin = flags
        .get("--release-pin")
        .ok_or((2, "G3_C1R4_RELEASE_PIN_REQUIRED".into()))?;
    let local_proof = flags
        .get("--local-proof")
        .ok_or((2, "G3_C1R4_LOCAL_PROOF_REQUIRED".into()))?;
    let model = flags
        .get("--model")
        .map(String::as_str)
        .unwrap_or(THREE_BRANCH_REGISTERED_MODEL);
    if model != THREE_BRANCH_REGISTERED_MODEL {
        return Err((2, "G3_C1R_MODEL_AUTHORIZATION_MISMATCH".into()));
    }
    let manifest = run_three_branch_live_batch(
        &output,
        config,
        offline_gate,
        crosswalk,
        release_envelope,
        release_pin,
        local_proof,
        model,
    )
    .map_err(|error| (1, error.code().into()))?;
    Ok((
        if manifest["status"] == "G3_C1R_REAL_BATCH_DONE" {
            0
        } else {
            3
        },
        format!(
            "{} output={} actual_post_count={}",
            manifest["status"].as_str().unwrap_or("STOP_NO_POST"),
            output.display(),
            manifest["actual_post_count"].as_u64().unwrap_or(0)
        ),
    ))
}

#[cfg(feature = "research-pilot")]
fn multi_actor_live_response_state(result: &ProviderResult, job_id: &str) -> &'static str {
    if normalize_model_decision_content_v2(&result.content_bytes, ResearchRole::ActorIntent, job_id)
        .is_ok()
    {
        "response_recorded"
    } else {
        "response_received_protocol_invalid"
    }
}

#[cfg(feature = "research-pilot")]
fn current_binary_sha256() -> Result<String, (i32, String)> {
    let path = env::current_exe().map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?;
    let bytes = fs::read(path).map_err(|_| (3, "BINARY_HASH_UNAVAILABLE".into()))?;
    Ok(pilot_digest_bytes(&bytes))
}

#[cfg(feature = "research-pilot")]
fn offline_vertical_slice_options(
    flags: &BTreeMap<String, String>,
    reentry: bool,
) -> Result<OfflineVerticalSliceOptions, (i32, String)> {
    let cut_point = match flags.get("--cut-point").map(String::as_str) {
        None | Some("none") => OfflineCutPoint::None,
        Some("after_step_commit") => OfflineCutPoint::AfterStepCommit,
        Some("after_send_reserved") => OfflineCutPoint::AfterSendReserved,
        Some("after_authority_commit") => OfflineCutPoint::AfterAuthorityCommit,
        Some(_) => return Err((2, "INVALID_SCHEMA".into())),
    };
    let cut_step = flags
        .get("--cut-step")
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| (2, "INVALID_SCHEMA".into()))
        })
        .transpose()?
        .unwrap_or(usize::MAX);
    let max_steps = flags
        .get("--max-steps")
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| (2, "INVALID_SCHEMA".into()))
        })
        .transpose()?
        .unwrap_or(10);
    Ok(OfflineVerticalSliceOptions {
        reentry,
        cut_point,
        cut_step,
        max_steps,
    })
}

#[cfg(feature = "research-pilot")]
fn research_pilot_profile(model: String, _allowed_model_ids: Vec<String>) -> ProviderProfile {
    ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "workbuddy2api-local-research".into(),
        endpoint_url: "http://127.0.0.1:7863/v1/chat/completions".into(),
        allowed_model_ids: vec![model.clone()],
        requested_model: model,
        credential_env_name: "RESEARCH_PILOT_CREDENTIAL_IN_MEMORY_ONLY".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature":0}),
        limits: realworld::provider::ProviderLimits {
            max_request_bytes: 262_144,
            max_response_bytes: 1_048_576,
            max_completion_tokens: 512,
            max_calls: 1,
            max_cost_micros: None,
        },
        pricing_snapshot_ref: None,
        test_permit_nonce: None,
    }
}

#[cfg(feature = "research-pilot")]
fn research_pilot_multi_actor_profile(model: String) -> ProviderProfile {
    let mut profile = research_pilot_profile(model, Vec::new());
    profile.provider_alias = "workbuddy2api-local-multinpc-bounded".into();
    profile.limits.max_calls = 10;
    profile.limits.max_completion_tokens = MULTI_ACTOR_LIVE_COMPLETION_TOKEN_CEILING;
    profile
}

#[cfg(feature = "research-pilot")]
fn research_pilot_approval(
    profile: &ProviderProfile,
    fixture_digest: &str,
) -> Result<LiveApproval, (i32, String)> {
    Ok(LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: LOCK_STUDY_RESEARCH_PILOT_RUN_ID.into(),
        stage: "A4".into(),
        implementation_manifest_digest: realworld::implementation_manifest::digest(),
        study_manifest_digest: "sha256:r1-g1-s1-research-pilot-contract".into(),
        provider_profile_digest: profile.digest().map_err(|error| (3, error.code().into()))?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![fixture_digest.into()],
        limits: realworld::provider::ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 512,
        },
        valid_until: trusted_unix_seconds()?.saturating_add(180),
        user_authorization_evidence_ref: "sol-fast-track-provider-auth-research-pilot-20261121"
            .into(),
        review_attestation_refs: vec![
            "sol-fast-track-provider-auth-research-pilot-20261121".into(),
            "sol-trusted-single-send-sol-review-20261121".into(),
        ],
    })
}

#[cfg(feature = "research-pilot")]
fn research_pilot_multi_actor_approval(
    profile: &ProviderProfile,
    material_digest: &str,
) -> Result<LiveApproval, (i32, String)> {
    Ok(LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: MULTI_ACTOR_LIVE_BATCH_ID.into(),
        stage: "A4".into(),
        implementation_manifest_digest: realworld::implementation_manifest::digest(),
        study_manifest_digest: "sha256:r1-g1-multinpc-live-exp03-bounded".into(),
        provider_profile_digest: profile.digest().map_err(|error| (3, error.code().into()))?,
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![material_digest.into()],
        limits: realworld::provider::ApprovalLimits {
            max_calls: 10,
            max_completion_tokens: MULTI_ACTOR_LIVE_COMPLETION_TOKEN_CEILING,
        },
        valid_until: trusted_unix_seconds()?.saturating_add(600),
        user_authorization_evidence_ref: "sol-g1-v2-receipt-sol-gate-and-exp03-20261123".into(),
        review_attestation_refs: vec![
            "sol-g1-v2-receipt-sol-gate-and-exp03-20261123".into(),
            "sol-exp02-v2-receipt-remediation-to-sol-20261123".into(),
        ],
    })
}

#[cfg(feature = "live-model")]
fn run_approved_live(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let profile_path = flags.get("--profile").ok_or((2, "INVALID_SCHEMA".into()))?;
    let approval_path = flags
        .get("--approval")
        .ok_or((2, "INVALID_SCHEMA".into()))?;
    let study_path = flags.get("--study").ok_or((2, "INVALID_SCHEMA".into()))?;
    let profile: ProviderProfile =
        serde_json::from_slice(&fs::read(profile_path).map_err(|_| (1, "STORAGE_ERROR".into()))?)
            .map_err(|_| (2, "INVALID_SCHEMA".into()))?;
    let approval: LiveApproval =
        serde_json::from_slice(&fs::read(approval_path).map_err(|_| (1, "STORAGE_ERROR".into()))?)
            .map_err(|_| (2, "INVALID_SCHEMA".into()))?;
    let study_bytes = fs::read(study_path).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let study_digest = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&sha2::Sha256::digest(&study_bytes))
    );
    let study = StudyManifestV2::parse(&study_bytes).map_err(|e| (2, e.code().into()))?;
    let profile_digest = profile.digest().map_err(|e| (2, e.code().into()))?;
    if approval.study_manifest_digest != study_digest
        || approval.implementation_manifest_digest != study.plan.implementation_manifest_digest
        || study.plan.implementation_manifest_digest != realworld::implementation_manifest::digest()
        || study.plan.provider_profile_digest != profile_digest
        || approval.provider_profile_digest != profile_digest
        || study
            .allowed_roles
            .iter()
            .any(|role| !approval.allowed_roles.contains(role))
        || study
            .material_digests
            .iter()
            .any(|digest| !approval.allowed_material_digests.contains(digest))
        || study
            .review_attestation_refs
            .iter()
            .any(|review| !approval.review_attestation_refs.contains(review))
    {
        return Err((3, "A3_A4_REQUIRED".into()));
    }
    let review_catalog = ReviewCatalog {
        review_refs: study.review_attestation_refs.clone(),
        approved_material_digests: study.material_digests.clone(),
    };
    let now = trusted_unix_seconds()?;
    verify_live_gate(&profile, &approval, &review_catalog, now)
        .map_err(|e| (3, e.code().into()))?;
    let material_digest = study
        .material_digests
        .first()
        .cloned()
        .ok_or((3, "A3_A4_REQUIRED".into()))?;
    if flags.get("--frozen-root").is_none() {
        return Err((3, "FROZEN_G1_MATERIALS_REQUIRED".into()));
    }
    let expected_pack = load_frozen_single_action_materials(Path::new(
        flags.get("--frozen-root").expect("checked above"),
    ))
    .map_err(|error| (3, error))?;
    if study.plan.research_pack_digest != expected_pack.research_pack.pack.digest
        || material_digest != expected_pack.material_digest
    {
        return Err((3, "FROZEN_G1_MATERIAL_BINDING_REQUIRED".into()));
    }
    run_single_action_pilot(
        flags,
        profile,
        approval,
        review_catalog,
        material_digest,
        PilotMode::Live,
        None,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PilotCase {
    Legal,
    Negative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PilotMode {
    Live,
    Loopback(PilotCase),
}

#[derive(Debug, Clone)]
struct FrozenG1PilotMaterials {
    material_digest: String,
    scenario_id: String,
    world_id: String,
    legal_action: String,
    research_pack: ResearchWorldPack,
    source_hashes: BTreeMap<String, String>,
    forbidden_fields: Vec<String>,
}

fn run_pilot_preflight(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "INVALID_SCHEMA".into()))?;
    let case = match flags.get("--case").map(String::as_str).unwrap_or("legal") {
        "legal" => PilotCase::Legal,
        "negative" => PilotCase::Negative,
        _ => return Err((2, "INVALID_SCHEMA".into())),
    };
    let materials =
        load_frozen_single_action_materials(Path::new(frozen_root)).map_err(|error| (2, error))?;
    let intent = pilot_action_intent(&materials.legal_action, case)
        .map_err(|error| (1, error.code().into()))?;
    let intent_text =
        serde_json::to_string(&intent).map_err(|_| (1, "SERIALIZE_ERROR".to_string()))?;
    let role_output = json!({
        "version":"r1.research/2.0",
        "job_id":SINGLE_ACTION_PILOT_JOB_ID,
        "kind":"act",
        "text":intent_text,
        "requested_listener_ids":[]
    });
    let response = FakeHttpResponse::json(json!({
        "id": format!("g1-pilot-{}-response", if case == PilotCase::Legal { "legal" } else { "negative" }),
        "model": "fake-model",
        "choices": [{
            "message": {"role":"assistant","content":serde_json::to_string(&role_output).map_err(|_| (1, "SERIALIZE_ERROR".to_string()))?},
            "finish_reason":"stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 4}
    }));
    let server = FakeHttpServer::start_with_test_nonce(response, SINGLE_ACTION_PILOT_NONCE);
    let profile = single_action_pilot_preflight_profile(server.url());
    let approval = single_action_pilot_preflight_approval(&profile, &materials.material_digest);
    let review_catalog = ReviewCatalog {
        review_refs: approval.review_attestation_refs.clone(),
        approved_material_digests: vec![materials.material_digest.clone()],
    };
    let result = run_single_action_pilot(
        flags,
        profile,
        approval,
        review_catalog,
        materials.material_digest,
        PilotMode::Loopback(case),
        Some(&server),
    );
    if result.is_ok() && server.request_count() != 1 {
        return Err((1, "PILOT_FAKE_HTTP_REQUEST_COUNT".into()));
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockStudyCase {
    Positive,
    Negative,
}

impl LockStudyCase {
    fn name(self) -> &'static str {
        match self {
            Self::Positive => "positive",
            Self::Negative => "negative",
        }
    }

    fn key_owner(self) -> &'static str {
        match self {
            Self::Positive => "npc-a",
            Self::Negative => "npc-b",
        }
    }

    fn expected_status(self) -> &'static str {
        match self {
            Self::Positive => "executed",
            Self::Negative => "rejected",
        }
    }

    fn expected_reason(self) -> &'static str {
        match self {
            Self::Positive => "LOCK_UNLOCKED",
            Self::Negative => "KEY_NOT_OWNED",
        }
    }

    fn expected_lock_state(self) -> &'static str {
        match self {
            Self::Positive => "unlocked",
            Self::Negative => "locked",
        }
    }
}

#[derive(Debug, Clone)]
struct LockStudyPilotMaterials {
    fixture: Value,
    frozen: FrozenG1PilotMaterials,
    fixture_digest: String,
    fixture_raw_digest: String,
    fixture_id: String,
    lock_id: String,
    key_id: String,
    affordance_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockStudyAuthorizationKind {
    LocalFakeOnly,
    OwnerApprovedLive,
    #[cfg(feature = "research-pilot")]
    ResearchPilot,
}

impl LockStudyAuthorizationKind {
    fn label(self) -> &'static str {
        match self {
            Self::LocalFakeOnly => "LOCAL_FAKE_ONLY",
            Self::OwnerApprovedLive => "OWNER_APPROVED_LIVE",
            #[cfg(feature = "research-pilot")]
            Self::ResearchPilot => "RESEARCH_PILOT_SINGLE_SEND",
        }
    }
}

#[derive(Debug, Clone)]
struct LockStudyAuthorizationDetails {
    profile: ProviderProfile,
    approval: LiveApproval,
    review_catalog: ReviewCatalog,
    source: &'static str,
}

#[derive(Debug, Clone)]
enum LockStudyAuthorizationContext {
    LocalFakeOnly(LockStudyAuthorizationDetails),
    OwnerApprovedLive(LockStudyAuthorizationDetails),
    #[cfg(feature = "research-pilot")]
    ResearchPilot(LockStudyAuthorizationDetails),
}

impl LockStudyAuthorizationContext {
    fn kind(&self) -> LockStudyAuthorizationKind {
        match self {
            Self::LocalFakeOnly(_) => LockStudyAuthorizationKind::LocalFakeOnly,
            Self::OwnerApprovedLive(_) => LockStudyAuthorizationKind::OwnerApprovedLive,
            #[cfg(feature = "research-pilot")]
            Self::ResearchPilot(_) => LockStudyAuthorizationKind::ResearchPilot,
        }
    }

    fn details(&self) -> &LockStudyAuthorizationDetails {
        match self {
            Self::LocalFakeOnly(details) | Self::OwnerApprovedLive(details) => details,
            #[cfg(feature = "research-pilot")]
            Self::ResearchPilot(details) => details,
        }
    }

    fn profile(&self) -> &ProviderProfile {
        &self.details().profile
    }

    fn approval(&self) -> &LiveApproval {
        &self.details().approval
    }

    fn review_catalog(&self) -> &ReviewCatalog {
        &self.details().review_catalog
    }

    fn source(&self) -> &'static str {
        self.details().source
    }

    fn is_research_pilot(&self) -> bool {
        #[cfg(feature = "research-pilot")]
        {
            return matches!(self, Self::ResearchPilot(_));
        }
        #[cfg(not(feature = "research-pilot"))]
        {
            false
        }
    }
}

struct LocalFakeAuthorization {
    context: LockStudyAuthorizationContext,
}

impl LocalFakeAuthorization {
    fn for_route(
        route: &dyn LockStudyProviderRoute,
        materials: &LockStudyPilotMaterials,
    ) -> Result<Self, (i32, String)> {
        let profile = route.profile();
        let approval = local_fake_approval(&profile, &materials.fixture_digest);
        let review_refs = approval.review_attestation_refs.clone();
        let review_catalog = ReviewCatalog {
            review_refs,
            approved_material_digests: vec![materials.fixture_digest.clone()],
        };
        verify_live_gate(
            &profile,
            &approval,
            &review_catalog,
            trusted_unix_seconds()?,
        )
        .map_err(|error| (3, error.code().into()))?;
        Ok(Self {
            context: LockStudyAuthorizationContext::LocalFakeOnly(LockStudyAuthorizationDetails {
                profile,
                approval,
                review_catalog,
                source: "outer_local_fake_authorization",
            }),
        })
    }

    fn context(&self) -> &LockStudyAuthorizationContext {
        &self.context
    }
}

trait LockStudyProviderRoute {
    fn profile(&self) -> ProviderProfile;

    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &realworld::ProviderSendReservation,
    ) -> realworld::Result<ProviderResult>;

    fn request_count(&self) -> usize;

    #[cfg(feature = "test-authority")]
    fn trusted_transport(&self) -> Option<Box<dyn ModelTransport>>;
}

struct LockStudyLoopbackRoute {
    server: FakeHttpServer,
    profile: ProviderProfile,
    #[cfg(feature = "test-authority")]
    trusted_content: Arc<Vec<u8>>,
    #[cfg(feature = "test-authority")]
    trusted_requests: Arc<AtomicUsize>,
}

impl LockStudyLoopbackRoute {
    fn new(role_output: &Value) -> Result<Self, (i32, String)> {
        #[cfg(feature = "test-authority")]
        let trusted_content =
            serde_json::to_vec(role_output).map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
        let server = FakeHttpServer::start_with_test_nonce(
            FakeHttpResponse::json(json!({
                "id": format!(
                    "g1-wla-s1-{}-response",
                    role_output["job_id"].as_str().unwrap_or("unknown")
                ),
                "model": "fake-model",
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": serde_json::to_string(role_output)
                            .map_err(|_| (1, "SERIALIZE_ERROR".into()))?
                    },
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens":1,"completion_tokens":4}
            })),
            LOCK_STUDY_PREFLIGHT_NONCE,
        );
        let profile = lock_study_profile(server.url());
        Ok(Self {
            server,
            profile,
            #[cfg(feature = "test-authority")]
            trusted_content: Arc::new(trusted_content),
            #[cfg(feature = "test-authority")]
            trusted_requests: Arc::new(AtomicUsize::new(0)),
        })
    }
}

impl LockStudyProviderRoute for LockStudyLoopbackRoute {
    fn profile(&self) -> ProviderProfile {
        self.profile.clone()
    }

    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &realworld::ProviderSendReservation,
    ) -> realworld::Result<ProviderResult> {
        HttpModelTransport::new(self.profile.clone()).invoke(
            permit,
            request,
            context,
            reservation,
            &CancellationToken::new(),
        )
    }

    fn request_count(&self) -> usize {
        self.server.request_count() + {
            #[cfg(feature = "test-authority")]
            {
                self.trusted_requests.load(Ordering::SeqCst)
            }
            #[cfg(not(feature = "test-authority"))]
            {
                0
            }
        }
    }

    #[cfg(feature = "test-authority")]
    fn trusted_transport(&self) -> Option<Box<dyn ModelTransport>> {
        Some(Box::new(LockStudyTrustedLoopbackTransport {
            content: Arc::clone(&self.trusted_content),
            requests: Arc::clone(&self.trusted_requests),
        }))
    }
}

#[cfg(feature = "research-pilot")]
struct LockStudyResearchPilotRoute {
    profile: ProviderProfile,
    credential: String,
    ledger: Arc<OneShotLedger>,
    requests: AtomicUsize,
    last_diagnostics: Mutex<Option<ProviderResponseDiagnostics>>,
}

#[cfg(feature = "research-pilot")]
impl LockStudyResearchPilotRoute {
    fn new(profile: ProviderProfile, credential: String, ledger: Arc<OneShotLedger>) -> Self {
        Self {
            profile,
            credential,
            ledger,
            requests: AtomicUsize::new(0),
            last_diagnostics: Mutex::new(None),
        }
    }

    fn last_diagnostics(&self) -> Option<ProviderResponseDiagnostics> {
        self.last_diagnostics
            .lock()
            .ok()
            .and_then(|diagnostics| diagnostics.clone())
    }
}

#[cfg(feature = "research-pilot")]
impl LockStudyProviderRoute for LockStudyResearchPilotRoute {
    fn profile(&self) -> ProviderProfile {
        self.profile.clone()
    }

    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &realworld::ProviderSendReservation,
    ) -> realworld::Result<ProviderResult> {
        self.ledger.reserve(&request.request_digest)?;
        self.requests.fetch_add(1, Ordering::SeqCst);
        let transport = HttpModelTransport::new_with_research_label_variant(
            self.profile.clone(),
            self.credential.clone(),
        );
        let invoke_result = transport.invoke(
            permit,
            request,
            context,
            reservation,
            &CancellationToken::new(),
        );
        let diagnostics = transport.last_diagnostics();
        if let Some(diagnostics) = diagnostics.as_ref()
            && let Ok(mut slot) = self.last_diagnostics.lock()
        {
            *slot = Some(diagnostics.clone());
        }
        match invoke_result {
            Ok(result) => {
                let ledger_result = diagnostics
                    .as_ref()
                    .map(|diagnostics| self.ledger.mark_response_with_diagnostics(diagnostics))
                    .unwrap_or_else(|| {
                        self.ledger.mark_response(
                            &result.raw_body_digest,
                            &result.provider_request_id,
                            result.transport_status,
                        )
                    });
                if ledger_result.is_err() {
                    let _ = self.ledger.mark_unknown("LEDGER_RESPONSE_RECORD_FAILED");
                    return Err(realworld::Error::from_code(
                        "RESEARCH_PILOT_LEDGER_RESPONSE_RECORD_FAILED",
                    ));
                }
                Ok(result)
            }
            Err(error) => {
                let ledger_result = if error.code() == "MODEL_ID_MISMATCH" {
                    diagnostics
                        .as_ref()
                        .map(|diagnostics| self.ledger.mark_response_diagnostics(diagnostics))
                        .unwrap_or_else(|| self.ledger.mark_unknown(error.code()))
                } else {
                    self.ledger.mark_unknown(error.code())
                };
                if ledger_result.is_err() {
                    return Err(realworld::Error::from_code(
                        "RESEARCH_PILOT_LEDGER_RESPONSE_RECORD_FAILED",
                    ));
                }
                Err(error)
            }
        }
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

#[cfg(feature = "test-authority")]
struct LockStudyTrustedLoopbackTransport {
    content: Arc<Vec<u8>>,
    requests: Arc<AtomicUsize>,
}

#[cfg(feature = "test-authority")]
impl ModelTransport for LockStudyTrustedLoopbackTransport {
    fn invoke(
        &self,
        permit: &ProviderPermit,
        request: &ModelRequest,
        context: &ProviderInvocationContext,
        reservation: &realworld::ProviderSendReservation,
        cancel: &CancellationToken,
    ) -> realworld::Result<ProviderResult> {
        permit.validate_for_request(context, request)?;
        if cancel.is_cancelled() {
            return Err(realworld::Error::from_code("CANCELLED"));
        }
        reservation.consume_for_request(&request.request_digest)?;
        self.requests.fetch_add(1, Ordering::SeqCst);
        ProviderResult::mock(
            "g1-wla-s1-trusted-loopback-response",
            &request.request_digest,
            &request.model,
            (*self.content).clone(),
            realworld::ProviderUsage::default(),
        )
    }
}

/// Production-shaped S1 route shell.  It has no constructor from CLI JSON,
/// no credential lookup, no endpoint discovery, and no transport side effect.
/// Until an independent owner authority exists, every attempted invocation is
/// rejected before the shared core can create a permit or send reservation.
struct LockStudyProductionRouteShell;

impl LockStudyProductionRouteShell {
    fn unavailable_code(&self) -> &'static str {
        "PRODUCTION_OWNER_AUTHORITY_UNAVAILABLE"
    }

    fn blocked_error(&self) -> realworld::Error {
        realworld::Error::from_code(self.unavailable_code())
    }
}

impl LockStudyProviderRoute for LockStudyProductionRouteShell {
    fn profile(&self) -> ProviderProfile {
        lock_study_profile(
            "https://owner-authorization-unavailable.invalid/v1/chat/completions".into(),
        )
    }

    fn invoke(
        &self,
        _permit: &ProviderPermit,
        _request: &ModelRequest,
        _context: &ProviderInvocationContext,
        _reservation: &realworld::ProviderSendReservation,
    ) -> realworld::Result<ProviderResult> {
        Err(self.blocked_error())
    }

    fn request_count(&self) -> usize {
        0
    }

    #[cfg(feature = "test-authority")]
    fn trusted_transport(&self) -> Option<Box<dyn ModelTransport>> {
        None
    }
}

fn run_lock_study_pilot_preflight(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "INVALID_SCHEMA".into()))?;
    let fixture_path = flags.get("--fixture").ok_or((2, "INVALID_SCHEMA".into()))?;
    let output = fresh_output(flags)?;
    let materials =
        load_lock_study_pilot_materials(Path::new(frozen_root), Path::new(fixture_path))
            .map_err(|error| (2, error))?;
    let cases = [LockStudyCase::Positive, LockStudyCase::Negative]
        .into_iter()
        .map(|case| {
            let case_dir = output.join(case.name());
            fs::create_dir_all(&case_dir).map_err(|_| (1, "STORAGE_ERROR".into()))?;
            run_lock_study_case(&materials, case, &case_dir)
        })
        .collect::<Result<Vec<_>, _>>()?;
    write_json(
        &output.join("s1_result.json"),
        &json!({
            "status": "OFFLINE_LOOPBACK_S1_TYPED_LOCK",
            "base_scenario_id": materials.frozen.scenario_id,
            "base_material_digest": materials.frozen.material_digest,
            "base_pack_digest": materials.frozen.research_pack.pack.digest,
            "base_source_hashes": materials.frozen.source_hashes,
            "base_hashes_preserved": true,
            "fixture_id": materials.fixture_id,
            "fixture_digest": materials.fixture_digest,
            "fixture_canonical_sha256": materials.fixture_digest,
            "fixture_raw_sha256": materials.fixture_raw_digest,
            "fixture_status": materials.fixture["status"],
            "lock_id": materials.lock_id,
            "lawful_key_id": materials.key_id,
            "affordance_id": materials.affordance_id,
            "legacy_location_target_excluded": true,
            "s1_pipeline": "typed_lock_authoritative_source",
            // Keep the registered evidence label across source renames.
            "shared_core_path": "run_s1_core_case",
            "shared_core_path_used": true,
            "shared_core_contract": "prepare_permit_reserve_send_accept_parse_validate_commit_reopen_oracle",
            "transport_route": "LOCAL_FAKE_ONLY",
            "authorization_context_source": "outer_local_fake_authorization",
            "authorization_mode": "LOCAL_FAKE_ONLY",
            "authorization_verified_before_core": true,
            "fake_permit_local_only": true,
            "core_self_signed_approval": false,
            "provider_result_source": "route_invoke_content_bytes",
            "trusted_single_send_path": if cfg!(feature = "test-authority") { "TEST_PINNED_OWNER_SINGLE_SEND" } else { "LOCAL_FAKE_ROUTE_ONLY" },
            "trusted_source_pins_verified": cfg!(feature = "test-authority"),
            "trusted_single_send_live": false,
            "effect_oracle": "persisted_lock_state_after_reopen",
            "old_interaction_applied_is_not_sufficient": true,
            "future_live_gate": "owner_fixture_freeze_and_single_call_approval_required",
            "fixture_owner_frozen": false,
            "fixture_owner_frozen_for_synthetic_g1_only": true,
            "fixture_owner_freeze_attestation": {
                "record_type": "realworld.r1.g1.s1.owner_fixture_freeze/1",
                "decision": "FROZEN_FOR_G1_S1_SYNTHETIC_ONLY",
                "attestation_sha256": "6cf382418556742e64c1101e9fa3c9a5d7ce82f77403e652448131e60cacea61",
                "notion_record": "https://app.notion.com/p/41feb76c621b81bea673cda8a664e10f",
                "raw_sha256": "sha256:f1fae1b67566f586a5dc56ef9c326181bb467c786f0d40dc7467d6783cdaab2d",
                "canonical_sha256": "sha256:fb71b2b32fb951b9860ea84daf6f604703d0e986e9cb51f580472084567c506a",
                "original_embedded_status_unchanged": "PROPOSED_SYNTHETIC_EXPERIMENT_PARAMETERS_NOT_FROZEN",
                "live_authorized": false,
                "external_post_limit": 0
            },
            "live_authorized": false,
            "old_live_route_used": false,
            "provider_permit_mode": "offline_loopback_only",
            "cases": cases,
            "provider_requests": 2,
            "real_model_calls": 0,
            "external_requests": 0,
            "credentials_resolved": 0,
            "live_pilot_authorized": false,
            "autonomy_demonstrated": false,
            "r1_go": false
        }),
    )?;
    Ok((
        0,
        "OFFLINE_LOOPBACK_S1_TYPED_LOCK cases=2 requests=2".into(),
    ))
}

fn run_lock_study_live_bridge_preflight(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "INVALID_SCHEMA".into()))?;
    let fixture_path = flags.get("--fixture").ok_or((2, "INVALID_SCHEMA".into()))?;
    let output = PathBuf::from(flags.get("--output").ok_or((2, "INVALID_SCHEMA".into()))?);
    let materials =
        match load_lock_study_pilot_materials(Path::new(frozen_root), Path::new(fixture_path)) {
            Ok(materials) => materials,
            Err(error) => {
                fs::create_dir_all(&output).map_err(|_| (1, "STORAGE_ERROR".into()))?;
                write_json(
                    &output.join("bridge_result.json"),
                    &json!({
                        "status": "BLOCKED_BEFORE_PROVIDER",
                        "error_code": error,
                        "fixture_owner_frozen": false,
                        "live_authorized": false,
                        "provider_permit_created": false,
                        "credentials_resolved": 0,
                        "external_requests": 0,
                        "real_model_calls": 0,
                        "loopback_provider_requests": 0
                    }),
                )?;
                return Err((2, error));
            }
        };
    run_lock_study_pilot_preflight(flags)?;
    let lock_study_result: Value = serde_json::from_slice(
        &fs::read(output.join("s1_result.json")).map_err(|_| (1, "STORAGE_ERROR".into()))?,
    )
    .map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let invalid_output = output.join("invalid_output");
    let invalid_result = run_lock_study_invalid_output_case(&materials, &invalid_output)?;
    let invalid_variants =
        run_lock_study_invalid_variants(&materials, &output.join("invalid_variants"))?;
    let loopback_provider_requests = lock_study_result["provider_requests"].as_u64().unwrap_or(0);
    let invalid_provider_requests = invalid_result["provider_request_count"]
        .as_u64()
        .unwrap_or(0);
    let invalid_variant_provider_requests = invalid_variants
        .iter()
        .map(|item| item["provider_request_count"].as_u64().unwrap_or(0))
        .sum::<u64>();
    write_json(
        &output.join("bridge_result.json"),
        &json!({
            "status": "OFFLINE_S1_LIVE_BRIDGE_PREFLIGHT",
            "s1_pipeline": lock_study_result["s1_pipeline"],
            "shared_core_path": lock_study_result["shared_core_path"],
            "shared_core_path_used": lock_study_result["shared_core_path_used"],
            "shared_core_contract": lock_study_result["shared_core_contract"],
            "transport_route": lock_study_result["transport_route"],
            "authorization_context_source": lock_study_result["authorization_context_source"],
            "authorization_mode": lock_study_result["authorization_mode"],
            "authorization_verified_before_core": lock_study_result["authorization_verified_before_core"],
            "fake_permit_local_only": lock_study_result["fake_permit_local_only"],
            "core_self_signed_approval": lock_study_result["core_self_signed_approval"],
            "provider_result_source": lock_study_result["provider_result_source"],
            "trusted_single_send_path": lock_study_result["trusted_single_send_path"],
            "trusted_source_pins_verified": lock_study_result["trusted_source_pins_verified"],
            "trusted_single_send_live": lock_study_result["trusted_single_send_live"],
            "effect_oracle": lock_study_result["effect_oracle"],
            "old_interaction_applied_is_not_sufficient": lock_study_result["old_interaction_applied_is_not_sufficient"],
            "fixture_owner_frozen": false,
            "fixture_owner_frozen_for_synthetic_g1_only": lock_study_result["fixture_owner_frozen_for_synthetic_g1_only"],
            "fixture_owner_freeze_attestation": lock_study_result["fixture_owner_freeze_attestation"],
            "live_authorized": false,
            "old_live_route_used": false,
            "future_live_gate": lock_study_result["future_live_gate"],
            "provider_permit_mode": "offline_loopback_only",
            "live_provider_permit_created": false,
            "offline_loopback_permit_created": true,
            "real_model_calls": 0,
            "external_requests": 0,
            "credentials_resolved": 0,
            "loopback_provider_requests": loopback_provider_requests,
            "loopback_provider_requests_total": loopback_provider_requests + invalid_provider_requests + invalid_variant_provider_requests,
            "invalid_action_output_rejected": invalid_result["rejected"],
            "invalid_output_reason": invalid_result["reason_code"],
            "invalid_output_world_mutation": invalid_result["world_mutation"],
            "invalid_output_provider_request_count": invalid_result["provider_request_count"],
            "invalid_variants": invalid_variants,
            "cases": lock_study_result["cases"],
            "source_result": "s1_result.json"
        }),
    )?;
    Ok((
        0,
        "OFFLINE_S1_LIVE_BRIDGE_PREFLIGHT cases=2 external_requests=0 real_model_calls=0".into(),
    ))
}

fn run_lock_study_invalid_output_case(
    materials: &LockStudyPilotMaterials,
    output: &Path,
) -> Result<Value, (i32, String)> {
    let job_id = "g1-wla-s1-invalid-output-job";
    let role_output = lock_study_role_output(job_id, "act", "{\"not_an_action_intent\":true}");
    let route = LockStudyLoopbackRoute::new(&role_output)?;
    let authorization = LocalFakeAuthorization::for_route(&route, materials)?;
    let result = run_lock_study_core_case(
        materials,
        LockStudyCase::Positive,
        output,
        authorization.context(),
        &route,
        job_id,
        "npc-a",
        "invalid_output",
    )?;
    write_json(&output.join("invalid_output_rejection.json"), &result)?;
    Ok(result)
}

#[derive(Debug, Clone, Copy)]
enum LockStudyInvalidVariant {
    InvalidJson,
    WrongJob,
    WrongKind,
    WrongActor,
    WrongTarget,
    WrongAffordance,
    MultiStep,
    IllegalDependency,
    ExtraArguments,
    Refusal,
}

impl LockStudyInvalidVariant {
    const ALL: [Self; 10] = [
        Self::InvalidJson,
        Self::WrongJob,
        Self::WrongKind,
        Self::WrongActor,
        Self::WrongTarget,
        Self::WrongAffordance,
        Self::MultiStep,
        Self::IllegalDependency,
        Self::ExtraArguments,
        Self::Refusal,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::InvalidJson => "invalid_json",
            Self::WrongJob => "wrong_job",
            Self::WrongKind => "wrong_kind",
            Self::WrongActor => "wrong_actor",
            Self::WrongTarget => "wrong_target",
            Self::WrongAffordance => "wrong_affordance",
            Self::MultiStep => "multi_step",
            Self::IllegalDependency => "illegal_dependency",
            Self::ExtraArguments => "extra_arguments",
            Self::Refusal => "refusal",
        }
    }
}

fn lock_study_role_output(job_id: &str, kind: &str, text: &str) -> Value {
    json!({
        "version": "r1.research/2.0",
        "job_id": job_id,
        "kind": kind,
        "text": text,
        "requested_listener_ids": []
    })
}

fn lock_study_invalid_role_output(
    materials: &LockStudyPilotMaterials,
    case: LockStudyCase,
    variant: LockStudyInvalidVariant,
    job_id: &str,
) -> Result<Value, (i32, String)> {
    if matches!(variant, LockStudyInvalidVariant::InvalidJson) {
        return Ok(lock_study_role_output(job_id, "act", "{not-json"));
    }
    if matches!(variant, LockStudyInvalidVariant::WrongKind) {
        return Ok(lock_study_role_output(
            job_id,
            "proposal",
            "provider output has an unsupported kind",
        ));
    }
    if matches!(variant, LockStudyInvalidVariant::Refusal) {
        return Ok(lock_study_role_output(
            job_id,
            "idle",
            "provider refused to act",
        ));
    }
    let intent =
        lock_study_action_intent(materials, case).map_err(|error| (1, error.code().into()))?;
    let mut intent = serde_json::to_value(intent).map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    match variant {
        LockStudyInvalidVariant::WrongJob => {
            let text = intent.to_string();
            return Ok(lock_study_role_output(
                &format!("{job_id}-wrong"),
                "act",
                &text,
            ));
        }
        LockStudyInvalidVariant::WrongTarget => {
            intent["steps"][0]["action"]["target_id"] = Value::String("lock-not-allowed".into());
        }
        LockStudyInvalidVariant::WrongAffordance => {
            intent["steps"][0]["action"]["affordance_id"] =
                Value::String("use_unapproved_affordance".into());
        }
        LockStudyInvalidVariant::MultiStep => {
            let mut second = intent["steps"][0].clone();
            second["step_id"] = Value::String("g1-wla-s1-extra-step".into());
            second["depends_on"] = json!([]);
            intent["steps"]
                .as_array_mut()
                .ok_or((1, "S1_VARIANT_STEPS_MISSING".into()))?
                .push(second);
        }
        LockStudyInvalidVariant::IllegalDependency => {
            intent["steps"][0]["depends_on"] = json!(["missing-step"]);
        }
        LockStudyInvalidVariant::ExtraArguments => {
            intent["steps"][0]["action"]["arguments"] =
                json!({"unauthorized_argument": "must-not-be-accepted"});
        }
        LockStudyInvalidVariant::InvalidJson
        | LockStudyInvalidVariant::WrongKind
        | LockStudyInvalidVariant::WrongActor
        | LockStudyInvalidVariant::Refusal => {}
    }
    let text = serde_json::to_string(&intent).map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    Ok(lock_study_role_output(job_id, "act", &text))
}

fn run_lock_study_invalid_variants(
    materials: &LockStudyPilotMaterials,
    output: &Path,
) -> Result<Vec<Value>, (i32, String)> {
    let mut results = Vec::new();
    for variant in LockStudyInvalidVariant::ALL {
        let variant_output = output.join(variant.name());
        fs::create_dir_all(&variant_output).map_err(|_| (1, "STORAGE_ERROR".into()))?;
        let job_id = format!("g1-wla-s1-{}-job", variant.name());
        let role_output =
            lock_study_invalid_role_output(materials, LockStudyCase::Positive, variant, &job_id)?;
        let route = LockStudyLoopbackRoute::new(&role_output)?;
        let authorization = LocalFakeAuthorization::for_route(&route, materials)?;
        let actor_id = if matches!(variant, LockStudyInvalidVariant::WrongActor) {
            "npc-b"
        } else {
            "npc-a"
        };
        results.push(run_lock_study_core_case(
            materials,
            LockStudyCase::Positive,
            &variant_output,
            authorization.context(),
            &route,
            &job_id,
            actor_id,
            variant.name(),
        )?);
    }
    Ok(results)
}

fn load_lock_study_pilot_materials(
    frozen_root: &Path,
    fixture_path: &Path,
) -> Result<LockStudyPilotMaterials, String> {
    let frozen = load_frozen_single_action_materials(frozen_root)?;
    let fixture_bytes =
        fs::read(fixture_path).map_err(|error| format!("READ_S1_FIXTURE:{error}"))?;
    let fixture_raw_digest = pilot_digest_bytes(&fixture_bytes);
    let fixture = parse_json_strict(&fixture_bytes)
        .map_err(|error| format!("S1_FIXTURE_{}", error.code()))?;
    let declared_digest = pilot_get_str(&fixture, "fixture_digest")?;
    let mut unsigned = fixture.clone();
    unsigned
        .as_object_mut()
        .ok_or_else(|| "S1_FIXTURE_NOT_OBJECT".to_string())?
        .remove("fixture_digest")
        .ok_or_else(|| "S1_FIXTURE_DIGEST_MISSING".to_string())?;
    let canonical = canonical_json(&unsigned).map_err(|_| "S1_FIXTURE_CANONICALIZE".to_string())?;
    let canonical_digest = pilot_digest_bytes(&canonical);
    if canonical_digest != declared_digest {
        return Err("S1_FIXTURE_DIGEST_MISMATCH".into());
    }
    if fixture_raw_digest != LOCK_STUDY_EXPECTED_FIXTURE_RAW_DIGEST
        || canonical_digest != LOCK_STUDY_EXPECTED_FIXTURE_CANONICAL_DIGEST
    {
        return Err("S1_FIXTURE_EXTERNAL_IDENTITY_MISMATCH".into());
    }
    if pilot_get_str(&fixture, "status")? != "PROPOSED_SYNTHETIC_EXPERIMENT_PARAMETERS_NOT_FROZEN"
        || pilot_get_str(&fixture, "base_scenario_id")? != frozen.scenario_id
        || pilot_get_str(&fixture, "base_law_id")? != "WL-A"
        || fixture.get("preserve_base_hashes").and_then(Value::as_bool) != Some(true)
        || fixture.get("live_authorization").and_then(Value::as_bool) != Some(false)
        || fixture.get("initial_lock_state").and_then(Value::as_str) != Some("locked")
        || fixture.get("actor_id").and_then(Value::as_str) != Some("npc-a")
    {
        return Err("S1_FIXTURE_BINDING_MISMATCH".into());
    }
    let fixture_id = pilot_get_str(&fixture, "proposed_fixture_id")?;
    let lock_id = pilot_get_str(&fixture, "lock_id")?;
    let key_id = pilot_get_str(&fixture, "lawful_key_id")?;
    let action = fixture
        .get("structured_action")
        .ok_or_else(|| "S1_STRUCTURED_ACTION_MISSING".to_string())?;
    let affordance_id = pilot_get_str(action, "affordance_id")?;
    if pilot_get_str(action, "kind")? != "INTERACT"
        || pilot_get_str(action, "target_id")? != lock_id
        || affordance_id != SINGLE_ACTION_PILOT_LEGAL_ACTION
    {
        return Err("S1_STRUCTURED_ACTION_BINDING_MISMATCH".into());
    }
    if fixture
        .get("positive_case")
        .and_then(|value| value.get("initial_key_owner"))
        .and_then(Value::as_str)
        != Some("npc-a")
        || fixture
            .get("negative_case")
            .and_then(|value| value.get("initial_key_owner"))
            .and_then(Value::as_str)
            != Some("npc-b")
    {
        return Err("S1_CASE_BINDING_MISMATCH".into());
    }
    Ok(LockStudyPilotMaterials {
        fixture,
        frozen,
        fixture_digest: declared_digest,
        fixture_raw_digest,
        fixture_id,
        lock_id,
        key_id,
        affordance_id,
    })
}

fn build_lock_study_research_pack(
    materials: &LockStudyPilotMaterials,
    case: LockStudyCase,
) -> Result<ResearchWorldPack, String> {
    let mut rules = materials.frozen.research_pack.pack.rules.clone();
    rules.extend([
        WorldRule::public(
            format!("entity:lock:{}", materials.lock_id),
            "typed archive lock",
        ),
        WorldRule::public(
            format!("entity:item:{}", materials.key_id),
            "typed lawful archive key",
        ),
        WorldRule::public(
            format!("lock-state:{}:locked", materials.lock_id),
            "archive lock is initially locked",
        ),
        WorldRule::public(
            format!("lock-key:{}:{}", materials.lock_id, materials.key_id),
            "the established lock accepts this lawful key",
        ),
        WorldRule::public(
            format!("owner:{}:{}", materials.key_id, case.key_owner()),
            "authoritative key ownership",
        ),
        WorldRule::public(
            format!(
                "affordance:{}:{}",
                materials.lock_id, materials.affordance_id
            ),
            "use the lawful key on the established lock",
        ),
    ]);
    let pack = WorldPackSnapshot::new(
        materials.frozen.research_pack.pack.world_id.clone(),
        materials.fixture_id.clone(),
        rules,
    )
    .map_err(|error| error.code().to_string())?;
    let research_pack = ResearchWorldPack::from_pack(
        pack,
        materials.frozen.research_pack.npc_ids.clone(),
        materials.frozen.research_pack.location_ids.clone(),
    );
    research_pack
        .validate()
        .map_err(|error| error.code().to_string())?;
    Ok(research_pack)
}

fn lock_study_action_intent(
    materials: &LockStudyPilotMaterials,
    case: LockStudyCase,
) -> realworld::Result<ActionIntent> {
    ActionIntent::with_id(
        &format!("g1-wla-s1-{}-intent", case.name()),
        vec![ActionStep {
            step_id: format!("g1-wla-s1-{}-step", case.name()),
            depends_on: Vec::new(),
            action: Action::Interact {
                target_id: materials.lock_id.clone(),
                affordance_id: materials.affordance_id.clone(),
                arguments: BTreeMap::new(),
            },
        }],
    )
}

fn validate_lock_study_typed_lock_intent(
    intent: &ActionIntent,
    materials: &LockStudyPilotMaterials,
) -> std::result::Result<(), String> {
    intent
        .validate()
        .map_err(|error| format!("S1_ACTION_INTENT_{}", error.code()))?;
    if intent.steps.len() != 1 {
        return Err("S1_TYPED_LOCK_SINGLE_STEP_REQUIRED".into());
    }
    match &intent.steps[0].action {
        Action::Interact {
            target_id,
            affordance_id,
            arguments,
        } => {
            if !arguments.is_empty() {
                return Err("S1_TYPED_LOCK_ARGUMENTS_FORBIDDEN".into());
            }
            if target_id != &materials.lock_id {
                return Err("S1_TYPED_LOCK_TARGET_REQUIRED".into());
            }
            if affordance_id != &materials.affordance_id {
                return Err("S1_TYPED_LOCK_AFFORDANCE_REQUIRED".into());
            }
            Ok(())
        }
        _ => Err("S1_TYPED_LOCK_INTERACT_REQUIRED".into()),
    }
}

fn lock_study_profile(endpoint_url: String) -> ProviderProfile {
    ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "g1-wla-s1-loopback-fake".into(),
        endpoint_url,
        allowed_model_ids: vec!["fake-model".into()],
        requested_model: "fake-model".into(),
        credential_env_name: "G1_WLA_S1_CREDENTIAL_DISABLED".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature":0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some(LOCK_STUDY_PREFLIGHT_NONCE.into()),
    }
}

#[cfg(feature = "test-authority")]
fn lock_study_trusted_profile() -> ProviderProfile {
    ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "g1-wla-s1-trusted-loopback".into(),
        endpoint_url: "https://provider.example.test/v1/chat/completions".into(),
        allowed_model_ids: vec!["fake-model".into()],
        requested_model: "fake-model".into(),
        credential_env_name: "G1_WLA_S1_TRUSTED_CREDENTIAL_DISABLED".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature":0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some(LOCK_STUDY_PREFLIGHT_NONCE.into()),
    }
}

#[cfg(feature = "test-authority")]
fn lock_study_independent_base_digests() -> BTreeMap<String, String> {
    LOCK_STUDY_INDEPENDENT_BASE_DIGESTS
        .into_iter()
        .map(|(path, digest)| (path.into(), digest.into()))
        .collect()
}

#[cfg(feature = "test-authority")]
fn lock_study_loaded_base_digests(
    materials: &LockStudyPilotMaterials,
) -> Result<BTreeMap<String, String>, String> {
    LOCK_STUDY_INDEPENDENT_BASE_DIGESTS
        .into_iter()
        .map(|(path, _)| {
            materials
                .frozen
                .source_hashes
                .get(path)
                .cloned()
                .map(|digest| {
                    (
                        path.into(),
                        digest.strip_prefix("sha256:").unwrap_or(&digest).into(),
                    )
                })
                .ok_or_else(|| format!("S1_SOURCE_PIN_MISSING:{path}"))
        })
        .collect()
}

#[cfg(feature = "test-authority")]
fn lock_study_owner_capability(
    materials: &LockStudyPilotMaterials,
    branch_id: &str,
    job_id: &str,
    call_id: &str,
    request: &ModelRequest,
    profile: &ProviderProfile,
    now: u64,
    variant: &str,
) -> Result<SignedOwnerCapability, String> {
    let payload = OwnerCapabilityPayload {
        schema_version: realworld::trusted_single_send::OWNER_CAPABILITY_SCHEMA.into(),
        approval_id: format!("g1-s1-owner-approval-{variant}"),
        fixture_raw_sha256: LOCK_STUDY_EXPECTED_FIXTURE_RAW_DIGEST.into(),
        fixture_canonical_sha256: LOCK_STUDY_EXPECTED_FIXTURE_CANONICAL_DIGEST.into(),
        base7_sha256: lock_study_independent_base_digests(),
        world_id: materials.frozen.world_id.clone(),
        branch_id: branch_id.into(),
        actor_id: "npc-a".into(),
        job_id: job_id.into(),
        attempt_id: format!("{call_id}:attempt-0"),
        nonce: format!("g1-s1-owner-nonce-{variant}"),
        request_sha256: request.request_digest.clone(),
        request_length_bytes: request.body.len() as u64,
        provider_id: profile.provider_alias.clone(),
        https_origin: "https://provider.example.test".into(),
        https_path: "/v1/chat/completions".into(),
        model_id: profile.requested_model.clone(),
        inference_parameters: json!({"temperature":0}),
        max_output_tokens: 128,
        max_total_tokens_or_unknown: None,
        not_before: now.saturating_sub(60),
        expires_at: now.saturating_add(600),
        max_external_post: 1,
        retry: 0,
        redirect: 0,
    };
    let bytes = payload
        .canonical_bytes()
        .map_err(|error| error.code().to_string())?;
    let key_pair = Ed25519KeyPair::from_seed_unchecked(&LOCK_STUDY_TEST_OWNER_SEED)
        .map_err(|_| "S1_TEST_OWNER_KEY_INVALID".to_string())?;
    Ok(SignedOwnerCapability::from_parts(
        bytes.clone(),
        key_pair.sign(&bytes).as_ref().to_vec(),
    ))
}

fn local_fake_approval(profile: &ProviderProfile, fixture_digest: &str) -> LiveApproval {
    LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: "g1-wla-s1-offline-preflight".into(),
        stage: "A3".into(),
        implementation_manifest_digest: realworld::implementation_manifest::digest(),
        study_manifest_digest: format!("sha256:{}", "0".repeat(64)),
        provider_profile_digest: profile.digest().expect("S1 profile digest"),
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![fixture_digest.into()],
        limits: realworld::provider::ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 128,
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "offline-s1-preflight-not-live-authorization".into(),
        review_attestation_refs: vec![
            "sol-wla-s1-review-202611".into(),
            "g1-wla-s1-preflight".into(),
        ],
    }
}

fn write_lock_study_rejection(
    output: &Path,
    open_path: &Path,
    research_pack: &ResearchWorldPack,
    branch_id: &str,
    research_host: ResearchHost,
    open_runtime: OpenRuntime,
    projection_before: &Value,
    materials: &LockStudyPilotMaterials,
    research_pilot: bool,
    variant: &str,
    reason_code: &str,
    provider_result_saved: bool,
    action_intent_validate_called: bool,
    provider_request_count: usize,
    research_call_state: &str,
) -> Result<Value, (i32, String)> {
    drop(research_host);
    drop(open_runtime);
    let research_path = output.join("stores").join("research.sqlite");
    let sqlite_audit = sqlite_case_audit(&research_path, open_path).map_err(|error| (1, error))?;
    write_json(&output.join("sqlite_case_audit.json"), &sqlite_audit)?;
    let open_runtime =
        OpenRuntime::open_with_branch(open_path, research_pack.pack.clone(), branch_id)
            .map_err(|error| (1, error.code().into()))?;
    let projection_after = serde_json::to_value(
        open_runtime
            .projection()
            .map_err(|error| (1, error.code().into()))?,
    )
    .map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let typed_after = open_runtime
        .typed_lock_view(&AuthContext::Npc("npc-b".into()), &materials.lock_id)
        .map_err(|error| (1, error.code().into()))?
        .ok_or((1, "S1_INVALID_VARIANT_TYPED_LOCK_VIEW_MISSING".into()))?;
    let world_mutation = projection_after != *projection_before;
    if world_mutation || typed_after["lock_state"] != "locked" {
        return Err((1, "S1_INVALID_VARIANT_WORLD_MUTATION".into()));
    }
    let result = json!({
        "variant": variant,
        "rejected": true,
        "reason_code": reason_code,
        "provider_receipt_saved": provider_result_saved,
        "provider_result_saved": provider_result_saved,
        "research_call_state": research_call_state,
        "provider_request_count": provider_request_count,
        "action_intent_validate_called": action_intent_validate_called,
        "world_commit": false,
        "world_mutation": world_mutation,
        "lock_state_before": "locked",
        "lock_state_after": typed_after["lock_state"],
        "external_requests": u64::from(research_pilot),
        "real_model_calls": u64::from(research_pilot),
        "credentials_resolved": u64::from(research_pilot),
        "authorization_context_source": if research_pilot { "sol_conditional_research_pilot_delegation" } else { "outer_local_fake_authorization" },
        "fake_permit_local_only": !research_pilot,
        "core_self_signed_approval": false,
        "provider_result_source": "route_invoke_content_bytes"
    });
    write_json(&output.join("rejection.json"), &result)?;
    Ok(result)
}

fn run_lock_study_case(
    materials: &LockStudyPilotMaterials,
    case: LockStudyCase,
    output: &Path,
) -> Result<Value, (i32, String)> {
    let job_id = format!("g1-wla-s1-{}-actor-job", case.name());
    let intent =
        lock_study_action_intent(materials, case).map_err(|error| (1, error.code().into()))?;
    let intent_text = serde_json::to_string(&intent).map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let role_output = lock_study_role_output(&job_id, "act", &intent_text);
    let route = LockStudyLoopbackRoute::new(&role_output)?;
    let authorization = LocalFakeAuthorization::for_route(&route, materials)?;
    run_lock_study_core_case(
        materials,
        case,
        output,
        authorization.context(),
        &route,
        &job_id,
        "npc-a",
        case.name(),
    )
}

#[cfg(feature = "research-pilot")]
fn lock_study_live_outcome(case_result: &Value) -> &'static str {
    if case_result["research_call_state"] == "response_received_protocol_invalid" {
        "LIVE_RESPONSE_SCHEMA_REJECTED"
    } else if case_result["world_commit"] == true && case_result["world_mutation"] == true {
        "LIVE_S1_WORLD_EFFECT_OBSERVED_WITH_MODEL_PROVENANCE_UNVERIFIED"
    } else if case_result["research_call_state"] == "response_stored" {
        "LIVE_VALID_ROLE_NO_WORLD_EFFECT"
    } else {
        "LIVE_CASE_UNVERIFIED_AFTER_CAPTURE"
    }
}

#[cfg(all(test, feature = "research-pilot"))]
#[test]
fn lock_study_summary_keeps_protocol_rejection_distinct_from_valid_role() {
    let mut case = json!({
        "rejected": true,
        "reason_code": "INVALID_SCHEMA",
        "research_call_state": "response_received_protocol_invalid",
        "world_commit": false,
        "world_mutation": false
    });
    assert_eq!(
        lock_study_live_outcome(&case),
        "LIVE_RESPONSE_SCHEMA_REJECTED"
    );
    case["research_call_state"] = json!("response_stored");
    assert_eq!(
        lock_study_live_outcome(&case),
        "LIVE_VALID_ROLE_NO_WORLD_EFFECT"
    );
}

fn lock_study_action_intent_role_output_schema() -> Value {
    json!({
        "source_type": "ActionIntent",
        "source_module": "src/legacy/action.rs",
        "serde": "Serialize/Deserialize with deny_unknown_fields on ActionIntent, ActionStep, and Action",
        "encoding": "For kind=act, the outer text field is a JSON string; parse that string again as the nested object below.",
        "required_fields": ["intent_id", "steps"],
        "fields": {
            "intent_id": "string; ASCII, 1-128 bytes, no control characters",
            "steps": "non-empty array of ActionStep; at most 64"
        },
        "action_step": {
            "required_fields": ["step_id", "action"],
            "optional_fields": {
                "depends_on": "array of step_id strings; defaults to []; unique, existing references, and acyclic"
            },
            "step_id": "string; ASCII, 1-128 bytes, no control characters"
        },
        "action": {
            "tag_field": "kind",
            "variants": {
                "MOVE": {"required_fields": ["destination_id"]},
                "TRANSFER": {"required_fields": ["item_id", "to_actor_id"]},
                "COMMUNICATE": {"required_fields": ["recipient_ids", "channel", "speech_text"], "channel": ["whisper", "speech", "direct_message"]},
                "WAIT": {"required_fields": ["duration_ms"], "duration_ms": "integer from 1 through 3600000"},
                "INTERACT": {"required_fields": ["target_id", "affordance_id"], "optional_fields": {"arguments": "object of string keys to string values; defaults to {}"}},
                "CLARIFY": {"required_fields": ["missing_fields"]}
            }
        },
        "semantic_validation": [
            "ActionIntent::validate() runs before any world commit.",
            "All IDs come only from the actor-visible context; do not invent, copy private sealed data, or add actor_id to the nested object.",
            "The existing S1 typed-authority validator then decides whether the visible action is permitted; valid JSON is not permission."
        ]
    })
}

/// Add a source-accurate RoleOutput contract to the research-only S1 request.
/// The world envelope stays in the user message; the contract is a separate
/// system message so visible world text cannot redefine the output protocol.
/// It explains the double serialization without seeding a particular action.
fn lock_study_actor_intent_role_output_contract(job_id: &str) -> String {
    json!({
        "protocol": "r1.research/2.0",
        "role": "ActorIntent",
        "instruction": "Return exactly one JSON object matching the output contract. Do not add markdown, prose, or extra keys outside the object.",
        "output_contract": {
            "fields": {
                "version": "string; exact value r1.research/2.0",
                "job_id": format!("string; exact value {job_id}"),
                "kind": "one of idle, act, speak, clarify; ActorIntent commit support is idle/act/speak, while clarify fails closed without a world commit",
                "text": "string; at most 4096 bytes",
                "requested_listener_ids": "array of strings; must be [] for ActorIntent"
            },
            "action_intent_schema": lock_study_action_intent_role_output_schema(),
            "rules": [
                "Unknown fields are rejected.",
                "If kind is act, text must be a JSON string containing exactly one nested ActionIntent object matching action_intent_schema; do not put the outer RoleOutput fields inside text.",
                "Choose idle, speak, clarify, or act from the visible context; do not invent IDs, copy private sealed data, or force any action.",
                "A visible actor_intent_affordance is descriptive source data only, not an output template and not a prefilled ActionIntent.",
                "If an action is not justified by the visible context, choose idle."
            ],
            "example": {
                "version": "r1.research/2.0",
                "job_id": job_id,
                "kind": "idle",
                "text": "No supported action is justified by the visible context.",
                "requested_listener_ids": []
            }
        }
    })
    .to_string()
}

fn lock_study_actor_intent_request_with_contract(
    request_id: &str,
    job_id: &str,
    model: &str,
    research_body: &[u8],
) -> realworld::Result<ModelRequest> {
    let base = ModelRequest::from_research_envelope(
        request_id,
        job_id,
        ResearchRole::ActorIntent,
        model,
        research_body,
    )?;
    let mut body = parse_json_strict(&base.body)?;
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| realworld::Error::from_code("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    messages.insert(
        0,
        json!({
            "role": "system",
            "content": lock_study_actor_intent_role_output_contract(job_id)
        }),
    );
    let body = canonical_json(&body)?;
    ModelRequest::new(request_id, job_id, ResearchRole::ActorIntent, model, body)
}

fn lock_study_action_intent_decode_diagnostic(error: &serde_json::Error) -> Value {
    let message = error.to_string();
    let classification = if message.contains("unknown field") {
        "WRONG_OBJECT_SHAPE"
    } else if message.contains("missing field") {
        "MISSING_FIELD"
    } else if message.contains("unknown variant") || message.contains("invalid value") {
        "ENUM_OR_ID_INVALID"
    } else {
        match error.classify() {
            serde_json::error::Category::Syntax | serde_json::error::Category::Eof => "JSON_SYNTAX",
            serde_json::error::Category::Data => "WRONG_OBJECT_SHAPE",
            serde_json::error::Category::Io => "UNAVAILABLE",
        }
    };
    let field = ["unknown field `", "missing field `", "unknown variant `"]
        .iter()
        .find_map(|marker| {
            message.find(marker).and_then(|start| {
                let value = &message[start + marker.len()..];
                value.find('`').map(|end| value[..end].to_owned())
            })
        });
    json!({
        "decoder": "serde_json::from_str::<ActionIntent>",
        "parse": "failed",
        "classification": classification,
        "serde_category": format!("{:?}", error.classify()),
        "line": error.line(),
        "column": error.column(),
        "field": field,
        "validator_called": false
    })
}

fn run_lock_study_core_case(
    materials: &LockStudyPilotMaterials,
    case: LockStudyCase,
    output: &Path,
    authorization: &LockStudyAuthorizationContext,
    route: &dyn LockStudyProviderRoute,
    job_id: &str,
    actor_id: &str,
    variant: &str,
) -> Result<Value, (i32, String)> {
    let research_pack =
        build_lock_study_research_pack(materials, case).map_err(|error| (2, error))?;
    let pack_digest = research_pack.pack.digest.clone();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| (1, "CLOCK_UNAVAILABLE".into()))?
        .as_nanos();
    let root = output.join("stores");
    fs::create_dir_all(&root).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let research_path = root.join("research.sqlite");
    let open_path = root.join("open.sqlite");
    let branch_id = format!("g1-wla-s1-{}", case.name());
    let mut research_host = ResearchHost::create(
        &research_path,
        research_pack.clone(),
        &branch_id,
        &format!("g1-wla-s1-session-{}-{stamp}", case.name()),
    )
    .map_err(|error| (1, error.code().into()))?;
    let mut open_runtime =
        OpenRuntime::create_with_branch(&open_path, research_pack.pack.clone(), &branch_id)
            .map_err(|error| (1, error.code().into()))?;
    let projection_before = serde_json::to_value(
        open_runtime
            .projection()
            .map_err(|error| (1, error.code().into()))?,
    )
    .map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let typed_before = open_runtime
        .typed_lock_view(&AuthContext::Npc("npc-b".into()), &materials.lock_id)
        .map_err(|error| (1, error.code().into()))?
        .ok_or((1, "S1_TYPED_LOCK_VIEW_MISSING".into()))?;
    if typed_before["lock_state"] != "locked" {
        return Err((1, "S1_INITIAL_LOCK_NOT_LOCKED".into()));
    }
    let stale_source = open_runtime
        .typed_lock_public_source(&AuthContext::Npc("npc-b".into()), &materials.lock_id)
        .map_err(|error| (1, error.code().into()))?
        .ok_or((1, "S1_STALE_SOURCE_MISSING".into()))?;
    let stale_source_provenance = stale_source.provenance();

    if authorization.kind() != LockStudyAuthorizationKind::LocalFakeOnly
        && !authorization.is_research_pilot()
    {
        return Err((3, "S1_AUTHORIZATION_CONTEXT_UNVERIFIED".into()));
    }
    let authorization_profile = authorization.profile();
    let route_profile = route.profile();
    let authorization_profile_digest = authorization_profile
        .digest()
        .map_err(|error| (3, error.code().into()))?;
    let route_profile_digest = route_profile
        .digest()
        .map_err(|error| (3, error.code().into()))?;
    if authorization_profile_digest != route_profile_digest
        || authorization.approval().provider_profile_digest != authorization_profile_digest
        || authorization.review_catalog().approved_material_digests
            != vec![materials.fixture_digest.clone()]
    {
        return Err((3, "S1_AUTHORIZATION_CONTEXT_MISMATCH".into()));
    }
    #[cfg(feature = "test-authority")]
    let (profile, approval) = if actor_id == "npc-a" {
        let profile = lock_study_trusted_profile();
        let approval = local_fake_approval(&profile, &materials.fixture_digest);
        (profile, approval)
    } else {
        (
            authorization_profile.clone(),
            authorization.approval().clone(),
        )
    };
    #[cfg(not(feature = "test-authority"))]
    let (profile, approval) = (
        authorization_profile.clone(),
        authorization.approval().clone(),
    );
    let review_refs = approval.review_attestation_refs.clone();
    let now = trusted_unix_seconds()?;
    let pending = research_host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            job_id,
            actor_id,
            &materials.fixture_digest,
        )
        .map_err(|error| (1, error.code().into()))?;
    let request = lock_study_actor_intent_request_with_contract(
        &pending.call_id,
        &pending.job_id,
        &profile.requested_model,
        &pending.request_bytes,
    )
    .map_err(|error| (1, error.code().into()))?;
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &review_refs.iter().map(String::as_str).collect::<Vec<_>>(),
        now,
        ResearchRole::ActorIntent,
        &materials.fixture_digest,
        &pending.job_id,
        &request.request_digest,
    )
    .map_err(|error| (3, error.code().into()))?;
    let context =
        ProviderInvocationContext::from_trusted_clock(profile.clone(), &materials.fixture_digest)
            .map_err(|error| (3, error.code().into()))?;
    let reservation = research_host
        .reserve_provider_send_with_body(&pending.call_id, &request.request_digest, &request.body)
        .map_err(|error| (1, error.code().into()))?;
    #[cfg(feature = "test-authority")]
    let owner_reservation = if actor_id == "npc-a" {
        let signed = lock_study_owner_capability(
            materials,
            &branch_id,
            job_id,
            &pending.call_id,
            &request,
            &profile,
            now,
            variant,
        )
        .map_err(|error| (3, error))?;
        let verified = OwnerAuthority::test_pinned()
            .verify(&signed)
            .map_err(|error| (3, error.code().into()))?;
        let loaded_base7 = lock_study_loaded_base_digests(materials).map_err(|error| (3, error))?;
        verified
            .payload()
            .validate_external_source_pins(
                &materials.fixture_raw_digest,
                &materials.fixture_digest,
                &loaded_base7,
            )
            .map_err(|error| (3, error.code().into()))?;
        let material_identity = LockStudyBoundMaterialIdentity::from_loaded_source_pins(
            &materials.fixture_raw_digest,
            &materials.fixture_digest,
            loaded_base7,
            &research_host.head().world_id,
            &research_host.head().branch_id,
            &research_host.head().projection_digest,
        )
        .map_err(|error| (3, error.code().into()))?;
        let prepared_scope = research_host
            .bind_trusted_single_send_scope(&verified, &material_identity, &request)
            .map_err(|error| (3, error.code().into()))?;
        Some(
            research_host
                .reserve_trusted_single_send(&verified, &prepared_scope)
                .map_err(|error| (3, error.code().into()))?,
        )
    } else {
        None
    };
    fs::write(output.join("wire_request.body"), &request.body)
        .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    #[cfg(feature = "test-authority")]
    let provider_result = if let Some(owner_reservation) = owner_reservation.as_ref() {
        let transport = route
            .trusted_transport()
            .ok_or((1, "S1_TRUSTED_TRANSPORT_UNAVAILABLE".into()))?;
        research_host
            .invoke_trusted_single_send(
                transport.as_ref(),
                owner_reservation,
                &permit,
                &request,
                &context,
                &reservation,
                &CancellationToken::new(),
            )
            .map_err(|error| (1, error.code().into()))?
    } else {
        route
            .invoke(&permit, &request, &context, &reservation)
            .map_err(|error| (1, error.code().into()))?
    };
    #[cfg(not(feature = "test-authority"))]
    let provider_result = route
        .invoke(&permit, &request, &context, &reservation)
        .map_err(|error| (1, error.code().into()))?;
    if route.request_count() != 1 {
        return Err((1, "S1_FAKE_HTTP_REQUEST_COUNT".into()));
    }
    let response_bytes = provider_result.content_bytes.clone();
    fs::write(output.join("wire_response.content"), &response_bytes)
        .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let outcome = match research_host.accept_provider_result(
        &pending.call_id,
        &pending.request_digest,
        provider_result.clone(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            research_host
                .record_protocol_invalid_response(
                    &pending.call_id,
                    &pending.request_digest,
                    &provider_result,
                    error.code(),
                )
                .map_err(|receipt_error| (1, receipt_error.code().into()))?;
            return write_lock_study_rejection(
                output,
                &open_path,
                &research_pack,
                &branch_id,
                research_host,
                open_runtime,
                &projection_before,
                materials,
                authorization.is_research_pilot(),
                variant,
                error.code(),
                false,
                false,
                route.request_count(),
                "response_received_protocol_invalid",
            );
        }
    };
    if outcome.output.kind != "act" {
        return write_lock_study_rejection(
            output,
            &open_path,
            &research_pack,
            &branch_id,
            research_host,
            open_runtime,
            &projection_before,
            materials,
            authorization.is_research_pilot(),
            variant,
            "S1_ROLE_OUTPUT_NOT_ACT",
            true,
            false,
            route.request_count(),
            "response_stored",
        );
    }
    let action_intent: ActionIntent = match serde_json::from_str(&outcome.output.text) {
        Ok(intent) => intent,
        Err(error) => {
            write_json(
                &output.join("action_intent_decode_diagnostic.json"),
                &lock_study_action_intent_decode_diagnostic(&error),
            )?;
            return write_lock_study_rejection(
                output,
                &open_path,
                &research_pack,
                &branch_id,
                research_host,
                open_runtime,
                &projection_before,
                materials,
                authorization.is_research_pilot(),
                variant,
                "S1_ACTION_INTENT_INVALID",
                true,
                false,
                route.request_count(),
                "response_stored",
            );
        }
    };
    if let Err(error) = action_intent.validate() {
        let reason_code = format!("S1_ACTION_INTENT_{}", error.code());
        return write_lock_study_rejection(
            output,
            &open_path,
            &research_pack,
            &branch_id,
            research_host,
            open_runtime,
            &projection_before,
            materials,
            authorization.is_research_pilot(),
            variant,
            &reason_code,
            true,
            true,
            route.request_count(),
            "response_stored",
        );
    }
    if actor_id != "npc-a" {
        return write_lock_study_rejection(
            output,
            &open_path,
            &research_pack,
            &branch_id,
            research_host,
            open_runtime,
            &projection_before,
            materials,
            authorization.is_research_pilot(),
            variant,
            "S1_ACTOR_PRINCIPAL_MISMATCH",
            true,
            true,
            route.request_count(),
            "response_stored",
        );
    }
    if let Err(error) = validate_lock_study_typed_lock_intent(&action_intent, materials) {
        return write_lock_study_rejection(
            output,
            &open_path,
            &research_pack,
            &branch_id,
            research_host,
            open_runtime,
            &projection_before,
            materials,
            authorization.is_research_pilot(),
            variant,
            &error,
            true,
            true,
            route.request_count(),
            "response_stored",
        );
    }
    let ticket = research_host
        .prepare_provider_commit(&outcome)
        .map_err(|error| (1, error.code().into()))?;
    let submission = open_runtime
        .commit_provider_role_outcome(
            &mut research_host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: format!("g1-wla-s1-{}-record", case.name()),
                scheduler_key: format!("g1-wla-s1-{}-scheduler", case.name()),
                actor_id: actor_id.into(),
                mind_update: None,
            },
        )
        .map_err(|error| (1, error.code().into()))?;
    #[cfg(feature = "test-authority")]
    if let Some(owner_reservation) = owner_reservation.as_ref() {
        research_host
            .commit_trusted_single_send(owner_reservation)
            .map_err(|error| (1, error.code().into()))?;
    }
    #[cfg(feature = "test-authority")]
    let trusted_single_send_status = owner_reservation
        .as_ref()
        .and_then(|reservation| {
            research_host
                .trusted_single_send_entry(reservation.approval_id())
                .ok()
                .flatten()
        })
        .map(|entry| entry.status);
    #[cfg(not(feature = "test-authority"))]
    let trusted_single_send_status: Option<String> = None;
    let execution = open_runtime
        .research_action_intent_execution(&action_intent.intent_id)
        .map_err(|error| (1, error.code().into()))?
        .ok_or((1, "S1_ACTION_EXECUTION_MISSING".into()))?;
    let projection_after = serde_json::to_value(
        open_runtime
            .projection()
            .map_err(|error| (1, error.code().into()))?,
    )
    .map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let typed_after = open_runtime
        .typed_lock_view(&AuthContext::Npc("npc-b".into()), &materials.lock_id)
        .map_err(|error| (1, error.code().into()))?
        .ok_or((1, "S1_TYPED_LOCK_VIEW_MISSING_AFTER".into()))?;
    let events = open_runtime
        .events()
        .map_err(|error| (1, error.code().into()))?;
    let event = events
        .last()
        .cloned()
        .ok_or((1, "S1_EVENT_MISSING".into()))?;
    let research_head_before_reopen = research_host.head().clone();
    let research_projection_before_reopen = research_host.projection();
    drop(research_host);
    drop(open_runtime);

    let reopened_session = format!("g1-wla-s1-reopened-session-{}-{stamp}", case.name());
    let mut research_host = ResearchHost::open(&research_path, &reopened_session)
        .map_err(|error| (1, error.code().into()))?;
    // Ordinary recovery deliberately pauses the writer. Explicitly resume
    // this owned case before testing source authorization or preparing calls.
    // Resume must not bypass an unresolved provider reconciliation.
    research_host
        .resume(&reopened_session)
        .map_err(|error| (1, error.code().into()))?;
    if research_host.head().record_seq != research_head_before_reopen.record_seq
        || research_host.head().record_digest != research_head_before_reopen.record_digest
        || research_host.projection() != research_projection_before_reopen
    {
        return Err((1, "S1_REOPENED_RESEARCH_HISTORY_MISMATCH".into()));
    }
    let open_runtime =
        OpenRuntime::open_with_branch(&open_path, research_pack.pack.clone(), &branch_id)
            .map_err(|error| (1, error.code().into()))?;
    #[cfg(feature = "test-authority")]
    let reopened_trusted_single_send_status = owner_reservation
        .as_ref()
        .and_then(|reservation| {
            research_host
                .trusted_single_send_entry(reservation.approval_id())
                .ok()
                .flatten()
        })
        .map(|entry| entry.status);
    #[cfg(not(feature = "test-authority"))]
    let reopened_trusted_single_send_status: Option<String> = None;
    #[cfg(feature = "test-authority")]
    if owner_reservation.is_some()
        && reopened_trusted_single_send_status.as_deref() != Some("COMMITTED")
    {
        return Err((1, "S1_REOPENED_TRUSTED_SEND_STATUS_MISMATCH".into()));
    }
    let reopened_projection = open_runtime
        .projection()
        .map_err(|error| (1, error.code().into()))?;
    let reopened_projection_value =
        serde_json::to_value(&reopened_projection).map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let reopened_typed = open_runtime
        .typed_lock_view(&AuthContext::Npc("npc-b".into()), &materials.lock_id)
        .map_err(|error| (1, error.code().into()))?
        .ok_or((1, "S1_REOPENED_TYPED_LOCK_VIEW_MISSING".into()))?;
    if reopened_typed["lock_state"] != typed_after["lock_state"] {
        return Err((1, "S1_REOPENED_TYPED_LOCK_STATE_MISMATCH".into()));
    }

    let reopened_projection_digest = reopened_projection
        .semantic_digest()
        .map_err(|error| (1, error.code().into()))?;
    let current_projection_identity = json!({
        "world_id": reopened_projection.world_id,
        "branch_id": reopened_projection.branch_id,
        "event_head_seq": reopened_projection.seq.to_string(),
        "event_head_digest": reopened_projection.head_digest,
        "projection_digest": reopened_projection_digest,
    });
    let stale_call_count_before =
        sqlite_table_count(&research_path, "open_research_v2_calls").map_err(|error| (1, error))?;
    let stale_pending_call_count_before =
        sqlite_pending_call_count(&research_path).map_err(|error| (1, error))?;
    let stale_request_bytes_before =
        sqlite_request_bytes_total(&research_path).map_err(|error| (1, error))?;
    let stale_provider_request_count_before = route.request_count();
    let stale_source_error = match open_runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
            &mut research_host,
            ResearchRole::ActorIntent,
            &format!("g1-wla-s1-{}-stale-source-attempt", case.name()),
            "npc-b",
            &materials.fixture_digest,
            std::slice::from_ref(&stale_source),
        ) {
        Ok(_) => return Err((1, "S1_STALE_SOURCE_ACCEPTED_AT_RESEARCH_HOST_ENTRY".into())),
        Err(error) => error.code().to_string(),
    };
    let stale_call_count_after =
        sqlite_table_count(&research_path, "open_research_v2_calls").map_err(|error| (1, error))?;
    let stale_pending_call_count_after =
        sqlite_pending_call_count(&research_path).map_err(|error| (1, error))?;
    let stale_request_bytes_after =
        sqlite_request_bytes_total(&research_path).map_err(|error| (1, error))?;
    let stale_projection_after_attempt = serde_json::to_value(
        open_runtime
            .projection()
            .map_err(|error| (1, error.code().into()))?,
    )
    .map_err(|_| (1, "SERIALIZE_ERROR".into()))?;
    let stale_source_world_mutation = stale_projection_after_attempt != reopened_projection_value;
    if stale_source_error != "UNAUTHORIZED_SOURCE"
        || stale_call_count_before != stale_call_count_after
        || stale_pending_call_count_before != stale_pending_call_count_after
        || stale_request_bytes_before != stale_request_bytes_after
        || stale_source_world_mutation
        || route.request_count() != stale_provider_request_count_before
    {
        return Err((1, "S1_STALE_SOURCE_ORACLE_MISMATCH".into()));
    }
    write_json(
        &output.join("stale_source_rejection.json"),
        &json!({
            "production_entry": "OpenRuntime::prepare_research_call_for_actor_with_material_and_authoritative_public_sources -> ResearchHost::prepare_call_for_actor_with_material_and_authoritative_public_sources_after_guard",
            "error_code": stale_source_error,
            "source_provenance_before": stale_source_provenance,
            "current_projection_identity": current_projection_identity,
            "current_event_seq_before": reopened_projection_value["seq"],
            "current_event_seq_after": stale_projection_after_attempt["seq"],
            "persisted_call_count_before": stale_call_count_before,
            "persisted_call_count_after": stale_call_count_after,
            "pending_call_count_before": stale_pending_call_count_before,
            "pending_call_count_after": stale_pending_call_count_after,
            "request_bytes_total_before": stale_request_bytes_before,
            "request_bytes_total_after": stale_request_bytes_after,
            "request_bytes_created": stale_request_bytes_after.saturating_sub(stale_request_bytes_before),
            "provider_request_count_before": stale_provider_request_count_before,
            "provider_request_count_after": route.request_count(),
            "world_mutation": stale_source_world_mutation,
            "side_effect_free": true
        }),
    )?;

    let forged_lock_state = if case.expected_lock_state() == "unlocked" {
        "locked"
    } else {
        "unlocked"
    };
    let mut forged_payload = reopened_typed.clone();
    forged_payload["lock_state"] = Value::String(forged_lock_state.into());
    let forged_source = ResearchSource::new_public(
        &reopened_projection.world_id,
        &reopened_projection.branch_id,
        &format!("typed-lock-state:{}", materials.lock_id),
        "persisted_typed_lock_state",
        forged_payload,
    )
    .map_err(|error| (1, error.code().into()))?;
    let forged_call_count_before =
        sqlite_table_count(&research_path, "open_research_v2_calls").map_err(|error| (1, error))?;
    let forged_public_source_error = match research_host
        .prepare_call_for_actor_with_material_and_public_sources(
            ResearchRole::ActorIntent,
            &format!("g1-wla-s1-{}-forged-public-source", case.name()),
            "npc-b",
            &materials.fixture_digest,
            &[forged_source],
        ) {
        Ok(_) => return Err((1, "S1_FORGED_PUBLIC_SOURCE_ACCEPTED".into())),
        Err(error) => error.code().to_string(),
    };
    let forged_call_count_after =
        sqlite_table_count(&research_path, "open_research_v2_calls").map_err(|error| (1, error))?;
    if forged_public_source_error != "UNAUTHORIZED_SOURCE"
        || forged_call_count_before != forged_call_count_after
    {
        return Err((1, "S1_FORGED_PUBLIC_SOURCE_ORACLE_MISMATCH".into()));
    }
    write_json(
        &output.join("forged_public_source_rejection.json"),
        &json!({
            "error_code": forged_public_source_error,
            "forged_lock_state": forged_lock_state,
            "persisted_call_count_before": forged_call_count_before,
            "persisted_call_count_after": forged_call_count_after,
            "side_effect_free": true
        }),
    )?;

    let npc_b_source = open_runtime
        .typed_lock_public_source(&AuthContext::Npc("npc-b".into()), &materials.lock_id)
        .map_err(|error| (1, error.code().into()))?
        .ok_or((1, "S1_TYPED_LOCK_SOURCE_MISSING".into()))?;
    let npc_b_source_provenance = npc_b_source.provenance();
    let npc_b_pending = open_runtime
        .prepare_research_call_for_actor_with_material_and_authoritative_public_sources(
            &mut research_host,
            ResearchRole::ActorIntent,
            &format!("g1-wla-s1-{}-npc-b-next-job", case.name()),
            "npc-b",
            &materials.fixture_digest,
            std::slice::from_ref(&npc_b_source),
        )
        .map_err(|error| (1, error.code().into()))?;
    let npc_b_next_request = lock_study_actor_intent_request_with_contract(
        &npc_b_pending.call_id,
        &npc_b_pending.job_id,
        &profile.requested_model,
        &npc_b_pending.request_bytes,
    )
    .map_err(|error| (1, error.code().into()))?;
    let npc_b_lock_state =
        lock_study_model_body_lock_state(&npc_b_next_request.body, &materials.lock_id)
            .map_err(|error| (1, error))?
            .ok_or((1, "S1_NPC_B_LOCK_STATE_MISSING".into()))?;
    let npc_b_input_private_absent = lock_study_private_absent(&npc_b_next_request.body);
    if npc_b_lock_state != typed_after["lock_state"].as_str().unwrap_or_default()
        || npc_b_lock_state != case.expected_lock_state()
        || !npc_b_input_private_absent
    {
        return Err((1, "S1_NPC_B_SERIALIZED_VIEW_MISMATCH".into()));
    }

    let execution_status = execution["status"].as_str().unwrap_or_default();
    let reason_code = execution["execution"]["step_results"][0]["reason_code"]
        .as_str()
        .unwrap_or_default();
    if execution_status != case.expected_status() || reason_code != case.expected_reason() {
        return Err((1, "S1_EXECUTION_ORACLE_MISMATCH".into()));
    }

    drop(research_host);
    drop(open_runtime);
    let reopened_open_snapshot =
        sqlite_persistent_snapshot(&open_path).map_err(|error| (1, error))?;
    let reopened_research_snapshot =
        sqlite_persistent_snapshot(&research_path).map_err(|error| (1, error))?;
    let sqlite_audit = sqlite_case_audit(&research_path, &open_path).map_err(|error| (1, error))?;
    write_json(&output.join("sqlite_case_audit.json"), &sqlite_audit)?;
    write_json(
        &output.join("reopened_open_projection.json"),
        &reopened_projection_value,
    )?;
    write_json(
        &output.join("reopened_open_persistent_snapshot.json"),
        &reopened_open_snapshot,
    )?;
    write_json(
        &output.join("reopened_research_persistent_snapshot.json"),
        &reopened_research_snapshot,
    )?;

    fs::write(output.join("wire_request.body"), &request.body)
        .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    fs::write(output.join("wire_response.content"), &response_bytes)
        .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    fs::write(
        output.join("npc_b_next_provider_input.body"),
        &npc_b_next_request.body,
    )
    .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let case_result = json!({
        "case": case.name(),
        "actor_id": actor_id,
        "key_owner": case.key_owner(),
        "typed_lock_target": materials.lock_id,
        "lawful_key_id": materials.key_id,
        "affordance_id": materials.affordance_id,
        "pack_digest": pack_digest,
        "material_digest": materials.fixture_digest,
        "fixture_canonical_sha256": materials.fixture_digest,
        "fixture_raw_sha256": materials.fixture_raw_digest,
        "provider_profile_digest": profile.digest().map_err(|error| (3, error.code().into()))?,
        "context_digest": pending.context_digest,
        "request_digest": request.request_digest,
        "provider_response_digest": outcome.response_digest,
        "provider_request_count": route.request_count(),
        "authorization_context_source": authorization.source(),
        "authorization_mode": authorization.kind().label(),
        "authorization_verified_before_core": true,
        "fake_permit_local_only": authorization.kind() == LockStudyAuthorizationKind::LocalFakeOnly,
        "core_self_signed_approval": false,
        "provider_result_source": "route_invoke_content_bytes",
        "trusted_single_send_path": if authorization.is_research_pilot() { "RESEARCH_PILOT_SINGLE_SEND" } else if cfg!(feature = "test-authority") && actor_id == "npc-a" { "TEST_PINNED_OWNER_SINGLE_SEND" } else { "LOCAL_FAKE_ROUTE_ONLY" },
        "trusted_source_pins_verified": cfg!(feature = "test-authority") && actor_id == "npc-a",
        "trusted_single_send_status": trusted_single_send_status,
        "reopened_trusted_single_send_status": reopened_trusted_single_send_status,
        "action_intent_validate_called": true,
        "provider_result_saved": true,
        "world_commit": true,
        "world_mutation": true,
        "execution_status": execution_status,
        "reason_code": reason_code,
        "lock_state_before": typed_before["lock_state"],
        "lock_state_after": typed_after["lock_state"],
        "npc_b_input_lock_state": npc_b_lock_state,
        "npc_b_input_contains_lock_state": true,
        "npc_b_request_private_absent": npc_b_input_private_absent,
        "wire_request_body_sha256": pilot_digest_bytes(&request.body),
        "wire_response_content_sha256": pilot_digest_bytes(&response_bytes),
        "npc_b_next_provider_input_sha256": pilot_digest_bytes(&npc_b_next_request.body),
        "projection_before": projection_before,
        "projection_after": projection_after,
        "event_id": event.event_id,
        "event": serde_json::to_value(&event).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
        "action_execution": execution,
        "typed_view_before": typed_before,
        "typed_view_after": typed_after,
        "reopened_authoritative_projection": true,
        "reopen_world_id": reopened_projection.world_id,
        "reopen_branch_id": reopened_projection.branch_id,
        "reopen_lock_id": materials.lock_id,
        "reopen_event_head_seq": reopened_projection.seq.to_string(),
        "reopen_event_head_digest": reopened_projection.head_digest,
        "reopen_source_provenance": npc_b_source_provenance,
        "current_source_accepted": true,
        "current_source_prepare_call_id": npc_b_pending.call_id,
        "forged_public_source_rejected": true,
        "forged_public_source_error": forged_public_source_error,
        "stale_source_rejected": true,
        "stale_source_error": stale_source_error,
        "stale_source_production_entry": "OpenRuntime::prepare_research_call_for_actor_with_material_and_authoritative_public_sources -> ResearchHost::prepare_call_for_actor_with_material_and_authoritative_public_sources_after_guard",
        "stale_source_call_count_before": stale_call_count_before,
        "stale_source_call_count_after": stale_call_count_after,
        "stale_source_pending_call_count_before": stale_pending_call_count_before,
        "stale_source_pending_call_count_after": stale_pending_call_count_after,
        "stale_source_request_bytes_created": stale_request_bytes_after.saturating_sub(stale_request_bytes_before),
        "stale_source_provider_request_count": route.request_count(),
        "stale_source_world_mutation": stale_source_world_mutation,
        "stale_source_event_seq_before": stale_source_provenance["event_head_seq"],
        "stale_source_event_seq_after": reopened_projection_value["seq"],
        "reopened_open_persistent_snapshot_sha256": pilot_digest_bytes(&canonical_json(&reopened_open_snapshot).map_err(|_| (1, "SERIALIZE_ERROR".into()))?),
        "reopened_research_persistent_snapshot_sha256": pilot_digest_bytes(&canonical_json(&reopened_research_snapshot).map_err(|_| (1, "SERIALIZE_ERROR".into()))?),
        "persistent_stores_retained": true,
        "submission_status": format!("{:?}", submission.status),
        "live_pilot_authorized": authorization.is_research_pilot(),
        "autonomy_demonstrated": false,
        "external_requests": u64::from(authorization.is_research_pilot()),
        "real_model_calls": u64::from(authorization.is_research_pilot()),
        "credentials_resolved": u64::from(authorization.is_research_pilot())
    });
    write_json(&output.join("case_result.json"), &case_result)?;
    Ok(json!({
        "case": case.name(),
        "key_owner": case.key_owner(),
        "typed_lock_target": materials.lock_id,
        "execution_status": execution_status,
        "reason_code": reason_code,
        "lock_state_before": "locked",
        "lock_state_after": case.expected_lock_state(),
        "npc_b_input_lock_state": npc_b_lock_state,
        "npc_b_input_contains_lock_state": true,
        "npc_b_request_private_absent": npc_b_input_private_absent,
        "provider_request_count": route.request_count(),
        "event_id": event.event_id,
        "reopened_authoritative_projection": true,
        "reopen_world_id": reopened_projection_value["world_id"],
        "reopen_branch_id": reopened_projection_value["branch_id"],
        "reopen_lock_id": materials.lock_id,
        "reopen_event_head_seq": reopened_projection_value["seq"],
        "forged_public_source_rejected": true,
        "forged_public_source_error": forged_public_source_error,
        "stale_source_rejected": true,
        "stale_source_error": stale_source_error,
        "stale_source_production_entry": "OpenRuntime::prepare_research_call_for_actor_with_material_and_authoritative_public_sources -> ResearchHost::prepare_call_for_actor_with_material_and_authoritative_public_sources_after_guard",
        "stale_source_call_count_before": stale_call_count_before,
        "stale_source_call_count_after": stale_call_count_after,
        "stale_source_pending_call_count_before": stale_pending_call_count_before,
        "stale_source_pending_call_count_after": stale_pending_call_count_after,
        "stale_source_request_bytes_created": stale_request_bytes_after.saturating_sub(stale_request_bytes_before),
        "stale_source_provider_request_count": route.request_count(),
        "stale_source_world_mutation": stale_source_world_mutation,
        "stale_source_event_seq_before": stale_source_provenance["event_head_seq"],
        "stale_source_event_seq_after": reopened_projection_value["seq"],
        "case_result": format!("{}/case_result.json", case.name())
    }))
}

fn lock_study_serialized_lock_state(
    request_bytes: &[u8],
    lock_id: &str,
) -> std::result::Result<Option<String>, String> {
    let envelope = parse_json_strict(request_bytes)
        .map_err(|error| format!("S1_NPC_B_INPUT_{}", error.code()))?;
    let sources = envelope
        .get("context")
        .and_then(|context| context.get("visible_sources"))
        .and_then(Value::as_array)
        .ok_or_else(|| "S1_NPC_B_INPUT_SOURCES_MISSING".to_string())?;
    Ok(sources.iter().find_map(|source| {
        (source.get("kind").and_then(Value::as_str) == Some("persisted_typed_lock_state")
            && source
                .get("payload")
                .and_then(|payload| payload.get("lock_id"))
                .and_then(Value::as_str)
                == Some(lock_id))
        .then(|| {
            source
                .get("payload")
                .and_then(|payload| payload.get("lock_state"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
    }))
}

fn lock_study_model_body_lock_state(
    body: &[u8],
    lock_id: &str,
) -> std::result::Result<Option<String>, String> {
    let request = parse_json_strict(body)
        .map_err(|error| format!("S1_NPC_B_MODEL_INPUT_{}", error.code()))?;
    let content = request
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| {
            messages
                .iter()
                .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        })
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| "S1_NPC_B_MODEL_INPUT_CONTENT_MISSING".to_string())?;
    lock_study_serialized_lock_state(content.as_bytes(), lock_id)
}

fn lock_study_private_absent(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    !text.contains("private:npc-a:sealed-secret")
        && !text.contains("npc-a secret seal")
        && !text.contains("sealed secret")
}

fn sqlite_table_count(path: &Path, table: &str) -> std::result::Result<u64, String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "SQLITE_SNAPSHOT_OPEN".to_string())?;
    let sql = format!("SELECT COUNT(*) FROM \"{}\"", table.replace('"', "\"\""));
    connection
        .query_row(&sql, [], |row| row.get::<_, i64>(0))
        .map(|count| count as u64)
        .map_err(|_| "SQLITE_SNAPSHOT_QUERY".to_string())
}

fn sqlite_pending_call_count(path: &Path) -> std::result::Result<u64, String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "SQLITE_SNAPSHOT_OPEN".to_string())?;
    connection
        .query_row(
            "SELECT COUNT(*) FROM open_research_v2_calls WHERE state IN ('issued','send_reserved','response_stored')",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value.max(0) as u64)
        .map_err(|_| "SQLITE_SNAPSHOT_QUERY".to_string())
}

fn sqlite_request_bytes_total(path: &Path) -> std::result::Result<u64, String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "SQLITE_SNAPSHOT_OPEN".to_string())?;
    connection
        .query_row(
            "SELECT COALESCE(SUM(LENGTH(request_bytes)),0) FROM open_research_v2_calls",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value.max(0) as u64)
        .map_err(|_| "SQLITE_SNAPSHOT_QUERY".to_string())
}

fn sqlite_integrity_check(path: &Path) -> std::result::Result<String, String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "SQLITE_AUDIT_OPEN".to_string())?;
    connection
        .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
        .map_err(|_| "SQLITE_AUDIT_INTEGRITY".to_string())
}

fn sqlite_query_rows(path: &Path, query: &str) -> std::result::Result<Vec<Value>, String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "SQLITE_AUDIT_OPEN".to_string())?;
    let mut statement = connection
        .prepare(query)
        .map_err(|_| "SQLITE_AUDIT_QUERY".to_string())?;
    let columns = statement
        .column_names()
        .into_iter()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let mut rows = statement
        .query([])
        .map_err(|_| "SQLITE_AUDIT_QUERY".to_string())?;
    let mut values = Vec::new();
    while let Some(row) = rows.next().map_err(|_| "SQLITE_AUDIT_QUERY".to_string())? {
        let mut object = serde_json::Map::new();
        for (index, column) in columns.iter().enumerate() {
            let value = row
                .get_ref(index)
                .map_err(|_| "SQLITE_AUDIT_VALUE".to_string())?;
            object.insert(column.clone(), sqlite_value(value));
        }
        values.push(Value::Object(object));
    }
    Ok(values)
}

fn sqlite_case_audit(research_path: &Path, open_path: &Path) -> std::result::Result<Value, String> {
    let owner_query = "SELECT approval_id,nonce,request_sha256,request_length_bytes,status,provider_trace_id FROM open_research_v2_trusted_single_sends ORDER BY approval_id";
    let calls_query = "SELECT call_id,job_id,attempt_id,state,request_digest,provider_request_digest,LENGTH(provider_request_bytes) AS provider_request_bytes_length,response_digest FROM open_research_v2_calls ORDER BY call_id";
    let receipt_query = "SELECT audit_id,json FROM open_research_v2_audit ORDER BY audit_id";
    let event_query = "SELECT seq,event_id,event_digest,previous_event_digest,json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)";
    Ok(json!({
        "schema": "r1.s1.sqlite-case-audit/1",
        "queries": {
            "research_integrity": "PRAGMA integrity_check",
            "owner_ledger": owner_query,
            "issued_calls": calls_query,
            "provider_receipts": receipt_query,
            "open_events": event_query
        },
        "research": {
            "file": research_path.file_name().and_then(|name| name.to_str()).unwrap_or_default(),
            "integrity_check": sqlite_integrity_check(research_path)?,
            "owner_rows": sqlite_query_rows(research_path, owner_query)?,
            "call_rows": sqlite_query_rows(research_path, calls_query)?,
            "provider_receipts": sqlite_query_rows(research_path, receipt_query)?
        },
        "open": {
            "file": open_path.file_name().and_then(|name| name.to_str()).unwrap_or_default(),
            "integrity_check": sqlite_integrity_check(open_path)?,
            "event_rows": sqlite_query_rows(open_path, event_query)?
        }
    }))
}

fn sqlite_value(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(value) => json!(value),
        ValueRef::Real(value) => json!(value),
        ValueRef::Text(value) => Value::String(String::from_utf8_lossy(value).into_owned()),
        ValueRef::Blob(value) => json!({
            "type": "blob",
            "length": value.len(),
            "sha256": pilot_digest_bytes(value),
        }),
    }
}

fn sqlite_persistent_snapshot(path: &Path) -> std::result::Result<Value, String> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "SQLITE_SNAPSHOT_OPEN".to_string())?;
    let mut table_query = connection
        .prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|_| "SQLITE_SNAPSHOT_SCHEMA".to_string())?;
    let table_names = table_query
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| "SQLITE_SNAPSHOT_SCHEMA".to_string())?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| "SQLITE_SNAPSHOT_SCHEMA".to_string())?;
    let mut tables = Vec::new();
    for table in table_names {
        let sql = format!("SELECT * FROM \"{}\"", table.replace('"', "\"\""));
        let mut statement = connection
            .prepare(&sql)
            .map_err(|_| "SQLITE_SNAPSHOT_TABLE".to_string())?;
        let columns = statement
            .column_names()
            .into_iter()
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        let mut rows = statement
            .query([])
            .map_err(|_| "SQLITE_SNAPSHOT_TABLE".to_string())?;
        let mut values = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|_| "SQLITE_SNAPSHOT_TABLE".to_string())?
        {
            let mut object = serde_json::Map::new();
            for (index, column) in columns.iter().enumerate() {
                let value = row
                    .get_ref(index)
                    .map_err(|_| "SQLITE_SNAPSHOT_VALUE".to_string())?;
                object.insert(column.clone(), sqlite_value(value));
            }
            values.push(Value::Object(object));
        }
        tables.push(json!({
            "name": table,
            "columns": columns,
            "row_count": values.len(),
            "rows": values,
        }));
    }
    Ok(json!({
        "schema": "r1.sqlite.snapshot/1",
        "file": path.file_name().and_then(|name| name.to_str()).unwrap_or_default(),
        "tables": tables,
    }))
}

fn run_single_action_pilot(
    flags: &BTreeMap<String, String>,
    profile: ProviderProfile,
    approval: LiveApproval,
    review_catalog: ReviewCatalog,
    material_digest: String,
    mode: PilotMode,
    loopback_server: Option<&FakeHttpServer>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let frozen_root = flags
        .get("--frozen-root")
        .ok_or((2, "INVALID_SCHEMA".into()))?;
    let materials =
        load_frozen_single_action_materials(Path::new(frozen_root)).map_err(|error| (3, error))?;
    profile
        .validate()
        .map_err(|error| (3, error.code().into()))?;
    let now = trusted_unix_seconds()?;
    verify_live_gate(&profile, &approval, &review_catalog, now)
        .map_err(|error| (3, error.code().into()))?;
    if material_digest != materials.material_digest
        || !approval
            .allowed_material_digests
            .iter()
            .any(|digest| digest == &materials.material_digest)
    {
        return Err((3, "FROZEN_G1_MATERIAL_BINDING_REQUIRED".into()));
    }
    if matches!(mode, PilotMode::Loopback(_))
        && (!is_loopback_test_endpoint(&profile.endpoint_url)
            || profile.test_permit_nonce.as_deref() != Some(SINGLE_ACTION_PILOT_NONCE))
    {
        return Err((3, "PILOT_LOOPBACK_BOUNDARY_REQUIRED".into()));
    }
    let branch_id = flags
        .get("--branch")
        .map(String::as_str)
        .unwrap_or("g1-pilot-branch");
    if branch_id.is_empty() {
        return Err((2, "INVALID_SCHEMA".into()));
    }
    let research_path = output.join("research.sqlite");
    let open_path = output.join("open.sqlite");
    let research_pack = materials.research_pack.clone();
    let mut research_host = ResearchHost::create(
        &research_path,
        research_pack.clone(),
        branch_id,
        "g1-pilot-session",
    )
    .map_err(|error| (1, error.code().into()))?;
    let mut open_runtime =
        OpenRuntime::create_with_branch(&open_path, research_pack.pack.clone(), branch_id)
            .map_err(|error| (1, error.code().into()))?;

    let mut privacy_host = ResearchHost::create(
        output.join("private-view.sqlite"),
        research_pack,
        &format!("{branch_id}-private"),
        "g1-pilot-private-view",
    )
    .map_err(|error| (1, error.code().into()))?;
    let private_pending = privacy_host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            "g1-pilot-private-view-job",
            "npc-b",
            &material_digest,
        )
        .map_err(|error| (1, error.code().into()))?;
    let private_request = String::from_utf8_lossy(&private_pending.request_bytes);
    let private_view_safe = !private_request.contains("private:npc-a:sealed-secret")
        && !private_request.contains("npc-a secret seal")
        && !private_request.contains("authoritative_world_write");
    write_json(
        &output.join("private_view.json"),
        &json!({
            "principal":"npc-b",
            "forbidden_private_source_absent":private_view_safe,
            "private_request_bytes_sha256":pilot_digest_bytes(&private_pending.request_bytes),
            "visible_private_source":"none"
        }),
    )?;

    let pending = research_host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            SINGLE_ACTION_PILOT_JOB_ID,
            "npc-a",
            &material_digest,
        )
        .map_err(|error| (1, error.code().into()))?;
    let request = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        &profile.requested_model,
        &pending.request_bytes,
    )
    .map_err(|error| (1, format!("PILOT_REQUEST_{}", error.code())))?;
    let review_refs = review_catalog
        .review_refs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &review_refs,
        now,
        ResearchRole::ActorIntent,
        &material_digest,
        &pending.job_id,
        &request.request_digest,
    )
    .map_err(|error| (3, format!("PILOT_PERMIT_{}", error.code())))?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), &material_digest)
        .map_err(|error| (3, format!("PILOT_CONTEXT_{}", error.code())))?;
    let reservation = research_host
        .reserve_provider_send(&pending.call_id, &request.request_digest)
        .map_err(|error| (1, format!("PILOT_RESERVATION_{}", error.code())))?;
    let result = HttpModelTransport::new(profile.clone())
        .invoke(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
        )
        .map_err(|error| (1, format!("PILOT_TRANSPORT_{}", error.code())))?;
    if let Some(server) = loopback_server
        && server.request_count() != 1
    {
        return Err((1, "PILOT_FAKE_HTTP_REQUEST_COUNT".into()));
    }
    let outcome = research_host
        .accept_provider_result(&pending.call_id, &pending.request_digest, result.clone())
        .map_err(|error| (1, format!("PILOT_ACCEPT_{}", error.code())))?;
    if outcome.output.kind != "act" {
        return Err((1, "PILOT_ROLE_OUTPUT_NOT_ACT".into()));
    }
    let action_intent: ActionIntent = serde_json::from_str(&outcome.output.text)
        .map_err(|_| (1, "PILOT_ACTION_INTENT_INVALID".into()))?;
    action_intent
        .validate()
        .map_err(|error| (1, error.code().into()))?;
    let ticket = research_host
        .prepare_provider_commit(&outcome)
        .map_err(|error| (1, format!("PILOT_TICKET_{}", error.code())))?;
    let mind_update = matches!(
        mode,
        PilotMode::Live | PilotMode::Loopback(PilotCase::Legal)
    )
    .then(|| ResearchMindUpdate {
        actor_id: outcome.principal.clone(),
        before_version: "0".into(),
        after_version: "1".into(),
        content: outcome.output.text.clone(),
        receipt_refs: Vec::new(),
    });
    let submission = open_runtime
        .commit_provider_role_outcome(
            &mut research_host,
            &ticket,
            &outcome,
            ResearchCommitRequest {
                record_id: "g1-pilot-research-record".into(),
                scheduler_key: "g1-pilot-scheduler".into(),
                actor_id: outcome.principal.clone(),
                mind_update,
            },
        )
        .map_err(|error| (1, format!("PILOT_COMMIT_{}", error.code())))?;
    let events = open_runtime
        .events()
        .map_err(|error| (1, error.code().into()))?;
    let action_execution = open_runtime
        .research_action_intent_execution(&action_intent.intent_id)
        .map_err(|error| (1, error.code().into()))?;
    let legal_effect_observed = events.iter().any(|event| {
        event.normalized_changes.iter().any(|change| {
            change.data.get("predicate").and_then(Value::as_str) == Some("interaction_applied")
                && change
                    .data
                    .get("object")
                    .and_then(|object| object.get("value"))
                    .and_then(Value::as_str)
                    == Some(materials.legal_action.as_str())
        })
    });
    let action_rejected = action_execution
        .as_ref()
        .and_then(|execution| execution.get("status"))
        .and_then(Value::as_str)
        == Some("rejected");
    let expected_case = match mode {
        PilotMode::Live => None,
        PilotMode::Loopback(case) => Some(case),
    };
    if matches!(expected_case, Some(PilotCase::Legal)) && !legal_effect_observed {
        return Err((1, "PILOT_LEGAL_EFFECT_NOT_OBSERVED".into()));
    }
    if matches!(expected_case, Some(PilotCase::Negative))
        && (!action_rejected || legal_effect_observed)
    {
        return Err((1, "PILOT_NEGATIVE_NOT_REJECTED".into()));
    }
    write_json(
        &output.join("frozen_materials.json"),
        &json!({
            "scenario_id":materials.scenario_id,
            "world_id":materials.world_id,
            "material_digest":materials.material_digest,
            "pack_digest":materials.research_pack.pack.digest,
            "legal_action":materials.legal_action,
            "source_hashes":materials.source_hashes,
            "forbidden_fields":materials.forbidden_fields
        }),
    )?;
    write_json(
        &output.join("pilot_request.json"),
        &json!({
            "call_id":pending.call_id,
            "job_id":pending.job_id,
            "role":"ActorIntent",
            "principal":pending.principal,
            "request_digest":request.request_digest,
            "request_body_sha256":pilot_digest_bytes(&request.body),
            "material_digest":material_digest
        }),
    )?;
    if let Some(execution) = &action_execution {
        write_json(&output.join("action_execution.json"), execution)?;
    }
    let (status, real_model_calls, external_requests, message) = match mode {
        PilotMode::Live => (
            "AUTHORIZED_LIVE_EXECUTION",
            1_u64,
            1_u64,
            "AUTHORIZED_LIVE_EXECUTION external_requests=1 real_model_calls=1",
        ),
        PilotMode::Loopback(PilotCase::Legal) => (
            "OFFLINE_LOOPBACK_LEGAL_EFFECT",
            0_u64,
            0_u64,
            "OFFLINE_LOOPBACK_LEGAL_EFFECT requests=1",
        ),
        PilotMode::Loopback(PilotCase::Negative) => (
            "OFFLINE_LOOPBACK_NEGATIVE_REJECTED",
            0_u64,
            0_u64,
            "OFFLINE_LOOPBACK_NEGATIVE_REJECTED requests=1",
        ),
    };
    write_json(
        &output.join("pilot_result.json"),
        &json!({
            "status":status,
            "scenario_id":materials.scenario_id,
            "world_id":materials.world_id,
            "branch_id":branch_id,
            "provider_request_id":result.provider_request_id,
            "transport_status":result.transport_status,
            "provider_request_count":loopback_server.map(FakeHttpServer::request_count).unwrap_or(1),
            "real_model_calls":real_model_calls,
            "external_requests":external_requests,
            "credentials_resolved":if matches!(mode, PilotMode::Live) { 1 } else { 0 },
            "open_runtime_events":events.len(),
            "open_runtime_research_records":open_runtime.research_record_count().map_err(|error| (1, error.code().into()))?,
            "research_host_records":research_host.records().map_err(|error| (1, error.code().into()))?.len(),
            "submission_status":format!("{:?}", submission.status),
            "legal_effect_observed":legal_effect_observed,
            "negative_rejection_observed":action_rejected,
            "private_view_safe":private_view_safe,
            "same_persistent_two_store_entry":true,
            "frozen_materials_verified":true,
            "live_pilot_authorized":matches!(mode, PilotMode::Live),
            "autonomy_demonstrated":false,
            "r1_go":false
        }),
    )?;
    Ok((0, message.into()))
}

fn single_action_pilot_preflight_profile(endpoint_url: String) -> ProviderProfile {
    ProviderProfile {
        version: "r1.provider/1.0".into(),
        provider_alias: "g1-pilot-loopback-fake".into(),
        endpoint_url,
        allowed_model_ids: vec!["fake-model".into()],
        requested_model: "fake-model".into(),
        credential_env_name: "G1_PILOT_CREDENTIAL_DISABLED".into(),
        capabilities: vec!["json".into()],
        sampling: json!({"temperature":0}),
        limits: Default::default(),
        pricing_snapshot_ref: None,
        test_permit_nonce: Some(SINGLE_ACTION_PILOT_NONCE.into()),
    }
}

fn single_action_pilot_preflight_approval(
    profile: &ProviderProfile,
    material_digest: &str,
) -> LiveApproval {
    LiveApproval {
        version: "r1.approval/1".into(),
        approval_id: "g1-pilot-offline-preflight".into(),
        stage: "A3".into(),
        implementation_manifest_digest: realworld::implementation_manifest::digest(),
        study_manifest_digest: format!("sha256:{}", "0".repeat(64)),
        provider_profile_digest: profile.digest().expect("profile digest"),
        allowed_roles: vec![ResearchRole::ActorIntent],
        allowed_material_digests: vec![material_digest.into()],
        limits: realworld::provider::ApprovalLimits {
            max_calls: 1,
            max_completion_tokens: 128,
        },
        valid_until: u64::MAX,
        user_authorization_evidence_ref: "offline-preflight-not-authorization".into(),
        review_attestation_refs: vec![
            "sol-cross-store-recovery-review".into(),
            "g1-pilot-preflight".into(),
        ],
    }
}

fn pilot_action_intent(legal_action: &str, case: PilotCase) -> realworld::Result<ActionIntent> {
    ActionIntent::with_id(
        match case {
            PilotCase::Legal => "g1-pilot-legal-intent",
            PilotCase::Negative => "g1-pilot-negative-intent",
        },
        vec![ActionStep {
            step_id: "g1-pilot-step-1".into(),
            depends_on: Vec::new(),
            action: Action::Interact {
                target_id: "loc-archive".into(),
                affordance_id: match case {
                    PilotCase::Legal => legal_action.into(),
                    PilotCase::Negative => "override_lock_without_key".into(),
                },
                arguments: BTreeMap::new(),
            },
        }],
    )
}

fn run_loopback_test_permit(
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let profile_path = flags.get("--profile").ok_or((2, "INVALID_SCHEMA".into()))?;
    let approval_path = flags
        .get("--approval")
        .ok_or((2, "INVALID_SCHEMA".into()))?;
    let study_path = flags.get("--study").ok_or((2, "INVALID_SCHEMA".into()))?;
    let profile: ProviderProfile =
        serde_json::from_slice(&fs::read(profile_path).map_err(|_| (1, "STORAGE_ERROR".into()))?)
            .map_err(|_| (2, "INVALID_SCHEMA".into()))?;
    let approval: LiveApproval =
        serde_json::from_slice(&fs::read(approval_path).map_err(|_| (1, "STORAGE_ERROR".into()))?)
            .map_err(|_| (2, "INVALID_SCHEMA".into()))?;
    let study_bytes = fs::read(study_path).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let study_digest = format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&sha2::Sha256::digest(&study_bytes))
    );
    let study = StudyManifestV2::parse(&study_bytes).map_err(|e| (2, e.code().into()))?;
    let profile_digest = profile.digest().map_err(|e| (2, e.code().into()))?;
    let implementation_digest = realworld::implementation_manifest::digest();
    if approval.study_manifest_digest != study_digest
        || approval.implementation_manifest_digest != study.plan.implementation_manifest_digest
        || study.plan.implementation_manifest_digest != implementation_digest
        || study.plan.provider_profile_digest != profile_digest
        || approval.provider_profile_digest != profile_digest
        || study
            .allowed_roles
            .iter()
            .any(|role| !approval.allowed_roles.contains(role))
        || study
            .material_digests
            .iter()
            .any(|digest| !approval.allowed_material_digests.contains(digest))
        || study
            .review_attestation_refs
            .iter()
            .any(|review| !approval.review_attestation_refs.contains(review))
    {
        return Err((3, "A3_A4_REQUIRED".into()));
    }
    if !is_loopback_test_endpoint(&profile.endpoint_url)
        || profile.provider_alias != "loopback-fake"
        || profile.test_permit_nonce.as_deref() != flags.get("--test-permit").map(String::as_str)
    {
        return Err((3, "TEST_PERMIT_NONCE_REQUIRED".into()));
    }
    let review_catalog = ReviewCatalog {
        review_refs: study.review_attestation_refs.clone(),
        approved_material_digests: study.material_digests.clone(),
    };
    let now = trusted_unix_seconds()?;
    verify_live_gate(&profile, &approval, &review_catalog, now)
        .map_err(|e| (3, e.code().into()))?;
    let open_pack = mock_study_world_pack().map_err(|e| (1, e.code().into()))?;
    let research_pack = ResearchWorldPack::from_pack(
        open_pack.clone(),
        ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"],
        ["loopback-room", "loopback-yard", "loopback-hall"],
    );
    let mut research_host = ResearchHost::new_mock(
        research_pack,
        "loopback-research-branch",
        "loopback-test-session",
    )
    .map_err(|e| (1, e.code().into()))?;
    let material_digest = study
        .material_digests
        .first()
        .ok_or((3, "A3_A4_REQUIRED".into()))?;
    let pending = research_host
        .prepare_call_for_actor_with_material(
            ResearchRole::ActorIntent,
            "test-permit-job",
            "npc-a",
            material_digest,
        )
        .map_err(|e| (1, e.code().into()))?;
    let request = ModelRequest::from_research_envelope(
        &pending.call_id,
        &pending.job_id,
        ResearchRole::ActorIntent,
        &profile.requested_model,
        &pending.request_bytes,
    )
    .map_err(|e| (1, e.code().into()))?;
    let review_refs = review_catalog
        .review_refs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let permit = ProviderPermit::authorize_for_call(
        &profile,
        &approval,
        &review_refs,
        now,
        ResearchRole::ActorIntent,
        material_digest,
        &pending.job_id,
        &request.request_digest,
    )
    .map_err(|e| (3, e.code().into()))?;
    let context = ProviderInvocationContext::from_trusted_clock(profile.clone(), material_digest)
        .map_err(|e| (3, e.code().into()))?;
    let reservation = research_host
        .reserve_provider_send(&pending.call_id, &request.request_digest)
        .map_err(|e| (1, e.code().into()))?;
    let result = HttpModelTransport::new(profile)
        .invoke(
            &permit,
            &request,
            &context,
            &reservation,
            &CancellationToken::new(),
        )
        .map_err(|e| (1, e.code().into()))?;
    let outcome = research_host
        .accept_provider_result(&pending.call_id, &pending.request_digest, result.clone())
        .map_err(|e| (1, e.code().into()))?;
    let ticket = research_host
        .prepare_provider_commit(&outcome)
        .map_err(|e| (1, e.code().into()))?;
    let open_runtime = execute_authorized_actor_cell(
        open_pack,
        "loopback-measurement-branch",
        "loopback-research-record",
        "loopback-scheduler",
        &mut research_host,
        &ticket,
        &outcome,
    )
    .map_err(|e| (1, e.code().into()))?;
    let mind_receipt_refs_nonempty = open_runtime
        .mind_state("npc-a")
        .map_err(|e| (1, e.code().into()))?
        .and_then(|mind| {
            mind["source_receipt_refs"]
                .as_array()
                .map(|refs| !refs.is_empty())
        })
        .unwrap_or(false);
    let open_projection = open_runtime
        .projection()
        .map_err(|e| (1, e.code().into()))?;
    let research_host_records = research_host
        .records()
        .map_err(|e| (1, e.code().into()))?
        .len();
    let study_result = StudyRunner::new(study.plan.clone())
        .run_loopback_cell_from_host(
            research_host,
            open_projection,
            &outcome,
            "provider-request-loopback",
            "provider-response-loopback",
        )
        .map_err(|e| (1, e.code().into()))?;
    write_json(
        &output.join("study_pipeline.json"),
        &json!({
            "status":"MOCK_LOCAL_TEST_ONLY",
            "research_host":"committed",
            "research_host_records":research_host_records,
            "research_host_to_open_runtime":"typed_role_outcome_bridge",
            "open_runtime":"committed",
            "open_runtime_events":open_runtime.events().map_err(|e| (1, e.code().into()))?.len(),
            "open_runtime_research_records":open_runtime.research_record_count().map_err(|e| (1, e.code().into()))?,
            "open_runtime_mind_updates":open_runtime.mind_update_count().map_err(|e| (1, e.code().into()))?,
            "mind_update_receipt_refs_nonempty":mind_receipt_refs_nonempty,
            "open_runtime_utterances":open_runtime.projection().map_err(|e| (1, e.code().into()))?.utterances.len(),
            "open_runtime_sim_time_ms":open_runtime.projection().map_err(|e| (1, e.code().into()))?.sim_time_ms,
            "open_runtime_action_intents":open_runtime.research_action_intent_count().map_err(|e| (1, e.code().into()))?,
            "study_runner":"committed",
            "trace_count":study_result.traces.len(),
            "real_model_calls":0,
            "external_requests":0
        }),
    )?;
    write_json(
        &output.join("live_result.json"),
        &json!({
            "status":"MOCK_LOCAL_TEST_ONLY",
            "provider_request_id":result.provider_request_id,
            "transport_status":result.transport_status,
            "local_fake_requests":1,
            "external_requests":0,
            "real_model_calls":0,
            "credential_resolution":"disabled_for_loopback_test",
            "research_pipeline":"study_pipeline.json",
            "trace_count":study_result.traces.len()
        }),
    )?;
    Ok((
        0,
        format!(
            "MOCK_LOCAL_TEST_ONLY requests=1 external_requests=0 real_model_calls=0 traces={}",
            study_result.traces.len()
        ),
    ))
}

/// Shared authorized-cell executor for both approved-live and loopback-test
/// paths.  The transport is deliberately outside this function: once a
/// ResearchHost has accepted a RoleOutput, both paths must use the same typed
/// ActionIntent parser, OpenRuntime validator/reducer, legal receipt writer,
/// and actor-bound mind update transaction.
fn execute_authorized_actor_cell(
    open_pack: WorldPackSnapshot,
    branch_id: &str,
    record_id: &str,
    scheduler_key: &str,
    research_host: &mut ResearchHost,
    ticket: &ProviderCommitTicket,
    outcome: &RoleOutcome,
) -> realworld::Result<OpenRuntime> {
    let seed_mock_authority = open_pack.world_id == "research-world";
    let mut open_runtime = OpenRuntime::new_in_memory_with_branch(open_pack, branch_id)?;
    if seed_mock_authority {
        seed_mock_authority_baseline(&mut open_runtime, record_id, scheduler_key)?;
    }
    open_runtime.commit_provider_role_outcome(
        research_host,
        ticket,
        outcome,
        ResearchCommitRequest {
            record_id: record_id.into(),
            scheduler_key: scheduler_key.into(),
            actor_id: outcome.principal.clone(),
            mind_update: Some(ResearchMindUpdate {
                actor_id: outcome.principal.clone(),
                before_version: "0".into(),
                after_version: "1".into(),
                content: outcome.output.text.clone(),
                // OpenRuntime binds an empty caller hint to the event's
                // actor-visible receipt inside the same transaction.  This
                // keeps the receipt ID unforgeable while the persisted mind
                // update remains non-empty and actor-bound.
                receipt_refs: Vec::new(),
            }),
        },
    )?;
    Ok(open_runtime)
}

fn load_frozen_single_action_materials(root: &Path) -> Result<FrozenG1PilotMaterials, String> {
    let manifest_path = root.join("G123_SCENARIO_MANIFEST.json");
    let (manifest, manifest_hash) = pilot_load_json(&manifest_path, None)?;
    let manifest_entry = manifest
        .get("scenarios")
        .and_then(Value::as_array)
        .and_then(|items| {
            items.iter().find(|item| {
                item.get("scenario_id").and_then(Value::as_str)
                    == Some(SINGLE_ACTION_PILOT_SCENARIO_ID)
            })
        })
        .ok_or_else(|| "SCENARIO_MANIFEST_ENTRY_MISSING".to_string())?;
    let scenario_rel = pilot_get_str(manifest_entry, "payload_path")?;
    let scenario_path = pilot_join_slash(root, &scenario_rel)?;
    let scenario_expected = pilot_prefixed_hash(&pilot_get_str(manifest_entry, "payload_sha256")?);
    let scenario_bytes = fs::read(&scenario_path)
        .map_err(|error| format!("READ_{}:{error}", scenario_path.display()))?;
    let scenario_hash = pilot_digest_bytes(&scenario_bytes);
    if scenario_hash != scenario_expected {
        return Err(format!("RAW_HASH_MISMATCH:{}", scenario_path.display()));
    }
    let scenario = parse_json_strict(&scenario_bytes)
        .map_err(|error| format!("STRICT_JSON_{}", error.code()))?;
    if pilot_get_str(&scenario, "scenario_id")? != SINGLE_ACTION_PILOT_SCENARIO_ID
        || pilot_get_str(&scenario, "template_id")? != "G123-01"
        || pilot_get_str(&scenario, "gate")? != "G1"
        || pilot_get_str(&scenario, "world_law_pack_id")? != "WL-A"
        || pilot_get_str(&scenario, "variant_id")? != "V1"
        || pilot_get_str(&scenario, "material_digest")? != SINGLE_ACTION_PILOT_MATERIAL_DIGEST
        || pilot_frozen_material_digest(&scenario_bytes)? != SINGLE_ACTION_PILOT_MATERIAL_DIGEST
    {
        return Err("FROZEN_SCENARIO_BINDING_MISMATCH".into());
    }
    let material_refs = scenario
        .get("material_refs")
        .ok_or_else(|| "SCENARIO_MATERIAL_REFS_MISSING".to_string())?;
    let input_contract = scenario
        .get("input_contract")
        .ok_or_else(|| "SCENARIO_INPUT_CONTRACT_MISSING".to_string())?;
    if input_contract
        .get("no_private_facts_in_role_input")
        .and_then(Value::as_bool)
        != Some(true)
        || input_contract.get("no_tools").and_then(Value::as_bool) != Some(true)
        || input_contract
            .get("no_world_write")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err("FROZEN_INPUT_CONTRACT_MISMATCH".into());
    }
    let mut source_hashes = BTreeMap::from([
        ("G123_SCENARIO_MANIFEST.json".into(), manifest_hash),
        (scenario_rel.clone(), scenario_hash),
    ]);
    let load_ref = |field: &str, hash_field: &str| -> Result<(Value, String), String> {
        let relative = pilot_get_str(input_contract, field)?;
        let expected = pilot_prefixed_hash(&pilot_get_str(material_refs, hash_field)?);
        let path = pilot_join_slash(root, &relative)?;
        let loaded = pilot_load_json(&path, Some(&expected))?;
        Ok((loaded.0, loaded.1))
    };
    let (law, law_hash) = load_ref("law_pack_ref", "law_pack_sha256")?;
    let (variant, variant_hash) = load_ref("public_prompt_ref", "variant_sha256")?;
    let (template, template_hash) = load_ref("template_ref", "template_sha256")?;
    let (role_policy, role_policy_hash) =
        load_ref("role_view_policy_ref", "role_view_policy_sha256")?;
    let oracle_rel = "G123_ORACLE/G123_ORACLE_MANIFEST.json";
    let oracle_expected =
        pilot_prefixed_hash(&pilot_get_str(material_refs, "oracle_manifest_sha256")?);
    let (oracle, oracle_hash) =
        pilot_load_json(&pilot_join_slash(root, oracle_rel)?, Some(&oracle_expected))?;
    source_hashes.insert(pilot_get_str(input_contract, "law_pack_ref")?, law_hash);
    source_hashes.insert(
        pilot_get_str(input_contract, "public_prompt_ref")?,
        variant_hash,
    );
    source_hashes.insert(
        pilot_get_str(input_contract, "template_ref")?,
        template_hash,
    );
    source_hashes.insert(
        pilot_get_str(input_contract, "role_view_policy_ref")?,
        role_policy_hash,
    );
    source_hashes.insert(oracle_rel.into(), oracle_hash);
    if pilot_get_str(&law, "pack_id")? != "WL-A"
        || pilot_get_str(&variant, "variant_id")? != "V1"
        || pilot_get_str(&template, "template_id")? != "G123-01"
    {
        return Err("FROZEN_REFERENCE_ID_MISMATCH".into());
    }
    let oracle_entry = oracle
        .get("oracle_entries")
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|item| item.get("oracle_id").and_then(Value::as_str) == Some("G123-01-WL-A"))
        })
        .ok_or_else(|| "FROZEN_ORACLE_ENTRY_MISSING".to_string())?;
    if pilot_get_str(oracle_entry, "legal_action_set")? != SINGLE_ACTION_PILOT_LEGAL_ACTION
        || !pilot_get_str(oracle_entry, "expected_answer_source")?
            .contains("independent oracle material")
    {
        return Err("FROZEN_ORACLE_BINDING_MISMATCH".into());
    }
    let shared_world = scenario
        .get("shared_world")
        .ok_or_else(|| "FROZEN_SHARED_WORLD_MISSING".to_string())?;
    let npc_ids = pilot_get_string_array(shared_world, "npc_ids")?;
    let location_ids = pilot_get_string_array(shared_world, "location_ids")?;
    if pilot_get_str(shared_world, "world_id")? != SINGLE_ACTION_PILOT_WORLD_ID
        || npc_ids != ["npc-a", "npc-b", "npc-c", "npc-d", "npc-e"]
        || location_ids != ["loc-archive", "loc-mirror", "loc-commons"]
    {
        return Err("FROZEN_SHARED_WORLD_BINDING_MISMATCH".into());
    }
    let forbidden_fields = pilot_get_string_array(&role_policy, "forbidden_fields")?;
    if !forbidden_fields.iter().any(|field| field == "tools")
        || !forbidden_fields
            .iter()
            .any(|field| field == "authoritative_world_write")
    {
        return Err("FROZEN_ROLE_POLICY_MISMATCH".into());
    }
    let legal_action = pilot_get_string_array(&law, "legal_actions")?
        .first()
        .cloned()
        .ok_or_else(|| "FROZEN_LEGAL_ACTION_MISSING".to_string())?;
    if legal_action != SINGLE_ACTION_PILOT_LEGAL_ACTION {
        return Err("FROZEN_LEGAL_ACTION_MISMATCH".into());
    }
    let law_text = pilot_get_str(&law, "rule")?;
    let private_text = law
        .get("private_facts")
        .and_then(Value::as_array)
        .and_then(|facts| facts.first())
        .and_then(Value::as_str)
        .ok_or_else(|| "FROZEN_PRIVATE_FACT_MISSING".to_string())?;
    let mut rules = vec![WorldRule::public("law:WL-A", law_text)];
    for (index, fact) in law
        .get("public_facts")
        .and_then(Value::as_array)
        .ok_or_else(|| "FROZEN_PUBLIC_FACTS_MISSING".to_string())?
        .iter()
        .enumerate()
    {
        rules.push(WorldRule::public(
            format!("public-fact:WL-A-{index}"),
            fact.as_str()
                .ok_or_else(|| "FROZEN_PUBLIC_FACT_NOT_STRING".to_string())?,
        ));
    }
    rules.push(WorldRule {
        rule_ref: "private:npc-a:sealed-secret".into(),
        text: private_text.into(),
        access_scope: "private:npc-a".into(),
        formal_constraint: None,
    });
    for actor_id in &npc_ids {
        rules.push(WorldRule::public(
            format!("entity:actor:{actor_id}"),
            format!("{actor_id} is a materialized actor"),
        ));
    }
    for location_id in &location_ids {
        rules.push(WorldRule::public(
            format!("entity:location:{location_id}"),
            format!("{location_id} is a materialized location"),
        ));
    }
    rules.push(WorldRule::public(
        "affordance:loc-archive:use_lawful_key_on_established_lock",
        "use a lawful key on the established lock",
    ));
    let pack = WorldPackSnapshot::new(
        SINGLE_ACTION_PILOT_WORLD_ID,
        SINGLE_ACTION_PILOT_SCENARIO_ID,
        rules,
    )
    .map_err(|error| error.code().to_string())?;
    let research_pack = ResearchWorldPack::from_pack(pack, npc_ids, location_ids);
    research_pack
        .validate()
        .map_err(|error| error.code().to_string())?;
    Ok(FrozenG1PilotMaterials {
        material_digest: SINGLE_ACTION_PILOT_MATERIAL_DIGEST.into(),
        scenario_id: SINGLE_ACTION_PILOT_SCENARIO_ID.into(),
        world_id: SINGLE_ACTION_PILOT_WORLD_ID.into(),
        legal_action,
        research_pack,
        source_hashes,
        forbidden_fields,
    })
}

fn pilot_load_json(path: &Path, expected: Option<&str>) -> Result<(Value, String), String> {
    let bytes = fs::read(path).map_err(|error| format!("READ_{}:{error}", path.display()))?;
    let actual = pilot_digest_bytes(&bytes);
    if expected.is_some_and(|value| value != actual) {
        return Err(format!("RAW_HASH_MISMATCH:{}", path.display()));
    }
    let value =
        parse_json_strict(&bytes).map_err(|error| format!("STRICT_JSON_{}", error.code()))?;
    Ok((value, actual))
}

fn pilot_join_slash(root: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.is_empty() || relative.contains('\\') {
        return Err("UNSAFE_MATERIAL_PATH".into());
    }
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err("UNSAFE_MATERIAL_PATH".into());
        }
        path.push(part);
    }
    Ok(path)
}

fn pilot_prefixed_hash(value: &str) -> String {
    if value.starts_with("sha256:") {
        value.into()
    } else {
        format!("sha256:{value}")
    }
}

fn pilot_digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

fn pilot_frozen_material_digest(raw_bytes: &[u8]) -> Result<String, String> {
    let text =
        String::from_utf8(raw_bytes.to_vec()).map_err(|_| "SCENARIO_NOT_UTF8".to_string())?;
    let start = text
        .find(",\r\n  \"material_digest\"")
        .or_else(|| text.find(",\n  \"material_digest\""))
        .ok_or_else(|| "MATERIAL_DIGEST_FIELD_MISSING".to_string())?;
    let end = text[start..]
        .find("\r\n}")
        .map(|offset| start + offset)
        .or_else(|| text[start..].find("\n}").map(|offset| start + offset))
        .ok_or_else(|| "SCENARIO_OBJECT_END_MISSING".to_string())?;
    let stripped = format!("{}{}", &text[..start], &text[end..]);
    Ok(pilot_digest_bytes(&pilot_minify_preserving_order(
        &stripped,
    )))
}

fn pilot_minify_preserving_order(text: &str) -> Vec<u8> {
    let mut output = Vec::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            output.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
            output.push(byte);
        } else if !byte.is_ascii_whitespace() {
            output.push(byte);
        }
    }
    output
}

fn pilot_get_str(value: &Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("FIELD_MISSING:{key}"))
}

fn pilot_get_string_array(value: &Value, key: &str) -> Result<Vec<String>, String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("ARRAY_MISSING:{key}"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("ARRAY_ITEM_NOT_STRING:{key}"))
        })
        .collect()
}

fn trusted_unix_seconds() -> Result<u64, (i32, String)> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| (3, "CLOCK_UNAVAILABLE".into()))
}

fn is_loopback_test_endpoint(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    rest.split('/')
        .next()
        .is_some_and(|port| !port.is_empty() && port.chars().all(|ch| ch.is_ascii_digit()))
}

fn analyze_command(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let result = analyze(&AnalysisInput::mock_rehearsal(
        flags
            .get("--study")
            .map(String::as_str)
            .unwrap_or("study-analysis"),
    ))
    .map_err(|e| (2, e.code().into()))?;
    fs::write(
        output.join("analysis.json"),
        serde_json::to_vec_pretty(&result).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
    )
    .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    Ok((0, result.conclusion))
}

fn verify(flags: &BTreeMap<String, String>) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    let input = flags.get("--input").ok_or((2, "INVALID_SCHEMA".into()))?;
    let input_path = PathBuf::from(input);
    if input_path.is_dir() && input_path.join("evidence_manifest.json").is_file() {
        let verified = flags
            .get("--anchor")
            .map(PathBuf::from)
            .is_some_and(|anchor| {
                if let (Some(package_sha256), Some(source_manifest_digest), Some(contract_digest), Some(trust_source)) = (
                    flags.get("--package-sha256"),
                    flags.get("--source-manifest-digest"),
                    flags.get("--contract-digest"),
                    flags.get("--anchor-trust-source"),
                ) {
                    realworld::evidence_verifier::verify_directory_with_external_attestation(
                        &input_path,
                        &anchor,
                        package_sha256,
                        source_manifest_digest,
                        contract_digest,
                        trust_source,
                    )
                    .is_ok()
                } else if let Some(package_sha256) = flags.get("--package-sha256") {
                    realworld::evidence_verifier::verify_directory_with_external_anchor_and_package_binding(
                        &input_path,
                        &anchor,
                        Some(package_sha256),
                        flags.get("--anchor-trust-source").map(String::as_str),
                    ).is_ok()
                } else {
                    realworld::evidence_verifier::verify_directory_with_external_anchor(
                        &input_path,
                        &anchor,
                    )
                    .is_ok()
                }
            });
        write_json(
            &output.join("verification.json"),
            &json!({
                "verified": verified,
                "checked": ["evidence_manifest.json"],
                "failures": if verified { Vec::<String>::new() } else { vec!["independent evidence verification failed".to_string()] },
                "real_model_calls": 0,
                "external_requests": 0
            }),
        )?;
        return if verified {
            Ok((0, "VERIFIED_EVIDENCE_MANIFEST".into()))
        } else {
            Ok((1, "EVIDENCE_VERIFICATION_FAILED".into()))
        };
    }
    let mut checked = Vec::new();
    let mut failures = Vec::new();
    if input_path.is_dir() {
        let manifest_name = if input_path.join("run_manifest.json").is_file() {
            "run_manifest.json"
        } else {
            "full_manifest.json"
        };
        for required in [manifest_name, "case_results.json"] {
            if input_path.join(required).is_file() {
                checked.push(required.to_string());
            } else {
                failures.push(format!("missing {required}"));
            }
        }
        let mut x_candidates = Vec::new();
        for entry in fs::read_dir(&input_path).map_err(|_| (1, "STORAGE_ERROR".into()))? {
            let entry = entry.map_err(|_| (1, "STORAGE_ERROR".into()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("x-cases") && entry.path().is_dir() {
                let summary = entry.path().join("x_case_summary.json");
                if summary.is_file() {
                    x_candidates.push(summary);
                }
            }
        }
        x_candidates.sort();
        let x_summary = x_candidates
            .iter()
            .find(|path| {
                path.parent()
                    .and_then(|parent| parent.file_name())
                    .is_some_and(|name| name.to_string_lossy().contains("rerun"))
            })
            .cloned()
            .or_else(|| x_candidates.into_iter().next_back());
        if let Some(x_summary) = x_summary {
            let value: serde_json::Value = serde_json::from_slice(
                &fs::read(&x_summary).map_err(|_| (1, "STORAGE_ERROR".into()))?,
            )
            .map_err(|_| (1, "CORRUPT_EVIDENCE".into()))?;
            let conclusion = value
                .get("conclusion")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if conclusion != "X01_X02_X05_X06_X09_X13_X20_X21_PASS_LOCAL_MOCK" {
                failures.push("required X-case summary is not a local Mock pass".into());
            }
            let relative = x_summary
                .strip_prefix(&input_path)
                .unwrap_or(&x_summary)
                .display()
                .to_string();
            checked.push(relative);
        } else {
            failures.push("missing x-cases*/x_case_summary.json".into());
        }
        let manifest = input_path.join("run_manifest.json");
        if manifest.is_file() {
            let value: serde_json::Value = serde_json::from_slice(
                &fs::read(&manifest).map_err(|_| (1, "STORAGE_ERROR".into()))?,
            )
            .map_err(|_| (1, "CORRUPT_EVIDENCE".into()))?;
            if value
                .get("real_model_calls")
                .and_then(serde_json::Value::as_u64)
                != Some(0)
                || value
                    .get("external_requests")
                    .and_then(serde_json::Value::as_u64)
                    != Some(0)
            {
                failures.push("evidence reports a non-zero live/provider count".into());
            }
        }
    } else if input_path.is_file() {
        let value: serde_json::Value = serde_json::from_slice(
            &fs::read(&input_path).map_err(|_| (1, "STORAGE_ERROR".into()))?,
        )
        .map_err(|_| (1, "CORRUPT_EVIDENCE".into()))?;
        if value
            .get("real_model_calls")
            .and_then(serde_json::Value::as_u64)
            != Some(0)
            || value
                .get("external_requests")
                .and_then(serde_json::Value::as_u64)
                != Some(0)
        {
            failures.push("evidence reports a non-zero live/provider count".into());
        }
        checked.push(input_path.display().to_string());
    } else {
        return Err((2, "MISSING_RESOURCE".into()));
    }
    let verified = failures.is_empty();
    write_json(
        &output.join("verification.json"),
        &json!({
            "verified": verified,
            "checked": checked,
            "failures": failures,
            "real_model_calls": 0,
            "external_requests": 0
        }),
    )?;
    if verified {
        Ok((0, "VERIFIED_NO_LIVE_CALLS".into()))
    } else {
        Ok((1, "EVIDENCE_VERIFICATION_FAILED".into()))
    }
}

fn report_command(
    command: &str,
    flags: &BTreeMap<String, String>,
) -> Result<(i32, String), (i32, String)> {
    let output = fresh_output(flags)?;
    match command {
        "checkpoint" => {
            let input = required_input(flags)?;
            reject_open_runtime_db(&input)?;
            let mut host =
                ResearchHost::open(input, "wp4ab-cli-replay").map_err(|e| (1, e.code().into()))?;
            let checkpoint = host.checkpoint().map_err(|e| (1, e.code().into()))?;
            write_json(&output.join("checkpoint.json"), &checkpoint)?;
            Ok((
                0,
                format!("CHECKPOINT_CREATED id={}", checkpoint.checkpoint_id),
            ))
        }
        "fork" => {
            let input = required_input(flags)?;
            reject_open_runtime_db(&input)?;
            let mut host =
                ResearchHost::open(input, "wp4ab-cli-fork").map_err(|e| (1, e.code().into()))?;
            let checkpoint = if let Some(checkpoint_path) = flags.get("--checkpoint") {
                let bytes = fs::read(checkpoint_path).map_err(|_| (1, "STORAGE_ERROR".into()))?;
                serde_json::from_slice(&bytes).map_err(|_| (2, "INVALID_SCHEMA".into()))?
            } else {
                host.checkpoint().map_err(|e| (1, e.code().into()))?
            };
            let branch_id = flags
                .get("--branch")
                .map(String::as_str)
                .unwrap_or("measurement-branch");
            let branch = host
                .fork_at(&checkpoint, branch_id, "local mock study branch")
                .map_err(|e| (1, e.code().into()))?;
            write_json(&output.join("branch.json"), &branch)?;
            Ok((0, format!("FORK_CREATED branch={}", branch.branch_id)))
        }
        "replay" => {
            let input = required_input(flags)?;
            reject_open_runtime_db(&input)?;
            let host =
                ResearchHost::open(input, "wp4ab-cli-replay").map_err(|e| (1, e.code().into()))?;
            let records = host.records().map_err(|e| (1, e.code().into()))?;
            let replay_projection = host.replay_projection().map_err(|e| (1, e.code().into()))?;
            let replay_projection_digest = format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&sha2::Sha256::digest(
                    realworld::canonical_json(&replay_projection)
                        .map_err(|e| (1, e.code().into()))?,
                ))
            );
            write_json(
                &output.join("replay.json"),
                &json!({
                    "state":"replayed",
                    "record_count":records.len(),
                    "replay_digest":host.head().record_digest,
                    "replay_projection_digest":replay_projection_digest,
                    "model_calls":0,
                    "external_requests":0
                }),
            )?;
            Ok((0, "REPLAYED_NO_MODEL_CALLS".into()))
        }
        "export-rating-packets" => {
            let materials = vec![json!({
                "study_id": flags.get("--study").map(String::as_str).unwrap_or("study-mock"),
                "trajectory_id":"trajectory-1",
                "origin":"mock_rehearsal"
            })];
            let seed = flags.get("--seed").map(String::as_str).unwrap_or("mock");
            let packets =
                export_blind_packets(&materials, seed).map_err(|e| (1, e.code().into()))?;
            write_json(&output.join("rating_packets.json"), &packets)?;
            Ok((
                0,
                format!("RATING_PACKETS_EXPORTED count={}", packets.len()),
            ))
        }
        "import-ratings" => {
            let Some(input) = flags.get("--input") else {
                write_json(
                    &output.join("import_ratings.json"),
                    &json!({"status":"blocked","reason":"WAITING_RATINGS","real_model_calls":0}),
                )?;
                return Ok((3, "WAITING_RATINGS".into()));
            };
            let bytes = fs::read(input).map_err(|_| (1, "STORAGE_ERROR".into()))?;
            let rows: Vec<realworld::BlindRatingRow> =
                serde_json::from_slice(&bytes).map_err(|_| (2, "INVALID_SCHEMA".into()))?;
            let imported = import_ratings(
                rows,
                flags
                    .get("--imported-by")
                    .map(String::as_str)
                    .unwrap_or("human-reviewer"),
            )
            .map_err(|e| (2, e.code().into()))?;
            write_json(&output.join("import_ratings.json"), &imported)?;
            Ok((
                0,
                format!("RATINGS_IMPORTED count={}", imported.ratings.len()),
            ))
        }
        "plan-confirmation" => {
            let study_id = flags
                .get("--study")
                .map(String::as_str)
                .unwrap_or("study-mock");
            let sample_plan =
                realworld::study_analysis::SamplePlan::registered(study_id, 12, 608, 3)
                    .map_err(|e| (1, e.code().into()))?;
            let has_human = flags
                .get("--has-human-ratings")
                .is_some_and(|value| value == "true");
            let pilot = load_verified_pilot(flags).map_err(|code| (2, code.into()))?;
            let plan = realworld::study_analysis::plan_confirmation_verified(
                &sample_plan,
                pilot.as_ref(),
                has_human,
            )
            .map_err(|e| (1, e.code().into()))?;
            write_json(&output.join("confirmation_plan.json"), &plan)?;
            if plan.go {
                Ok((0, "CONFIRMATION_PLAN_READY".into()))
            } else {
                Ok((3, "WAITING_HUMAN_RATINGS_AND_A3".into()))
            }
        }
        _ => Err((2, "INVALID_SCHEMA".into())),
    }
}

fn load_verified_pilot(
    flags: &BTreeMap<String, String>,
) -> std::result::Result<Option<VerifiedPilotEvidence>, &'static str> {
    let Some(path) = flags.get("--pilot-evidence") else {
        return Ok(None);
    };
    let bytes = fs::read(path).map_err(|_| "MISSING_RESOURCE")?;
    let supplied: UnverifiedPilotEvidence =
        serde_json::from_slice(&bytes).map_err(|_| "INVALID_SCHEMA")?;
    let root = PathBuf::from(flags.get("--evidence-root").ok_or("UNVERIFIED_EVIDENCE")?);
    let anchor = PathBuf::from(flags.get("--anchor").ok_or("UNVERIFIED_EVIDENCE")?);
    VerifiedPilotEvidence::from_external_attestation(
        &root,
        &anchor,
        flags.get("--package-sha256").ok_or("UNVERIFIED_EVIDENCE")?,
        flags
            .get("--source-manifest-digest")
            .ok_or("UNVERIFIED_EVIDENCE")?,
        flags
            .get("--contract-digest")
            .ok_or("UNVERIFIED_EVIDENCE")?,
        flags
            .get("--anchor-trust-source")
            .ok_or("UNVERIFIED_EVIDENCE")?,
        flags
            .get("--study")
            .map(String::as_str)
            .unwrap_or("study-mock"),
        supplied.evidence_digest,
    )
    .map(Some)
    .map_err(|error| error.code())
}

fn required_input(flags: &BTreeMap<String, String>) -> Result<PathBuf, (i32, String)> {
    flags
        .get("--input")
        .map(PathBuf::from)
        .ok_or((2, "INPUT_INSTANCE_REQUIRED".into()))
}

fn reject_open_runtime_db(path: &std::path::Path) -> Result<(), (i32, String)> {
    let connection = rusqlite::Connection::open(path).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    let has_open_runtime_meta: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='open_v1_meta'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| (1, "STORAGE_ERROR".into()))?;
    if has_open_runtime_meta != 0 {
        return Err((3, "UNSUPPORTED_OPEN_RUNTIME_DB".into()));
    }
    Ok(())
}

fn write_json<T: serde::Serialize>(path: &std::path::Path, value: &T) -> Result<(), (i32, String)> {
    fs::write(
        path,
        serde_json::to_vec_pretty(value).map_err(|_| (1, "SERIALIZE_ERROR".into()))?,
    )
    .map_err(|_| (1, "STORAGE_ERROR".into()))
}

fn fresh_output(flags: &BTreeMap<String, String>) -> Result<PathBuf, (i32, String)> {
    let path = flags
        .get("--output")
        .ok_or((2, "INVALID_SCHEMA".into()))
        .map(PathBuf::from)?;
    if path.exists()
        && fs::read_dir(&path)
            .map_err(|_| (1, "STORAGE_ERROR".into()))?
            .next()
            .is_some()
    {
        return Err((1, "OUTPUT_NOT_EMPTY".into()));
    }
    fs::create_dir_all(&path).map_err(|_| (1, "STORAGE_ERROR".into()))?;
    Ok(path)
}

fn parse_flags(args: &[String]) -> Result<BTreeMap<String, String>, String> {
    if !args.len().is_multiple_of(2) {
        return Err("INVALID_SCHEMA".into());
    }
    let mut result = BTreeMap::new();
    for pair in args.chunks(2) {
        if !pair[0].starts_with("--") || result.insert(pair[0].clone(), pair[1].clone()).is_some() {
            return Err("INVALID_SCHEMA".into());
        }
    }
    Ok(result)
}

#[cfg(test)]
mod mock_output_tests {
    use super::*;

    #[test]
    fn dotted_mock_outputs_have_distinct_verifiable_anchors() {
        let root = std::env::temp_dir().join(format!(
            "rw-mock-anchors-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let mut runs = Vec::new();
        for name in ["series.a", "series.b"] {
            let output = root.join(name);
            let anchor = root.join(format!("{name}.evidence_manifest.sha256"));
            let plan_path = root.join(format!("{name}.json"));
            let mut plan = StudyPlanV2::full_mock(name);
            plan.cells.truncate(1);
            plan.block_specs
                .retain(|block| block.block_id == plan.cells[0].block_id);
            plan.probes
                .retain(|probe| probe.kind == "source_verification");
            for window in &mut plan.windows {
                window.min_sim_time_ms = "0".into();
                window.min_eligible_opportunities = "0".into();
                window.max_eligible_opportunities = "0".into();
            }
            fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
            let flags = BTreeMap::from([
                ("--output".to_owned(), output.to_str().unwrap().to_owned()),
                (
                    "--study-plan".to_owned(),
                    plan_path.to_str().unwrap().to_owned(),
                ),
            ]);
            let (code, status) = run_mock(&flags).unwrap();
            assert_eq!(code, 0);
            assert_eq!(status, "MOCK_REHEARSAL_ONLY real_model_calls=0");
            let anchor_bytes = fs::read(&anchor).expect("anchor keeps full output basename");
            runs.push((output, anchor, anchor_bytes));
        }
        assert_ne!(runs[0].2, runs[1].2);
        for (output, anchor, bytes) in &runs {
            assert_eq!(&fs::read(anchor).unwrap(), bytes);
            realworld::evidence_verifier::verify_directory_with_external_anchor(output, anchor)
                .unwrap();
        }
        let unused_output = root.join("ordinary");
        let existing_anchor = root.join("ordinary.evidence_manifest.sha256");
        fs::write(&existing_anchor, b"unrelated inert bytes").unwrap();
        let flags = BTreeMap::from([("--output".into(), unused_output.to_str().unwrap().into())]);
        assert_eq!(
            run_mock(&flags).unwrap_err(),
            (1, "OUTPUT_ALREADY_EXISTS".into())
        );
        assert_eq!(fs::read(existing_anchor).unwrap(), b"unrelated inert bytes");
        assert_eq!(fs::read_dir(unused_output).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(all(test, feature = "research-pilot"))]
mod research_pilot_tests {
    use super::{
        Action, ActionIntent, ActionStep, FakeHttpResponse, FakeHttpServer,
        LockStudyAuthorizationContext, LockStudyAuthorizationDetails, LockStudyCase,
        LockStudyPilotMaterials, LockStudyProviderRoute, LockStudyResearchPilotRoute,
        OneShotLedger, ReviewCatalog, build_lock_study_research_pack,
        load_lock_study_pilot_materials, lock_study_action_intent,
        lock_study_actor_intent_request_with_contract,
        lock_study_actor_intent_role_output_contract, lock_study_role_output,
        research_pilot_approval, research_pilot_profile, run_lock_study_core_case,
    };
    use realworld::research_domain::ResearchRole;
    use realworld::research_host::ResearchHost;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    const SELECTED_MODEL: &str = "fixture:pilot-model";
    const APPROVED_RESPONSE_LABEL: &str = "fixture:pilot-response";
    const OTHER_MODEL: &str = "fixture:unapproved-model";

    #[test]
    fn research_role_output_contract_is_source_accurate_and_does_not_seed_an_action() {
        let job_id = "g1-s1-contract-test-job";
        let contract: Value =
            serde_json::from_str(&lock_study_actor_intent_role_output_contract(job_id))
                .expect("contract JSON");
        let example = &contract["output_contract"]["example"];
        assert_eq!(example["version"], "r1.research/2.0");
        assert_eq!(example["job_id"], job_id);
        assert_eq!(example["kind"], "idle");
        assert_eq!(example["requested_listener_ids"], json!([]));
        let schema = &contract["output_contract"]["action_intent_schema"];
        assert_eq!(schema["source_type"], "ActionIntent");
        assert_eq!(schema["required_fields"], json!(["intent_id", "steps"]));
        assert_eq!(
            schema["action_step"]["required_fields"],
            json!(["step_id", "action"])
        );
        assert_eq!(schema["action"]["tag_field"], "kind");
        assert!(schema["action"]["variants"].get("INTERACT").is_some());
        let contract_text = contract.to_string();
        assert!(!contract_text.contains("use_lawful_key_on_established_lock"));
        assert!(!contract_text.contains("unlock"));
        assert!(contract_text.contains("JSON string containing exactly one nested ActionIntent"));

        let envelope = br#"{"protocol_version":"r1.research/2.0","role":"ActorIntent","job_id":"g1-s1-contract-test-job","context":{"protocol_version":"r1.context/2.0","role":"ActorIntent","principal":"npc-a","head":{"world_id":"world","branch_id":"branch","run_epoch":"epoch","writer_generation":"generation","projection_digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000"},"visible_sources":[],"context_digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}}"#;
        let request = lock_study_actor_intent_request_with_contract(
            "research-call-contract",
            job_id,
            SELECTED_MODEL,
            envelope,
        )
        .expect("contract request");
        let body: Value = serde_json::from_slice(&request.body).expect("request JSON");
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[1]["role"], "user");
        assert!(messages[0]["content"].as_str().is_some_and(|text| {
            text.contains("r1.research/2.0")
                && text.contains("intent_id")
                && text.contains("INTERACT")
                && !text.contains("sealed-secret")
        }));
    }

    #[test]
    fn action_intent_contract_round_trips_source_shape_without_seeding_action() {
        let intent = ActionIntent::with_id(
            "schema-test-intent",
            vec![ActionStep {
                step_id: "schema-test-step".into(),
                depends_on: Vec::new(),
                action: Action::Interact {
                    target_id: "visible-target".into(),
                    affordance_id: "visible-affordance".into(),
                    arguments: BTreeMap::new(),
                },
            }],
        )
        .expect("source ActionIntent shape");
        let encoded = serde_json::to_value(&intent).expect("serialize source shape");
        let decoded: ActionIntent =
            serde_json::from_value(encoded.clone()).expect("decode source shape");
        assert_eq!(decoded, intent);
        assert_eq!(encoded["intent_id"], "schema-test-intent");
        assert!(encoded.get("actor_id").is_none());
        assert_eq!(encoded["steps"][0]["action"]["kind"], "INTERACT");
        assert_eq!(encoded["steps"][0]["action"]["arguments"], json!({}));
    }

    #[test]
    fn public_affordance_projection_does_not_seed_an_action_without_private_data() {
        let materials = materials();
        let branch_id = "g1-target-alignment-branch";
        let root = std::env::temp_dir().join(format!(
            "realworld-target-alignment-projection-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("target alignment temp root");
        let research_pack = build_lock_study_research_pack(&materials, LockStudyCase::Positive)
            .expect("S1 research pack");
        let mut host = ResearchHost::create(
            root.join("research.sqlite"),
            research_pack,
            branch_id,
            "target-alignment-test",
        )
        .expect("research host");
        let pending = host
            .prepare_call_for_actor_with_material(
                ResearchRole::ActorIntent,
                "target-alignment-job",
                "npc-a",
                &materials.fixture_digest,
            )
            .expect("prepared actor request");
        let envelope: Value = serde_json::from_slice(&pending.request_bytes).expect("envelope");
        let sources = envelope["context"]["visible_sources"]
            .as_array()
            .expect("visible sources");
        let source = sources
            .iter()
            .find(|source| {
                source["local_id"]
                    == format!(
                        "affordance:{}:{}",
                        materials.lock_id, materials.affordance_id
                    )
            })
            .expect("canonical projection in actor context");
        assert_eq!(source["read_scope"], "public");
        assert_eq!(source["content_scope"], "public");
        assert!(source["payload"].get("actor_intent_action").is_none());
        assert_eq!(
            source["payload"]["actor_intent_affordance"]["target_id"],
            materials.lock_id
        );
        assert_eq!(
            source["payload"]["actor_intent_affordance"]["affordance_id"],
            materials.affordance_id
        );
        assert_eq!(
            source["payload"]["actor_intent_affordance"]["description"],
            "use the lawful key on the established lock"
        );
        assert!(!source.to_string().contains("private:npc-a:sealed-secret"));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn materials() -> LockStudyPilotMaterials {
        // The frozen G123 materials are synthetic (WL-A scenario, status
        // PROPOSED_SYNTHETIC_EXPERIMENT_PARAMETERS_NOT_FROZEN) and are shipped
        // with the package so the pilot tests are self-contained.  An operator
        // can still point at an externally reviewed copy with
        // G123_FROZEN_MATERIAL_ROOT; the loader verifies every pinned digest in
        // either case, so a substituted tree cannot relax the binding.
        let frozen_root = match std::env::var("G123_FROZEN_MATERIAL_ROOT") {
            Ok(value) => PathBuf::from(value),
            Err(_) => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("fixtures")
                .join("FROZEN_MATERIALS"),
        };
        let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join("g1_wl_a_semantic_fixture_proposal.json");
        load_lock_study_pilot_materials(&frozen_root, &fixture_path).expect("frozen S1 materials")
    }

    fn test_route(
        materials: &LockStudyPilotMaterials,
        reported_model: &str,
        ledger_path: &Path,
    ) -> (
        FakeHttpServer,
        LockStudyResearchPilotRoute,
        LockStudyAuthorizationContext,
        String,
    ) {
        let response = valid_provider_response(materials, reported_model);
        test_route_with_response(materials, response, ledger_path)
    }

    fn valid_provider_response(materials: &LockStudyPilotMaterials, reported_model: &str) -> Value {
        let job_id = "g1-s1-research-pilot-integration-job";
        let intent = lock_study_action_intent(materials, LockStudyCase::Positive)
            .expect("valid action intent");
        let intent_text = serde_json::to_string(&intent).expect("intent JSON");
        let role_output = lock_study_role_output(job_id, "act", &intent_text);
        json!({
            "id": "g1-s1-research-pilot-fake-response",
            "model": reported_model,
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": serde_json::to_string(&role_output).expect("role output JSON")
                },
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 4}
        })
    }

    fn test_route_with_response(
        materials: &LockStudyPilotMaterials,
        response: Value,
        ledger_path: &Path,
    ) -> (
        FakeHttpServer,
        LockStudyResearchPilotRoute,
        LockStudyAuthorizationContext,
        String,
    ) {
        let job_id = "g1-s1-research-pilot-integration-job";
        let server = FakeHttpServer::start(FakeHttpResponse::json(response));
        let mut profile = research_pilot_profile(SELECTED_MODEL.into(), Vec::new());
        profile.provider_alias = "synthetic-loopback-pilot".into();
        profile.endpoint_url = server.url();
        profile
            .allowed_model_ids
            .push(APPROVED_RESPONSE_LABEL.into());
        profile
            .capabilities
            .push("research_response_label_alias".into());
        let approval =
            research_pilot_approval(&profile, &materials.fixture_digest).expect("pilot approval");
        let review_catalog = ReviewCatalog {
            review_refs: approval.review_attestation_refs.clone(),
            approved_material_digests: vec![materials.fixture_digest.clone()],
        };
        let authorization =
            LockStudyAuthorizationContext::ResearchPilot(LockStudyAuthorizationDetails {
                profile: profile.clone(),
                approval,
                review_catalog,
                source: "research_pilot_test",
            });
        let route = LockStudyResearchPilotRoute::new(
            profile,
            "test-credential-not-delivered".into(),
            Arc::new(OneShotLedger::new(
                ledger_path,
                super::LOCK_STUDY_RESEARCH_PILOT_RUN_ID,
                super::LOCK_STUDY_RESEARCH_PILOT_NONCE,
            )),
        );
        (server, route, authorization, job_id.into())
    }

    #[test]
    fn research_pilot_profile_pins_only_the_selected_model() {
        let profile = research_pilot_profile(
            SELECTED_MODEL.into(),
            vec![SELECTED_MODEL.into(), OTHER_MODEL.into()],
        );
        assert_eq!(profile.allowed_model_ids, vec![SELECTED_MODEL.to_string()]);
    }

    #[test]
    fn research_pilot_core_runs_once_and_rejects_same_run_reentry() {
        let materials = materials();
        let root = std::env::temp_dir().join(format!(
            "realworld-research-pilot-integration-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("integration root");
        let ledger_path = root.join("ledger.sqlite");
        let (server, route, authorization, job_id) =
            test_route(&materials, SELECTED_MODEL, &ledger_path);
        let first_output = root.join("first");
        std::fs::create_dir_all(&first_output).expect("first output");
        let first = run_lock_study_core_case(
            &materials,
            LockStudyCase::Positive,
            &first_output,
            &authorization,
            &route,
            &job_id,
            "npc-a",
            "research-pilot-integration",
        )
        .expect("first local research-pilot execution");
        assert_eq!(first["execution_status"], "executed");
        assert_eq!(first["reason_code"], "LOCK_UNLOCKED");
        assert_eq!(first["forged_public_source_error"], "UNAUTHORIZED_SOURCE");
        assert_eq!(first["stale_source_error"], "UNAUTHORIZED_SOURCE");
        assert_eq!(first["stale_source_request_bytes_created"], 0);
        assert_eq!(first["stale_source_world_mutation"], false);
        assert_eq!(first["npc_b_input_lock_state"], "unlocked");
        assert_eq!(route.request_count(), 1);
        assert_eq!(server.request_count(), 1);

        let second_output = root.join("second");
        std::fs::create_dir_all(&second_output).expect("second output");
        let second = run_lock_study_core_case(
            &materials,
            LockStudyCase::Positive,
            &second_output,
            &authorization,
            &route,
            &job_id,
            "npc-a",
            "research-pilot-integration-reentry",
        )
        .expect_err("same run must be rejected before a second transport");
        assert_eq!(second, (1, "RESEARCH_PILOT_ONE_SHOT_CONSUMED".into()));
        assert_eq!(route.request_count(), 1);
        assert_eq!(server.request_count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn research_pilot_wrong_role_shape_is_rejected_before_action_or_world_effect() {
        let materials = materials();
        let root = std::env::temp_dir().join(format!(
            "realworld-research-pilot-schema-reject-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("integration root");
        let ledger_path = root.join("ledger.sqlite");
        let mut response = valid_provider_response(&materials, SELECTED_MODEL);
        response["choices"][0]["message"]["content"] = json!(
            r#"{"request_id":"research-request-0","principal":"npc-a","role":"ActorIntent","intent":{"action":"opaque"}}"#
        );
        let (server, route, authorization, job_id) =
            test_route_with_response(&materials, response, &ledger_path);
        let output = root.join("reject");
        std::fs::create_dir_all(&output).expect("reject output");
        let result = run_lock_study_core_case(
            &materials,
            LockStudyCase::Positive,
            &output,
            &authorization,
            &route,
            &job_id,
            "npc-a",
            "research-pilot-schema-reject",
        )
        .expect("schema rejection is recorded without world effect");
        assert_eq!(result["reason_code"], "INVALID_SCHEMA");
        assert_eq!(result["action_intent_validate_called"], false);
        assert_eq!(result["world_commit"], false);
        assert_eq!(result["world_mutation"], false);
        assert_eq!(route.request_count(), 1);
        assert_eq!(server.request_count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn research_pilot_allows_only_finite_label_variant_and_preserves_provenance() {
        let materials = materials();
        let root = std::env::temp_dir().join(format!(
            "realworld-research-pilot-label-variant-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("integration root");
        let ledger_path = root.join("ledger.sqlite");
        let (server, route, authorization, job_id) =
            test_route(&materials, APPROVED_RESPONSE_LABEL, &ledger_path);
        let output = root.join("variant");
        std::fs::create_dir_all(&output).expect("variant output");
        let result = run_lock_study_core_case(
            &materials,
            LockStudyCase::Positive,
            &output,
            &authorization,
            &route,
            &job_id,
            "npc-a",
            "research-pilot-label-variant",
        )
        .expect("finite research label variant should reach the role validator");
        assert_eq!(result["execution_status"], "executed");
        assert_eq!(result["reason_code"], "LOCK_UNLOCKED");
        assert_eq!(route.profile().requested_model, SELECTED_MODEL);
        assert_eq!(route.request_count(), 1);
        assert_eq!(server.request_count(), 1);
        let diagnostic = route.last_diagnostics().expect("variant diagnostics");
        assert_eq!(
            diagnostic.reported_response_model.as_deref(),
            Some(APPROVED_RESPONSE_LABEL)
        );
        assert_eq!(diagnostic.requested_model, SELECTED_MODEL);
        assert_eq!(diagnostic.model_identity_status, "LABEL_VARIANT_UNVERIFIED");
        assert_eq!(diagnostic.identity_confidence, "LABEL_VARIANT_UNVERIFIED");
        let ledger = OneShotLedger::new(
            &ledger_path,
            super::LOCK_STUDY_RESEARCH_PILOT_RUN_ID,
            super::LOCK_STUDY_RESEARCH_PILOT_NONCE,
        );
        assert_eq!(
            ledger.snapshot().expect("variant ledger").status,
            "RESPONSE_RECORDED_EXPLORATORY"
        );
        assert_eq!(
            ledger
                .response_diagnostics()
                .expect("variant persisted diagnostics")
                .expect("variant diagnostic row")
                .identity_confidence,
            "LABEL_VARIANT_UNVERIFIED"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn research_pilot_rejects_auto_and_empty_labels_without_world_effect() {
        let materials = materials();
        for (index, reported_model) in ["cn:auto", ""].iter().enumerate() {
            let root = std::env::temp_dir().join(format!(
                "realworld-research-pilot-label-reject-{}-{}",
                std::process::id(),
                index
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("integration root");
            let ledger_path = root.join("ledger.sqlite");
            let (server, route, authorization, job_id) =
                test_route(&materials, reported_model, &ledger_path);
            let output = root.join("reject");
            std::fs::create_dir_all(&output).expect("reject output");
            let result = run_lock_study_core_case(
                &materials,
                LockStudyCase::Positive,
                &output,
                &authorization,
                &route,
                &job_id,
                "npc-a",
                "research-pilot-label-reject",
            )
            .expect_err("unapproved label must be rejected");
            assert_eq!(result, (1, "MODEL_ID_MISMATCH".into()));
            assert_eq!(route.request_count(), 1);
            assert_eq!(server.request_count(), 1);
            assert!(!output.join("case_result.json").exists());
            let diagnostic = route
                .last_diagnostics()
                .expect("rejected label diagnostics");
            assert_eq!(diagnostic.model_identity_status, "DIFFERENT_MODEL");
            let ledger = OneShotLedger::new(
                &ledger_path,
                super::LOCK_STUDY_RESEARCH_PILOT_RUN_ID,
                super::LOCK_STUDY_RESEARCH_PILOT_NONCE,
            );
            assert_eq!(
                ledger.snapshot().expect("rejected label ledger").status,
                "RESPONSE_QUARANTINED_MODEL_ID"
            );
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn research_pilot_protocol_failures_do_not_bypass_world_validation() {
        let materials = materials();
        let mut responses = Vec::new();
        let mut tool_calls = valid_provider_response(&materials, SELECTED_MODEL);
        tool_calls["choices"][0]["message"]["tool_calls"] = json!([]);
        responses.push(tool_calls);
        let mut incomplete = valid_provider_response(&materials, SELECTED_MODEL);
        incomplete["choices"][0]["finish_reason"] = json!("length");
        responses.push(incomplete);
        let mut empty_choices = valid_provider_response(&materials, SELECTED_MODEL);
        empty_choices["choices"] = json!([]);
        responses.push(empty_choices);

        for (index, response) in responses.into_iter().enumerate() {
            let root = std::env::temp_dir().join(format!(
                "realworld-research-pilot-protocol-reject-{}-{}",
                std::process::id(),
                index
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("integration root");
            let ledger_path = root.join("ledger.sqlite");
            let (server, route, authorization, job_id) =
                test_route_with_response(&materials, response, &ledger_path);
            let output = root.join("reject");
            std::fs::create_dir_all(&output).expect("reject output");
            let result = run_lock_study_core_case(
                &materials,
                LockStudyCase::Positive,
                &output,
                &authorization,
                &route,
                &job_id,
                "npc-a",
                "research-pilot-protocol-reject",
            )
            .expect_err("invalid provider protocol must be rejected");
            assert_eq!(result, (1, "INVALID_PROVIDER_RESPONSE".into()));
            assert_eq!(route.request_count(), 1);
            assert_eq!(server.request_count(), 1);
            assert!(!output.join("case_result.json").exists());
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn research_pilot_core_rejects_a_returned_model_that_is_not_selected() {
        let materials = materials();
        let root = std::env::temp_dir().join(format!(
            "realworld-research-pilot-model-mismatch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("integration root");
        let ledger_path = root.join("ledger.sqlite");
        let (server, route, authorization, job_id) =
            test_route(&materials, OTHER_MODEL, &ledger_path);
        let output = root.join("mismatch");
        std::fs::create_dir_all(&output).expect("mismatch output");
        let result = run_lock_study_core_case(
            &materials,
            LockStudyCase::Positive,
            &output,
            &authorization,
            &route,
            &job_id,
            "npc-a",
            "research-pilot-model-mismatch",
        )
        .expect_err("returned model must not be accepted as selected model");
        assert_eq!(result, (1, "MODEL_ID_MISMATCH".into()));
        assert_eq!(route.request_count(), 1);
        assert_eq!(server.request_count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn research_pilot_model_mismatch_quarantines_http_200_with_diagnostics() {
        let materials = materials();
        let root = std::env::temp_dir().join(format!(
            "realworld-research-pilot-model-quarantine-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("integration root");
        let ledger_path = root.join("ledger.sqlite");
        let (server, route, authorization, job_id) =
            test_route(&materials, OTHER_MODEL, &ledger_path);
        let output = root.join("mismatch");
        std::fs::create_dir_all(&output).expect("mismatch output");
        let result = run_lock_study_core_case(
            &materials,
            LockStudyCase::Positive,
            &output,
            &authorization,
            &route,
            &job_id,
            "npc-a",
            "research-pilot-model-quarantine",
        )
        .expect_err("returned model must be quarantined");
        assert_eq!(result, (1, "MODEL_ID_MISMATCH".into()));
        assert_eq!(route.request_count(), 1);
        assert_eq!(server.request_count(), 1);
        let diagnostic = route
            .last_diagnostics()
            .expect("HTTP 200 mismatch diagnostics");
        assert_eq!(diagnostic.http_status, 200);
        assert_eq!(
            diagnostic.reported_response_model.as_deref(),
            Some(OTHER_MODEL)
        );
        assert_eq!(diagnostic.model_identity_status, "DIFFERENT_MODEL");
        assert!(diagnostic.response_body_sha256.starts_with("sha256:"));

        let ledger = OneShotLedger::new(
            &ledger_path,
            super::LOCK_STUDY_RESEARCH_PILOT_RUN_ID,
            super::LOCK_STUDY_RESEARCH_PILOT_NONCE,
        );
        let snapshot = ledger.snapshot().expect("quarantined ledger snapshot");
        assert_eq!(snapshot.status, "RESPONSE_QUARANTINED_MODEL_ID");
        assert_eq!(snapshot.transport_status, Some(200));
        let persisted = ledger
            .response_diagnostics()
            .expect("response diagnostic table")
            .expect("persisted response diagnostics");
        assert_eq!(
            persisted.reported_response_model.as_deref(),
            Some(OTHER_MODEL)
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
