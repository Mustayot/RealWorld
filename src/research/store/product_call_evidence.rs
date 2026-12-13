//! Read-only, body-free evidence index. An issued job with no reservation is
//! not a send; a reservation without a capture is not proof of delivery.
use super::ResearchStore;
use crate::{Error, Result};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
pub(crate) struct ProductCallEvidence {
    pub(crate) call_id: String,
    pub(crate) job_id: String,
    role: String,
    pub(crate) state: String,
    request_digest: String,
    pub(crate) provider_request_digest: Option<String>,
    pub(crate) response_digest: Option<String>,
    provider_request_bytes: Option<i64>,
    captured_body_bytes: Option<i64>,
    pub(crate) captured_http_response: bool,
}

impl ResearchStore {
    pub(crate) fn product_call_index(path: &Path) -> Result<Vec<ProductCallEvidence>> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::new("STORAGE_ERROR"))?;
        // One SELECT snapshot; no writer open, migration, or recovery. A mock
        // response body is not evidence of an HTTP response.
        let mut stmt = conn.prepare(
            "SELECT c.call_id,c.job_id,c.role,c.state,c.request_digest,c.provider_request_digest,c.response_digest,
             EXISTS(SELECT 1 FROM open_research_v2_audit a
               WHERE a.audit_id GLOB 'provider-capture:*'
               AND json_extract(a.json,'$.call_id')=c.call_id
               AND json_extract(a.json,'$.http_response_received')=1)
              ,length(c.provider_request_bytes),length(c.raw_body) FROM open_research_v2_calls c ORDER BY c.rowid",
        ).map_err(|_| Error::new("STORAGE_ERROR"))?;
        stmt.query_map([], |r| {
            Ok(ProductCallEvidence {
                call_id: r.get(0)?,
                job_id: r.get(1)?,
                role: r.get(2)?,
                state: r.get(3)?,
                request_digest: r.get(4)?,
                provider_request_digest: r.get(5)?,
                response_digest: r.get(6)?,
                captured_http_response: r.get(7)?,
                provider_request_bytes: r.get(8)?,
                captured_body_bytes: r.get(9)?,
            })
        })
        .and_then(|rows| rows.collect())
        .map_err(|_| Error::new("CORRUPT_STATE"))
    }
}
