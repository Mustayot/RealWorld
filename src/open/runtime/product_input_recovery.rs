//! Disposition of interrupted, synchronous player inputs. The product session
//! owns the cross-process writer lock; recovery never applies an action.
use super::*;
use crate::OpenJobRecord;

pub(super) const ONE_SHOT_ORIGIN: &str = "product-one-shot:";

impl OpenRuntime {
    /// Call only under ProductSession's exclusive writer lock, after the two
    /// stores' lifecycle has been reconciled. Pause is read-only: defer until
    /// explicit resume. Untagged and retryable jobs belong to their callers.
    pub(crate) fn recover_abandoned_player_inputs(&mut self) -> Result<()> {
        if self.paused || self.store.is_paused()? {
            return Ok(());
        }
        for record in self.store.pending_jobs()? {
            if record.status == "rejected" || record.status == "clarified" {
                continue;
            }
            if let Some(digest) = record
                .binding
                .origin_command_id
                .strip_prefix(ONE_SHOT_ORIGIN)
            {
                self.retire_uncommitted_player_input(&record, digest)?;
            }
        }
        Ok(())
    }

    pub(super) fn retire_uncommitted_player_input(
        &mut self,
        record: &OpenJobRecord,
        proposal_digest: &str,
    ) -> Result<()> {
        let b = &record.binding;
        let blocked = || Error::new("PRODUCT_INPUT_RECOVERY_BLOCKED");
        if self.paused || self.store.is_paused()? {
            return Err(Error::new("WRITER_NOT_ACTIVE"));
        }
        let valid_job = record
            .job_id
            .strip_prefix("product-input-")
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()));
        if !valid_job
            || !is_sha256_digest(proposal_digest)
            || !is_sha256_digest(&record.request_digest)
            || b.origin_command_id.strip_prefix(ONE_SHOT_ORIGIN) != Some(proposal_digest)
            || b.job_id != record.job_id
            || b.attempt_id != format!("{}-attempt-0", record.job_id)
            || b.idempotency_key != record.job_id
            || b.role != OpenRole::ActorIntent
            || b.actor_id_or_none.as_deref() != Some("player")
            || b.world_id != self.pack.world_id
            || b.branch_id != self.branch_id
            || b.world_pack_digest != self.pack.digest
            || b.writer_generation != self.store.writer_generation()
            || b.run_epoch > self.store.run_epoch()
            || b.base_head > self.store.head_seq()?
            || record.status != "queued"
            || record.rejudge_count != 0
            || record.candidate_raw.is_some()
            || record.context_envelope.is_some()
            || (self.trusted_batch_enabled
                && self
                    .store
                    .trusted_dispatch_for_job(&record.job_id)?
                    .is_some())
            || self
                .store
                .lookup_idempotent(&record.job_id, proposal_digest)?
                .is_some()
        {
            return Err(blocked());
        }
        // Do not call the generic cancellation facade: it also tries to
        // settle peers. Only audit and retire the exact proved pending job.
        let audit_id = format!("audit-{}-product-input-abandoned", record.job_id);
        let payload = serde_json::json!({
            "outcome_code": "PRODUCT_INPUT_ABANDONED",
            "job_id": record.job_id,
            "attempt_id": b.attempt_id,
        });
        self.store
            .record_outcome(&record.job_id, "rejected", 0, &audit_id, &payload)?;
        self.jobs.set_status(&record.job_id, "rejected")?;
        Ok(())
    }
}
