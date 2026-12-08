//! Deterministic, storage-free Mock clock and scripted adapter.

use crate::open_execution::{
    ExecutionClockSample, MockCallRequest, MockRequestPayload, MockScript, ScheduledMockCompletion,
};
use crate::{Error, Result, parse_json_strict};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualExecutionClock {
    session_id: String,
    monotonic_ms: u64,
}

impl ManualExecutionClock {
    pub fn new(session_id: impl Into<String>) -> Result<Self> {
        let session_id = session_id.into();
        if session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(Self {
            session_id,
            monotonic_ms: 0,
        })
    }

    pub fn sample(&self) -> ExecutionClockSample {
        ExecutionClockSample {
            session_id: self.session_id.clone(),
            monotonic_ms: self.monotonic_ms,
        }
    }

    pub fn advance_to(&mut self, monotonic_ms: u64) -> Result<ExecutionClockSample> {
        if monotonic_ms < self.monotonic_ms {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        self.monotonic_ms = monotonic_ms;
        Ok(self.sample())
    }
}

#[derive(Debug, Clone)]
pub struct ScriptedExecutionAdapter {
    script: MockScript,
    invocations: u64,
    captured_request_bytes: Vec<Vec<u8>>,
}

impl ScriptedExecutionAdapter {
    pub fn new(script: MockScript) -> Result<Self> {
        script.validate()?;
        Ok(Self {
            script,
            invocations: 0,
            captured_request_bytes: Vec::new(),
        })
    }

    pub fn invoke(&mut self, request: &MockCallRequest) -> Result<Vec<ScheduledMockCompletion>> {
        let Some(entry) = self.script.entries.iter().find(|entry| {
            entry.job_id == request.job_id && entry.transport_no == request.transport_no
        }) else {
            return Err(Error::new("SCRIPT_MISSING"));
        };
        let deliveries = entry.deliveries.clone();
        // The adapter is intentionally constrained to the exact bytes handed
        // to it.  It may decode those bytes for a self-check, but it never
        // receives a projection, fixture command, or database handle.
        // Legacy unit fixtures may use opaque bytes; the production Host path
        // always supplies a strict MockRequestPayload, so a decodable payload
        // is checked while an opaque test payload remains a valid adapter
        // input.  The adapter still never obtains any other source of input.
        if let Ok(value) = parse_json_strict(&request.request_bytes)
            && let Ok(payload) = serde_json::from_value::<MockRequestPayload>(value)
            && (payload.binding.job_id != request.job_id
                || payload.binding.attempt_id != request.semantic_attempt_id
                || payload.request_digest()? != request.request_digest)
        {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.invocations = self
            .invocations
            .checked_add(1)
            .ok_or_else(|| Error::new("OVERFLOW"))?;
        self.captured_request_bytes
            .push(request.request_bytes.clone());
        deliveries
            .iter()
            .map(|delivery| {
                Ok(ScheduledMockCompletion {
                    deliver_at_monotonic_ms: delivery.delay_ms,
                    completion: crate::MockCompletion {
                        call_id: request.call_id.clone(),
                        request_digest: request.request_digest.clone(),
                        outcome: delivery.outcome.clone(),
                        usage: delivery.usage.clone(),
                    },
                })
            })
            .collect()
    }

    pub fn invocations(&self) -> u64 {
        self.invocations
    }

    pub fn real_model_calls(&self) -> u64 {
        0
    }

    pub fn captured_request_bytes(&self) -> &[Vec<u8>] {
        &self.captured_request_bytes
    }
}
