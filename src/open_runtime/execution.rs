//! Opt-in Mock execution Host facade.

use super::OpenRuntime;
use crate::open_execution::{
    CompletionDisposition, CompletionReceipt, ExecutionClockSample, ExecutionFaultPoint,
    MockCallRequest, MockCompletion, RunSnapshot, StopReason,
};
use crate::open_storage::OpenFaultPoint;
use crate::{AuthContext, Error, OpenSubmissionStatus, Result};
use serde_json::Value;

pub struct MockExecutionHost {
    runtime: OpenRuntime,
    session_id: String,
    execution_fault: Option<ExecutionFaultPoint>,
    mock_invocations: u64,
}

impl OpenRuntime {
    pub fn attach_mock_execution(
        mut self,
        auth: &AuthContext,
        session_id: &str,
    ) -> Result<MockExecutionHost> {
        if !matches!(auth, AuthContext::Administrator) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        if !self.trusted_batch_enabled {
            return Err(Error::new("TRUSTED_MODE_REQUIRED"));
        }
        if session_id.is_empty() {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        self.store.execution_attach(session_id)?;
        self.paused = self.store.is_paused()?;
        Ok(MockExecutionHost {
            runtime: self,
            session_id: session_id.into(),
            execution_fault: None,
            mock_invocations: 0,
        })
    }
}

impl MockExecutionHost {
    pub fn bind_run(
        &mut self,
        auth: &AuthContext,
        spec: crate::MockRunSpec,
        now: ExecutionClockSample,
    ) -> Result<RunSnapshot> {
        require_admin(auth)?;
        if self.runtime.paused || self.runtime.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        if now.session_id != self.session_id {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        self.runtime.store.execution_bind_run(
            &self.runtime.pack,
            &self.runtime.branch_id,
            &spec,
            &now,
        )
    }

    pub fn next_calls(
        &mut self,
        auth: &AuthContext,
        run_id: &str,
        now: ExecutionClockSample,
    ) -> Result<Vec<MockCallRequest>> {
        require_admin(auth)?;
        self.check_session(&now)?;
        if self.runtime.paused || self.runtime.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let calls = self.runtime.store.execution_next_calls(
            &self.runtime.pack,
            &self.runtime.branch_id,
            run_id,
            &now,
        )?;
        if self.execution_fault == Some(ExecutionFaultPoint::AfterCallIssueCommit)
            && !calls.is_empty()
        {
            self.execution_fault = None;
            return Err(Error::new("FAULT_INJECTED"));
        }
        Ok(calls)
    }

    pub fn record_completion(
        &mut self,
        auth: &AuthContext,
        completion: MockCompletion,
        now: ExecutionClockSample,
    ) -> Result<CompletionReceipt> {
        require_admin(auth)?;
        self.check_session(&now)?;
        let run_id = self
            .runtime
            .store
            .execution_run_id_for_call(&completion.call_id)?;
        let stored = match self
            .runtime
            .store
            .execution_store_completion(&run_id, &completion, &now)
        {
            Ok(stored) => stored,
            Err(error) => {
                if matches!(
                    error.code(),
                    "INVALID_REFERENCE"
                        | "IDEMPOTENCY_MISMATCH"
                        | "USAGE_RESERVATION_EXCEEDED"
                        | "CORRUPT_STATE"
                ) {
                    let _ = self.runtime.store.execution_stop(
                        &run_id,
                        &now,
                        StopReason::StorageIntegrity,
                    );
                    self.runtime.paused = true;
                }
                return Err(error);
            }
        };
        if stored.duplicate {
            return self.receipt(
                &run_id,
                &stored.call_id,
                CompletionDisposition::Duplicate,
                None,
                None,
            );
        }
        if stored.late {
            return self.receipt(
                &run_id,
                &stored.call_id,
                CompletionDisposition::IgnoredLate,
                Some("late_completion"),
                None,
            );
        }
        if self.execution_fault == Some(ExecutionFaultPoint::AfterResponseCommit) {
            self.execution_fault = None;
            return Err(Error::new("FAULT_INJECTED"));
        }
        if stored.too_large {
            return self.handle_technical_failure(
                &run_id,
                &stored.call_id,
                stored.transport_no,
                "response_too_large",
                &now,
            );
        }
        if let crate::MockCompletionOutcome::TransportError { code } = &stored.outcome {
            return self.handle_technical_failure(
                &run_id,
                &stored.call_id,
                stored.transport_no,
                code,
                &now,
            );
        }
        let raw = stored
            .raw
            .as_deref()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
        let submission = match self.runtime.mock_return_trusted(&stored.job_id, raw) {
            Ok(submission) => submission,
            Err(error) => {
                if error.code() == "FAULT_INJECTED" {
                    self.runtime.store.execution_stop(
                        &run_id,
                        &now,
                        StopReason::StorageIntegrity,
                    )?;
                    return Err(error);
                }
                if matches!(
                    error.code(),
                    "INVALID_JSON" | "INVALID_SCHEMA" | "NONINTEGER_JSON" | "LIMIT_REACHED"
                ) {
                    return self.handle_technical_failure(
                        &run_id,
                        &stored.call_id,
                        stored.transport_no,
                        error.code(),
                        &now,
                    );
                }
                let reason = match error.code() {
                    "GLOBAL_UNKNOWN" => StopReason::GlobalUnknown,
                    "UNAUTHORIZED_SOURCE" | "INVALID_REFERENCE" => StopReason::InvalidBinding,
                    "STALE_EPOCH" | "WRITER_NOT_ACTIVE" => StopReason::StorageIntegrity,
                    _ => StopReason::StorageIntegrity,
                };
                self.runtime.store.execution_stop(&run_id, &now, reason)?;
                return Err(error);
            }
        };
        self.runtime
            .store
            .execution_reconcile_after_admission(&run_id)?;
        let (disposition, job_state, outcome, event) = match submission.status {
            OpenSubmissionStatus::Accepted | OpenSubmissionStatus::IdempotentReplay => (
                CompletionDisposition::Applied,
                "applied",
                Some("accepted"),
                submission.event,
            ),
            OpenSubmissionStatus::Clarify => (
                CompletionDisposition::Stored,
                "clarified",
                Some("clarified"),
                None,
            ),
            OpenSubmissionStatus::Rejected => (
                CompletionDisposition::Stored,
                "domain_rejected",
                Some("rejected"),
                None,
            ),
            OpenSubmissionStatus::Queued => (
                CompletionDisposition::Staged,
                "staged",
                Some("staged"),
                None,
            ),
            OpenSubmissionStatus::Rejudge => {
                self.runtime.store.execution_stop(
                    &run_id,
                    &now,
                    StopReason::SemanticRejudgeRequiresNewContext,
                )?;
                return self.receipt(
                    &run_id,
                    &stored.call_id,
                    CompletionDisposition::TechnicalStop,
                    Some("semantic_rejudge_requires_new_context"),
                    None,
                );
            }
        };
        if self.execution_fault == Some(ExecutionFaultPoint::AfterAdmissionBeforeFinalize) {
            self.execution_fault = None;
            return Err(Error::new("FAULT_INJECTED"));
        }
        self.runtime.store.execution_finalize_call(
            &run_id,
            &stored.call_id,
            disposition,
            job_state,
            outcome,
            event.as_ref(),
        )?;
        self.runtime.store.execution_complete_if_terminal(&run_id)?;
        self.receipt(&run_id, &stored.call_id, disposition, outcome, event)
    }

    pub fn advance_deadlines(
        &mut self,
        auth: &AuthContext,
        run_id: &str,
        now: ExecutionClockSample,
    ) -> Result<RunSnapshot> {
        require_admin(auth)?;
        self.check_session(&now)?;
        self.runtime.store.execution_advance_deadlines(run_id, &now)
    }

    pub fn stop_run(
        &mut self,
        auth: &AuthContext,
        run_id: &str,
        reason: StopReason,
    ) -> Result<RunSnapshot> {
        require_admin(auth)?;
        let inject_cleanup_fault =
            self.execution_fault == Some(ExecutionFaultPoint::AfterStopFenceBeforeDispatchCleanup);
        let snapshot = if inject_cleanup_fault {
            self.execution_fault = None;
            self.runtime.store.execution_stop_current_before_cleanup(
                run_id,
                &self.session_id,
                reason,
            )?
        } else {
            self.runtime
                .store
                .execution_stop_current(run_id, &self.session_id, reason)?
        };
        self.runtime.paused = true;
        if inject_cleanup_fault {
            return Err(Error::new("FAULT_INJECTED"));
        }
        Ok(snapshot)
    }

    /// Stop with an explicit clock sample so the fence validates the sample
    /// inside the same immediate transaction as the epoch transition.
    pub fn stop_run_at(
        &mut self,
        auth: &AuthContext,
        run_id: &str,
        reason: StopReason,
        now: ExecutionClockSample,
    ) -> Result<RunSnapshot> {
        require_admin(auth)?;
        self.check_session(&now)?;
        let snapshot = self.runtime.store.execution_stop(run_id, &now, reason)?;
        self.runtime.paused = true;
        Ok(snapshot)
    }

    pub fn read_run(&self, auth: &AuthContext, run_id: &str) -> Result<RunSnapshot> {
        if !matches!(
            auth,
            AuthContext::Administrator | AuthContext::ResearcherReadOnly
        ) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        self.runtime
            .store
            .execution_snapshot(run_id, Some(self.mock_invocations))
    }

    pub fn evidence_snapshot(&self, auth: &AuthContext, run_id: &str) -> Result<Value> {
        if !matches!(
            auth,
            AuthContext::Administrator | AuthContext::ResearcherReadOnly
        ) {
            return Err(Error::new("UNAUTHORIZED"));
        }
        self.runtime.store.execution_evidence_summary(run_id)
    }

    pub fn runtime(&self) -> &OpenRuntime {
        &self.runtime
    }

    pub fn set_execution_fault(&mut self, point: Option<ExecutionFaultPoint>) {
        self.execution_fault = point;
    }

    pub fn set_admission_fault(&mut self, point: Option<OpenFaultPoint>) {
        self.runtime.store.set_fault(point);
    }

    pub fn note_mock_invocation(&mut self) {
        self.mock_invocations = self.mock_invocations.saturating_add(1);
    }

    fn check_session(&self, now: &ExecutionClockSample) -> Result<()> {
        if now.session_id != self.session_id {
            return Err(Error::new("STALE_CLOCK_SAMPLE"));
        }
        Ok(())
    }

    fn handle_technical_failure(
        &mut self,
        run_id: &str,
        call_id: &str,
        transport_no: u64,
        code: &str,
        now: &ExecutionClockSample,
    ) -> Result<CompletionReceipt> {
        let policy = self.runtime.store.execution_policy(run_id)?;
        let exhausted = transport_no >= policy.max_calls_per_job.saturating_sub(1);
        if exhausted {
            self.runtime
                .store
                .execution_stop(run_id, now, StopReason::TransportExhausted)?;
            return self.receipt(
                run_id,
                call_id,
                CompletionDisposition::TechnicalStop,
                Some(code),
                None,
            );
        }
        self.runtime
            .store
            .execution_mark_retryable(run_id, call_id, code)?;
        self.receipt(
            run_id,
            call_id,
            CompletionDisposition::Stored,
            Some(code),
            None,
        )
    }

    fn receipt(
        &self,
        run_id: &str,
        call_id: &str,
        disposition: CompletionDisposition,
        outcome: Option<&str>,
        event_ref: Option<crate::AcceptedOpenEventRef>,
    ) -> Result<CompletionReceipt> {
        let snapshot = self
            .runtime
            .store
            .execution_snapshot(run_id, Some(self.mock_invocations))?;
        Ok(CompletionReceipt {
            call_id: call_id.into(),
            disposition,
            run_state: snapshot.state,
            job_outcome: outcome.map(str::to_string),
            event_ref_or_none: event_ref,
        })
    }
}

fn require_admin(auth: &AuthContext) -> Result<()> {
    if matches!(auth, AuthContext::Administrator) {
        Ok(())
    } else {
        Err(Error::new("UNAUTHORIZED"))
    }
}
