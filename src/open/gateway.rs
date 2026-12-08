//! Model adapter seam. Adapters return bytes and have no storage access.

use crate::open_context::SealedRoleContext;
use crate::open_jobs::AttemptBinding;
use crate::{Error, Result};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenModelResult {
    pub proposal_bytes: Vec<u8>,
    pub provider: String,
    pub model_id: String,
    pub scripted: bool,
}

pub trait OpenModelAdapter {
    fn invoke(
        &self,
        sealed: &SealedRoleContext,
        attempt: &AttemptBinding,
    ) -> Result<OpenModelResult>;
}

pub struct ScriptedOpenAdapter {
    job_id: String,
    response: Vec<u8>,
    calls: AtomicU64,
    real_calls: AtomicU64,
}

impl ScriptedOpenAdapter {
    pub fn new(job_id: impl Into<String>, response: Vec<u8>) -> Self {
        Self {
            job_id: job_id.into(),
            response,
            calls: AtomicU64::new(0),
            real_calls: AtomicU64::new(0),
        }
    }

    pub fn call_count(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
    pub fn real_call_count(&self) -> u64 {
        self.real_calls.load(Ordering::SeqCst)
    }
}

impl OpenModelAdapter for ScriptedOpenAdapter {
    fn invoke(
        &self,
        _sealed: &SealedRoleContext,
        attempt: &AttemptBinding,
    ) -> Result<OpenModelResult> {
        if attempt.job_id != self.job_id {
            return Err(Error::new("INVALID_REFERENCE"));
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(OpenModelResult {
            proposal_bytes: self.response.clone(),
            provider: "scripted".into(),
            model_id: "fixture".into(),
            scripted: true,
        })
    }
}
