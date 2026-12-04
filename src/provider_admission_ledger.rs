//! Durable G2 admission boundary for the real transport seam.
//!
//! A frozen per-slot record is the only admission authority represented here.
//! The runtime supplies one actual identity; there is deliberately no
//! `expected == actual` reservation API. Send intent is committed before a
//! transport call and uncertainty is fenced so a reopen fails closed.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

use crate::{Error, Result, canonical_json};

pub const G2_ADMISSION_SCHEMA_VERSION: &str = "g2.admission.frozen-transport-ledger/2";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct G2AdmissionIdentity {
    pub approval_id: String,
    pub approval_digest: String,
    pub approval_expires_at: u64,
    pub batch_id: String,
    pub slot: String,
    pub call_id: String,
    pub world_id: String,
    pub branch_id: String,
    pub actor: String,
    pub role: String,
    pub head_digest: String,
    pub run_epoch: String,
    pub context_digest: String,
    pub material_digest: String,
    pub source_digest: String,
    pub request_digest: String,
    pub provider_alias: String,
    pub endpoint_url: String,
    pub model_alias: String,
    pub nonce: String,
    pub prior_slot: Option<String>,
    pub prior_commit_digest: Option<String>,
}

/// Evidence produced by the owning OpenRuntime after it has re-read a
/// persisted accepted event and the resulting projection head.  The fields
/// are intentionally private: callers cannot mint a witness in the public
/// API or replace the persisted authority facts with a caller-supplied hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct G2AuthorityCommitWitness {
    batch_id: String,
    slot: String,
    call_id: String,
    request_digest: String,
    response_digest: String,
    world_id: String,
    branch_id: String,
    head_before_digest: String,
    head_after_digest: String,
    run_epoch: String,
    event_id: String,
    event_digest: String,
    event_seq: u64,
    post_state_digest: String,
    authority_digest: String,
}

impl G2AuthorityCommitWitness {
    pub fn authority_digest(&self) -> &str {
        &self.authority_digest
    }

    pub fn event_id(&self) -> &str {
        &self.event_id
    }

    pub fn event_digest(&self) -> &str {
        &self.event_digest
    }

    pub fn head_after_digest(&self) -> &str {
        &self.head_after_digest
    }

    pub(crate) fn from_runtime_facts(
        batch_id: &str,
        slot: &str,
        call_id: &str,
        request_digest: &str,
        response_digest: &str,
        world_id: &str,
        branch_id: &str,
        head_before_digest: &str,
        head_after_digest: &str,
        run_epoch: &str,
        event_id: &str,
        event_digest: &str,
        event_seq: u64,
        post_state_digest: &str,
    ) -> Result<Self> {
        let required = [
            batch_id,
            slot,
            call_id,
            request_digest,
            response_digest,
            world_id,
            branch_id,
            head_before_digest,
            head_after_digest,
            run_epoch,
            event_id,
            event_digest,
            post_state_digest,
        ];
        if required.iter().any(|value| value.trim().is_empty()) || event_seq == 0 {
            return Err(Error::new("G2_ADMISSION_STOP_AUTHORITY_WITNESS_INVALID"));
        }
        for digest in [
            request_digest,
            response_digest,
            head_before_digest,
            head_after_digest,
            event_digest,
            post_state_digest,
        ] {
            validate_digest(digest)
                .map_err(|_| Error::new("G2_ADMISSION_STOP_AUTHORITY_WITNESS_INVALID"))?;
        }
        if head_after_digest != event_digest {
            return Err(Error::new("G2_ADMISSION_STOP_AUTHORITY_WITNESS_INVALID"));
        }
        let mut witness = Self {
            batch_id: batch_id.into(),
            slot: slot.into(),
            call_id: call_id.into(),
            request_digest: request_digest.into(),
            response_digest: response_digest.into(),
            world_id: world_id.into(),
            branch_id: branch_id.into(),
            head_before_digest: head_before_digest.into(),
            head_after_digest: head_after_digest.into(),
            run_epoch: run_epoch.into(),
            event_id: event_id.into(),
            event_digest: event_digest.into(),
            event_seq,
            post_state_digest: post_state_digest.into(),
            authority_digest: String::new(),
        };
        witness.authority_digest = witness.derived_authority_digest()?;
        Ok(witness)
    }

    fn derived_authority_digest(&self) -> Result<String> {
        let bytes = canonical_json(&serde_json::json!({
            "schema": "g2.authority-witness/1",
            "batch_id": self.batch_id,
            "slot": self.slot,
            "call_id": self.call_id,
            "request_digest": self.request_digest,
            "response_digest": self.response_digest,
            "world_id": self.world_id,
            "branch_id": self.branch_id,
            "head_before_digest": self.head_before_digest,
            "head_after_digest": self.head_after_digest,
            "run_epoch": self.run_epoch,
            "event_id": self.event_id,
            "event_digest": self.event_digest,
            "event_seq": self.event_seq.to_string(),
            "post_state_digest": self.post_state_digest,
        }))?;
        Ok(format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(bytes))
        ))
    }

    fn validate_for_identity(
        &self,
        identity: &G2AdmissionIdentity,
        response_digest: &str,
    ) -> Result<()> {
        validate_digest(response_digest)?;
        if self.batch_id != identity.batch_id
            || self.slot != identity.slot
            || self.call_id != identity.call_id
            || self.request_digest != identity.request_digest
            || self.response_digest != response_digest
            || self.world_id != identity.world_id
            || self.branch_id != identity.branch_id
            || self.head_before_digest != identity.head_digest
            || self.run_epoch != identity.run_epoch
            || self.head_after_digest != self.event_digest
            || self.authority_digest != self.derived_authority_digest()?
        {
            return Err(Error::new("G2_ADMISSION_STOP_AUTHORITY_WITNESS_MISMATCH"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct G2AdmissionReceipt {
    pub batch_id: String,
    pub slot: String,
    pub state: String,
    pub identity_digest: String,
    pub real_http_post_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum G2AdmissionFaultPoint {
    AfterSlotUpdateBeforeBatchUpdate,
}

pub struct G2AdmissionLedger {
    connection: Connection,
}

impl G2AdmissionLedger {
    pub fn in_memory() -> Result<Self> {
        let connection = Connection::open_in_memory()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_OPEN_FAILED"))?;
        Self::from_connection(connection)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let connection =
            Connection::open(path).map_err(|_| Error::new("G2_ADMISSION_LEDGER_OPEN_FAILED"))?;
        Self::from_connection(connection)
    }

    /// Reopen one frozen slot whose HTTP response is already durably captured.
    /// The normal open path turns an unresolved SEND_ATTEMPTED slot into
    /// OUTCOME_UNKNOWN; this explicit path preserves only the named slot so a
    /// caller can reconcile the known response without another transport call.
    pub(crate) fn open_for_response_recovery(
        path: &Path,
        batch_id: &str,
        slot: &str,
    ) -> Result<Self> {
        if batch_id.is_empty() || slot.is_empty() {
            return Err(Error::new("G2_ADMISSION_LEDGER_SCHEMA_FAILED"));
        }
        let connection =
            Connection::open(path).map_err(|_| Error::new("G2_ADMISSION_LEDGER_OPEN_FAILED"))?;
        let ledger = Self::from_connection_without_uncertainty_recovery(connection)?;
        if ledger.slot_state(batch_id, slot)?.as_str() != "SEND_ATTEMPTED" {
            return Err(Error::new("G2_ADMISSION_STOP_SLOT_NOT_RECOVERABLE"));
        }
        Ok(ledger)
    }

    fn from_connection(connection: Connection) -> Result<Self> {
        let ledger = Self::from_connection_without_uncertainty_recovery(connection)?;
        ledger.recover_uncertainty()?;
        Ok(ledger)
    }

    fn from_connection_without_uncertainty_recovery(connection: Connection) -> Result<Self> {
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 CREATE TABLE IF NOT EXISTS g2_admission_meta (
                     batch_id TEXT PRIMARY KEY,
                     nonce TEXT NOT NULL UNIQUE,
                     state TEXT NOT NULL,
                     schema_version TEXT NOT NULL,
                     real_http_post_count INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE IF NOT EXISTS g2_admission_approvals (
                     batch_id TEXT NOT NULL,
                     slot TEXT NOT NULL,
                     approval_id TEXT NOT NULL,
                     approval_digest TEXT NOT NULL,
                     approval_expires_at INTEGER NOT NULL,
                     call_id TEXT NOT NULL,
                     world_id TEXT NOT NULL,
                     branch_id TEXT NOT NULL,
                     actor TEXT NOT NULL,
                     role TEXT NOT NULL,
                     head_digest TEXT NOT NULL,
                     run_epoch TEXT NOT NULL,
                     context_digest TEXT NOT NULL,
                     material_digest TEXT NOT NULL,
                     source_digest TEXT NOT NULL,
                     request_digest TEXT NOT NULL,
                     provider_alias TEXT NOT NULL,
                     endpoint_url TEXT NOT NULL,
                     model_alias TEXT NOT NULL,
                     nonce TEXT NOT NULL,
                     prior_slot TEXT,
                     prior_commit_digest TEXT,
                     identity_digest TEXT NOT NULL,
                     frozen INTEGER NOT NULL CHECK(frozen = 1),
                     PRIMARY KEY(batch_id, slot),
                     UNIQUE(batch_id, approval_id),
                     FOREIGN KEY(batch_id) REFERENCES g2_admission_meta(batch_id)
                 );
                 CREATE TABLE IF NOT EXISTS g2_admission_slots (
                     batch_id TEXT NOT NULL,
                     slot TEXT NOT NULL,
                     state TEXT NOT NULL,
                     identity_digest TEXT NOT NULL,
                     response_digest TEXT,
                     world_commit_digest TEXT,
                     PRIMARY KEY(batch_id, slot),
                     FOREIGN KEY(batch_id) REFERENCES g2_admission_meta(batch_id)
                 );
                 CREATE TABLE IF NOT EXISTS g2_admission_fences (
                     batch_id TEXT PRIMARY KEY,
                     slot TEXT NOT NULL,
                     state TEXT NOT NULL,
                     FOREIGN KEY(batch_id) REFERENCES g2_admission_meta(batch_id)
                 );",
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_SCHEMA_FAILED"))?;
        Ok(Self { connection })
    }

    /// Ingestion boundary for a trusted, frozen approval file. The offline
    /// feature is the only supported way to create synthetic approvals in
    /// this package; the runtime path only reads rows already present.
    #[cfg(feature = "g2-admission-offline")]
    pub fn freeze_approval(&self, identity: &G2AdmissionIdentity) -> Result<()> {
        validate_identity(identity)?;
        let digest = identity_digest(identity)?;
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        let existing_nonce = tx
            .query_row(
                "SELECT nonce FROM g2_admission_meta WHERE batch_id=?1",
                params![identity.batch_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
        if let Some(nonce) = existing_nonce {
            if nonce != identity.nonce {
                return Err(Error::new("G2_ADMISSION_STOP_BATCH_NONCE_MISMATCH"));
            }
        } else {
            tx.execute(
                "INSERT INTO g2_admission_meta(batch_id,nonce,state,schema_version,real_http_post_count)
                 VALUES (?1,?2,'PREPARED_FROZEN',?3,0)",
                params![identity.batch_id, identity.nonce, G2_ADMISSION_SCHEMA_VERSION],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        }
        let existing = tx
            .query_row(
                "SELECT identity_digest FROM g2_admission_approvals WHERE batch_id=?1 AND slot=?2",
                params![identity.batch_id, identity.slot],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
        if let Some(existing_digest) = existing {
            if existing_digest != digest {
                return Err(Error::new("G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH"));
            }
            tx.commit()
                .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
            return Ok(());
        }
        insert_approval(&tx, identity, &digest)?;
        tx.commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))
    }

    /// Reserve one slot by comparing runtime facts with the frozen row stored
    /// in the ledger. There is no caller-provided expected identity.
    pub fn reserve_once(
        &self,
        actual: &G2AdmissionIdentity,
        now: u64,
    ) -> Result<G2AdmissionReceipt> {
        validate_identity(actual)?;
        let digest = identity_digest(actual)?;
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        let (stored_nonce, batch_state, post_count) = tx
            .query_row(
                "SELECT nonce,state,real_http_post_count FROM g2_admission_meta WHERE batch_id=?1",
                params![actual.batch_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_BATCH_NOT_PREPARED"))?;
        if stored_nonce != actual.nonce {
            return Err(Error::new("G2_ADMISSION_STOP_BATCH_NONCE_MISMATCH"));
        }
        if batch_state == "OUTCOME_UNKNOWN" {
            return Err(Error::new("G2_ADMISSION_STOP_BATCH_FROZEN"));
        }
        if batch_state == "C1_REVIEW_REQUIRED" {
            return Err(Error::new("G2_ADMISSION_STOP_C1_REVIEW_REQUIRED"));
        }
        let has_uncertainty: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM g2_admission_fences WHERE batch_id=?1)
                    OR EXISTS(SELECT 1 FROM g2_admission_slots
                        WHERE batch_id=?1 AND state IN ('SEND_ATTEMPTED','OUTCOME_UNKNOWN'))",
                params![actual.batch_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
        if has_uncertainty {
            return Err(Error::new("G2_ADMISSION_STOP_BATCH_FROZEN"));
        }
        let frozen = tx
            .query_row(
                "SELECT approval_id,approval_digest,approval_expires_at,batch_id,slot,call_id,
                        world_id,branch_id,actor,role,head_digest,run_epoch,context_digest,
                        material_digest,source_digest,request_digest,provider_alias,endpoint_url,
                        model_alias,nonce,prior_slot,prior_commit_digest
                 FROM g2_admission_approvals WHERE batch_id=?1 AND slot=?2 AND frozen=1",
                params![actual.batch_id, actual.slot],
                identity_from_row,
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_APPROVAL_NOT_FOUND"))?;
        if frozen != *actual {
            return Err(Error::new("G2_ADMISSION_STOP_FROZEN_IDENTITY_MISMATCH"));
        }
        if now >= frozen.approval_expires_at {
            return Err(Error::new("G2_ADMISSION_STOP_APPROVAL_EXPIRED"));
        }
        if let Some(prior_slot) = frozen.prior_slot.as_deref() {
            let prior_commit = tx
                .query_row(
                    "SELECT state,world_commit_digest FROM g2_admission_slots
                     WHERE batch_id=?1 AND slot=?2",
                    params![frozen.batch_id, prior_slot],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
            if prior_commit.as_ref().is_none_or(|(state, digest)| {
                state != "COMMITTED" || digest.as_deref() != frozen.prior_commit_digest.as_deref()
            }) {
                return Err(Error::new("G2_ADMISSION_STOP_PRIOR_COMMIT_REQUIRED"));
            }
        }
        let existing_slot = tx
            .query_row(
                "SELECT state FROM g2_admission_slots WHERE batch_id=?1 AND slot=?2",
                params![actual.batch_id, actual.slot],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
        if existing_slot.is_some() {
            return Err(Error::new("G2_ADMISSION_STOP_DUPLICATE_SLOT"));
        }
        tx.execute(
            "INSERT INTO g2_admission_slots(batch_id,slot,state,identity_digest,response_digest,world_commit_digest)
             VALUES (?1,?2,'RESERVED',?3,NULL,NULL)",
            params![actual.batch_id, actual.slot, digest],
        )
        .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        tx.execute(
            "UPDATE g2_admission_meta SET state='RESERVATION_OPEN' WHERE batch_id=?1",
            params![actual.batch_id],
        )
        .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        tx.commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        Ok(G2AdmissionReceipt {
            batch_id: actual.batch_id.clone(),
            slot: actual.slot.clone(),
            state: "RESERVED".into(),
            identity_digest: digest,
            real_http_post_count: post_count as u64,
        })
    }

    pub fn mark_send_attempted(&self, identity: &G2AdmissionIdentity) -> Result<()> {
        validate_identity(identity)?;
        let digest = identity_digest(identity)?;
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        let changed = tx
            .execute(
                "UPDATE g2_admission_slots SET state='SEND_ATTEMPTED'
                 WHERE batch_id=?1 AND slot=?2 AND state='RESERVED' AND identity_digest=?3",
                params![identity.batch_id, identity.slot, digest],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G2_ADMISSION_STOP_SLOT_NOT_RESERVED"));
        }
        tx.execute(
            "UPDATE g2_admission_meta SET state='SEND_ATTEMPTED' WHERE batch_id=?1",
            params![identity.batch_id],
        )
        .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        tx.commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))
    }

    /// Record one real HTTP send attempt for the capture-aware live seam.
    /// Ordinary offline/Spy transports do not call this method, so their
    /// negative evidence remains at zero while the live Ledger still reports
    /// the exact one-shot C0 attempt count.
    pub fn record_real_http_post(&self, identity: &G2AdmissionIdentity) -> Result<()> {
        validate_identity(identity)?;
        let digest = identity_digest(identity)?;
        let changed = self
            .connection
            .execute(
                "UPDATE g2_admission_meta SET real_http_post_count=real_http_post_count+1
                 WHERE batch_id=?1 AND state='SEND_ATTEMPTED'
                   AND EXISTS(SELECT 1 FROM g2_admission_slots
                              WHERE batch_id=?1 AND slot=?2
                                AND state='SEND_ATTEMPTED' AND identity_digest=?3)",
                params![identity.batch_id, identity.slot, digest],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G2_ADMISSION_STOP_SLOT_NOT_RESERVED"));
        }
        Ok(())
    }

    pub fn mark_outcome_unknown(
        &self,
        identity: &G2AdmissionIdentity,
        fault: Option<G2AdmissionFaultPoint>,
    ) -> Result<()> {
        validate_identity(identity)?;
        let digest = identity_digest(identity)?;
        let fence_tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        fence_tx
            .execute(
                "INSERT OR REPLACE INTO g2_admission_fences(batch_id,slot,state)
                 VALUES (?1,?2,'OUTCOME_UNKNOWN_INTENT')",
                params![identity.batch_id, identity.slot],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        fence_tx
            .commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;

        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        let changed = tx
            .execute(
                "UPDATE g2_admission_slots SET state='OUTCOME_UNKNOWN'
                 WHERE batch_id=?1 AND slot=?2 AND identity_digest=?3
                   AND state IN ('RESERVED','SEND_ATTEMPTED','OUTCOME_UNKNOWN')",
                params![identity.batch_id, identity.slot, digest],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G2_ADMISSION_STOP_SLOT_NOT_RESERVED"));
        }
        if fault == Some(G2AdmissionFaultPoint::AfterSlotUpdateBeforeBatchUpdate) {
            return Err(Error::new("G2_ADMISSION_SIMULATED_CRASH"));
        }
        tx.execute(
            "UPDATE g2_admission_meta SET state='OUTCOME_UNKNOWN' WHERE batch_id=?1",
            params![identity.batch_id],
        )
        .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        tx.execute(
            "DELETE FROM g2_admission_fences WHERE batch_id=?1",
            params![identity.batch_id],
        )
        .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        tx.commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))
    }

    pub fn commit_success(
        &self,
        _identity: &G2AdmissionIdentity,
        _response_digest: &str,
        _world_commit_digest: &str,
    ) -> Result<()> {
        Err(Error::new("G2_ADMISSION_STOP_AUTHORITY_WITNESS_REQUIRED"))
    }

    pub fn commit_success_with_witness(
        &self,
        identity: &G2AdmissionIdentity,
        response_digest: &str,
        witness: &G2AuthorityCommitWitness,
    ) -> Result<()> {
        validate_identity(identity)?;
        validate_digest(response_digest)?;
        witness.validate_for_identity(identity, response_digest)?;
        let digest = identity_digest(identity)?;
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        let batch_state = tx
            .query_row(
                "SELECT state FROM g2_admission_meta WHERE batch_id=?1",
                params![identity.batch_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_BATCH_NOT_PREPARED"))?;
        if batch_state == "OUTCOME_UNKNOWN" {
            return Err(Error::new("G2_ADMISSION_STOP_BATCH_FROZEN"));
        }
        if batch_state == "C1_REVIEW_REQUIRED" {
            return Err(Error::new("G2_ADMISSION_STOP_C1_REVIEW_REQUIRED"));
        }
        let has_unknown = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM g2_admission_fences WHERE batch_id=?1)
                    OR EXISTS(SELECT 1 FROM g2_admission_slots
                        WHERE batch_id=?1 AND state='OUTCOME_UNKNOWN')",
                params![identity.batch_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
        if has_unknown {
            return Err(Error::new("G2_ADMISSION_STOP_BATCH_FROZEN"));
        }
        let changed = tx
            .execute(
                "UPDATE g2_admission_slots SET state='COMMITTED',response_digest=?4,world_commit_digest=?5
                 WHERE batch_id=?1 AND slot=?2 AND identity_digest=?3 AND state='SEND_ATTEMPTED'",
                params![
                    identity.batch_id,
                    identity.slot,
                    digest,
                    response_digest,
                    witness.authority_digest()
                ],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G2_ADMISSION_STOP_SEND_NOT_ATTEMPTED"));
        }
        tx.execute(
            "UPDATE g2_admission_meta SET state='RESERVATION_OPEN' WHERE batch_id=?1",
            params![identity.batch_id],
        )
        .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        tx.commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))
    }

    /// Close a sent provider slot when the strict semantic decision was
    /// consumed but it intentionally produced no world effect.  This is a
    /// terminal observation, not a world commit: no authority witness or
    /// world-commit digest is written, and the batch remains blocked until an
    /// explicit C1 review.
    pub fn commit_no_world_effect(
        &self,
        identity: &G2AdmissionIdentity,
        response_digest: &str,
    ) -> Result<()> {
        validate_identity(identity)?;
        validate_digest(response_digest)?;
        let digest = identity_digest(identity)?;
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        let batch_state = tx
            .query_row(
                "SELECT state FROM g2_admission_meta WHERE batch_id=?1",
                params![identity.batch_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?
            .ok_or_else(|| Error::new("G2_ADMISSION_STOP_BATCH_NOT_PREPARED"))?;
        if batch_state == "OUTCOME_UNKNOWN" {
            return Err(Error::new("G2_ADMISSION_STOP_BATCH_FROZEN"));
        }
        if batch_state == "C1_REVIEW_REQUIRED" {
            return Err(Error::new("G2_ADMISSION_STOP_C1_REVIEW_REQUIRED"));
        }
        let has_unknown = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM g2_admission_fences WHERE batch_id=?1)
                    OR EXISTS(SELECT 1 FROM g2_admission_slots
                        WHERE batch_id=?1 AND state='OUTCOME_UNKNOWN')",
                params![identity.batch_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
        if has_unknown {
            return Err(Error::new("G2_ADMISSION_STOP_BATCH_FROZEN"));
        }
        let changed = tx
            .execute(
                "UPDATE g2_admission_slots SET state='NO_WORLD_EFFECT',response_digest=?4,world_commit_digest=NULL
                 WHERE batch_id=?1 AND slot=?2 AND identity_digest=?3 AND state='SEND_ATTEMPTED'",
                params![identity.batch_id, identity.slot, digest, response_digest],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        if changed != 1 {
            return Err(Error::new("G2_ADMISSION_STOP_SEND_NOT_ATTEMPTED"));
        }
        tx.execute(
            "UPDATE g2_admission_meta SET state='C1_REVIEW_REQUIRED' WHERE batch_id=?1",
            params![identity.batch_id],
        )
        .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        tx.commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))
    }

    pub fn slot_state(&self, batch_id: &str, slot: &str) -> Result<String> {
        self.connection
            .query_row(
                "SELECT state FROM g2_admission_slots WHERE batch_id=?1 AND slot=?2",
                params![batch_id, slot],
                |row| row.get::<_, String>(0),
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))
    }

    pub fn slot_state_optional(&self, batch_id: &str, slot: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT state FROM g2_admission_slots WHERE batch_id=?1 AND slot=?2",
                params![batch_id, slot],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))
    }

    /// Read the durable world-commit authority bound to one persisted slot.
    /// This is intentionally read-only; callers cannot replace the value that
    /// was written by `commit_success_with_witness`.
    pub fn world_commit_digest(&self, batch_id: &str, slot: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT world_commit_digest FROM g2_admission_slots
                 WHERE batch_id=?1 AND slot=?2",
                params![batch_id, slot],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|value| value.flatten())
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))
    }

    pub fn slot_count(&self) -> Result<u64> {
        self.connection
            .query_row("SELECT COUNT(*) FROM g2_admission_slots", [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|count| count as u64)
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))
    }

    pub fn real_http_post_count(&self) -> Result<u64> {
        self.connection
            .query_row(
                "SELECT COALESCE(SUM(real_http_post_count),0) FROM g2_admission_meta",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count as u64)
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))
    }

    pub fn state(&self, batch_id: &str) -> Result<String> {
        self.connection
            .query_row(
                "SELECT state FROM g2_admission_meta WHERE batch_id=?1",
                params![batch_id],
                |row| row.get::<_, String>(0),
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))
    }

    fn recover_uncertainty(&self) -> Result<()> {
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))?;
        let batches = tx
            .prepare(
                "SELECT batch_id FROM g2_admission_fences
                 UNION SELECT batch_id FROM g2_admission_slots WHERE state='SEND_ATTEMPTED'",
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_READ_FAILED"))?;
        for batch_id in batches {
            tx.execute(
                "UPDATE g2_admission_slots SET state='OUTCOME_UNKNOWN'
                 WHERE batch_id=?1 AND state <> 'COMMITTED'",
                params![batch_id],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
            tx.execute(
                "UPDATE g2_admission_meta SET state='OUTCOME_UNKNOWN' WHERE batch_id=?1",
                params![batch_id],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
            tx.execute(
                "DELETE FROM g2_admission_fences WHERE batch_id=?1",
                params![batch_id],
            )
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
        }
        tx.commit()
            .map_err(|_| Error::new("G2_ADMISSION_LEDGER_TRANSACTION_FAILED"))
    }
}

#[cfg(feature = "g2-admission-offline")]
fn insert_approval(
    tx: &rusqlite::Transaction<'_>,
    identity: &G2AdmissionIdentity,
    digest: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO g2_admission_approvals(
            batch_id,slot,approval_id,approval_digest,approval_expires_at,call_id,world_id,
            branch_id,actor,role,head_digest,run_epoch,context_digest,material_digest,
            source_digest,request_digest,provider_alias,endpoint_url,model_alias,nonce,
            prior_slot,prior_commit_digest,identity_digest,frozen)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,1)",
        params![
            identity.batch_id,
            identity.slot,
            identity.approval_id,
            identity.approval_digest,
            identity.approval_expires_at as i64,
            identity.call_id,
            identity.world_id,
            identity.branch_id,
            identity.actor,
            identity.role,
            identity.head_digest,
            identity.run_epoch,
            identity.context_digest,
            identity.material_digest,
            identity.source_digest,
            identity.request_digest,
            identity.provider_alias,
            identity.endpoint_url,
            identity.model_alias,
            identity.nonce,
            identity.prior_slot,
            identity.prior_commit_digest,
            digest,
        ],
    )
    .map_err(|_| Error::new("G2_ADMISSION_LEDGER_WRITE_FAILED"))?;
    Ok(())
}

fn identity_from_row(row: &Row<'_>) -> rusqlite::Result<G2AdmissionIdentity> {
    Ok(G2AdmissionIdentity {
        approval_id: row.get(0)?,
        approval_digest: row.get(1)?,
        approval_expires_at: row.get::<_, i64>(2)? as u64,
        batch_id: row.get(3)?,
        slot: row.get(4)?,
        call_id: row.get(5)?,
        world_id: row.get(6)?,
        branch_id: row.get(7)?,
        actor: row.get(8)?,
        role: row.get(9)?,
        head_digest: row.get(10)?,
        run_epoch: row.get(11)?,
        context_digest: row.get(12)?,
        material_digest: row.get(13)?,
        source_digest: row.get(14)?,
        request_digest: row.get(15)?,
        provider_alias: row.get(16)?,
        endpoint_url: row.get(17)?,
        model_alias: row.get(18)?,
        nonce: row.get(19)?,
        prior_slot: row.get(20)?,
        prior_commit_digest: row.get(21)?,
    })
}

fn validate_identity(identity: &G2AdmissionIdentity) -> Result<()> {
    let required = [
        identity.approval_id.as_str(),
        identity.approval_digest.as_str(),
        identity.batch_id.as_str(),
        identity.slot.as_str(),
        identity.call_id.as_str(),
        identity.world_id.as_str(),
        identity.branch_id.as_str(),
        identity.actor.as_str(),
        identity.role.as_str(),
        identity.head_digest.as_str(),
        identity.run_epoch.as_str(),
        identity.context_digest.as_str(),
        identity.material_digest.as_str(),
        identity.source_digest.as_str(),
        identity.request_digest.as_str(),
        identity.provider_alias.as_str(),
        identity.endpoint_url.as_str(),
        identity.model_alias.as_str(),
        identity.nonce.as_str(),
    ];
    if required.iter().any(|value| value.trim().is_empty())
        || identity.approval_expires_at == 0
        || identity
            .prior_slot
            .as_ref()
            .is_some_and(|slot| slot == &identity.slot)
        || identity.prior_slot.is_some() != identity.prior_commit_digest.is_some()
    {
        return Err(Error::new("G2_ADMISSION_STOP_INVALID_IDENTITY"));
    }
    for digest in [
        identity.approval_digest.as_str(),
        identity.head_digest.as_str(),
        identity.context_digest.as_str(),
        identity.material_digest.as_str(),
        identity.source_digest.as_str(),
        identity.request_digest.as_str(),
    ] {
        validate_digest(digest)?;
    }
    if identity
        .prior_commit_digest
        .as_deref()
        .is_some_and(|digest| validate_digest(digest).is_err())
    {
        return Err(Error::new("G2_ADMISSION_STOP_INVALID_IDENTITY"));
    }
    let nonce_lower = identity.nonce.to_ascii_lowercase();
    if nonce_lower.contains("pending") || nonce_lower.contains("old") {
        return Err(Error::new("G2_ADMISSION_STOP_STALE_NONCE"));
    }
    Ok(())
}

fn validate_digest(value: &str) -> Result<()> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(Error::new("G2_ADMISSION_STOP_INVALID_IDENTITY"));
    };
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::new("G2_ADMISSION_STOP_INVALID_IDENTITY"));
    }
    Ok(())
}

fn identity_digest(identity: &G2AdmissionIdentity) -> Result<String> {
    let bytes = serde_json::to_vec(identity)
        .map_err(|_| Error::new("G2_ADMISSION_IDENTITY_SERIALIZE_FAILED"))?;
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(bytes))
    ))
}

#[cfg(all(test, feature = "g2-admission-offline"))]
mod b03k_tests {
    use super::*;

    fn identity() -> G2AdmissionIdentity {
        G2AdmissionIdentity {
            approval_id: "b03k-approval".into(),
            approval_digest:
                "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            approval_expires_at: u64::MAX,
            batch_id: "b03k-batch".into(),
            slot: "C0".into(),
            call_id: "b03k-call".into(),
            world_id: "b03k-world".into(),
            branch_id: "b03k-branch".into(),
            actor: "npc-b".into(),
            role: "ActorIntent".into(),
            head_digest: "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                .into(),
            run_epoch: "b03k-epoch".into(),
            context_digest:
                "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into(),
            material_digest:
                "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".into(),
            source_digest:
                "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into(),
            request_digest:
                "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into(),
            provider_alias: "b03k-provider".into(),
            endpoint_url: "http://127.0.0.1:7863/v1/chat/completions".into(),
            model_alias: "cn:deepseek-v4.1-flash".into(),
            nonce: "b03k-nonce".into(),
            prior_slot: None,
            prior_commit_digest: None,
        }
    }

    #[test]
    fn no_world_effect_is_terminal_and_requires_c1_review() {
        let ledger = G2AdmissionLedger::in_memory().expect("ledger");
        let identity = identity();
        ledger.freeze_approval(&identity).expect("freeze");
        ledger.reserve_once(&identity, 1).expect("reserve");
        ledger
            .mark_send_attempted(&identity)
            .expect("send attempted");
        let response_digest =
            "sha256:9999999999999999999999999999999999999999999999999999999999999999";

        ledger
            .commit_no_world_effect(&identity, response_digest)
            .expect("semantic observation commit");

        assert_eq!(
            ledger
                .slot_state(&identity.batch_id, &identity.slot)
                .unwrap(),
            "NO_WORLD_EFFECT"
        );
        assert_eq!(
            ledger.state(&identity.batch_id).unwrap(),
            "C1_REVIEW_REQUIRED"
        );
        assert_eq!(
            ledger
                .world_commit_digest(&identity.batch_id, &identity.slot)
                .unwrap(),
            None
        );
        let error = ledger
            .reserve_once(&identity, 2)
            .expect_err("C1 must not auto-unlock");
        assert_eq!(error.code(), "G2_ADMISSION_STOP_C1_REVIEW_REQUIRED");
    }
}
