//! Research-only provider authentication and one-shot state.
//!
//! This module is compiled only for the explicitly named `research-pilot`
//! feature. It keeps the WorkBuddy API credential in memory, records only
//! non-secret catalog metadata, and uses a durable SQLite lease so a second
//! run cannot silently reuse the same research authorization.

#![cfg(feature = "research-pilot")]

use crate::provider_http::ProviderResponseDiagnostics;
use crate::{Error, Result};
use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_CATALOG_BYTES: usize = 1_048_576;
const MODEL_PRIORITY: [&str; 5] = [
    "cn:deepseek-v4.1-flash",
    "cn:hy4flash-free",
    "cn:hy4flash",
    "cn:glm-5.3-flash",
    "cn:deepseek-v4-pro",
];

#[derive(Debug, Clone)]
pub struct WorkBuddyConfig {
    listen: String,
    api_key: String,
}

impl WorkBuddyConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let mut config = Self::load_listen(path)?;
        if config.listen_is_loopback() {
            config.api_key = config.resolve_credential(path)?;
        }
        Ok(config)
    }

    pub fn load_listen(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).map_err(|_| Error::from_code("RESEARCH_PILOT_CONFIG_READ"))?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_CONFIG_INVALID"))?;
        let listen = value
            .get("listen")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::from_code("RESEARCH_PILOT_CONFIG_LISTEN_MISSING"))?
            .to_owned();
        Ok(Self {
            listen,
            api_key: String::new(),
        })
    }

    pub fn resolve_credential(&self, path: &Path) -> Result<String> {
        let bytes = fs::read(path).map_err(|_| Error::from_code("RESEARCH_PILOT_CONFIG_READ"))?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_CONFIG_INVALID"))?;
        let credential = value
            .get("api_key")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::from_code("RESEARCH_PILOT_CREDENTIAL_MISSING"))?;
        Self::validate_credential(credential)
    }

    pub fn resolve_credential_from_file(&self, path: &Path) -> Result<String> {
        let credential = fs::read_to_string(path)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_CREDENTIAL_FILE_READ"))?;
        Self::validate_credential(&credential)
    }

    pub fn resolve_credential_from_env(&self, env_name: &str) -> Result<String> {
        let credential = std::env::var(env_name)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_CREDENTIAL_ENV_MISSING"))?;
        Self::validate_credential(&credential)
    }

    fn validate_credential(value: &str) -> Result<String> {
        let credential = value.trim();
        if credential.is_empty() {
            return Err(Error::from_code("RESEARCH_PILOT_CREDENTIAL_MISSING"));
        }
        let upper = credential.to_ascii_uppercase();
        if upper.contains("YOUR_API_KEY")
            || upper.contains("PLACEHOLDER")
            || upper.contains("REDACTED")
            || upper == "CHANGE_ME"
        {
            return Err(Error::from_code("RESEARCH_PILOT_CREDENTIAL_PLACEHOLDER"));
        }
        Ok(credential.to_owned())
    }

    pub fn listen_is_loopback(&self) -> bool {
        is_loopback_listen(&self.listen)
    }

    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    pub fn listen(&self) -> &str {
        &self.listen
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ListenerBinding {
    pub local_address: String,
    pub pid: u32,
    pub process_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListenerAudit {
    pub port: u16,
    pub listeners: Vec<ListenerBinding>,
    pub wildcard_listener: bool,
    pub unique_pids: Vec<u32>,
    pub process_identity_verified: bool,
}

pub fn parse_netstat_listeners(text: &str, port: u16) -> Result<ListenerAudit> {
    let mut listeners = Vec::new();
    for line in text.lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 5 || !fields[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        if !fields[3].eq_ignore_ascii_case("LISTENING") {
            continue;
        }
        let Some((_, port_text)) = fields[1].rsplit_once(':') else {
            continue;
        };
        if port_text.parse::<u16>().ok() != Some(port) {
            continue;
        }
        let Ok(pid) = fields[4].parse::<u32>() else {
            return Err(Error::from_code("RESEARCH_PILOT_LISTENER_PID_INVALID"));
        };
        listeners.push(ListenerBinding {
            local_address: fields[1].to_owned(),
            pid,
            process_name: String::new(),
        });
    }
    if listeners.is_empty() {
        return Err(Error::from_code("RESEARCH_PILOT_LISTENER_NOT_FOUND"));
    }
    listeners.sort_by_key(|listener| (listener.pid, listener.local_address.clone()));
    listeners
        .dedup_by(|left, right| left.pid == right.pid && left.local_address == right.local_address);
    let mut unique_pids = listeners
        .iter()
        .map(|listener| listener.pid)
        .collect::<Vec<_>>();
    unique_pids.sort_unstable();
    unique_pids.dedup();
    let wildcard_listener = listeners.iter().any(|listener| {
        listener.local_address.starts_with("0.0.0.0:")
            || listener.local_address.starts_with("[::]:")
            || listener.local_address.starts_with(":::")
    });
    Ok(ListenerAudit {
        port,
        listeners,
        wildcard_listener,
        unique_pids,
        process_identity_verified: false,
    })
}

pub fn inspect_tcp_listener(port: u16) -> Result<ListenerAudit> {
    let output = if cfg!(windows) {
        Command::new("netstat")
            .args(["-ano", "-p", "tcp"])
            .output()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LISTENER_CHECK_UNAVAILABLE"))?
    } else {
        Command::new("ss")
            .args(["-ltnp"])
            .output()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LISTENER_CHECK_UNAVAILABLE"))?
    };
    if !output.status.success() {
        return Err(Error::from_code(
            "RESEARCH_PILOT_LISTENER_CHECK_UNAVAILABLE",
        ));
    }
    let mut audit = parse_netstat_listeners(&String::from_utf8_lossy(&output.stdout), port)?;
    if audit.unique_pids.len() != 1 {
        return Err(Error::from_code("RESEARCH_PILOT_LISTENER_PID_AMBIGUOUS"));
    }
    for listener in &mut audit.listeners {
        listener.process_name = process_name_for_pid(listener.pid)?;
    }
    audit.process_identity_verified = audit
        .listeners
        .iter()
        .all(|listener| !listener.process_name.is_empty());
    if !audit.process_identity_verified {
        return Err(Error::from_code(
            "RESEARCH_PILOT_SERVICE_IDENTITY_UNVERIFIED",
        ));
    }
    Ok(audit)
}

/// Produce a read-only local endpoint risk report. A wildcard bind is
/// disclosed as an unresolved exposure question, but is not itself proof of
/// forwarding or public reachability. The caller still fails closed for an
/// unknown process, ambiguous PID, or unverifiable process identity.
pub fn assess_local_listener_risk(
    configured_listen: &str,
    audit: &ListenerAudit,
    trusted_process_name: &str,
) -> Result<Value> {
    if configured_listen.is_empty()
        || trusted_process_name.is_empty()
        || audit.listeners.is_empty()
        || audit.unique_pids.len() != 1
        || !audit.process_identity_verified
        || audit.listeners.iter().any(|listener| {
            !listener
                .process_name
                .eq_ignore_ascii_case(trusted_process_name)
        })
    {
        return Err(Error::from_code(
            "RESEARCH_PILOT_SERVICE_IDENTITY_UNVERIFIED",
        ));
    }
    Ok(json!({
        "configured_listen": configured_listen,
        "approved_origin": "http://127.0.0.1:7863",
        "listeners": audit.listeners,
        "port": audit.port,
        "unique_pids": audit.unique_pids,
        "process_identity_verified": audit.process_identity_verified,
        "trusted_process": trusted_process_name,
        "wildcard_listener": audit.wildcard_listener,
        "external_mapping_unverified": audit.wildcard_listener,
        "specific_external_mapping_evidence": [],
    }))
}

fn process_name_for_pid(pid: u32) -> Result<String> {
    if cfg!(windows) {
        let filter = format!("PID eq {pid}");
        let output = Command::new("tasklist")
            .args(["/FI", &filter, "/FO", "CSV", "/NH"])
            .output()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_SERVICE_IDENTITY_UNVERIFIED"))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let name = text
            .lines()
            .find(|line| line.trim_start().starts_with('"'))
            .and_then(|line| line.split(',').next())
            .map(|value| value.trim_matches('"').trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(name) = name {
            return Ok(name);
        }
        let script =
            format!("$process = Get-Process -Id {pid} -ErrorAction Stop; $process.ProcessName");
        let fallback = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_SERVICE_IDENTITY_UNVERIFIED"))?;
        let fallback_name = String::from_utf8_lossy(&fallback.stdout).trim().to_owned();
        return if fallback.status.success() && !fallback_name.is_empty() {
            Ok(fallback_name)
        } else {
            Err(Error::from_code(
                "RESEARCH_PILOT_SERVICE_IDENTITY_UNVERIFIED",
            ))
        };
    }
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output()
        .map_err(|_| Error::from_code("RESEARCH_PILOT_SERVICE_IDENTITY_UNVERIFIED"))?;
    let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if name.is_empty() {
        Err(Error::from_code(
            "RESEARCH_PILOT_SERVICE_IDENTITY_UNVERIFIED",
        ))
    } else {
        Ok(name)
    }
}

pub fn stable_ledger_path(frozen_root: &Path) -> Result<PathBuf> {
    let g1_root = frozen_root
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"))?;
    if g1_root.file_name() != Some(OsStr::new("G1")) {
        return Err(Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"));
    }
    Ok(g1_root.join("state").join("g1-s1-real-pilot.sqlite"))
}

fn is_loopback_listen(listen: &str) -> bool {
    matches!(
        listen,
        "127.0.0.1:7863" | "localhost:7863" | "[::1]:7863" | "::1:7863"
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogProbe {
    pub status: u16,
    pub model_ids: Vec<String>,
    pub response_bytes: usize,
    pub response_sha256: String,
}

pub fn authenticated_catalog(base_url: &str, api_key: &str) -> Result<CatalogProbe> {
    if api_key.is_empty() || base_url != "http://127.0.0.1:7863" {
        return Err(Error::from_code("RESEARCH_PILOT_ENDPOINT_OR_CREDENTIAL"));
    }
    let client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .http1_only()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| Error::from_code("RESEARCH_PILOT_CATALOG_TRANSPORT"))?;
    let response = client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(api_key)
        .send()
        .map_err(|_| Error::from_code("RESEARCH_PILOT_CATALOG_TRANSPORT"))?;
    let status = response.status().as_u16();
    let body = response
        .bytes()
        .map_err(|_| Error::from_code("RESEARCH_PILOT_CATALOG_TRANSPORT"))?;
    if body.len() > MAX_CATALOG_BYTES {
        return Err(Error::from_code("RESEARCH_PILOT_CATALOG_TOO_LARGE"));
    }
    let response_sha256 = format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&body)));
    let model_ids = if status == 200 {
        let value: Value = serde_json::from_slice(&body)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_CATALOG_INVALID"))?;
        value
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::from_code("RESEARCH_PILOT_CATALOG_INVALID"))?
            .iter()
            .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect()
    } else {
        Vec::new()
    };
    Ok(CatalogProbe {
        status,
        model_ids,
        response_bytes: body.len(),
        response_sha256,
    })
}

pub fn select_model(model_ids: &[String]) -> Option<String> {
    MODEL_PRIORITY
        .iter()
        .find(|candidate| model_ids.iter().any(|model| model == **candidate))
        .map(|model| (*model).to_owned())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerSnapshot {
    pub run_id: String,
    pub nonce: String,
    pub request_sha256: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub response_sha256: Option<String>,
    pub provider_request_id: Option<String>,
    pub transport_status: Option<u16>,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OneShotLedger {
    path: PathBuf,
    run_id: String,
    nonce: String,
}

impl OneShotLedger {
    pub fn new(
        path: impl Into<PathBuf>,
        run_id: impl Into<String>,
        nonce: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            run_id: run_id.into(),
            nonce: nonce.into(),
        }
    }

    pub fn reserve(&self, request_sha256: &str) -> Result<()> {
        if request_sha256.is_empty() {
            return Err(Error::from_code("RESEARCH_PILOT_REQUEST_DIGEST_MISSING"));
        }
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let existing = transaction
            .query_row(
                "SELECT status FROM g1_research_pilot_one_shot WHERE run_id=?1 OR nonce=?2",
                params![self.run_id, self.nonce],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if existing.is_some() {
            return Err(Error::from_code("RESEARCH_PILOT_ONE_SHOT_CONSUMED"));
        }
        let now = unix_seconds()?;
        transaction
            .execute(
                "INSERT INTO g1_research_pilot_one_shot(run_id,nonce,request_sha256,status,created_at,updated_at,response_sha256,provider_request_id,transport_status,note) VALUES (?1,?2,?3,'RESERVED',?4,?4,NULL,NULL,NULL,NULL)",
                params![self.run_id, self.nonce, request_sha256, now],
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_ONE_SHOT_CONSUMED"))?;
        transaction
            .commit()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))
    }

    pub fn prior_state(&self) -> Result<Option<LedgerSnapshot>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let connection = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let table_exists: Option<String> = connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='g1_research_pilot_one_shot'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if table_exists.is_none() {
            return Ok(None);
        }
        connection
            .query_row(
                "SELECT run_id,nonce,request_sha256,status,created_at,updated_at,response_sha256,provider_request_id,transport_status,note FROM g1_research_pilot_one_shot WHERE run_id=?1 OR nonce=?2 ORDER BY created_at LIMIT 1",
                params![self.run_id, self.nonce],
                |row| {
                    Ok(LedgerSnapshot {
                        run_id: row.get(0)?,
                        nonce: row.get(1)?,
                        request_sha256: row.get(2)?,
                        status: row.get(3)?,
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                        response_sha256: row.get(6)?,
                        provider_request_id: row.get(7)?,
                        transport_status: row.get(8)?,
                        note: row.get(9)?,
                    })
                },
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))
    }

    pub fn mark_response(
        &self,
        response_sha256: &str,
        provider_request_id: &str,
        transport_status: u16,
    ) -> Result<()> {
        self.update(
            "RESPONSE_RECORDED",
            Some(response_sha256),
            Some(provider_request_id),
            Some(transport_status),
            None,
        )
    }

    pub fn mark_response_with_diagnostics(
        &self,
        diagnostics: &ProviderResponseDiagnostics,
    ) -> Result<()> {
        let exploratory = diagnostics.model_identity_status == "LABEL_VARIANT_UNVERIFIED";
        self.record_response_diagnostics(
            diagnostics,
            if exploratory {
                "RESPONSE_RECORDED_EXPLORATORY"
            } else {
                "RESPONSE_RECORDED"
            },
            exploratory.then_some("LABEL_VARIANT_UNVERIFIED"),
        )
    }

    pub fn mark_unknown(&self, note: &str) -> Result<()> {
        self.update("UNKNOWN_SEND", None, None, None, Some(note))
    }

    pub fn mark_response_diagnostics(
        &self,
        diagnostics: &ProviderResponseDiagnostics,
    ) -> Result<()> {
        self.record_response_diagnostics(
            diagnostics,
            "RESPONSE_QUARANTINED_MODEL_ID",
            Some("MODEL_ID_MISMATCH"),
        )
    }

    fn record_response_diagnostics(
        &self,
        diagnostics: &ProviderResponseDiagnostics,
        status: &str,
        note: Option<&str>,
    ) -> Result<()> {
        let usage_json = diagnostics
            .usage
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let changed = transaction
            .execute(
                "UPDATE g1_research_pilot_one_shot SET status=?1,updated_at=?2,response_sha256=?3,provider_request_id=?4,transport_status=?5,note=?6 WHERE run_id=?7 AND nonce=?8 AND status='RESERVED'",
                params![
                    status,
                    unix_seconds()?,
                    &diagnostics.response_body_sha256,
                    diagnostics.provider_request_id.as_deref(),
                    diagnostics.http_status,
                    note,
                    self.run_id,
                    self.nonce,
                ],
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if changed != 1 {
            return Err(Error::from_code("RESEARCH_PILOT_LEDGER_STATE"));
        }
        transaction
            .execute(
                "INSERT OR REPLACE INTO g1_research_pilot_response_diagnostics(run_id,nonce,http_status,response_body_sha256,response_body_bytes,requested_model,reported_response_model,model_identity_status,provider_request_id,finish_reason,usage_json,latency_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![
                    self.run_id,
                    self.nonce,
                    diagnostics.http_status,
                    &diagnostics.response_body_sha256,
                    diagnostics.response_body_bytes as i64,
                    &diagnostics.requested_model,
                    diagnostics.reported_response_model.as_deref(),
                    diagnostics.model_identity_status.as_str(),
                    diagnostics.provider_request_id.as_deref(),
                    diagnostics.finish_reason.as_deref(),
                    usage_json.as_deref(),
                    diagnostics
                        .latency_ms
                        .map(|value| value.min(i64::MAX as u64) as i64),
                ],
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        transaction
            .commit()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))
    }

    pub fn response_diagnostics(&self) -> Result<Option<ProviderResponseDiagnostics>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let connection = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let table_exists: Option<String> = connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='g1_research_pilot_response_diagnostics'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if table_exists.is_none() {
            return Ok(None);
        }
        connection
            .query_row(
                "SELECT http_status,response_body_sha256,response_body_bytes,requested_model,reported_response_model,model_identity_status,provider_request_id,finish_reason,usage_json,latency_ms FROM g1_research_pilot_response_diagnostics WHERE run_id=?1 AND nonce=?2",
                params![self.run_id, self.nonce],
                |row| {
                    let usage_json: Option<String> = row.get(8)?;
                    Ok(ProviderResponseDiagnostics {
                        http_status: row.get(0)?,
                        response_body_sha256: row.get(1)?,
                        response_body_bytes: row.get::<_, i64>(2)?.max(0) as usize,
                        requested_model: row.get(3)?,
                        reported_response_model: row.get(4)?,
                        model_identity_status: row.get(5)?,
                        identity_confidence: row.get(5)?,
                        provider_request_id: row.get(6)?,
                        finish_reason: row.get(7)?,
                        usage: usage_json.and_then(|value| serde_json::from_str(&value).ok()),
                        latency_ms: row
                            .get::<_, Option<i64>>(9)?
                            .map(|value| value.max(0) as u64),
                    })
                },
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))
    }

    pub fn snapshot(&self) -> Result<LedgerSnapshot> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT run_id,nonce,request_sha256,status,created_at,updated_at,response_sha256,provider_request_id,transport_status,note FROM g1_research_pilot_one_shot WHERE run_id=?1 AND nonce=?2",
                params![self.run_id, self.nonce],
                |row| {
                    Ok(LedgerSnapshot {
                        run_id: row.get(0)?,
                        nonce: row.get(1)?,
                        request_sha256: row.get(2)?,
                        status: row.get(3)?,
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                        response_sha256: row.get(6)?,
                        provider_request_id: row.get(7)?,
                        transport_status: row.get(8)?,
                        note: row.get(9)?,
                    })
                },
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?
            .ok_or_else(|| Error::from_code("RESEARCH_PILOT_LEDGER_MISSING"))
    }

    fn update(
        &self,
        status: &str,
        response_sha256: Option<&str>,
        provider_request_id: Option<&str>,
        transport_status: Option<u16>,
        note: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        let changed = connection
            .execute(
                "UPDATE g1_research_pilot_one_shot SET status=?1,updated_at=?2,response_sha256=?3,provider_request_id=?4,transport_status=?5,note=?6 WHERE run_id=?7 AND nonce=?8 AND status='RESERVED'",
                params![
                    status,
                    unix_seconds()?,
                    response_sha256,
                    provider_request_id,
                    transport_status,
                    note,
                    self.run_id,
                    self.nonce,
                ],
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if changed != 1 {
            return Err(Error::from_code("RESEARCH_PILOT_LEDGER_STATE"));
        }
        Ok(())
    }

    fn connection(&self) -> Result<Connection> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        }
        let connection =
            Connection::open(&self.path).map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS g1_research_pilot_one_shot(run_id TEXT PRIMARY KEY,nonce TEXT NOT NULL UNIQUE,request_sha256 TEXT NOT NULL,status TEXT NOT NULL,created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL,response_sha256 TEXT,provider_request_id TEXT,transport_status INTEGER,note TEXT); CREATE TABLE IF NOT EXISTS g1_research_pilot_response_diagnostics(run_id TEXT PRIMARY KEY,nonce TEXT NOT NULL UNIQUE,http_status INTEGER NOT NULL,response_body_sha256 TEXT NOT NULL,response_body_bytes INTEGER NOT NULL,requested_model TEXT NOT NULL,reported_response_model TEXT,model_identity_status TEXT NOT NULL,provider_request_id TEXT,finish_reason TEXT,usage_json TEXT,latency_ms INTEGER);",
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        Ok(connection)
    }
}

pub fn stable_multi_actor_live_ledger_path(frozen_root: &Path) -> Result<PathBuf> {
    let g1_root = frozen_root
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"))?;
    if g1_root.file_name() != Some(OsStr::new("G1")) {
        return Err(Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"));
    }
    Ok(g1_root.join("state").join("g1-multinpc-live-exp01.sqlite"))
}

pub fn stable_multi_actor_exp02_ledger_path(frozen_root: &Path) -> Result<PathBuf> {
    let g1_root = frozen_root
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"))?;
    if g1_root.file_name() != Some(OsStr::new("G1")) {
        return Err(Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"));
    }
    Ok(g1_root.join("state").join("g1-multinpc-live-exp02.sqlite"))
}

pub fn stable_multi_actor_exp03_ledger_path(frozen_root: &Path) -> Result<PathBuf> {
    let g1_root = frozen_root
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"))?;
    if g1_root.file_name() != Some(OsStr::new("G1")) {
        return Err(Error::from_code("RESEARCH_PILOT_FROZEN_ROOT_INVALID"));
    }
    Ok(g1_root.join("state").join("g1-multinpc-live-exp03.sqlite"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiActorLedgerSnapshot {
    pub batch_id: String,
    pub max_calls: u64,
    pub reserved: u64,
    pub response_recorded: u64,
    pub protocol_invalid: u64,
    pub unknown_send: u64,
}

#[derive(Debug, Clone)]
pub struct BoundedMultiActorLedger {
    path: PathBuf,
    batch_id: String,
    max_calls: u64,
}

impl BoundedMultiActorLedger {
    pub fn open(
        path: impl Into<PathBuf>,
        batch_id: impl Into<String>,
        max_calls: u64,
    ) -> Result<Self> {
        if max_calls == 0 {
            return Err(Error::from_code("RESEARCH_PILOT_LIMIT_REACHED"));
        }
        let max_calls_sql = i64::try_from(max_calls)
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LIMIT_REACHED"))?;
        let ledger = Self {
            path: path.into(),
            batch_id: batch_id.into(),
            max_calls,
        };
        let mut connection = ledger.connection()?;
        let transaction = connection
            .transaction()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let foreign_metadata: Option<String> = transaction
            .query_row(
                "SELECT batch_id FROM g1_multinpc_live_meta WHERE batch_id<>?1 LIMIT 1",
                [&ledger.batch_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let foreign_slot: Option<String> = transaction
            .query_row(
                "SELECT batch_id FROM g1_multinpc_live_slots WHERE batch_id<>?1 LIMIT 1",
                [&ledger.batch_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if foreign_metadata.is_some() || foreign_slot.is_some() {
            return Err(Error::from_code("RESEARCH_PILOT_LEDGER_IDENTITY_CONFLICT"));
        }
        let existing: Option<i64> = transaction
            .query_row(
                "SELECT max_calls FROM g1_multinpc_live_meta WHERE batch_id=?1",
                [&ledger.batch_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if let Some(existing_max) = existing {
            if existing_max != max_calls_sql {
                return Err(Error::from_code("RESEARCH_PILOT_LEDGER_CONFLICT"));
            }
        } else {
            let now = unix_seconds()?;
            transaction
                .execute(
                    "INSERT INTO g1_multinpc_live_meta(batch_id,max_calls,created_at) VALUES (?1,?2,?3)",
                    params![ledger.batch_id, max_calls_sql, now],
                )
                .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER_CONFLICT"))?;
        }
        transaction
            .commit()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        Ok(ledger)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_unused(&self) -> Result<bool> {
        let connection = self.connection()?;
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM g1_multinpc_live_slots WHERE batch_id=?1",
                [&self.batch_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        Ok(count == 0)
    }

    pub fn reserve(
        &self,
        step: u64,
        tick: &str,
        actor: &str,
        job_id: &str,
        call_id: &str,
        request_digest: &str,
        provider_request_digest: &str,
    ) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection
            .transaction()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        let count: i64 = transaction
            .query_row(
                "SELECT COUNT(*) FROM g1_multinpc_live_slots WHERE batch_id=?1",
                [&self.batch_id],
                |row| row.get(0),
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if count
            >= i64::try_from(self.max_calls)
                .map_err(|_| Error::from_code("RESEARCH_PILOT_LIMIT_REACHED"))?
        {
            return Err(Error::from_code("RESEARCH_PILOT_LIMIT_REACHED"));
        }
        let step_sql =
            i64::try_from(step).map_err(|_| Error::from_code("RESEARCH_PILOT_LIMIT_REACHED"))?;
        let now = unix_seconds()?;
        transaction
            .execute(
                "INSERT INTO g1_multinpc_live_slots(batch_id,step,tick,actor,job_id,call_id,request_digest,provider_request_digest,state,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'send_reserved',?9,?9)",
                params![
                    self.batch_id,
                    step_sql,
                    tick,
                    actor,
                    job_id,
                    call_id,
                    request_digest,
                    provider_request_digest,
                    now,
                ],
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER_CONFLICT"))?;
        transaction
            .commit()
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))
    }

    pub fn mark_response(
        &self,
        step: u64,
        state: &str,
        response_digest: &str,
        provider_request_id: &str,
        transport_status: u16,
        reported_model: &str,
        model_identity_status: &str,
        response_bytes: usize,
        usage_json: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection()?;
        let step_sql =
            i64::try_from(step).map_err(|_| Error::from_code("RESEARCH_PILOT_LIMIT_REACHED"))?;
        let changed = connection
            .execute(
                "UPDATE g1_multinpc_live_slots SET state=?1,response_digest=?2,provider_request_id=?3,transport_status=?4,reported_model=?5,model_identity_status=?6,response_bytes=?7,usage_json=?8,updated_at=?9 WHERE batch_id=?10 AND step=?11 AND state='send_reserved'",
                params![
                    state,
                    response_digest,
                    provider_request_id,
                    transport_status,
                    reported_model,
                    model_identity_status,
                    response_bytes as i64,
                    usage_json,
                    unix_seconds()?,
                    self.batch_id,
                    step_sql,
                ],
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if changed != 1 {
            return Err(Error::from_code("RESEARCH_PILOT_LEDGER_STATE"));
        }
        Ok(())
    }

    pub fn mark_unknown(&self, step: u64, note: &str) -> Result<()> {
        let connection = self.connection()?;
        let step_sql =
            i64::try_from(step).map_err(|_| Error::from_code("RESEARCH_PILOT_LIMIT_REACHED"))?;
        let changed = connection
            .execute(
                "UPDATE g1_multinpc_live_slots SET state='unknown_send',note=?1,updated_at=?2 WHERE batch_id=?3 AND step=?4 AND state='send_reserved'",
                params![note, unix_seconds()?, self.batch_id, step_sql],
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        if changed != 1 {
            return Err(Error::from_code("RESEARCH_PILOT_LEDGER_STATE"));
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Result<MultiActorLedgerSnapshot> {
        let connection = self.connection()?;
        let counts = |state: &str| -> Result<u64> {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM g1_multinpc_live_slots WHERE batch_id=?1 AND state=?2",
                    params![self.batch_id, state],
                    |row| row.get(0),
                )
                .map(|value: i64| value as u64)
                .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))
        };
        Ok(MultiActorLedgerSnapshot {
            batch_id: self.batch_id.clone(),
            max_calls: self.max_calls,
            reserved: counts("send_reserved")?,
            response_recorded: counts("response_recorded")?,
            protocol_invalid: counts("response_received_protocol_invalid")?,
            unknown_send: counts("unknown_send")?,
        })
    }

    fn connection(&self) -> Result<Connection> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        }
        let connection =
            Connection::open(&self.path).map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS g1_multinpc_live_meta(batch_id TEXT PRIMARY KEY,max_calls INTEGER NOT NULL,created_at INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS g1_multinpc_live_slots(batch_id TEXT NOT NULL,step INTEGER NOT NULL,tick TEXT NOT NULL,actor TEXT NOT NULL,job_id TEXT NOT NULL,call_id TEXT NOT NULL,request_digest TEXT NOT NULL,provider_request_digest TEXT NOT NULL,state TEXT NOT NULL,response_digest TEXT,provider_request_id TEXT,transport_status INTEGER,reported_model TEXT,model_identity_status TEXT,response_bytes INTEGER,usage_json TEXT,note TEXT,created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL,PRIMARY KEY(batch_id,step));",
            )
            .map_err(|_| Error::from_code("RESEARCH_PILOT_LEDGER"))?;
        Ok(connection)
    }
}

fn unix_seconds() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
        .map_err(|_| Error::from_code("RESEARCH_PILOT_CLOCK"))
}

#[cfg(test)]
mod tests {
    use super::{
        BoundedMultiActorLedger, OneShotLedger, WorkBuddyConfig, parse_netstat_listeners,
        select_model, stable_ledger_path, stable_multi_actor_exp02_ledger_path,
        stable_multi_actor_exp03_ledger_path,
    };
    use std::path::PathBuf;

    #[test]
    fn model_priority_is_stable() {
        let ids = vec!["cn:hy4flash".into(), "cn:deepseek-v4.1-flash".into()];
        assert_eq!(
            select_model(&ids).as_deref(),
            Some("cn:deepseek-v4.1-flash")
        );
    }

    #[test]
    fn ledger_rejects_second_reservation() {
        let path = std::env::temp_dir().join(format!(
            "realworld-research-pilot-ledger-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let ledger = OneShotLedger::new(&path, "run", "nonce");
        ledger.reserve("sha256:request").expect("first reserve");
        assert_eq!(
            ledger.reserve("sha256:request").unwrap_err().code(),
            "RESEARCH_PILOT_ONE_SHOT_CONSUMED"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ledger_path_is_anchored_to_the_g1_root() {
        let frozen_root = PathBuf::from("r1/G1/source/wp4a-fixed-candidate/core");
        assert_eq!(
            stable_ledger_path(&frozen_root).expect("stable ledger path"),
            PathBuf::from("r1/G1/state/g1-s1-real-pilot.sqlite")
        );
    }

    #[test]
    fn exp03_ledger_path_is_distinct_from_consumed_exp02_path() {
        let frozen_root = PathBuf::from("r1/G1/source/wp4a-fixed-candidate/core");
        let exp02 = stable_multi_actor_exp02_ledger_path(&frozen_root).expect("exp02 path");
        let exp03 = stable_multi_actor_exp03_ledger_path(&frozen_root).expect("exp03 path");
        assert!(exp02.ends_with("state/g1-multinpc-live-exp02.sqlite"));
        assert!(exp03.ends_with("state/g1-multinpc-live-exp03.sqlite"));
        assert_ne!(exp02, exp03);
    }

    #[test]
    fn bounded_multi_actor_ledger_rejects_foreign_batch_identity() {
        let path = std::env::temp_dir().join(format!(
            "realworld-multinpc-identity-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let exp02 = BoundedMultiActorLedger::open(&path, "G1-MULTINPC-LIVE-EXP02", 10)
            .expect("seed exp02 ledger identity");
        assert!(exp02.is_unused().expect("exp02 unused"));
        let error = BoundedMultiActorLedger::open(&path, "G1-MULTINPC-LIVE-EXP03", 10)
            .expect_err("foreign batch must be rejected");
        assert_eq!(error.code(), "RESEARCH_PILOT_LEDGER_IDENTITY_CONFLICT");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn prior_ledger_state_is_read_without_creating_a_missing_database() {
        let path = std::env::temp_dir().join(format!(
            "realworld-research-pilot-prior-state-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let ledger = OneShotLedger::new(&path, "run", "nonce");
        assert!(ledger.prior_state().expect("prior state").is_none());
        assert!(!path.exists());
    }

    #[test]
    fn new_run_does_not_mutate_prior_run_one() {
        let path = std::env::temp_dir().join(format!(
            "realworld-research-pilot-run-transition-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let run_one = OneShotLedger::new(&path, "G1-S1-REAL-PILOT-01", "g1-s1-real-pilot-01");
        run_one
            .reserve("sha256:run-one-request")
            .expect("run one reserve");
        run_one
            .mark_unknown("MODEL_ID_MISMATCH")
            .expect("run one terminal state");

        let run_two = OneShotLedger::new(&path, "G1-S1-REAL-PILOT-02", "g1-s1-real-pilot-02");
        assert!(
            run_two
                .prior_state()
                .expect("run two prior state")
                .is_none()
        );
        run_two
            .reserve("sha256:run-two-request")
            .expect("run two reserve");

        assert_eq!(
            run_one.snapshot().expect("run one snapshot").status,
            "UNKNOWN_SEND"
        );
        assert_eq!(
            run_two.snapshot().expect("run two snapshot").status,
            "RESERVED"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn listener_parser_records_wildcard_and_pid_without_treating_it_as_localhost() {
        let audit = parse_netstat_listeners(
            "TCP    0.0.0.0:7863           0.0.0.0:0              LISTENING       30740\n",
            7863,
        )
        .expect("listener audit");
        assert!(audit.wildcard_listener);
        assert_eq!(audit.listeners[0].pid, 30_740);
        assert_eq!(audit.listeners[0].local_address, "0.0.0.0:7863");
    }

    #[test]
    fn explicit_credential_file_is_trimmed_and_resolved_without_logging_value() {
        let path = std::env::temp_dir().join(format!(
            "realworld-c5r-credential-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::write(&path, "  real-test-credential\r\n").expect("write credential fixture");
        let config = WorkBuddyConfig {
            listen: "127.0.0.1:7863".into(),
            api_key: String::new(),
        };
        assert_eq!(
            config
                .resolve_credential_from_file(&path)
                .expect("resolve credential file"),
            "real-test-credential"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn placeholder_credential_is_rejected_before_transport() {
        let path = std::env::temp_dir().join(format!(
            "realworld-c5r-placeholder-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::write(&path, "YOUR_API_KEY").expect("write placeholder fixture");
        let config = WorkBuddyConfig {
            listen: "127.0.0.1:7863".into(),
            api_key: String::new(),
        };
        assert_eq!(
            config
                .resolve_credential_from_file(&path)
                .expect_err("placeholder must stop before transport")
                .code(),
            "RESEARCH_PILOT_CREDENTIAL_PLACEHOLDER"
        );
        let _ = std::fs::remove_file(path);
    }
}
