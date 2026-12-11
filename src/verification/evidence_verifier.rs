//! Independent, hash-recomputing verification for study evidence bundles.

use crate::{Error, Result, canonical_json};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;

pub const EVIDENCE_MANIFEST_VERSION: &str = "r1.evidence/2";
const REQUIRED_CATEGORIES: [&str; 11] = [
    "source", "fixture", "approval", "provider", "model", "event", "receipt", "mind", "trace",
    "rating", "analysis",
];
const REQUIRED_COMMANDS: [&str; 1] = ["run-mock"];
const REQUIRED_NON_MOCK_COMMANDS: [&str; 5] = [
    "run-mock",
    "analyze",
    "verify-evidence",
    "replay",
    "plan-confirmation",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandEvidence {
    pub argv_path: String,
    pub cwd_path: String,
    pub stdout_path: String,
    pub stderr_path: String,
    pub exit_path: String,
    pub exit_code: i32,
}

const EXTERNAL_ANCHOR_VERSION: &str = "r1.external-evidence-anchor/2";
const TRUSTED_EXTERNAL_ATTESTOR: &str = "external-attestation:6sol-review-20261101";
const REVOKED_EXTERNAL_ATTESTOR: &str = "external-attestation:6sol-review";
const TRUSTED_EXTERNAL_ATTESTOR_PUBLIC_KEY: [u8; 32] = [
    0x6f, 0xb3, 0x0d, 0x47, 0x07, 0x9c, 0x76, 0xd6, 0x78, 0x60, 0x6a, 0xc9, 0xc4, 0xb0, 0x23, 0xce,
    0x69, 0x81, 0xf1, 0x3e, 0x01, 0x75, 0x27, 0xa8, 0xd0, 0x56, 0x26, 0xde, 0xcb, 0x3c, 0xab, 0x07,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalEvidenceAnchor {
    pub version: String,
    pub manifest_path: String,
    pub manifest_digest: String,
    pub package_sha256: String,
    pub trust_source: String,
    #[serde(default)]
    pub source_manifest_digest: Option<String>,
    #[serde(default)]
    pub contract_digest: Option<String>,
    #[serde(default)]
    pub evidence_manifest_digest: Option<String>,
    #[serde(default)]
    pub attestor_key_id: Option<String>,
    #[serde(default)]
    pub signature_hex: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CallCounters {
    real_model_calls: u64,
    external_requests: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceManifest {
    pub version: String,
    pub files: BTreeMap<String, String>,
    pub command_exit_codes: BTreeMap<String, i32>,
    pub sqlite_digests: BTreeMap<String, String>,
    pub implementation_digest: String,
    pub fixture_digest: String,
    pub approval_digest: String,
    pub model_attempt_digest: String,
    pub event_input_digest: String,
    pub stats_input_digest: String,
    pub category_files: BTreeMap<String, Vec<String>>,
    pub category_digests: BTreeMap<String, String>,
    pub required_commands: Vec<String>,
    #[serde(default)]
    pub command_evidence: BTreeMap<String, CommandEvidence>,
    pub real_model_calls: u64,
    pub external_requests: u64,
    pub conclusion: String,
    pub conclusion_digest: String,
}

impl EvidenceManifest {
    pub fn from_directory(
        root: &Path,
        command_exit_codes: BTreeMap<String, i32>,
        sqlite_digests: BTreeMap<String, String>,
        conclusion: &str,
    ) -> Result<Self> {
        let files = collect_files(root)?;
        let category_files = build_category_files(&files)?;
        let category_digests = build_category_digests(&files, &category_files)?;
        let counters = read_call_counters(root)?;
        let required_commands: Vec<String> = if conclusion == "MOCK_REHEARSAL_ONLY" {
            REQUIRED_COMMANDS
                .iter()
                .map(|value| (*value).into())
                .collect()
        } else {
            REQUIRED_NON_MOCK_COMMANDS
                .iter()
                .map(|value| (*value).into())
                .collect()
        };
        let command_evidence =
            build_command_evidence(root, &files, &command_exit_codes, &required_commands)?;
        let conclusion_digest = digest_bytes(conclusion.as_bytes());
        Ok(Self {
            version: EVIDENCE_MANIFEST_VERSION.into(),
            files,
            command_exit_codes,
            sqlite_digests,
            implementation_digest: category_digests["source"].clone(),
            fixture_digest: category_digests["fixture"].clone(),
            approval_digest: category_digests["approval"].clone(),
            model_attempt_digest: digest_category_group(&category_digests, &["provider", "model"])?,
            event_input_digest: digest_category_group(
                &category_digests,
                &["event", "receipt", "mind", "trace"],
            )?,
            stats_input_digest: digest_category_group(&category_digests, &["rating", "analysis"])?,
            category_files,
            category_digests,
            required_commands,
            command_evidence,
            real_model_calls: counters.real_model_calls,
            external_requests: counters.external_requests,
            conclusion: conclusion.into(),
            conclusion_digest,
        })
    }
}

pub fn verify_directory(_root: &Path) -> Result<()> {
    Err(Error::new("EVIDENCE_ANCHOR_EXTERNAL_REQUIRED"))
}

pub fn verify_directory_with_external_anchor(root: &Path, anchor_path: &Path) -> Result<()> {
    verify_directory_with_external_anchor_and_package_binding(root, anchor_path, None, None)
}

pub fn verify_directory_with_external_anchor_and_package_binding(
    root: &Path,
    anchor_path: &Path,
    package_sha256: Option<&str>,
    trust_source: Option<&str>,
) -> Result<()> {
    verify_analysis_inputs(root, anchor_path, package_sha256, trust_source).map(|_| ())
}

/// A bounded snapshot of the analysis inputs, bound to the manifest checked
/// by the independent verifier. Construction is private to this module.
pub(crate) struct VerifiedAnalysisInputs {
    manifest: EvidenceManifest,
    manifest_digest: String,
    ratings: Vec<Vec<u8>>,
    approvals: Vec<Vec<u8>>,
}

impl VerifiedAnalysisInputs {
    pub(crate) fn manifest_digest(&self) -> &str {
        &self.manifest_digest
    }

    pub(crate) fn evidence_digest(&self) -> &str {
        &self.manifest.stats_input_digest
    }

    pub(crate) fn is_mock(&self) -> bool {
        self.manifest.conclusion == "MOCK_REHEARSAL_ONLY"
    }

    pub(crate) fn ratings(&self) -> &[Vec<u8>] {
        &self.ratings
    }

    pub(crate) fn approvals(&self) -> &[Vec<u8>] {
        &self.approvals
    }
}

pub(crate) fn verify_analysis_inputs(
    root: &Path,
    anchor_path: &Path,
    package_sha256: Option<&str>,
    trust_source: Option<&str>,
) -> Result<VerifiedAnalysisInputs> {
    verify_bound_inputs(root, anchor_path, package_sha256, trust_source).map(|(inputs, _)| inputs)
}

fn verify_bound_inputs(
    root: &Path,
    anchor_path: &Path,
    package_sha256: Option<&str>,
    trust_source: Option<&str>,
) -> Result<(VerifiedAnalysisInputs, Option<ExternalEvidenceAnchor>)> {
    let manifest_path = root.join("evidence_manifest.json");
    let bytes = fs::read(&manifest_path).map_err(|_| Error::new("MISSING_RESOURCE"))?;
    let value = crate::parse_json_strict(&bytes)?;
    let manifest: EvidenceManifest =
        serde_json::from_value(value).map_err(|_| Error::new("CORRUPT_EVIDENCE"))?;
    let anchor = verify_manifest_anchor(
        root,
        anchor_path,
        &bytes,
        &manifest.conclusion,
        package_sha256,
        trust_source,
    )?;
    if manifest.version != EVIDENCE_MANIFEST_VERSION || manifest.conclusion.is_empty() {
        return Err(Error::new("CORRUPT_EVIDENCE"));
    }
    let actual = collect_files(root)?;
    if actual != manifest.files {
        return Err(Error::new("EVIDENCE_HASH_MISMATCH"));
    }
    let category_files = build_category_files(&actual)?;
    if category_files != manifest.category_files
        || build_category_digests(&actual, &category_files)? != manifest.category_digests
    {
        return Err(Error::new("EVIDENCE_BINDING_MISMATCH"));
    }
    if manifest.implementation_digest != manifest.category_digests["source"]
        || manifest.fixture_digest != manifest.category_digests["fixture"]
        || manifest.approval_digest != manifest.category_digests["approval"]
        || manifest.model_attempt_digest
            != digest_category_group(&manifest.category_digests, &["provider", "model"])?
        || manifest.event_input_digest
            != digest_category_group(
                &manifest.category_digests,
                &["event", "receipt", "mind", "trace"],
            )?
        || manifest.stats_input_digest
            != digest_category_group(&manifest.category_digests, &["rating", "analysis"])?
    {
        return Err(Error::new("EVIDENCE_BINDING_MISMATCH"));
    }
    let expected_commands = if manifest.conclusion == "MOCK_REHEARSAL_ONLY" {
        REQUIRED_COMMANDS
            .iter()
            .map(|value| (*value).to_string())
            .collect::<Vec<_>>()
    } else {
        REQUIRED_NON_MOCK_COMMANDS
            .iter()
            .map(|value| (*value).to_string())
            .collect::<Vec<_>>()
    };
    let expected_command_set = expected_commands.iter().cloned().collect::<BTreeSet<_>>();
    let actual_command_set = manifest
        .command_exit_codes
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    if manifest.required_commands != expected_commands
        || actual_command_set != expected_command_set
        || manifest.command_exit_codes.values().any(|code| *code != 0)
    {
        return Err(Error::new("COMMAND_NOT_SUCCESSFUL"));
    }
    if manifest.conclusion != "MOCK_REHEARSAL_ONLY" {
        validate_command_evidence(root, &manifest)?;
    }
    let counters = read_call_counters(root)?;
    if counters.real_model_calls != manifest.real_model_calls
        || counters.external_requests != manifest.external_requests
        || manifest.real_model_calls != 0
        || manifest.external_requests != 0
    {
        return Err(Error::new("LIVE_CALL_REPORTED"));
    }
    if manifest.conclusion_digest != digest_bytes(manifest.conclusion.as_bytes()) {
        return Err(Error::new("EVIDENCE_CONCLUSION_MISMATCH"));
    }
    let mut has_mock_rehearsal = false;
    let mut sqlite_files = BTreeMap::new();
    for relative in actual.keys() {
        if relative.ends_with(".db") || relative.ends_with(".sqlite") {
            sqlite_files.insert(relative.clone(), ());
        }
        let path = root.join(relative);
        if let Ok(bytes) = fs::read(&path)
            && let Ok(value) = crate::parse_json_strict(&bytes)
        {
            if actual.get(relative) != Some(&digest_bytes(&bytes)) {
                return Err(Error::new("EVIDENCE_HASH_MISMATCH"));
            }
            if let Some(category) = category_for_path(relative) {
                validate_semantic_payload(category, &value)?;
            }
            if value
                .get("real_model_calls")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|calls| calls != 0)
                || value
                    .get("external_requests")
                    .and_then(serde_json::Value::as_u64)
                    .is_some_and(|requests| requests != 0)
            {
                return Err(Error::new("LIVE_CALL_REPORTED"));
            }
            if relative.ends_with("mock_result.json") {
                has_mock_rehearsal = true;
            }
        }
    }
    if sqlite_files.is_empty()
        || manifest.sqlite_digests.len() != sqlite_files.len()
        || sqlite_files
            .keys()
            .any(|path| !manifest.sqlite_digests.contains_key(path))
    {
        return Err(Error::new("SQLITE_DIGEST_MISSING"));
    }
    if has_mock_rehearsal && manifest.conclusion != "MOCK_REHEARSAL_ONLY" {
        return Err(Error::new("CONCLUSION_MISMATCH"));
    }
    if manifest.conclusion != "MOCK_REHEARSAL_ONLY" {
        validate_evidence_graph(root, &manifest)?;
    }
    if manifest.conclusion.contains("GO") || manifest.conclusion == "CONFIRMATION_PLAN_READY" {
        return Err(Error::new("CONFIRMATION_NOT_AUTHORIZED"));
    }
    for (relative, expected) in &manifest.sqlite_digests {
        let path = root.join(relative);
        let actual_digest =
            digest_bytes(&fs::read(path).map_err(|_| Error::new("MISSING_RESOURCE"))?);
        if &actual_digest != expected {
            return Err(Error::new("SQLITE_DIGEST_MISMATCH"));
        }
    }
    if manifest.command_exit_codes.keys().any(String::is_empty)
        || manifest
            .command_exit_codes
            .values()
            .any(|code| !(-1..=255).contains(code))
    {
        return Err(Error::new("COMMAND_EXIT_INVALID"));
    }
    let inputs = capture_analysis_inputs(root, manifest, digest_bytes(&bytes))?;
    Ok((inputs, anchor))
}

fn read_bound_file(root: &Path, manifest: &EvidenceManifest, relative: &str) -> Result<Vec<u8>> {
    let bytes = fs::read(root.join(relative)).map_err(|_| Error::new("MISSING_RESOURCE"))?;
    if manifest.files.get(relative) != Some(&digest_bytes(&bytes)) {
        return Err(Error::new("EVIDENCE_HASH_MISMATCH"));
    }
    Ok(bytes)
}

fn capture_analysis_inputs(
    root: &Path,
    manifest: EvidenceManifest,
    manifest_digest: String,
) -> Result<VerifiedAnalysisInputs> {
    let capture = |category: &str| -> Result<Vec<Vec<u8>>> {
        manifest
            .category_files
            .get(category)
            .into_iter()
            .flatten()
            .map(|relative| read_bound_file(root, &manifest, relative))
            .collect()
    };
    let ratings = capture("rating")?;
    let approvals = capture("approval")?;
    Ok(VerifiedAnalysisInputs {
        manifest,
        manifest_digest,
        ratings,
        approvals,
    })
}

fn build_command_evidence(
    root: &Path,
    files: &BTreeMap<String, String>,
    command_exit_codes: &BTreeMap<String, i32>,
    required_commands: &[String],
) -> Result<BTreeMap<String, CommandEvidence>> {
    if required_commands.len() == 1 && required_commands.first().is_some_and(|v| v == "run-mock") {
        return Ok(BTreeMap::new());
    }
    let mut evidence = BTreeMap::new();
    for command in required_commands {
        let command_evidence = CommandEvidence {
            argv_path: format!("commands/{command}.argv.json"),
            cwd_path: format!("commands/{command}.cwd.txt"),
            stdout_path: format!("commands/{command}.stdout.log"),
            stderr_path: format!("commands/{command}.stderr.log"),
            exit_path: format!("commands/{command}.exitcode"),
            exit_code: *command_exit_codes
                .get(command)
                .ok_or_else(|| Error::new("COMMAND_SET_INCOMPLETE"))?,
        };
        for relative in [
            &command_evidence.argv_path,
            &command_evidence.cwd_path,
            &command_evidence.stdout_path,
            &command_evidence.stderr_path,
            &command_evidence.exit_path,
        ] {
            if !files.contains_key(relative) || !root.join(relative).is_file() {
                return Err(Error::new("COMMAND_EVIDENCE_MISSING"));
            }
        }
        let exit_code = fs::read_to_string(root.join(&command_evidence.exit_path))
            .map_err(|_| Error::new("COMMAND_EVIDENCE_MISSING"))?
            .trim()
            .parse::<i32>()
            .map_err(|_| Error::new("COMMAND_EVIDENCE_INVALID"))?;
        if exit_code != command_evidence.exit_code {
            return Err(Error::new("COMMAND_EVIDENCE_MISMATCH"));
        }
        evidence.insert(command.clone(), command_evidence);
    }
    Ok(evidence)
}

fn validate_command_evidence(root: &Path, manifest: &EvidenceManifest) -> Result<()> {
    let expected = manifest
        .required_commands
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    let actual = manifest
        .command_evidence
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    if actual != expected {
        return Err(Error::new("COMMAND_EVIDENCE_MISSING"));
    }
    for command in &manifest.required_commands {
        let evidence = manifest
            .command_evidence
            .get(command)
            .ok_or_else(|| Error::new("COMMAND_EVIDENCE_MISSING"))?;
        if manifest.command_exit_codes.get(command) != Some(&evidence.exit_code) {
            return Err(Error::new("COMMAND_EVIDENCE_MISMATCH"));
        }
        for relative in [
            &evidence.argv_path,
            &evidence.cwd_path,
            &evidence.stdout_path,
            &evidence.stderr_path,
            &evidence.exit_path,
        ] {
            if Path::new(relative).is_absolute()
                || relative.contains("..")
                || !manifest.files.contains_key(relative)
                || !root.join(relative).is_file()
            {
                return Err(Error::new("COMMAND_EVIDENCE_MISMATCH"));
            }
        }
        let exit_code = fs::read_to_string(root.join(&evidence.exit_path))
            .map_err(|_| Error::new("COMMAND_EVIDENCE_MISSING"))?
            .trim()
            .parse::<i32>()
            .map_err(|_| Error::new("COMMAND_EVIDENCE_INVALID"))?;
        if exit_code != evidence.exit_code {
            return Err(Error::new("COMMAND_EVIDENCE_MISMATCH"));
        }
    }
    Ok(())
}

fn category_values(
    root: &Path,
    manifest: &EvidenceManifest,
    category: &str,
) -> Result<Vec<serde_json::Value>> {
    let paths = manifest
        .category_files
        .get(category)
        .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
    let mut values = Vec::new();
    for relative in paths {
        let bytes = read_bound_file(root, manifest, relative)
            .map_err(|_| Error::new("EVIDENCE_GRAPH_INVALID"))?;
        let value =
            crate::parse_json_strict(&bytes).map_err(|_| Error::new("EVIDENCE_GRAPH_INVALID"))?;
        if let Some(array) = value.as_array() {
            values.extend(array.iter().cloned());
        } else {
            values.push(value);
        }
    }
    Ok(values)
}

fn optional_category_values(
    root: &Path,
    manifest: &EvidenceManifest,
    category: &str,
) -> Result<Vec<serde_json::Value>> {
    if manifest.category_files.contains_key(category) {
        category_values(root, manifest, category)
    } else {
        Ok(Vec::new())
    }
}

fn artifact_id_exists(values: &[serde_json::Value], key: &str, expected: &str) -> bool {
    values.iter().any(|value| {
        value.get(key).and_then(serde_json::Value::as_str) == Some(expected)
            && value
                .get("artifact_kind")
                .or_else(|| value.get("kind"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|kind| kind == key.trim_end_matches("_id"))
    })
}

fn nullable_adjudication_ref(value: &serde_json::Value) -> Result<Option<String>> {
    match value.get("adjudication_ref_or_none") {
        Some(serde_json::Value::Null) | None => Ok(None),
        Some(serde_json::Value::String(reference))
            if !reference.is_empty() && reference != "none" =>
        {
            Ok(Some(reference.clone()))
        }
        _ => Err(Error::new("EVIDENCE_GRAPH_INVALID")),
    }
}

fn required_string(value: &serde_json::Value, key: &str) -> Result<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|field| !field.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))
}

fn required_string_array(value: &serde_json::Value, key: &str) -> Result<Vec<String>> {
    value
        .get(key)
        .and_then(serde_json::Value::as_array)
        .filter(|array| !array.is_empty())
        .and_then(|array| {
            let strings = array
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>();
            (strings.len() == array.len() && !strings.is_empty()).then_some(strings)
        })
        .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))
}

fn validate_evidence_graph(root: &Path, manifest: &EvidenceManifest) -> Result<()> {
    let events = category_values(root, manifest, "event")?;
    let receipts = category_values(root, manifest, "receipt")?;
    let minds = category_values(root, manifest, "mind")?;
    let traces = category_values(root, manifest, "trace")?;
    let ratings = category_values(root, manifest, "rating")?;
    let analyses = category_values(root, manifest, "analysis")?;
    let checkpoints = optional_category_values(root, manifest, "checkpoint")?;
    let forks = optional_category_values(root, manifest, "fork")?;
    let requests = optional_category_values(root, manifest, "request")?;
    let responses = optional_category_values(root, manifest, "response")?;
    let adjudications = optional_category_values(root, manifest, "adjudication")?;
    // The pre-V9 evidence bundle did not declare the extended graph artifact
    // categories, even though its historical trace rows already carried
    // similarly named fields.  Keep that accepted generic-verifier path
    // compatible; declaring any extended category opts the bundle into the
    // resolved-artifact checks below.  The strict external-attestation path
    // still requires the extended graph unconditionally.
    let extended_graph_declared = ["checkpoint", "fork", "request", "response", "adjudication"]
        .iter()
        .any(|category| manifest.category_files.contains_key(*category));
    if events.is_empty()
        || receipts.is_empty()
        || minds.is_empty()
        || traces.is_empty()
        || ratings.is_empty()
        || analyses.is_empty()
    {
        return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
    }
    let event_id_rows = events
        .iter()
        .map(|event| {
            let event_id = required_string(event, "event_id")?;
            required_string(event, "event_digest")?;
            required_string(event, "world_id")?;
            required_string(event, "branch_id")?;
            required_string(event, "actor_id")?;
            Ok(event_id)
        })
        .collect::<Result<Vec<_>>>()?;
    let event_ids = event_id_rows
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    if event_ids.len() != event_id_rows.len() {
        return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
    }
    let receipt_id_rows = receipts
        .iter()
        .map(|receipt| {
            let id = required_string(receipt, "receipt_id")?;
            let receipt_actor_id = required_string(receipt, "actor_id")?;
            let event_ref = receipt
                .get("event_ref")
                .or_else(|| receipt.get("source_event_ref"))
                .and_then(serde_json::Value::as_str)
                .filter(|value| event_ids.contains(*value))
                .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
            let event = events
                .iter()
                .find(|candidate| {
                    candidate
                        .get("event_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(event_ref)
                })
                .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
            if required_string(receipt, "world_id")? != required_string(event, "world_id")?
                || required_string(receipt, "branch_id")? != required_string(event, "branch_id")?
                || receipt_actor_id != required_string(event, "actor_id")?
            {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
            Ok(id)
        })
        .collect::<Result<Vec<_>>>()?;
    let receipt_ids = receipt_id_rows
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    if receipt_ids.len() != receipt_id_rows.len() {
        return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
    }
    let mut mind_ids = BTreeSet::new();
    for mind in &minds {
        if !mind_ids.insert(required_string(mind, "mind_id")?) {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        required_string(mind, "actor_id")?;
        let event_ref = required_string(mind, "source_event_id")?;
        if !event_ids.contains(event_ref.as_str()) {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        for receipt_ref in required_string_array(mind, "source_receipt_refs")? {
            if !receipt_ids.contains(receipt_ref.as_str()) {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
        }
        let event = events
            .iter()
            .find(|candidate| {
                candidate
                    .get("event_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(event_ref.as_str())
            })
            .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
        if required_string(mind, "world_id")? != required_string(event, "world_id")?
            || required_string(mind, "branch_id")? != required_string(event, "branch_id")?
            || required_string(mind, "actor_id")? != required_string(event, "actor_id")?
        {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        for receipt_ref in required_string_array(mind, "source_receipt_refs")? {
            let receipt = receipts
                .iter()
                .find(|candidate| {
                    candidate
                        .get("receipt_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(receipt_ref.as_str())
                })
                .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
            let receipt_actor = receipt
                .get("observer_id")
                .or_else(|| receipt.get("actor_id"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
            if receipt_actor != required_string(mind, "actor_id")?
                || required_string(receipt, "world_id")? != required_string(mind, "world_id")?
                || required_string(receipt, "branch_id")? != required_string(mind, "branch_id")?
            {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
        }
    }
    let mut trace_ids = BTreeSet::new();
    let mut trajectory_ids = BTreeSet::new();
    for trace in &traces {
        if !trace_ids.insert(required_string(trace, "trace_id")?) {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        let trajectory_id = required_string(trace, "trajectory_id")?;
        if !trajectory_ids.insert(trajectory_id) {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        let world_id = required_string(trace, "world_id")?;
        let branch_id = required_string(trace, "branch_id")?;
        let checkpoint_id = extended_graph_declared
            .then(|| required_string(trace, "checkpoint_id"))
            .transpose()?;
        let fork_id = extended_graph_declared
            .then(|| required_string(trace, "fork_id"))
            .transpose()?;
        let parent_trace_id = extended_graph_declared
            .then(|| required_string(trace, "parent_trace_id"))
            .transpose()?;
        let request_id = extended_graph_declared
            .then(|| required_string(trace, "request_id"))
            .transpose()?;
        let response_id = extended_graph_declared
            .then(|| required_string(trace, "response_id"))
            .transpose()?;
        if (extended_graph_declared
            && (!artifact_id_exists(
                &checkpoints,
                "checkpoint_id",
                checkpoint_id.as_deref().unwrap_or_default(),
            ) || !artifact_id_exists(
                &forks,
                "fork_id",
                fork_id.as_deref().unwrap_or_default(),
            ) || !artifact_id_exists(
                &requests,
                "request_id",
                request_id.as_deref().unwrap_or_default(),
            ) || !artifact_id_exists(
                &responses,
                "response_id",
                response_id.as_deref().unwrap_or_default(),
            )))
            || (extended_graph_declared
                && !trace_ids.contains(parent_trace_id.as_deref().unwrap_or_default()))
        {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        for event_ref in required_string_array(trace, "event_refs")? {
            if !event_ids.contains(event_ref.as_str()) {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
            let event = events
                .iter()
                .find(|candidate| {
                    candidate
                        .get("event_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(event_ref.as_str())
                })
                .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
            if required_string(event, "world_id")? != world_id
                || required_string(event, "branch_id")? != branch_id
            {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
        }
        for receipt_ref in required_string_array(trace, "receipt_refs")? {
            if !receipt_ids.contains(receipt_ref.as_str()) {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
            let receipt = receipts
                .iter()
                .find(|candidate| {
                    candidate
                        .get("receipt_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(receipt_ref.as_str())
                })
                .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
            if required_string(receipt, "world_id")? != world_id
                || required_string(receipt, "branch_id")? != branch_id
            {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
        }
        let mind_ids = required_string_array(trace, "mind_update_refs")?;
        for mind_id in mind_ids {
            if !minds.iter().any(|mind| {
                mind.get("mind_id").and_then(serde_json::Value::as_str) == Some(mind_id.as_str())
            }) {
                return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
            }
        }
        if world_id.is_empty() || branch_id.is_empty() {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
    }
    for rating in &ratings {
        required_string(rating, "rating_id")?;
        required_string(rating, "study_id")?;
        required_string(rating, "blind_packet_id")?;
        required_string(rating, "probe_id")?;
        required_string(rating, "block_id")?;
        if rating
            .get("import_provenance")
            .and_then(serde_json::Value::as_str)
            != Some("human_import/v1")
            || !trajectory_ids.contains(&required_string(rating, "trajectory_id")?)
            || !matches!(
                required_string(rating, "rater_kind")?.as_str(),
                "human" | "adjudicator"
            )
            || required_string(rating, "rater_id")?.is_empty()
            || required_string(rating, "rubric_digest")?.is_empty()
            || required_string(rating, "timepoint")?.is_empty()
        {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        if extended_graph_declared
            && let Some(adjudication_ref) = nullable_adjudication_ref(rating)?
            && !artifact_id_exists(&adjudications, "adjudication_id", &adjudication_ref)
        {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
    }
    let rating_digest = manifest
        .category_digests
        .get("rating")
        .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
    for analysis in &analyses {
        if analysis
            .get("status")
            .and_then(serde_json::Value::as_str)
            .is_none_or(str::is_empty)
            || required_string(analysis, "verified_rating_digest")? != *rating_digest
        {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
    }
    Ok(())
}

pub fn write_manifest_anchor(root: &Path) -> Result<()> {
    let manifest_path = root.join("evidence_manifest.json");
    let bytes = fs::read(&manifest_path).map_err(|_| Error::new("MISSING_RESOURCE"))?;
    let digest = digest_bytes(&bytes);
    fs::write(
        root.join("evidence_manifest.sha256"),
        format!("{digest}  evidence_manifest.json\n"),
    )
    .map_err(|_| Error::new("STORAGE_ERROR"))
}

pub fn write_manifest_anchor_to(root: &Path, anchor_path: &Path) -> Result<()> {
    if is_within(root, anchor_path) {
        return Err(Error::new("EVIDENCE_ANCHOR_EXTERNAL_REQUIRED"));
    }
    let manifest_path = root.join("evidence_manifest.json");
    let bytes = fs::read(&manifest_path).map_err(|_| Error::new("MISSING_RESOURCE"))?;
    let digest = digest_bytes(&bytes);
    let mut file = fs::File::create_new(anchor_path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            Error::new("OUTPUT_ALREADY_EXISTS")
        } else {
            Error::new("STORAGE_ERROR")
        }
    })?;
    writeln!(file, "{digest}  evidence_manifest.json").map_err(|_| Error::new("STORAGE_ERROR"))
}

pub fn write_manifest_anchor_to_with_package_binding(
    root: &Path,
    anchor_path: &Path,
    package_sha256: &str,
    trust_source: &str,
) -> Result<()> {
    if is_within(root, anchor_path) {
        return Err(Error::new("EVIDENCE_ANCHOR_EXTERNAL_REQUIRED"));
    }
    if !is_sha256_digest(package_sha256) || trust_source.trim().is_empty() {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"));
    }
    let manifest_path = root.join("evidence_manifest.json");
    let manifest_bytes = fs::read(&manifest_path).map_err(|_| Error::new("MISSING_RESOURCE"))?;
    let manifest: EvidenceManifest =
        serde_json::from_value(crate::parse_json_strict(&manifest_bytes)?)
            .map_err(|_| Error::new("CORRUPT_EVIDENCE"))?;
    if manifest.conclusion == "MOCK_REHEARSAL_ONLY" {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_NOT_NEEDED"));
    }
    let anchor = ExternalEvidenceAnchor {
        version: EXTERNAL_ANCHOR_VERSION.into(),
        manifest_path: "evidence_manifest.json".into(),
        manifest_digest: digest_bytes(&manifest_bytes),
        package_sha256: package_sha256.into(),
        trust_source: trust_source.trim().into(),
        source_manifest_digest: None,
        contract_digest: None,
        evidence_manifest_digest: None,
        attestor_key_id: None,
        signature_hex: None,
    };
    let bytes = serde_json::to_vec_pretty(&anchor).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    fs::write(anchor_path, bytes).map_err(|_| Error::new("STORAGE_ERROR"))
}

/// Strict external-attestation path.  A sibling anchor created by the
/// candidate is sufficient for consistency checks, but it cannot qualify a
/// VERIFIED result without bindings for source, contract, evidence, and the
/// packaged artifact supplied by an external attestor.
pub fn write_manifest_anchor_with_external_attestation(
    root: &Path,
    anchor_path: &Path,
    package_sha256: &str,
    source_manifest_digest: &str,
    contract_digest: &str,
    trust_source: &str,
) -> Result<()> {
    if !valid_external_attestation_source(trust_source)
        || !is_sha256_digest(source_manifest_digest)
        || !is_sha256_digest(contract_digest)
    {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"));
    }
    if is_within(root, anchor_path) || !is_sha256_digest(package_sha256) {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"));
    }
    let manifest_path = root.join("evidence_manifest.json");
    let manifest_bytes = fs::read(&manifest_path).map_err(|_| Error::new("MISSING_RESOURCE"))?;
    let _manifest: EvidenceManifest =
        serde_json::from_value(crate::parse_json_strict(&manifest_bytes)?)
            .map_err(|_| Error::new("CORRUPT_EVIDENCE"))?;
    // The candidate is deliberately unable to mint the external signature.
    // The reviewer must provide the sibling anchor out of band.
    let _ = (anchor_path, source_manifest_digest, contract_digest);
    Err(Error::new("EXTERNAL_ATTESTATION_SIGNING_UNAVAILABLE"))
}

pub fn verify_directory_with_external_attestation(
    root: &Path,
    anchor_path: &Path,
    package_sha256: &str,
    source_manifest_digest: &str,
    contract_digest: &str,
    trust_source: &str,
) -> Result<()> {
    verify_external_analysis_inputs(
        root,
        anchor_path,
        package_sha256,
        Some((source_manifest_digest, contract_digest)),
        trust_source,
    )
    .map(|_| ())
}

/// The stricter trust tier cannot be manufactured by a generic verification
/// result or a caller-supplied status string.
pub(crate) struct ExternallyVerifiedAnalysisInputs(VerifiedAnalysisInputs);

impl ExternallyVerifiedAnalysisInputs {
    pub(crate) fn inputs(&self) -> &VerifiedAnalysisInputs {
        &self.0
    }

    pub(crate) fn into_inputs(self) -> VerifiedAnalysisInputs {
        self.0
    }
}

pub(crate) fn verify_external_analysis_inputs(
    root: &Path,
    anchor_path: &Path,
    package_sha256: &str,
    expected_bindings: Option<(&str, &str)>,
    trust_source: &str,
) -> Result<ExternallyVerifiedAnalysisInputs> {
    if !valid_external_attestation_source(trust_source)
        || expected_bindings.is_some_and(|(source, contract)| {
            !is_sha256_digest(source) || !is_sha256_digest(contract)
        })
        || !is_sha256_digest(package_sha256)
    {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"));
    }
    let (inputs, anchor) =
        verify_bound_inputs(root, anchor_path, Some(package_sha256), Some(trust_source))?;
    let anchor = anchor.ok_or_else(|| Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"))?;
    if expected_bindings.is_some_and(|(source, contract)| {
        anchor.source_manifest_digest.as_deref() != Some(source)
            || anchor.contract_digest.as_deref() != Some(contract)
    }) || anchor.evidence_manifest_digest.as_deref() != Some(anchor.manifest_digest.as_str())
    {
        return Err(Error::new("EVIDENCE_ANCHOR_MISMATCH"));
    }
    if !anchor
        .source_manifest_digest
        .as_deref()
        .is_some_and(is_sha256_digest)
        || !anchor
            .contract_digest
            .as_deref()
            .is_some_and(is_sha256_digest)
    {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"));
    }
    verify_external_attestation_signature(&anchor)?;
    validate_strict_sqlite_evidence_contract(root, &anchor.manifest_digest)?;
    validate_strict_evidence_graph(root, &inputs.manifest)?;
    Ok(ExternallyVerifiedAnalysisInputs(inputs))
}

fn valid_external_attestation_source(source: &str) -> bool {
    let source = source.trim();
    source == TRUSTED_EXTERNAL_ATTESTOR && source != REVOKED_EXTERNAL_ATTESTOR
}

fn attestation_payload(anchor: &ExternalEvidenceAnchor) -> Vec<u8> {
    format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        anchor.version,
        anchor.manifest_path,
        anchor.manifest_digest,
        anchor.package_sha256,
        anchor.trust_source,
        anchor.source_manifest_digest.as_deref().unwrap_or_default(),
        anchor.contract_digest.as_deref().unwrap_or_default(),
        anchor
            .evidence_manifest_digest
            .as_deref()
            .unwrap_or_default(),
    )
    .into_bytes()
}

fn decode_hex(value: &str) -> Result<Vec<u8>> {
    if value.len() % 2 != 0 {
        return Err(Error::new("EVIDENCE_ANCHOR_SIGNATURE_INVALID"));
    }
    (0..value.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&value[index..index + 2], 16)
                .map_err(|_| Error::new("EVIDENCE_ANCHOR_SIGNATURE_INVALID"))
        })
        .collect()
}

#[cfg(test)]
fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn verify_external_attestation_signature(anchor: &ExternalEvidenceAnchor) -> Result<()> {
    verify_external_attestation_signature_with_key(
        anchor,
        TRUSTED_EXTERNAL_ATTESTOR,
        TRUSTED_EXTERNAL_ATTESTOR_PUBLIC_KEY,
    )
}

fn verify_external_attestation_signature_with_key(
    anchor: &ExternalEvidenceAnchor,
    expected_key_id: &str,
    public_key: [u8; 32],
) -> Result<()> {
    if anchor.attestor_key_id.as_deref() != Some(expected_key_id)
        || anchor.trust_source != expected_key_id
    {
        return Err(Error::new("EVIDENCE_ANCHOR_SIGNATURE_INVALID"));
    }
    let signature = decode_hex(
        anchor
            .signature_hex
            .as_deref()
            .ok_or_else(|| Error::new("EVIDENCE_ANCHOR_SIGNATURE_INVALID"))?,
    )?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&attestation_payload(anchor), &signature)
        .map_err(|_| Error::new("EVIDENCE_ANCHOR_SIGNATURE_INVALID"))
}

/// Verify a caller-supplied canonical payload with the pinned external
/// attestor used by the evidence boundary.  The signer is intentionally not
/// selectable by the candidate: only the existing Sol review key is accepted.
/// B03J uses this for the external live-registration envelope after checking
/// the envelope's exact field bindings.
pub fn verify_pinned_external_signature(
    payload: &[u8],
    attestor_key_id: &str,
    signature_hex: &str,
) -> Result<()> {
    if attestor_key_id != TRUSTED_EXTERNAL_ATTESTOR {
        return Err(Error::new("EVIDENCE_ANCHOR_SIGNATURE_INVALID"));
    }
    let signature = decode_hex(signature_hex)?;
    UnparsedPublicKey::new(&ED25519, TRUSTED_EXTERNAL_ATTESTOR_PUBLIC_KEY)
        .verify(payload, &signature)
        .map_err(|_| Error::new("EVIDENCE_ANCHOR_SIGNATURE_INVALID"))
}

fn validate_strict_sqlite_evidence_contract(root: &Path, manifest_digest: &str) -> Result<()> {
    let manifest_bytes = fs::read(root.join("evidence_manifest.json"))
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    if digest_bytes(&manifest_bytes) != manifest_digest {
        return Err(Error::new("SQLITE_SCHEMA_INVALID"));
    }
    validate_strict_sqlite_evidence(root, manifest_digest)?;
    let mut sqlite_paths = Vec::new();
    collect_sqlite_paths(root, &mut sqlite_paths)?;
    for path in sqlite_paths {
        let connection =
            rusqlite::Connection::open(&path).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let has = |table: &str| -> Result<bool> {
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                    [table],
                    |row| row.get::<_, i64>(0),
                )
                .map(|value| value != 0)
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))
        };
        let is_open = has("open_v1_events")?;
        let is_research = has("open_research_v2_records")?;
        if !is_open && !is_research {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        if is_open {
            for table in [
                "open_v1_meta",
                "open_v1_events",
                "open_v1_projections",
                "open_v1_visibility",
                "open_v1_research_records",
                "open_v1_mind_updates",
                "open_v1_action_intents",
            ] {
                if !has(table)? {
                    return Err(Error::new("SQLITE_SCHEMA_INVALID"));
                }
            }
            let events: i64 = connection
                .query_row("SELECT COUNT(*) FROM open_v1_events", [], |row| row.get(0))
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            let visibility: i64 = connection
                .query_row("SELECT COUNT(*) FROM open_v1_visibility", [], |row| {
                    row.get(0)
                })
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            if events == 0 || visibility == 0 {
                return Err(Error::new("SQLITE_SCHEMA_INVALID"));
            }
            let mut statement = connection
                .prepare("SELECT json FROM open_v1_events")
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            for row in rows {
                let value: serde_json::Value =
                    serde_json::from_str(&row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?)
                        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
                if value
                    .get("event_id")
                    .and_then(serde_json::Value::as_str)
                    .is_none()
                    || value
                        .get("event_digest")
                        .and_then(serde_json::Value::as_str)
                        .is_none()
                {
                    return Err(Error::new("SQLITE_SCHEMA_INVALID"));
                }
            }
            validate_open_sqlite_relationships(&connection)?;
        }
        if is_research {
            for table in [
                "open_research_v2_meta",
                "open_research_v2_records",
                "open_research_v2_projection",
                "open_research_v2_branch_origins",
            ] {
                if !has(table)? {
                    return Err(Error::new("SQLITE_SCHEMA_INVALID"));
                }
            }
            let records: i64 = connection
                .query_row("SELECT COUNT(*) FROM open_research_v2_records", [], |row| {
                    row.get(0)
                })
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            let origins: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM open_research_v2_branch_origins",
                    [],
                    |row| row.get(0),
                )
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            if records == 0 || origins == 0 {
                return Err(Error::new("SQLITE_SCHEMA_INVALID"));
            }
            validate_research_sqlite_relationships(&connection)?;
        }
    }
    Ok(())
}

fn validate_open_sqlite_relationships(connection: &rusqlite::Connection) -> Result<()> {
    let mut events: BTreeMap<String, (String, crate::OpenAcceptedEvent)> = BTreeMap::new();
    let mut statement = connection
        .prepare(
            "SELECT seq,event_id,event_digest,previous_event_digest,json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)",
        )
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let mut previous_digest = None;
    let mut previous_seq = None;
    for row in rows {
        let (seq, event_id, digest, previous, json) =
            row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let parsed_seq = seq
            .parse::<u64>()
            .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if event_id.is_empty()
            || digest.is_empty()
            || previous.is_empty()
            || previous_seq.is_some_and(|last| parsed_seq != last + 1)
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        if let Some(previous_digest) = previous_digest.as_deref()
            && previous != previous_digest
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        let event: crate::OpenAcceptedEvent =
            serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if event.seq != parsed_seq
            || event.event_id != event_id
            || event.event_digest != digest
            || event.previous_event_digest != previous
            || crate::open_reducer::event_digest(&event)
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?
                != digest
            || events
                .insert(event_id.clone(), (digest.clone(), event))
                .is_some()
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        previous_seq = Some(parsed_seq);
        previous_digest = Some(digest);
    }
    let mut visibility = connection
        .prepare("SELECT id,event_id,json FROM open_v1_visibility")
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let rows = visibility
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let mut visibility_ids: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
    for row in rows {
        let (id, event_id, json) = row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let (_, event) = events
            .get(&event_id)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let receipt: crate::OpenVisibilityReceipt =
            serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if receipt.receipt_id != id
            || receipt.source_event_ref != event_id
            || !event.visibility_receipts.contains(&id)
            || event.visibility_receipt_observers.get(&id) != Some(&receipt.observer_id)
            || visibility_ids
                .insert(
                    id,
                    (
                        event_id.clone(),
                        receipt.observer_id,
                        event.world_id.clone(),
                        event.branch_id.clone(),
                    ),
                )
                .is_some()
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
    }
    let mut records = connection
        .prepare("SELECT record_id,event_id,event_digest,branch_id,actor_id,json FROM open_v1_research_records")
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let rows = records
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let mut research_records: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
    for row in rows {
        let (record_id, event_id, event_digest, branch_id, actor_id, json) =
            row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let (stored_digest, event) = events
            .get(&event_id)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let object = value
            .as_object()
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if stored_digest != &event_digest
            || branch_id != event.branch_id
            || event
                .actor_ref_or_none
                .as_deref()
                .is_some_and(|actor| actor != actor_id)
            || object.get("record_id").and_then(serde_json::Value::as_str)
                != Some(record_id.as_str())
            || object.get("event_id").and_then(serde_json::Value::as_str) != Some(event_id.as_str())
            || object
                .get("event_digest")
                .and_then(serde_json::Value::as_str)
                != Some(event_digest.as_str())
            || object.get("branch_id").and_then(serde_json::Value::as_str)
                != Some(branch_id.as_str())
            || object.get("actor_id").and_then(serde_json::Value::as_str) != Some(actor_id.as_str())
            || research_records
                .insert(
                    record_id,
                    (
                        event_id.clone(),
                        event_digest.clone(),
                        branch_id.clone(),
                        actor_id.clone(),
                    ),
                )
                .is_some()
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        if let Some(receipt_refs) = object.get("receipt_refs") {
            let refs = receipt_refs
                .as_array()
                .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
            for receipt_ref in refs {
                let receipt_id = receipt_ref
                    .as_str()
                    .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
                let (_, observer, world_id, receipt_branch) = visibility_ids
                    .get(receipt_id)
                    .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
                if world_id != &event.world_id
                    || receipt_branch != &event.branch_id
                    || event
                        .actor_ref_or_none
                        .as_deref()
                        .is_some_and(|actor| actor != observer)
                {
                    return Err(Error::new("SQLITE_SCHEMA_INVALID"));
                }
            }
        }
    }

    let mut minds = connection
        .prepare(
            "SELECT mind_id,record_id,actor_id,source_receipt_refs_json,json FROM open_v1_mind_updates",
        )
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let rows = minds
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let mut mind_ids = BTreeSet::new();
    for row in rows {
        let (mind_id, record_id, actor_id, receipt_refs_json, json) =
            row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if !mind_ids.insert(mind_id.clone()) {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        let (event_id, _, branch_id, record_actor) = research_records
            .get(&record_id)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let (_, event) = events
            .get(event_id)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let refs: Vec<String> = serde_json::from_str(&receipt_refs_json)
            .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let payload_refs = value
            .get("source_receipt_refs")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?
            .iter()
            .map(|item| {
                item.as_str()
                    .map(ToOwned::to_owned)
                    .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))
            })
            .collect::<Result<Vec<_>>>()?;
        if value.get("mind_id").and_then(serde_json::Value::as_str) != Some(mind_id.as_str())
            || value.get("record_id").and_then(serde_json::Value::as_str)
                != Some(record_id.as_str())
            || value.get("actor_id").and_then(serde_json::Value::as_str) != Some(actor_id.as_str())
            || actor_id != *record_actor
            || value
                .get("source_event_id")
                .and_then(serde_json::Value::as_str)
                != Some(event_id.as_str())
            || value.get("world_id").and_then(serde_json::Value::as_str)
                != Some(event.world_id.as_str())
            || value.get("branch_id").and_then(serde_json::Value::as_str)
                != Some(branch_id.as_str())
            || refs != payload_refs
            || refs.is_empty()
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        for receipt_id in refs {
            let (receipt_event, observer, world_id, receipt_branch) = visibility_ids
                .get(&receipt_id)
                .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
            if receipt_event != event_id
                || observer != &actor_id
                || world_id != &event.world_id
                || receipt_branch != branch_id
            {
                return Err(Error::new("SQLITE_SCHEMA_INVALID"));
            }
        }
    }

    let mut intents = connection
        .prepare("SELECT intent_id,record_id,actor_id,event_id,json FROM open_v1_action_intents")
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let rows = intents
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let mut intent_ids = BTreeSet::new();
    for row in rows {
        let (intent_id, record_id, actor_id, event_id, json) =
            row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if !intent_ids.insert(intent_id.clone()) {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        let (record_event, _, _, record_actor) = research_records
            .get(&record_id)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let (_, event) = events
            .get(&event_id)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if record_event != &event_id
            || record_actor != &actor_id
            || value.get("intent_id").and_then(serde_json::Value::as_str)
                != Some(intent_id.as_str())
            || value.get("record_id").and_then(serde_json::Value::as_str)
                != Some(record_id.as_str())
            || value.get("event_id").and_then(serde_json::Value::as_str) != Some(event_id.as_str())
            || value.get("actor_id").and_then(serde_json::Value::as_str) != Some(actor_id.as_str())
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        let steps = value
            .get("execution")
            .and_then(|execution| execution.get("step_results"))
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let change_keys = event
            .normalized_changes
            .iter()
            .map(|change| change.op_key.as_str())
            .collect::<BTreeSet<_>>();
        for step in steps {
            let step_id = step
                .get("step_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
            if step.get("event_id").and_then(serde_json::Value::as_str) != Some(event_id.as_str()) {
                return Err(Error::new("SQLITE_SCHEMA_INVALID"));
            }
            let accepted =
                step.get("status").and_then(serde_json::Value::as_str) == Some("accepted");
            let change_key = format!("action-step-{step_id}");
            if accepted != change_keys.contains(change_key.as_str()) {
                return Err(Error::new("SQLITE_SCHEMA_INVALID"));
            }
        }
    }
    Ok(())
}

fn validate_research_sqlite_relationships(connection: &rusqlite::Connection) -> Result<()> {
    let mut statement = connection
        .prepare("SELECT record_id,seq,json,digest FROM open_research_v2_records ORDER BY CAST(seq AS INTEGER)")
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let mut record_ids = BTreeSet::new();
    let mut previous_seq = None;
    let mut previous_digest = None;
    for row in rows {
        let (record_id, seq, json, digest) =
            row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let parsed_seq = seq
            .parse::<u64>()
            .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let record: crate::research_domain::ResearchRecord =
            serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if !record_ids.insert(record_id.clone())
            || record.record_id != record_id
            || record.seq != seq
            || digest.is_empty()
            || record.digest != digest
            || record.previous_digest
                != previous_digest
                    .clone()
                    .unwrap_or_else(|| record.previous_digest.clone())
            || record.verify_digest().is_err()
            || previous_seq.is_some_and(|previous| parsed_seq != previous + 1)
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        previous_digest = Some(record.digest.clone());
        previous_seq = Some(parsed_seq);
    }
    let origins: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM open_research_v2_branch_origins",
            [],
            |row| row.get(0),
        )
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    if origins == 0 {
        return Err(Error::new("SQLITE_SCHEMA_INVALID"));
    }
    let mut origins_statement = connection
        .prepare("SELECT branch_id,json FROM open_research_v2_branch_origins")
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let origins = origins_statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
    let mut origin_ids = BTreeSet::new();
    for origin in origins {
        let (branch_id, json) = origin.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let object = value
            .as_object()
            .ok_or_else(|| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if !origin_ids.insert(branch_id.clone())
            || object.get("branch_id").and_then(serde_json::Value::as_str)
                != Some(branch_id.as_str())
            || object
                .get("source_branch_id")
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty)
            || object
                .get("source_checkpoint_id")
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty)
            || object
                .get("source_checkpoint_digest")
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty)
            || object
                .get("source_record_digest")
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty)
            || object
                .get("source_projection_digest")
                .and_then(serde_json::Value::as_str)
                .is_none_or(str::is_empty)
            || object
                .get("source_record_seq")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|value| value.parse::<u64>().is_err())
            || object
                .get("source_world_seq")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|value| value.parse::<u64>().is_err())
        {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
    }
    Ok(())
}

fn sqlite_table_exists(connection: &rusqlite::Connection, table: &str) -> Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value != 0)
        .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))
}

fn validate_cross_store_sqlite_parity(root: &Path) -> Result<()> {
    let mut sqlite_paths = Vec::new();
    collect_sqlite_paths(root, &mut sqlite_paths)?;
    let mut open_records: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();
    let mut research_records: BTreeMap<String, (String, String, String, String)> = BTreeMap::new();

    for path in sqlite_paths {
        let connection =
            rusqlite::Connection::open(&path).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if sqlite_table_exists(&connection, "open_v1_research_records")? {
            let mut statement = connection
                .prepare(
                    "SELECT record_id,event_id,event_digest,branch_id,actor_id,json FROM open_v1_research_records",
                )
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            for row in rows {
                let (record_id, event_id, digest, branch_id, actor_id, json) =
                    row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
                let value: serde_json::Value =
                    serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
                if value.get("record_id").and_then(serde_json::Value::as_str)
                    != Some(record_id.as_str())
                    || value.get("event_id").and_then(serde_json::Value::as_str)
                        != Some(event_id.as_str())
                    || value
                        .get("event_digest")
                        .and_then(serde_json::Value::as_str)
                        != Some(digest.as_str())
                    || value.get("branch_id").and_then(serde_json::Value::as_str)
                        != Some(branch_id.as_str())
                    || value.get("actor_id").and_then(serde_json::Value::as_str)
                        != Some(actor_id.as_str())
                    || open_records
                        .insert(record_id, (event_id, digest, branch_id, actor_id))
                        .is_some()
                {
                    return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
                }
            }
        }
        if sqlite_table_exists(&connection, "open_research_v2_records")? {
            let mut statement = connection
                .prepare("SELECT record_id,json FROM open_research_v2_records")
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            for row in rows {
                let (record_id, json) = row.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
                let record: serde_json::Value =
                    serde_json::from_str(&json).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
                let payload = record
                    .get("accepted_payload")
                    .and_then(serde_json::Value::as_object);
                let event_id = payload
                    .and_then(|value| value.get("storage_event_id"))
                    .or_else(|| payload.and_then(|value| value.get("event_id")))
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned);
                let event_ref = payload
                    .and_then(|value| value.get("event_ref"))
                    .and_then(serde_json::Value::as_str);
                let Some(event_id) = event_id else {
                    if event_ref.is_none() {
                        continue;
                    }
                    return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
                };
                let event_digest = payload
                    .and_then(|value| value.get("event_digest"))
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?
                    .to_owned();
                let branch_id = record
                    .get("branch_id")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| {
                        payload
                            .and_then(|value| value.get("branch_id"))
                            .and_then(serde_json::Value::as_str)
                    })
                    .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?
                    .to_owned();
                let measurement_record_id = payload
                    .and_then(|value| value.get("record_id"))
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| {
                        record
                            .get("measurement_record_id")
                            .and_then(serde_json::Value::as_str)
                    })
                    .unwrap_or(record_id.as_str())
                    .to_owned();
                let actor_id = payload
                    .and_then(|value| value.get("actor_id"))
                    .or_else(|| record.get("actor_id_or_none"))
                    .or_else(|| {
                        payload
                            .and_then(|value| value.get("scenario_result"))
                            .and_then(|value| value.get("actor_id"))
                    })
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?
                    .to_owned();
                if let Some(event_ref) = event_ref {
                    let ref_event_id = event_ref.split('@').next().unwrap_or_default();
                    if ref_event_id != event_id {
                        return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
                    }
                }
                if research_records
                    .insert(
                        measurement_record_id,
                        (event_id, event_digest, branch_id, actor_id),
                    )
                    .is_some()
                {
                    return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
                }
            }
        }
    }

    if open_records.is_empty() || research_records.is_empty() {
        return Ok(());
    }
    for (record_id, (event_id, digest, branch_id, actor_id)) in &research_records {
        let open = open_records
            .get(record_id)
            .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
        if open.0 != *event_id || open.1 != *digest || open.2 != *branch_id || open.3 != *actor_id {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
    }
    if open_records.len() != research_records.len() {
        return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
    }
    Ok(())
}

fn validate_strict_sqlite_evidence(root: &Path, _manifest_digest: &str) -> Result<()> {
    let mut sqlite_paths = Vec::new();
    collect_sqlite_paths(root, &mut sqlite_paths)?;
    if sqlite_paths.is_empty() {
        return Err(Error::new("SQLITE_SCHEMA_INVALID"));
    }
    for path in sqlite_paths {
        let connection =
            rusqlite::Connection::open(&path).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let mut tables = connection
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let table_names = tables
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if table_names.is_empty() {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
        let mut total_rows = 0_i64;
        for table in table_names {
            let quoted = format!("\"{}\"", table.replace('"', "\"\""));
            let count: i64 = connection
                .query_row(&format!("SELECT COUNT(*) FROM {quoted}"), [], |row| {
                    row.get(0)
                })
                .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
            total_rows = total_rows.saturating_add(count);
        }
        if total_rows == 0 {
            return Err(Error::new("SQLITE_SCHEMA_INVALID"));
        }
    }
    validate_cross_store_sqlite_parity(root)?;
    Ok(())
}

fn validate_strict_evidence_graph(root: &Path, manifest: &EvidenceManifest) -> Result<()> {
    validate_evidence_graph(root, manifest)?;
    let ratings = category_values(root, manifest, "rating")?;
    let adjudications = optional_category_values(root, manifest, "adjudication")?;
    let mut probes: BTreeMap<String, Vec<&serde_json::Value>> = BTreeMap::new();
    for rating in &ratings {
        probes
            .entry(required_string(rating, "probe_id")?)
            .or_default()
            .push(rating);
    }
    for probe_rows in probes.values() {
        let original_rows = probe_rows
            .iter()
            .filter(|row| required_string(row, "rater_kind").ok().as_deref() == Some("human"))
            .copied()
            .collect::<Vec<_>>();
        let original_raters = original_rows
            .iter()
            .filter_map(|row| required_string(row, "rater_id").ok())
            .collect::<BTreeSet<_>>();
        if original_raters.len() < 2 || original_rows.len() != original_raters.len() {
            return Err(Error::new("RATING_QUALIFICATION_INVALID"));
        }
        let scores = original_rows
            .iter()
            .filter_map(|row| row.get("score_or_none").and_then(serde_json::Value::as_str))
            .collect::<BTreeSet<_>>();
        if scores.len() > 1 {
            let adjudicator_rows = probe_rows
                .iter()
                .filter(|row| {
                    required_string(row, "rater_kind").ok().as_deref() == Some("adjudicator")
                })
                .copied()
                .collect::<Vec<_>>();
            if adjudicator_rows.is_empty() {
                return Err(Error::new("RATING_QUALIFICATION_INVALID"));
            }
            let original_ids = original_rows
                .iter()
                .map(|row| required_string(row, "rating_id"))
                .collect::<Result<BTreeSet<_>>>()?;
            for row in adjudicator_rows {
                let adjudicator_id = required_string(row, "rater_id")?;
                if original_raters.contains(&adjudicator_id) {
                    return Err(Error::new("RATING_QUALIFICATION_INVALID"));
                }
                let reference = nullable_adjudication_ref(row)?
                    .ok_or_else(|| Error::new("RATING_QUALIFICATION_INVALID"))?;
                let artifact = adjudications
                    .iter()
                    .find(|artifact| {
                        artifact
                            .get("adjudication_id")
                            .and_then(serde_json::Value::as_str)
                            == Some(reference.as_str())
                    })
                    .ok_or_else(|| Error::new("RATING_QUALIFICATION_INVALID"))?;
                if required_string(artifact, "probe_id")?
                    != required_string(probe_rows[0], "probe_id")?
                    || required_string(artifact, "adjudicator_id")? != adjudicator_id
                    || required_string(artifact, "decision_reason")?.is_empty()
                {
                    return Err(Error::new("RATING_QUALIFICATION_INVALID"));
                }
                let artifact_ids = artifact
                    .get("original_rating_refs")
                    .or_else(|| artifact.get("original_rating_ids"))
                    .and_then(serde_json::Value::as_array)
                    .ok_or_else(|| Error::new("RATING_QUALIFICATION_INVALID"))?
                    .iter()
                    .map(|value| {
                        value
                            .as_str()
                            .map(ToOwned::to_owned)
                            .ok_or_else(|| Error::new("RATING_QUALIFICATION_INVALID"))
                    })
                    .collect::<Result<BTreeSet<_>>>()?;
                if artifact_ids != original_ids {
                    return Err(Error::new("RATING_QUALIFICATION_INVALID"));
                }
                if row.get("score_or_none") != artifact.get("final_score") {
                    return Err(Error::new("RATING_QUALIFICATION_INVALID"));
                }
            }
        } else {
            for row in original_rows {
                if nullable_adjudication_ref(row)?.is_some() {
                    return Err(Error::new("RATING_QUALIFICATION_INVALID"));
                }
            }
        }
    }
    let requests = optional_category_values(root, manifest, "request")?;
    let responses = optional_category_values(root, manifest, "response")?;
    let events = category_values(root, manifest, "event")?;
    let traces = category_values(root, manifest, "trace")?;
    for trace in traces {
        if !artifact_id_exists(
            &requests,
            "request_id",
            &required_string(&trace, "request_id")?,
        ) || !artifact_id_exists(
            &responses,
            "response_id",
            &required_string(&trace, "response_id")?,
        ) {
            return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
        }
        for key in ["all_event_refs", "opportunity_event_refs"] {
            if let Some(refs) = trace.get(key) {
                for event_ref in required_string_array(&trace, key)? {
                    let event = events
                        .iter()
                        .find(|event| {
                            event.get("event_id").and_then(serde_json::Value::as_str)
                                == Some(event_ref.as_str())
                        })
                        .ok_or_else(|| Error::new("EVIDENCE_GRAPH_INVALID"))?;
                    if key == "opportunity_event_refs"
                        && (event.get("is_neutral") != Some(&serde_json::Value::Bool(true))
                            || event
                                .get("choice_set")
                                .and_then(serde_json::Value::as_array)
                                .is_none_or(Vec::is_empty)
                            || event
                                .get("selected_action")
                                .is_none_or(serde_json::Value::is_null)
                            || required_string(event, "event_digest").is_err())
                    {
                        return Err(Error::new("EVIDENCE_GRAPH_INVALID"));
                    }
                }
                let _ = refs;
            }
        }
    }
    Ok(())
}

fn collect_sqlite_paths(root: &Path, output: &mut Vec<std::path::PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root).map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))? {
        let entry = entry.map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        let path = entry.path();
        let metadata = entry
            .metadata()
            .map_err(|_| Error::new("SQLITE_SCHEMA_INVALID"))?;
        if metadata.is_dir() {
            collect_sqlite_paths(&path, output)?;
        } else if metadata.is_file()
            && path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension == "db" || extension == "sqlite")
        {
            output.push(path);
        }
    }
    Ok(())
}

fn verify_manifest_anchor(
    root: &Path,
    anchor_path: &Path,
    manifest_bytes: &[u8],
    conclusion: &str,
    expected_package_sha256: Option<&str>,
    expected_trust_source: Option<&str>,
) -> Result<Option<ExternalEvidenceAnchor>> {
    if is_within(root, anchor_path) {
        return Err(Error::new("EVIDENCE_ANCHOR_EXTERNAL_REQUIRED"));
    }
    let anchor =
        fs::read_to_string(anchor_path).map_err(|_| Error::new("EVIDENCE_ANCHOR_MISSING"))?;
    let expected = digest_bytes(manifest_bytes);
    if conclusion == "MOCK_REHEARSAL_ONLY" {
        if !anchor
            .trim()
            .starts_with(&format!("{expected}  evidence_manifest.json"))
        {
            return Err(Error::new("EVIDENCE_ANCHOR_MISMATCH"));
        }
        return Ok(None);
    }
    let (Some(expected_package_sha256), Some(expected_trust_source)) =
        (expected_package_sha256, expected_trust_source)
    else {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"));
    };
    if !is_sha256_digest(expected_package_sha256) || expected_trust_source.trim().is_empty() {
        return Err(Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"));
    }
    let parsed: ExternalEvidenceAnchor =
        serde_json::from_str(&anchor).map_err(|_| Error::new("EVIDENCE_ANCHOR_TRUST_REQUIRED"))?;
    if parsed.version != EXTERNAL_ANCHOR_VERSION
        || parsed.manifest_path != "evidence_manifest.json"
        || parsed.manifest_digest != expected
        || parsed.package_sha256 != expected_package_sha256
        || parsed.trust_source != expected_trust_source.trim()
        || !is_sha256_digest(&parsed.package_sha256)
        || parsed.trust_source.is_empty()
    {
        return Err(Error::new("EVIDENCE_ANCHOR_MISMATCH"));
    }
    Ok(Some(parsed))
}

fn is_within(root: &Path, candidate: &Path) -> bool {
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let candidate = if candidate.exists() {
        fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf())
    } else {
        candidate.to_path_buf()
    };
    candidate == root || candidate.starts_with(&root)
}

fn validate_semantic_payload(category: &str, value: &serde_json::Value) -> Result<()> {
    if value
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|kind| kind == "test")
    {
        return Err(Error::new("EVIDENCE_SEMANTIC_SCHEMA"));
    }
    let object = value.as_object();
    let array = value.as_array();
    let valid = match category {
        "source" => object.is_some_and(|v| {
            v.contains_key("implementation")
                || v.contains_key("implementation_manifest_digest")
                || v.contains_key("source_manifest")
        }),
        "fixture" => object.is_some_and(|v| {
            v.contains_key("study_id") || v.contains_key("world") || v.contains_key("pack_digest")
        }),
        "approval" => object.is_some_and(|v| {
            v.contains_key("mode")
                || v.contains_key("approval_id")
                || v.contains_key("stage")
                || v.contains_key("study_manifest_digest")
        }),
        "provider" => object.is_some_and(|v| {
            v.contains_key("provider")
                || v.contains_key("provider_alias")
                || v.contains_key("endpoint_url")
        }),
        "model" => object.is_some_and(|v| {
            v.contains_key("model")
                || v.contains_key("request_digest")
                || v.contains_key("response_digest")
        }),
        "event" | "receipt" | "mind" | "trace" | "rating" | "analysis" => {
            object.is_some_and(|v| !v.is_empty()) || array.is_some_and(|v| !v.is_empty())
        }
        "checkpoint" => valid_artifact_category(value, "checkpoint", "checkpoint_id"),
        "fork" => valid_artifact_category(value, "fork", "fork_id"),
        "request" => valid_artifact_category(value, "request", "request_id"),
        "response" => valid_artifact_category(value, "response", "response_id"),
        "adjudication" => valid_artifact_category(value, "adjudication", "adjudication_id"),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::new("EVIDENCE_SEMANTIC_SCHEMA"))
    }
}

fn valid_artifact_category(value: &serde_json::Value, expected_kind: &str, id_key: &str) -> bool {
    let values = value
        .as_array()
        .map_or_else(|| vec![value], |items| items.iter().collect::<Vec<_>>());
    !values.is_empty()
        && values.iter().all(|item| {
            let Some(object) = item.as_object() else {
                return false;
            };
            object
                .get("artifact_kind")
                .or_else(|| object.get("kind"))
                .and_then(serde_json::Value::as_str)
                == Some(expected_kind)
                && object
                    .get(id_key)
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|id| !id.is_empty())
        })
}

fn is_sha256_digest(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn collect_files(root: &Path) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    collect_files_inner(root, root, &mut files)?;
    Ok(files)
}

fn collect_files_inner(
    root: &Path,
    current: &Path,
    files: &mut BTreeMap<String, String>,
) -> Result<()> {
    let entries = fs::read_dir(current).map_err(|_| Error::new("STORAGE_ERROR"))?;
    for entry in entries {
        let entry = entry.map_err(|_| Error::new("STORAGE_ERROR"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files_inner(root, &path, files)?;
            continue;
        }
        if matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("evidence_manifest.json") | Some("evidence_manifest.sha256")
        ) {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| Error::new("STORAGE_ERROR"))?
            .to_string_lossy()
            .replace('\\', "/");
        let bytes = fs::read(&path).map_err(|_| Error::new("STORAGE_ERROR"))?;
        files.insert(relative, digest_bytes(&bytes));
    }
    Ok(())
}

fn digest_value<T: serde::Serialize>(value: &T) -> Result<String> {
    Ok(digest_bytes(&canonical_json(
        &serde_json::to_value(value).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    )?))
}

fn build_category_files(files: &BTreeMap<String, String>) -> Result<BTreeMap<String, Vec<String>>> {
    let mut categories: BTreeMap<String, Vec<String>> = REQUIRED_CATEGORIES
        .iter()
        .map(|category| ((*category).into(), Vec::new()))
        .collect();
    for path in files.keys() {
        if let Some(category) = category_for_path(path) {
            categories
                .entry(category.into())
                .or_default()
                .push(path.clone());
        }
    }
    for category in REQUIRED_CATEGORIES {
        let paths = categories
            .get(category)
            .ok_or_else(|| Error::new("CORRUPT_EVIDENCE"))?;
        if paths.is_empty() {
            return Err(Error::new("EVIDENCE_CATEGORY_MISSING"));
        }
    }
    for paths in categories.values_mut() {
        paths.sort();
    }
    Ok(categories)
}

fn build_category_digests(
    files: &BTreeMap<String, String>,
    categories: &BTreeMap<String, Vec<String>>,
) -> Result<BTreeMap<String, String>> {
    categories
        .iter()
        .map(|(category, paths)| {
            let mut selected = BTreeMap::new();
            for path in paths {
                let digest = files
                    .get(path)
                    .ok_or_else(|| Error::new("CORRUPT_EVIDENCE"))?;
                selected.insert(path, digest);
            }
            Ok((category.clone(), digest_value(&selected)?))
        })
        .collect()
}

fn digest_category_group(
    digests: &BTreeMap<String, String>,
    categories: &[&str],
) -> Result<String> {
    let mut selected = BTreeMap::new();
    for category in categories {
        let digest = digests
            .get(*category)
            .ok_or_else(|| Error::new("CORRUPT_EVIDENCE"))?;
        selected.insert(*category, digest);
    }
    digest_value(&selected)
}

fn category_for_path(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.contains("source/") || lower.contains("implementation") {
        Some("source")
    } else if lower.contains("fixture") || lower.contains("world") {
        Some("fixture")
    } else if lower.contains("approval") || lower.contains("permit") || lower.contains("review") {
        Some("approval")
    } else if lower.contains("provider") {
        Some("provider")
    } else if lower.contains("checkpoint") {
        Some("checkpoint")
    } else if lower.contains("fork") {
        Some("fork")
    } else if lower.contains("response") {
        Some("response")
    } else if lower.contains("request") {
        Some("request")
    } else if lower.contains("adjudication") {
        Some("adjudication")
    } else if lower.contains("model") {
        Some("model")
    } else if lower.contains("event") {
        Some("event")
    } else if lower.contains("receipt") {
        Some("receipt")
    } else if lower.contains("mind") {
        Some("mind")
    } else if lower.contains("trace") {
        Some("trace")
    } else if lower.contains("analysis") {
        Some("analysis")
    } else if lower.contains("rating") || lower.contains("stat") {
        Some("rating")
    } else {
        None
    }
}

fn read_call_counters(root: &Path) -> Result<CallCounters> {
    let bytes = fs::read(root.join("call_counters.json"))
        .map_err(|_| Error::new("CALL_COUNTERS_MISSING"))?;
    let value = crate::parse_json_strict(&bytes)?;
    serde_json::from_value(value).map_err(|_| Error::new("CALL_COUNTERS_INVALID"))
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

#[cfg(test)]
mod v9_b05_tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestTrustStore {
        key_id: &'static str,
        public_key: [u8; 32],
    }

    fn test_trust_store() -> TestTrustStore {
        TestTrustStore {
            key_id: "test-only:wp4a-v9-20261101",
            public_key: [
                0x21, 0x52, 0xf8, 0xd1, 0x9b, 0x79, 0x1d, 0x24, 0x45, 0x32, 0x42, 0xe1, 0x5f, 0x2e,
                0xab, 0x6c, 0xb7, 0xcf, 0xfa, 0x7b, 0x6a, 0x5e, 0xd3, 0x00, 0x97, 0x96, 0x0e, 0x06,
                0x98, 0x81, 0xdb, 0x12,
            ],
        }
    }

    fn verify_with_test_trust_store(
        anchor: &ExternalEvidenceAnchor,
        trust_store: &TestTrustStore,
    ) -> Result<()> {
        verify_external_attestation_signature_with_key(
            anchor,
            trust_store.key_id,
            trust_store.public_key,
        )
    }

    fn manifest(root: &Path) -> EvidenceManifest {
        let categories = [
            ("event", "event/events.json"),
            ("receipt", "receipt/receipts.json"),
            ("mind", "mind/minds.json"),
            ("trace", "trace/traces.json"),
            ("checkpoint", "checkpoint/checkpoints.json"),
            ("fork", "fork/forks.json"),
            ("request", "request/requests.json"),
            ("response", "response/responses.json"),
            ("rating", "rating/ratings.json"),
            ("analysis", "analysis/analysis.json"),
        ];
        let category_files = categories
            .into_iter()
            .map(|(category, path)| (category.into(), vec![path.into()]))
            .collect();
        let mut category_digests = BTreeMap::new();
        category_digests.insert("rating".into(), "rating-digest".into());
        EvidenceManifest {
            version: EVIDENCE_MANIFEST_VERSION.into(),
            files: collect_files(root).expect("fixture digests"),
            command_exit_codes: BTreeMap::new(),
            sqlite_digests: BTreeMap::new(),
            implementation_digest: String::new(),
            fixture_digest: String::new(),
            approval_digest: String::new(),
            model_attempt_digest: String::new(),
            event_input_digest: String::new(),
            stats_input_digest: String::new(),
            category_files,
            category_digests,
            required_commands: Vec::new(),
            command_evidence: BTreeMap::new(),
            real_model_calls: 0,
            external_requests: 0,
            conclusion: "BLOCKED".into(),
            conclusion_digest: String::new(),
        }
    }

    fn write_fixture(
        root: &Path,
        event_values: serde_json::Value,
        trace_branch: &str,
        provenance: &str,
    ) {
        let values = [
            ("event/events.json", event_values),
            (
                "receipt/receipts.json",
                json!([{"receipt_id":"receipt-1","event_ref":"event-1","world_id":"world-1","branch_id":"branch-1","actor_id":"npc-a"}]),
            ),
            (
                "mind/minds.json",
                json!([{"mind_id":"mind-1","actor_id":"npc-a","source_event_id":"event-1","source_receipt_refs":["receipt-1"],"world_id":"world-1","branch_id":"branch-1"}]),
            ),
            (
                "trace/traces.json",
                json!([
                    {"trace_id":"parent-1","trajectory_id":"trajectory-parent","event_refs":["event-1"],"receipt_refs":["receipt-1"],"mind_update_refs":["mind-1"],"checkpoint_id":"checkpoint-1","fork_id":"fork-1","parent_trace_id":"parent-1","request_id":"request-1","response_id":"response-1","world_id":"world-1","branch_id":trace_branch},
                    {"trace_id":"trace-1","trajectory_id":"trajectory-1","event_refs":["event-1"],"receipt_refs":["receipt-1"],"mind_update_refs":["mind-1"],"checkpoint_id":"checkpoint-1","fork_id":"fork-1","parent_trace_id":"parent-1","request_id":"request-1","response_id":"response-1","world_id":"world-1","branch_id":trace_branch}
                ]),
            ),
            (
                "checkpoint/checkpoints.json",
                json!({"artifact_kind":"checkpoint","checkpoint_id":"checkpoint-1"}),
            ),
            (
                "fork/forks.json",
                json!({"artifact_kind":"fork","fork_id":"fork-1"}),
            ),
            (
                "request/requests.json",
                json!({"artifact_kind":"request","request_id":"request-1"}),
            ),
            (
                "response/responses.json",
                json!({"artifact_kind":"response","response_id":"response-1"}),
            ),
            (
                "rating/ratings.json",
                json!([{"rating_id":"rating-1","study_id":"study-1","blind_packet_id":"packet-1","probe_id":"probe-1","block_id":"block-1","trajectory_id":"trajectory-1","rater_id":"rater-1","rater_kind":"human","import_provenance":provenance,"rubric_digest":"sha256:rubric","adjudication_ref_or_none":"adjudication-1","timepoint":"D1"}]),
            ),
            (
                "analysis/analysis.json",
                json!({"status":"BLOCKED","verified_rating_digest":"rating-digest"}),
            ),
        ];
        for (relative, value) in values {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            fs::write(path, serde_json::to_vec(&value).expect("json")).expect("fixture");
        }
    }

    fn root(label: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("wp4ab-v9-b05-{label}-{nonce}"));
        fs::create_dir_all(&root).expect("root");
        root
    }

    #[test]
    fn external_mock_anchor_writer_preserves_an_existing_destination() {
        let parent = root("anchor-exclusive");
        let study = parent.join("study");
        fs::create_dir(&study).unwrap();
        fs::write(study.join("evidence_manifest.json"), b"{}").unwrap();
        let anchor = parent.join("marker");
        fs::write(&anchor, b"preserve").unwrap();
        let error = write_manifest_anchor_to(&study, &anchor).unwrap_err();
        assert_eq!(error.code(), "OUTPUT_ALREADY_EXISTS");
        assert_eq!(fs::read(anchor).unwrap(), b"preserve");
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn analysis_input_capture_is_digest_bound_and_survives_fixture_removal() {
        let root = root("analysis-handoff");
        let rating_path = "rating/ratings.json";
        let approval_path = "approval/budget.json";
        let rating_bytes = br#"[{"rating_id":"synthetic"}]"#;
        let approval_bytes = br#"{"budget_cap":16}"#;
        for (relative, bytes) in [
            (rating_path, rating_bytes.as_slice()),
            (approval_path, approval_bytes.as_slice()),
        ] {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            fs::write(path, bytes).expect("fixture");
        }
        let mut manifest = manifest(&root);
        manifest
            .category_files
            .insert("approval".into(), vec![approval_path.into()]);
        manifest.stats_input_digest = "synthetic-evidence".into();
        let inputs = capture_analysis_inputs(&root, manifest.clone(), "synthetic-manifest".into())
            .expect("bound inputs");

        for relative in [rating_path, approval_path] {
            let path = root.join(relative);
            let original = fs::read(&path).expect("original");
            fs::write(&path, b"tampered").expect("tamper");
            assert_eq!(
                capture_analysis_inputs(&root, manifest.clone(), "synthetic-manifest".into())
                    .err()
                    .expect("digest mismatch")
                    .code(),
                "EVIDENCE_HASH_MISMATCH"
            );
            fs::write(path, original).expect("restore");
        }
        fs::remove_dir_all(&root).expect("remove fixture");
        assert_eq!(inputs.manifest_digest(), "synthetic-manifest");
        assert_eq!(inputs.evidence_digest(), "synthetic-evidence");
        assert_eq!(inputs.ratings(), &[rating_bytes.to_vec()]);
        assert_eq!(inputs.approvals(), &[approval_bytes.to_vec()]);
    }

    #[test]
    fn bound_strict_inputs_reconstruct_blocks_and_budget_without_files() {
        use crate::study_analysis::{MAIN_GO_METRICS, SECONDARY_GO_METRICS};

        let root = root("strict-analysis-handoff");
        write_fixture(
            &root,
            json!([{"event_id":"event-1","event_digest":"sha256:event","world_id":"world-1","branch_id":"branch-1","actor_id":"npc-a"}]),
            "branch-1",
            "human_import/v1",
        );
        let evidence_digest = digest_bytes(b"synthetic analysis evidence");
        let mut ratings = Vec::new();
        for (prefix, count, specs) in [
            ("main", 4, MAIN_GO_METRICS.as_slice()),
            ("secondary", 12, SECONDARY_GO_METRICS.as_slice()),
        ] {
            for index in 0..count {
                let block = format!("{prefix}-{index:02}");
                let probe = format!("probe-{block}");
                let metrics = specs
                    .iter()
                    .map(|spec| (spec.id, "0.20"))
                    .collect::<BTreeMap<_, _>>();
                let refs = specs
                    .iter()
                    .map(|spec| (spec.id, probe.clone()))
                    .collect::<BTreeMap<_, _>>();
                let digests = specs
                    .iter()
                    .map(|spec| (spec.id, digest_bytes(probe.as_bytes())))
                    .collect::<BTreeMap<_, _>>();
                for rater in ["rater-1", "rater-2"] {
                    ratings.push(json!({
                        "rating_id": format!("{block}-{rater}"),
                        "study_id": "study-1",
                        "blind_packet_id": "packet-1",
                        "probe_id": probe,
                        "block_id": block,
                        "trajectory_id": "trajectory-1",
                        "rater_id": rater,
                        "rater_kind": "human",
                        "import_provenance": "human_import/v1",
                        "rubric_digest": "sha256:rubric",
                        "adjudication_ref_or_none": null,
                        "timepoint": "D1",
                        "score_or_none": "0.50",
                        "go_metrics": metrics,
                        "go_metric_source_refs": refs,
                        "go_metric_source_digests": digests
                    }));
                }
            }
        }
        // Keep each artifact inside the existing strict JSON input limit.
        // Exercise both supported representations in manifest path order.
        fs::remove_file(root.join("rating/ratings.json")).expect("remove initial rating");
        let mut rating_paths = Vec::new();
        for (index, rows) in ratings.chunks(2).enumerate() {
            for (offset, value) in [json!(rows[0]), json!([rows[1]])].into_iter().enumerate() {
                let relative = format!("rating/ratings-{index:02}-{offset}.json");
                let bytes = serde_json::to_vec(&value).expect("ratings");
                crate::parse_json_strict(&bytes).expect("strict rating artifact");
                fs::write(root.join(&relative), bytes).expect("write ratings");
                rating_paths.push(relative);
            }
        }
        let approval_path = root.join("approval/budget.json");
        fs::create_dir_all(approval_path.parent().expect("parent")).expect("approval directory");
        let budget = json!({"budget_cap": 100000, "evidence_digest": evidence_digest});
        let cap_digest = digest_bytes(&crate::canonical_json(&budget).expect("budget payload"));
        fs::write(
            &approval_path,
            serde_json::to_vec(&json!({
                "mode": "HUMAN",
                "budget_cap": 100000,
                "budget_cap_digest": cap_digest
            }))
            .expect("approval"),
        )
        .expect("write approval");

        let mut manifest = manifest(&root);
        manifest
            .category_files
            .insert("approval".into(), vec!["approval/budget.json".into()]);
        manifest
            .category_files
            .insert("rating".into(), rating_paths);
        manifest.stats_input_digest = evidence_digest;
        let manifest_digest = digest_value(&manifest).expect("manifest payload");
        let trust = test_trust_store();
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[0x42; 32])
            .expect("isolated test key");
        let mut anchor = ExternalEvidenceAnchor {
            version: EXTERNAL_ANCHOR_VERSION.into(),
            manifest_path: "evidence_manifest.json".into(),
            manifest_digest: manifest_digest.clone(),
            package_sha256: digest_bytes(b"synthetic package"),
            trust_source: trust.key_id.into(),
            source_manifest_digest: Some(digest_bytes(b"synthetic source")),
            contract_digest: Some(digest_bytes(b"synthetic contract")),
            evidence_manifest_digest: Some(manifest_digest.clone()),
            attestor_key_id: Some(trust.key_id.into()),
            signature_hex: None,
        };
        anchor.signature_hex = Some(encode_hex(key.sign(&attestation_payload(&anchor)).as_ref()));
        verify_with_test_trust_store(&anchor, &trust).expect("test signature");
        assert!(verify_external_attestation_signature(&anchor).is_err());
        validate_strict_evidence_graph(&root, &manifest).expect("strict graph");

        // Exercise the handoff seam in isolation; independent SQLite and full
        // package verification remain covered by their existing tests.
        let inputs = capture_analysis_inputs(&root, manifest, manifest_digest)
            .expect("bound analysis inputs");
        let verified = ExternallyVerifiedAnalysisInputs(inputs);
        let before = crate::study_analysis::test_bound_analysis_outputs(&verified);
        fs::remove_dir_all(&root).expect("remove source fixture");
        let after = crate::study_analysis::test_bound_analysis_outputs(&verified);
        assert_eq!(before, after);
        assert_eq!(after.0.len(), 4);
        assert_eq!(after.1.len(), 12);
        assert_eq!(after.2, Some(100000));
    }

    #[test]
    fn duplicate_event_ids_are_rejected_instead_of_collapsed_by_a_set() {
        let root = root("duplicate-event");
        write_fixture(
            &root,
            json!([
                {"event_id":"event-1","event_digest":"sha256:event","world_id":"world-1","branch_id":"branch-1","actor_id":"npc-a"},
                {"event_id":"event-1","event_digest":"sha256:event-2","world_id":"world-1","branch_id":"branch-1","actor_id":"npc-a"}
            ]),
            "branch-1",
            "human_import/v1",
        );
        assert_eq!(
            validate_evidence_graph(&root, &manifest(&root))
                .expect_err("duplicate event id")
                .code(),
            "EVIDENCE_GRAPH_INVALID"
        );
    }

    #[test]
    fn cross_branch_trace_and_non_human_import_are_rejected() {
        let root = root("branch-or-human");
        write_fixture(
            &root,
            json!([{"event_id":"event-1","event_digest":"sha256:event","world_id":"world-1","branch_id":"branch-1","actor_id":"npc-a"}]),
            "branch-2",
            "caller-asserted",
        );
        assert_eq!(
            validate_evidence_graph(&root, &manifest(&root))
                .expect_err("cross branch or fake human")
                .code(),
            "EVIDENCE_GRAPH_INVALID"
        );
    }

    #[test]
    fn strict_attestation_path_rejects_candidate_named_trust_sources() {
        let root = root("attestation-trust");
        let error = verify_directory_with_external_attestation(
            &root,
            &root.join("external.json"),
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "test-external-package-sha256",
        )
        .expect_err("self-authored trust label");
        assert_eq!(error.code(), "EVIDENCE_ANCHOR_TRUST_REQUIRED");
    }

    #[test]
    fn external_attestation_source_must_be_an_allowlisted_attestor_key() {
        assert!(valid_external_attestation_source(
            "external-attestation:6sol-review-20261101"
        ));
        assert!(!valid_external_attestation_source(
            REVOKED_EXTERNAL_ATTESTOR
        ));
        assert!(!valid_external_attestation_source(
            "external-attestation:reviewer-xyz"
        ));
    }

    #[test]
    fn test_key_isolated_from_production_attestor_and_payload_is_bound() {
        let seed = [0x42_u8; 32];
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed)
            .expect("test-only attestor key");
        let test_trust_store = test_trust_store();
        let mut anchor = ExternalEvidenceAnchor {
            version: EXTERNAL_ANCHOR_VERSION.into(),
            manifest_path: "evidence_manifest.json".into(),
            manifest_digest:
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            package_sha256:
                "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            trust_source: TRUSTED_EXTERNAL_ATTESTOR.into(),
            source_manifest_digest: Some(
                "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into(),
            ),
            contract_digest: Some(
                "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".into(),
            ),
            evidence_manifest_digest: Some(
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            ),
            attestor_key_id: Some(test_trust_store.key_id.into()),
            signature_hex: None,
        };
        anchor.trust_source = test_trust_store.key_id.into();
        anchor.signature_hex = Some(encode_hex(key.sign(&attestation_payload(&anchor)).as_ref()));
        verify_with_test_trust_store(&anchor, &test_trust_store).expect("test signature verifies");
        assert_eq!(
            verify_external_attestation_signature(&anchor)
                .expect_err("test key must not pass production verifier")
                .code(),
            "EVIDENCE_ANCHOR_SIGNATURE_INVALID"
        );

        anchor.trust_source = REVOKED_EXTERNAL_ATTESTOR.into();
        anchor.attestor_key_id = Some(REVOKED_EXTERNAL_ATTESTOR.into());
        assert_eq!(
            verify_with_test_trust_store(&anchor, &test_trust_store)
                .expect_err("revoked key id must be rejected")
                .code(),
            "EVIDENCE_ANCHOR_SIGNATURE_INVALID"
        );

        anchor.trust_source = test_trust_store.key_id.into();
        anchor.attestor_key_id = Some(test_trust_store.key_id.into());
        anchor.package_sha256 =
            "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into();
        assert!(verify_with_test_trust_store(&anchor, &test_trust_store).is_err());

        anchor.package_sha256 =
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into();
        anchor.contract_digest =
            Some("sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into());
        assert!(verify_with_test_trust_store(&anchor, &test_trust_store).is_err());
    }

    #[test]
    fn strict_sqlite_evidence_rejects_empty_child_databases() {
        let root = root("empty-sqlite");
        let database = root.join("child.sqlite");
        let connection = rusqlite::Connection::open(&database).expect("database");
        connection
            .execute("CREATE TABLE branch_events (event_id TEXT NOT NULL)", [])
            .expect("schema");
        assert_eq!(
            validate_strict_sqlite_evidence(&root, "sha256:manifest")
                .expect_err("empty child database")
                .code(),
            "SQLITE_SCHEMA_INVALID"
        );
        connection
            .execute(
                "INSERT INTO branch_events (event_id) VALUES ('event-1')",
                [],
            )
            .expect("row");
        validate_strict_sqlite_evidence(&root, "sha256:manifest")
            .expect("non-empty child database");
    }

    #[test]
    fn graph_references_must_resolve_to_the_declared_artifact_kind() {
        let root = root("unresolved-graph-reference");
        write_fixture(
            &root,
            json!([{"event_id":"event-1","event_digest":"sha256:event","world_id":"world-1","branch_id":"branch-1","actor_id":"npc-a"}]),
            "branch-1",
            "human_import/v1",
        );
        assert_eq!(
            validate_evidence_graph(&root, &manifest(&root))
                .expect_err("missing checkpoint/fork/request/response artifacts")
                .code(),
            "EVIDENCE_GRAPH_INVALID"
        );
    }

    #[test]
    fn equal_human_scores_allow_a_null_adjudication_reference() {
        let root = root("null-adjudication");
        write_fixture(
            &root,
            json!([{"event_id":"event-1","event_digest":"sha256:event","world_id":"world-1","branch_id":"branch-1","actor_id":"npc-a"}]),
            "branch-1",
            "human_import/v1",
        );
        fs::write(
            root.join("rating/ratings.json"),
            serde_json::to_vec(&json!([
                {"rating_id":"rating-1","study_id":"study-1","blind_packet_id":"packet-1","probe_id":"probe-1","block_id":"block-1","trajectory_id":"trajectory-1","rater_id":"rater-1","rater_kind":"human","import_provenance":"human_import/v1","rubric_digest":"sha256:rubric","adjudication_ref_or_none":null,"timepoint":"D1","score_or_none":"0.50"},
                {"rating_id":"rating-2","study_id":"study-1","blind_packet_id":"packet-1","probe_id":"probe-1","block_id":"block-1","trajectory_id":"trajectory-1","rater_id":"rater-2","rater_kind":"human","import_provenance":"human_import/v1","rubric_digest":"sha256:rubric","adjudication_ref_or_none":null,"timepoint":"D1","score_or_none":"0.50"}
            ]))
            .expect("ratings"),
        )
        .expect("ratings write");
        assert!(validate_evidence_graph(&root, &manifest(&root)).is_ok());
    }

    #[test]
    fn open_event_digest_is_recomputed_from_the_canonical_writer_payload() {
        let root = root("event-digest-recompute");
        let database = root.join("open.sqlite");
        let connection = rusqlite::Connection::open(&database).expect("database");
        connection
            .execute_batch(
                "CREATE TABLE open_v1_events(seq TEXT,event_id TEXT,event_digest TEXT,previous_event_digest TEXT,json TEXT);\
                 CREATE TABLE open_v1_visibility(id TEXT,event_id TEXT,json TEXT);\
                 CREATE TABLE open_v1_research_records(record_id TEXT,event_id TEXT,event_digest TEXT,json TEXT);",
            )
            .expect("schema");
        connection
            .execute(
                "INSERT INTO open_v1_events VALUES ('1','event-1','sha256:stored','genesis','{\"event_id\":\"event-1\",\"event_digest\":\"sha256:stored\"}')",
                [],
            )
            .expect("event");
        assert_eq!(
            validate_open_sqlite_relationships(&connection)
                .expect_err("tampered event digest")
                .code(),
            "SQLITE_SCHEMA_INVALID"
        );
    }

    #[test]
    fn research_record_digest_is_recomputed_from_the_research_writer_payload() {
        let root = root("research-digest-recompute");
        let database = root.join("research.sqlite");
        let connection = rusqlite::Connection::open(&database).expect("database");
        connection
            .execute_batch(
                "CREATE TABLE open_research_v2_records(record_id TEXT,seq TEXT,json TEXT,digest TEXT);\
                 CREATE TABLE open_research_v2_branch_origins(id TEXT);",
            )
            .expect("schema");
        connection
            .execute(
                "INSERT INTO open_research_v2_records VALUES ('record-1','1','{\"record_id\":\"record-1\"}','sha256:stored')",
                [],
            )
            .expect("record");
        connection
            .execute(
                "INSERT INTO open_research_v2_branch_origins VALUES ('origin-1')",
                [],
            )
            .expect("origin");
        assert_eq!(
            validate_research_sqlite_relationships(&connection)
                .expect_err("tampered research digest")
                .code(),
            "SQLITE_SCHEMA_INVALID"
        );
    }

    #[test]
    fn cross_store_parity_rejects_a_research_actor_that_differs_from_open_runtime() {
        let root = root("cross-store-parity");
        let open = rusqlite::Connection::open(root.join("open.sqlite")).expect("open database");
        open.execute_batch(
            "CREATE TABLE open_v1_research_records(record_id TEXT,event_id TEXT,event_digest TEXT,branch_id TEXT,actor_id TEXT,json TEXT);",
        )
        .expect("open schema");
        open.execute(
            "INSERT INTO open_v1_research_records VALUES (?1,?2,?3,?4,?5,?6)",
            rusqlite::params![
                "record-1",
                "event-1",
                "sha256:event",
                "branch-1",
                "npc-a",
                r#"{"record_id":"record-1","event_id":"event-1","event_digest":"sha256:event","branch_id":"branch-1","actor_id":"npc-a"}"#,
            ],
        )
        .expect("open record");
        let research =
            rusqlite::Connection::open(root.join("research.sqlite")).expect("research database");
        research
            .execute_batch(
                "CREATE TABLE open_research_v2_records(record_id TEXT,json TEXT,digest TEXT);",
            )
            .expect("research schema");
        let research_json = serde_json::json!({
            "record_id": "record-1",
            "branch_id": "branch-1",
            "actor_id_or_none": null,
            "accepted_payload": {
                "storage_event_id": "event-1",
                "event_ref": "event-1@branch-1",
                "event_digest": "sha256:event",
                "scenario_result": {"actor_id": "npc-b"}
            }
        });
        research
            .execute(
                "INSERT INTO open_research_v2_records VALUES (?1,?2,?3)",
                rusqlite::params!["record-1", research_json.to_string(), "sha256:record"],
            )
            .expect("research record");
        assert_eq!(
            validate_cross_store_sqlite_parity(&root)
                .expect_err("cross-store actor mismatch")
                .code(),
            "EVIDENCE_GRAPH_INVALID"
        );
    }
}
