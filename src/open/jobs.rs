//! Durable-shaped job/attempt bindings. The storage-backed runtime owns persistence.

use crate::open_context::{OpenRole, TrustedJobBinding};
use crate::open_context_envelope::HostContextEnvelopeV1;
use crate::{Error, Result};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptBinding {
    pub job_id: String,
    pub attempt_id: String,
    pub job_ref: String,
    pub world_id: String,
    pub branch_id: String,
    pub role: OpenRole,
    pub actor_id_or_none: Option<String>,
    pub allowed_source_refs: Vec<String>,
    pub world_pack_digest: String,
    pub run_epoch: u64,
    pub writer_generation: u64,
    pub base_head: u64,
    pub read_set_digest: String,
    pub attempt_no: u64,
}

impl AttemptBinding {
    pub fn job_ref(&self) -> &str {
        &self.job_ref
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenJobRecord {
    pub job_id: String,
    pub binding: TrustedJobBinding,
    pub request_digest: String,
    pub status: String,
    pub rejudge_count: u64,
    pub candidate_raw: Option<Vec<u8>>,
    pub context_envelope: Option<HostContextEnvelopeV1>,
}

#[derive(Debug, Default)]
pub struct OpenJobStore {
    jobs: BTreeMap<String, OpenJobRecord>,
}

impl OpenJobStore {
    pub fn restore(&mut self, record: OpenJobRecord) -> Result<()> {
        if self.jobs.insert(record.job_id.clone(), record).is_some() {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        Ok(())
    }

    pub fn sync_from_storage(&mut self, record: OpenJobRecord) {
        self.jobs.insert(record.job_id.clone(), record);
    }

    pub fn queue(
        &mut self,
        binding: TrustedJobBinding,
        request_digest: impl Into<String>,
    ) -> Result<OpenJobRecord> {
        self.queue_with_context(binding, request_digest, None)
    }

    pub fn queue_with_context(
        &mut self,
        binding: TrustedJobBinding,
        request_digest: impl Into<String>,
        context_envelope: Option<HostContextEnvelopeV1>,
    ) -> Result<OpenJobRecord> {
        if self.jobs.contains_key(&binding.job_id) {
            return Err(Error::new("IDEMPOTENCY_MISMATCH"));
        }
        let record = OpenJobRecord {
            job_id: binding.job_id.clone(),
            binding,
            request_digest: request_digest.into(),
            status: "queued".into(),
            rejudge_count: 0,
            candidate_raw: None,
            context_envelope,
        };
        self.jobs.insert(record.job_id.clone(), record.clone());
        Ok(record)
    }

    pub fn begin_attempt(&self, job_id: &str) -> Result<AttemptBinding> {
        let job = self
            .jobs
            .get(job_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if job.status != "queued" && job.status != "rejudging" && job.status != "candidate_staged" {
            return Err(Error::new("PRECONDITION_FAILED"));
        }
        Ok(attempt_from(&job.binding, job.rejudge_count))
    }

    pub fn request_rejudge(&mut self, job_id: &str) -> Result<AttemptBinding> {
        let job = self
            .jobs
            .get_mut(job_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
        if job.rejudge_count >= 1 {
            return Err(Error::new("LIMIT_REACHED"));
        }
        job.rejudge_count += 1;
        job.status = "rejudging".into();
        Ok(attempt_from(&job.binding, job.rejudge_count))
    }

    pub fn record(&self, job_id: &str) -> Result<&OpenJobRecord> {
        self.jobs
            .get(job_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))
    }

    pub fn set_status(&mut self, job_id: &str, status: &str) -> Result<()> {
        self.jobs
            .get_mut(job_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
            .status = status.into();
        Ok(())
    }

    pub fn set_candidate(&mut self, job_id: &str, raw: &[u8]) -> Result<()> {
        self.jobs
            .get_mut(job_id)
            .ok_or_else(|| Error::new("INVALID_REFERENCE"))?
            .candidate_raw = Some(raw.to_vec());
        Ok(())
    }

    pub fn records(&self) -> Vec<OpenJobRecord> {
        self.jobs.values().cloned().collect()
    }

    pub fn has_unresolved_peer(
        &self,
        job_id: &str,
        base_head: u64,
        run_epoch: u64,
        writer_generation: u64,
    ) -> bool {
        self.jobs.values().any(|job| {
            job.job_id != job_id
                && job.binding.base_head == base_head
                && job.binding.run_epoch == run_epoch
                && job.binding.writer_generation == writer_generation
                && matches!(
                    job.status.as_str(),
                    "queued" | "rejudging" | "candidate_staged"
                )
        })
    }
}

fn attempt_from(binding: &TrustedJobBinding, attempt_no: u64) -> AttemptBinding {
    AttemptBinding {
        job_id: binding.job_id.clone(),
        attempt_id: format!("{}-attempt-{}", binding.job_id, attempt_no),
        job_ref: binding.job_id.clone(),
        world_id: binding.world_id.clone(),
        branch_id: binding.branch_id.clone(),
        role: binding.role,
        actor_id_or_none: binding.actor_id_or_none.clone(),
        allowed_source_refs: binding.allowed_source_refs.clone(),
        world_pack_digest: binding.world_pack_digest.clone(),
        run_epoch: binding.run_epoch,
        writer_generation: binding.writer_generation,
        base_head: binding.base_head,
        read_set_digest: binding.read_set_digest.clone(),
        attempt_no,
    }
}
