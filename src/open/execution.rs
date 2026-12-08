//! Strict, versioned contracts for the opt-in WP4a/WP4b offline executor.
//!
//! This module intentionally contains no network, filesystem, SQLite, or model
//! adapter code.  It is the boundary shared by the prompt builder, scripted
//! adapter, durable ledger, Host, and study validator.

use crate::open_context::TrustedJobBinding;
use crate::{Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const EXPERIMENT_PROTOCOL_VERSION: &str = "r1.experiment/1.0";
pub const MOCK_PROMPT_VERSION: &str = "wp4ab.mock.prompt/1";
pub const MOCK_RESPONSE_CONTRACT_VERSION: &str = "r1.open/1.0";
pub const MOCK_PURPOSE: &str = "scripted_proposal_mechanism_test";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobCommand {
    pub job_id: String,
    pub original_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockExecutionPolicy {
    pub max_calls: u64,
    pub max_calls_per_job: u64,
    pub max_in_flight: u64,
    pub token_reservation_per_call: u64,
    pub max_reserved_tokens: u64,
    pub max_request_bytes: u64,
    pub max_response_bytes: u64,
    pub call_timeout_ms: u64,
    pub run_timeout_ms: u64,
}

impl Default for MockExecutionPolicy {
    fn default() -> Self {
        Self {
            max_calls: 12,
            max_calls_per_job: 2,
            max_in_flight: 2,
            token_reservation_per_call: 8192,
            max_reserved_tokens: 98304,
            max_request_bytes: 131072,
            max_response_bytes: 65536,
            call_timeout_ms: 30000,
            run_timeout_ms: 120000,
        }
    }
}

impl MockExecutionPolicy {
    pub fn validate(&self) -> Result<()> {
        let values = [
            self.max_calls,
            self.max_calls_per_job,
            self.max_in_flight,
            self.token_reservation_per_call,
            self.max_reserved_tokens,
            self.max_request_bytes,
            self.max_response_bytes,
            self.call_timeout_ms,
            self.run_timeout_ms,
        ];
        if values.into_iter().any(|value| value == 0)
            || self.max_calls_per_job > 2
            || self.max_in_flight > 2
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        if self.max_calls > 12
            || self.token_reservation_per_call > 8192
            || self.max_reserved_tokens > 98304
            || self.max_request_bytes > 131072
            || self.max_response_bytes > 65536
            || self.call_timeout_ms > 30000
            || self.run_timeout_ms > 120000
        {
            return Err(Error::new("LIMIT_REACHED"));
        }
        if self.max_reserved_tokens < self.token_reservation_per_call {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockRunSpec {
    pub protocol_version: String,
    pub run_id: String,
    pub dispatch_set_id: String,
    pub execution_mode: String,
    pub commands: Vec<JobCommand>,
    pub policy: MockExecutionPolicy,
}

impl MockRunSpec {
    pub fn validate(&self) -> Result<()> {
        if self.protocol_version != EXPERIMENT_PROTOCOL_VERSION
            || self.run_id.is_empty()
            || self.dispatch_set_id.is_empty()
            || self.execution_mode != "mock"
            || self.commands.is_empty()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        let mut ids = BTreeSet::new();
        for command in &self.commands {
            if command.job_id.is_empty()
                || command.original_text.is_empty()
                || command.original_text.len() > 20_000
                || !ids.insert(command.job_id.clone())
            {
                return Err(Error::new("INVALID_SCHEMA"));
            }
        }
        self.policy.validate()
    }

    pub fn digest(&self) -> Result<String> {
        digest_value(&serde_json::to_value(self).map_err(|_| Error::new("INVALID_SCHEMA"))?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionClockSample {
    pub session_id: String,
    pub monotonic_ms: u64,
}

impl ExecutionClockSample {
    pub fn validate(&self) -> Result<()> {
        if self.session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockRequestPayload {
    pub protocol_version: String,
    pub purpose: String,
    pub binding: TrustedJobBinding,
    pub prompt_version: String,
    pub response_contract_version: String,
    pub role_instructions: String,
    pub original_text: String,
    pub authorized_context: Value,
}

impl MockRequestPayload {
    pub fn request_bytes(&self) -> Result<Vec<u8>> {
        canonical_json(&serde_json::to_value(self).map_err(|_| Error::new("SERIALIZE_ERROR"))?)
    }

    pub fn request_digest(&self) -> Result<String> {
        Ok(digest_bytes(&self.request_bytes()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockCallRequest {
    pub call_id: String,
    pub run_id: String,
    pub job_id: String,
    pub semantic_attempt_id: String,
    pub transport_no: u64,
    pub request_digest: String,
    pub request_bytes: Vec<u8>,
    pub deadline_monotonic_ms: u64,
}

impl MockCallRequest {
    pub fn validate(&self, policy: &MockExecutionPolicy) -> Result<()> {
        if self.call_id.is_empty()
            || self.run_id.is_empty()
            || self.job_id.is_empty()
            || self.semantic_attempt_id.is_empty()
            || self.request_digest.is_empty()
            || self.request_bytes.len() as u64 > policy.max_request_bytes
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}

impl MockUsage {
    pub fn known_sum(&self) -> Result<u64> {
        let mut total = 0u64;
        for value in [self.input_tokens, self.output_tokens, self.reasoning_tokens]
            .into_iter()
            .flatten()
        {
            total = total
                .checked_add(value)
                .ok_or_else(|| Error::new("OVERFLOW"))?;
        }
        Ok(total)
    }

    pub fn known_total(&self) -> Result<Option<u64>> {
        let known = self.input_tokens.is_some()
            && self.output_tokens.is_some()
            && self.reasoning_tokens.is_some();
        Ok(known.then_some(self.known_sum()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MockCompletionOutcome {
    Response { raw_bytes: Vec<u8> },
    TransportError { code: String },
}

impl MockCompletionOutcome {
    pub fn validate_transport(&self) -> Result<()> {
        if let Self::TransportError { code } = self
            && !matches!(
                code.as_str(),
                "unavailable" | "connection_lost" | "cancelled"
            )
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }

    pub fn validate(&self, max_response_bytes: u64) -> Result<()> {
        match self {
            Self::Response { raw_bytes } => {
                if raw_bytes.len() as u64 > max_response_bytes {
                    return Err(Error::new("LIMIT_REACHED"));
                }
            }
            Self::TransportError { .. } => self.validate_transport()?,
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockCompletion {
    pub call_id: String,
    pub request_digest: String,
    pub outcome: MockCompletionOutcome,
    pub usage: MockUsage,
}

impl MockCompletion {
    pub fn digest(&self) -> Result<String> {
        digest_value(&serde_json::to_value(self).map_err(|_| Error::new("SERIALIZE_ERROR"))?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledMockCompletion {
    pub deliver_at_monotonic_ms: u64,
    pub completion: MockCompletion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockScriptDelivery {
    pub delay_ms: u64,
    pub outcome: MockCompletionOutcome,
    pub usage: MockUsage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockScriptEntry {
    pub job_id: String,
    pub transport_no: u64,
    pub deliveries: Vec<MockScriptDelivery>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockScript {
    pub entries: Vec<MockScriptEntry>,
}

impl MockScript {
    pub fn validate(&self) -> Result<()> {
        let mut keys = BTreeSet::new();
        for entry in &self.entries {
            if entry.job_id.is_empty() || !keys.insert((entry.job_id.clone(), entry.transport_no)) {
                return Err(Error::new("INVALID_SCHEMA"));
            }
            for delivery in &entry.deliveries {
                // Oversized bytes are deliberate fault-injection inputs.  The
                // durable Host stores a bounded prefix and turns them into a
                // technical retry/stop; rejecting them here would erase that
                // observable contract before execution starts.
                delivery.outcome.validate_transport()?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Bound,
    Running,
    Completed,
    Stopped,
    PausedRecovery,
}

impl RunState {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Stopped | Self::PausedRecovery)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    ManualStop,
    LimitReached,
    RunDeadline,
    ClockRegression,
    TransportExhausted,
    InvalidBinding,
    UnauthorizedSource,
    GlobalUnknown,
    SemanticRejudgeRequiresNewContext,
    UsageReservationExceeded,
    StorageIntegrity,
    Recovery,
    NoProgress,
    ScriptMissing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionFaultPoint {
    AfterCallIssueCommit,
    AfterResponseCommit,
    AfterAdmissionBeforeFinalize,
    AfterStopFenceBeforeDispatchCleanup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionDisposition {
    Stored,
    Duplicate,
    IgnoredLate,
    RejectedBinding,
    Applied,
    Staged,
    TechnicalStop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionReceipt {
    pub call_id: String,
    pub disposition: CompletionDisposition,
    pub run_state: RunState,
    pub job_outcome: Option<String>,
    pub event_ref_or_none: Option<crate::AcceptedOpenEventRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSnapshot {
    pub job_id: String,
    pub state: String,
    pub semantic_attempt_id: String,
    pub transport_no: u64,
    pub call_ids: Vec<String>,
    pub disposition: Option<CompletionDisposition>,
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSnapshot {
    pub protocol_version: String,
    pub run_id: String,
    pub dispatch_set_id: String,
    pub execution_mode: String,
    pub state: RunState,
    pub stop_reason: Option<StopReason>,
    pub jobs: Vec<JobSnapshot>,
    pub issued_calls: u64,
    pub reserved_tokens: u64,
    pub in_flight: u64,
    pub known_usage: BTreeMap<String, MockUsage>,
    pub unknown_call_ids: Vec<String>,
    pub accepted_event_refs: Vec<String>,
    pub real_model_calls: u64,
    pub mock_invocations: Option<u64>,
    pub billing: String,
    pub ledger_digest: String,
    pub projection_digest: String,
    pub replay_digest: String,
}

pub(crate) fn digest_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
}

pub(crate) fn digest_value(value: &Value) -> Result<String> {
    Ok(digest_bytes(&canonical_json(value)?))
}

pub(crate) fn call_id(
    run_id: &str,
    job_id: &str,
    semantic_attempt_id: &str,
    transport_no: u64,
) -> String {
    let value = serde_json::json!({
        "protocol_version": EXPERIMENT_PROTOCOL_VERSION,
        "run_id": run_id,
        "job_id": job_id,
        "semantic_attempt_id": semantic_attempt_id,
        "transport_no": transport_no.to_string(),
    });
    digest_bytes(&canonical_json(&value).unwrap_or_default())
}
