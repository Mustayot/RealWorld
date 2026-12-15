//! Product-facing model wire helpers.
//!
//! The authority keeps the complete research envelope.  This module only
//! prepares the provider-facing representation: audit witnesses stay bound to
//! the envelope, while redundant transport encodings and per-call metadata do
//! not consume the model's reusable prefix.

use crate::research_domain::ResearchRole;
use crate::{Error, ModelRequest, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

pub(crate) const PRODUCT_MODEL_WIRE_SCHEMA: &str = "realworld-demo.model-context/2";
const PRODUCT_HISTORY_WIRE_SCHEMA: &str = "realworld-demo.authorized-history/2";

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProductPromptLayout {
    #[default]
    OrderedRoles,
    UserMessages,
}

impl ProductPromptLayout {
    fn apply(self, body: &mut Value) -> Result<()> {
        if let Self::OrderedRoles = self {
            return Ok(());
        }
        let cache_key = body["prompt_cache_key"]
            .as_str()
            .and_then(|key| key.strip_prefix("rw1-"))
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
        body["prompt_cache_key"] = json!(format!("rw1-user-{cache_key}"));
        let messages = body["messages"]
            .as_array_mut()
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
        for message in messages {
            if message["role"] == "system" {
                message["role"] = json!("user");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ProductProviderWire<'a> {
    pub model: &'a str,
    pub layout: ProductPromptLayout,
    pub chat_extensions: bool,
    pub actor_json_object: bool,
    pub player_cause_only_v2: bool,
    pub player_bound_action_v3: bool,
    pub protocol: crate::provider::ProviderProtocol,
    pub chat_parameters: crate::provider::ChatParameterPolicy,
}

/// Finish the product request before its exact bytes are reserved and authorized.
pub(crate) fn finalize_product_provider_request(
    request: ModelRequest,
    max_tokens: u32,
    wire: ProductProviderWire<'_>,
) -> Result<ModelRequest> {
    let mut body = crate::wire::parse_json_persisted(&request.body)?;
    body["max_tokens"] = json!(max_tokens);
    body["temperature"] = json!(0);
    wire.layout.apply(&mut body)?;
    if wire.actor_json_object && matches!(request.role, ResearchRole::ActorIntent) {
        if wire.protocol != crate::provider::ProviderProtocol::ChatCompletions {
            return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
        }
        body["response_format"] = json!({"type": "json_object"});
    }
    if wire.chat_extensions {
        body["thinking"] = json!({"type": "disabled"});
    } else {
        body.as_object_mut()
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?
            .remove("prompt_cache_key");
    }
    if wire.chat_parameters != crate::provider::ChatParameterPolicy::default() {
        if wire.chat_extensions
            || wire.protocol != crate::provider::ProviderProtocol::ChatCompletions
        {
            return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
        }
        let object = body
            .as_object_mut()
            .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
        if wire.chat_parameters.omit_temperature {
            object.remove("temperature");
        }
        if wire.chat_parameters.max_completion_tokens {
            let limit = object
                .remove("max_tokens")
                .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
            object.insert("max_completion_tokens".to_owned(), limit);
        }
    }
    if wire.protocol == crate::provider::ProviderProtocol::OpenAiResponses {
        if wire.chat_extensions {
            return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
        }
        body = json!({
            "model": body["model"],
            "input": body["messages"],
            "max_output_tokens": body["max_tokens"],
            "stream": false,
            "store": false,
        });
    }
    if wire.protocol == crate::provider::ProviderProtocol::AnthropicMessages {
        if wire.chat_extensions {
            return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
        }
        body = anthropic_product_body(&body)?;
    }
    if wire.protocol == crate::provider::ProviderProtocol::GeminiGenerateContent {
        if wire.chat_extensions {
            return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
        }
        body = gemini_product_body(&body)?;
    }
    let bytes = canonical_json(&body)?;
    if bytes.len() > 128 * 1024 {
        return Err(Error::new("PRODUCT_CONTEXT_LIMIT"));
    }
    ModelRequest::new(
        &request.request_id,
        &request.job_id,
        request.role,
        &request.model,
        bytes,
    )
}

/// Messages has a separate system prefix. Never reorder an interleaved role.
fn anthropic_product_body(body: &Value) -> Result<Value> {
    let invalid = || Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID");
    let mut system = Vec::new();
    let mut messages = Vec::new();
    for message in body["messages"].as_array().ok_or_else(invalid)? {
        match message["role"].as_str() {
            Some("system") if messages.is_empty() => {
                system.push(json!({"type":"text","text":message["content"]}));
            }
            Some("user") => messages.push(message.clone()),
            _ => return Err(invalid()),
        }
    }
    if messages.is_empty() {
        return Err(invalid());
    }
    let mut native = json!({
        "model": body["model"],
        "messages": messages,
        "max_tokens": body["max_tokens"],
        "stream": false,
    });
    if !system.is_empty() {
        native["system"] = json!(system);
    }
    Ok(native)
}

/// Preserve the system prefix and ordered task text as native text parts.
fn gemini_product_body(body: &Value) -> Result<Value> {
    let invalid = || Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID");
    let mut system = Vec::new();
    let mut user = Vec::new();
    for message in body["messages"].as_array().ok_or_else(invalid)? {
        let part = json!({"text":message["content"]});
        match message["role"].as_str() {
            Some("system") if user.is_empty() => system.push(part),
            Some("user") => user.push(part),
            _ => return Err(invalid()),
        }
    }
    if user.is_empty() {
        return Err(invalid());
    }
    let mut native = json!({
        "contents": [{"role":"user","parts":user}],
        "generationConfig": {
            "candidateCount": 1,
            "maxOutputTokens": body["max_tokens"],
        },
    });
    if !system.is_empty() {
        native["systemInstruction"] = json!({"parts":system});
    }
    Ok(native)
}

/// Remove the persisted UTF-8 witness from a model-facing copy of a research
/// envelope.  The original envelope remains untouched in ResearchHost and is
/// still verified against its digest at the authority boundary.
pub(crate) fn compact_research_envelope_for_model(envelope: &mut Value) -> Result<()> {
    let context = envelope
        .get_mut("context")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let final_input = context
        .remove("final_input")
        .and_then(|value| value.as_array().cloned())
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let final_input_bytes = final_input
        .iter()
        .map(|value| {
            value
                .as_u64()
                .filter(|byte| *byte <= u8::MAX as u64)
                .map(|byte| byte as u8)
                .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))
        })
        .collect::<Result<Vec<_>>>()?;
    if final_input_bytes.is_empty() {
        return Err(Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"));
    }
    context.insert(
        "final_input_ref".into(),
        json!({
            "encoding": "canonical-json",
            "bytes": final_input_bytes.len(),
            "sha256": format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&final_input_bytes))),
            "omitted_redundant_numeric_array": true,
        }),
    );
    Ok(())
}

fn is_stable_projection_fact(fact: &Value) -> bool {
    matches!(
        fact.get("kind").and_then(Value::as_str),
        Some(
            "product_public_topology"
                | "product_public_identity"
                | "product_public_identities"
                | "product_public_item_definition"
                | "product_public_item_definitions"
                | "product_public_rule"
                | "product_public_rules"
        )
    )
}

fn projection_fact_key(fact: &Value) -> String {
    for field in ["fact_id", "id", "key"] {
        if let Some(value) = fact.get(field).and_then(Value::as_str) {
            if !value.is_empty() {
                return format!("{field}:{value}");
            }
        }
    }
    if let (Some(subject), Some(predicate)) = (
        fact.get("subject_ref").and_then(Value::as_str),
        fact.get("predicate").and_then(Value::as_str),
    ) {
        return format!("{subject}\0{predicate}");
    }
    format!(
        "digest:sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(canonical_json(fact).unwrap_or_default()))
    )
}

fn stable_projection_source(source: &Value) -> Result<Option<Value>> {
    let Some(payload) = source.get("payload").and_then(Value::as_object) else {
        return Ok(None);
    };
    let Some(world_facts) = payload.get("world_facts").and_then(Value::as_array) else {
        return Ok(None);
    };
    let stable_facts = world_facts
        .iter()
        .filter(|fact| is_stable_projection_fact(fact))
        .cloned()
        .collect::<Vec<_>>();
    if stable_facts.is_empty() {
        return Ok(None);
    }
    Ok(Some(json!({
        "qualified_id": source.get("qualified_id").cloned().unwrap_or(Value::Null),
        "local_id": source.get("local_id").cloned().unwrap_or(Value::Null),
        "kind": "persisted_open_projection",
        "read_scope": source.get("read_scope").cloned().unwrap_or(Value::Null),
        "content_scope": source.get("content_scope").cloned().unwrap_or(Value::Null),
        "payload": {
            "schema": payload.get("schema").cloned().unwrap_or(Value::Null),
            "actor": payload.get("actor").cloned().unwrap_or(Value::Null),
            "world_facts": stable_facts,
        },
    })))
}

fn projection_dynamic_entries(source: &Value) -> Result<Vec<(String, Value)>> {
    let Some(payload) = source.get("payload").and_then(Value::as_object) else {
        return Ok(Vec::new());
    };
    let Some(world_facts) = payload.get("world_facts").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for fact in world_facts {
        if is_stable_projection_fact(fact) {
            continue;
        }
        let kind = fact
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("world_fact");
        let nested = fact
            .get("material")
            .and_then(|material| material.get("facts"))
            .and_then(Value::as_array)
            .or_else(|| fact.get("facts").and_then(Value::as_array));
        if let Some(facts) = nested {
            for nested_fact in facts {
                entries.push((
                    format!("{kind}\0{}", projection_fact_key(nested_fact)),
                    json!({"kind": kind, "fact": nested_fact}),
                ));
            }
        } else {
            entries.push((
                format!("{kind}\0{}", projection_fact_key(fact)),
                fact.clone(),
            ));
        }
    }
    Ok(entries)
}

fn projection_delta_record(
    source: &Value,
    fact_key: &str,
    change: &str,
    fact: Value,
) -> Result<Vec<u8>> {
    let payload = source.get("payload").and_then(Value::as_object);
    let record = json!({
        "record_type": "authorized_world_delta",
        "qualified_id": source.get("qualified_id").cloned().unwrap_or(Value::Null),
        "local_id": source.get("local_id").cloned().unwrap_or(Value::Null),
        "kind": source.get("kind").cloned().unwrap_or(Value::Null),
        "read_scope": source.get("read_scope").cloned().unwrap_or(Value::Null),
        "content_scope": source.get("content_scope").cloned().unwrap_or(Value::Null),
        "payload": {
            "schema": payload.and_then(|value| value.get("schema")).cloned().unwrap_or(Value::Null),
            "actor": payload.and_then(|value| value.get("actor")).cloned().unwrap_or(Value::Null),
            "fact_key": fact_key,
            "change": change,
            "fact": fact,
        },
    });
    canonical_json(&record)
}

fn strip_projection_audit_fields(payload: &mut Value) {
    if let Some(object) = payload.as_object_mut() {
        for field in ["open_head", "projection_digest", "source_provenance"] {
            object.remove(field);
        }
    }
}

/// Build the stable prefix that is safe to reuse for one role/principal.
/// Dynamic projection, request, head, and receipt material deliberately stays
/// in the user envelope after this message.  Stable public projection facts
/// are extracted from the persisted projection instead of being replayed in
/// every history batch.
pub(crate) fn stable_prefix_content(envelope: &Value, role: ResearchRole) -> Result<String> {
    let context = envelope
        .get("context")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let principal = context
        .get("principal")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let sources = context
        .get("visible_sources")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let mut stable_sources = Vec::new();
    let mut stable_projection_digests = BTreeSet::new();
    for source in sources {
        match source.get("kind").and_then(Value::as_str) {
            Some("pack_rule") => stable_sources.push(source.clone()),
            Some("persisted_open_projection") => {
                if let Some(stable_source) = stable_projection_source(source)? {
                    let digest = format!(
                        "sha256:{:x}",
                        base16ct::HexDisplay(&Sha256::digest(canonical_json(
                            &stable_source["payload"]["world_facts"]
                        )?))
                    );
                    if stable_projection_digests.insert(digest) {
                        stable_sources.push(stable_source);
                    }
                }
            }
            _ => {}
        }
    }
    stable_sources.sort_by(|left, right| {
        left.get("qualified_id")
            .and_then(Value::as_str)
            .cmp(&right.get("qualified_id").and_then(Value::as_str))
    });
    let stable = json!([
        {
            "wire_schema": PRODUCT_MODEL_WIRE_SCHEMA,
            "section": "stable_context",
            "role": role.as_str(),
            "principal": principal,
            "instruction": "The following role-scoped world rules and identity material are stable context. They are sent once; do not look for a second copy in the dynamic state or history."
        },
        {
            "section": "stable_sources",
            "sources": stable_sources,
        },
    ]);
    String::from_utf8(canonical_json(&stable)?).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

#[derive(Debug, Clone)]
struct ProductHistoryStream {
    authorization_scope: BTreeMap<String, String>,
    pending_records: Vec<Vec<u8>>,
    immutable_batches: Vec<Vec<u8>>,
    record_keys: BTreeSet<String>,
    projection_facts: BTreeMap<String, Vec<u8>>,
    projection_fact_keys: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone)]
struct ProductHistorySnapshot {
    header: Vec<u8>,
    records: Vec<Vec<u8>>,
}

impl ProductHistoryStream {
    fn new() -> Self {
        Self {
            authorization_scope: BTreeMap::new(),
            pending_records: Vec::new(),
            immutable_batches: Vec::new(),
            record_keys: BTreeSet::new(),
            projection_facts: BTreeMap::new(),
            projection_fact_keys: BTreeMap::new(),
        }
    }

    fn reset(&mut self) {
        self.authorization_scope.clear();
        self.pending_records.clear();
        self.immutable_batches.clear();
        self.record_keys.clear();
        self.projection_facts.clear();
        self.projection_fact_keys.clear();
    }

    fn update_authorization_scope(&mut self, current: &BTreeMap<String, String>) {
        // A source changing kind/scope is a new local context cycle. A source
        // disappearing from the current observation window is not, by itself,
        // a revocation: product views are intentionally bounded and old
        // receipt-backed records remain authorized history. Newly authorized
        // sources are appended normally. Explicit correction/revocation
        // sources can still change the stored scope marker and force a reset.
        if self.authorization_scope.iter().any(|(id, scope)| {
            current
                .get(id)
                .is_some_and(|current_scope| current_scope != scope)
        }) {
            self.reset();
        }
        self.authorization_scope.extend(current.clone());
    }

    fn append(&mut self, record_key: String, record: Vec<u8>) {
        if self.record_keys.insert(record_key) {
            self.pending_records.push(record);
        }
    }

    fn append_projection_delta(&mut self, source: &Value) -> Result<()> {
        let source_id = source_scope(source)?.0;
        let entries = projection_dynamic_entries(source)?;
        let mut current_keys = BTreeSet::new();
        for (fact_key, fact) in entries {
            let scoped_key = format!("{source_id}\0{fact_key}");
            let fact_bytes = canonical_json(&fact)?;
            current_keys.insert(scoped_key.clone());
            if self
                .projection_facts
                .get(&scoped_key)
                .is_some_and(|previous| previous == &fact_bytes)
            {
                continue;
            }
            let change = if self.projection_facts.contains_key(&scoped_key) {
                "updated"
            } else {
                "added"
            };
            let record = projection_delta_record(source, &fact_key, change, fact)?;
            let record_digest = format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(&record))
            );
            self.append(
                format!("projection\0{source_id}\0{fact_key}\0{record_digest}"),
                record,
            );
            self.projection_facts.insert(scoped_key, fact_bytes);
        }

        let previous_keys = self
            .projection_fact_keys
            .get(&source_id)
            .cloned()
            .unwrap_or_default();
        for scoped_key in previous_keys.difference(&current_keys) {
            let Some(previous_bytes) = self.projection_facts.remove(scoped_key) else {
                continue;
            };
            let fact = serde_json::from_slice::<Value>(&previous_bytes)
                .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
            let fact_key = scoped_key
                .strip_prefix(&format!("{source_id}\0"))
                .unwrap_or(scoped_key);
            let record = projection_delta_record(source, fact_key, "retracted", fact)?;
            let record_digest = format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(&record))
            );
            self.append(
                format!("projection\0{source_id}\0{fact_key}\0{record_digest}"),
                record,
            );
        }
        self.projection_fact_keys.insert(source_id, current_keys);
        Ok(())
    }

    fn snapshot(&mut self) -> Result<ProductHistorySnapshot> {
        // A batch is sealed once it has appeared in a provider request.  New
        // records become a new message rather than rewriting the prior one.
        // This preserves the exact provider-wire prefix while keeping the
        // message count bounded for long-running worlds.
        if !self.pending_records.is_empty() {
            let mut batch = Vec::new();
            for (index, record) in self.pending_records.drain(..).enumerate() {
                if index > 0 {
                    batch.push(b'\n');
                }
                batch.extend_from_slice(&record);
            }
            self.immutable_batches.push(batch);
        }
        let header = canonical_json(&json!({
            "wire_schema": PRODUCT_HISTORY_WIRE_SCHEMA,
            "section": "authorized_history",
        }))?;
        Ok(ProductHistorySnapshot {
            header,
            records: self.immutable_batches.clone(),
        })
    }
}

fn product_history_registry() -> &'static Mutex<HashMap<String, ProductHistoryStream>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, ProductHistoryStream>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn stream_session_id(job_id: &str) -> String {
    for (index, _) in job_id.match_indices('-') {
        let suffix = &job_id[index + 1..];
        if let Some(sequence) = suffix
            .strip_prefix('r')
            .or_else(|| suffix.strip_prefix('s'))
        {
            let number = sequence.split('-').next().unwrap_or_default();
            if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) {
                return job_id[..index].to_owned();
            }
        }
    }
    job_id.to_owned()
}

fn history_stream_key(
    envelope: &Value,
    role: ResearchRole,
    principal: &str,
    stable_prefix: &str,
) -> Result<String> {
    let context = envelope
        .get("context")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let head = context
        .get("head")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let world_id = head
        .get("world_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let branch_id = head
        .get("branch_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let job_id = envelope
        .get("job_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    Ok(format!(
        "{}\0{}\0{}\0{}\0{}\0{:x}",
        world_id,
        branch_id,
        principal,
        role.as_str(),
        stream_session_id(job_id),
        base16ct::HexDisplay(&Sha256::digest(stable_prefix.as_bytes()))
    ))
}

fn source_scope(source: &Value) -> Result<(String, String)> {
    let qualified_id = source
        .get("qualified_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let scope = format!(
        "{}\0{}\0{}",
        source
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        source
            .get("read_scope")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        source
            .get("content_scope")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    Ok((qualified_id.to_owned(), scope))
}

fn source_record(source: &Value) -> Result<Option<(String, Vec<u8>)>> {
    let (qualified_id, _) = source_scope(source)?;
    let kind = source.get("kind").and_then(Value::as_str);
    if kind == Some("persisted_open_projection") {
        // Projection facts are split into stable material and semantic
        // deltas by ProductHistoryStream::append_projection_delta.  The
        // projection's value_digest is an audit snapshot digest and must not
        // become a history identity.
        return Ok(None);
    }
    let mut payload = source.get("payload").cloned().unwrap_or(Value::Null);
    if matches!(
        kind,
        Some("scoped_memory" | "scoped_retrieval" | "scoped_fork_retrieval")
    ) {
        strip_projection_audit_fields(&mut payload);
    }
    let (value_digest, record_key) = if kind == Some("scoped_memory") {
        let owner = payload
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let semantic_identity = json!({
            "kind": kind,
            "owner": owner,
            "content_digest": payload.get("content_digest").cloned().unwrap_or(Value::Null),
            "mind_state": payload.get("mind_state").cloned().unwrap_or(Value::Null),
        });
        let digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(canonical_json(&semantic_identity)?))
        );
        (
            digest.clone(),
            format!("source\0scoped_memory\0{owner}\0{digest}"),
        )
    } else if matches!(kind, Some("scoped_retrieval" | "scoped_fork_retrieval")) {
        // A scoped retrieval is an immutable visibility receipt.  Its
        // `open_head` changes whenever the surrounding projection advances,
        // even when the receipt's authorized claims do not.  Keep the full
        // envelope and authority proof in the local audit record, but make
        // the model-visible history identity depend on the stable claims so
        // the same observation is not appended once per projection refresh.
        let semantic_identity = json!({
            "qualified_id": qualified_id,
            "local_id": source.get("local_id").cloned().unwrap_or(Value::Null),
            "kind": kind,
            "read_scope": source.get("read_scope").cloned().unwrap_or(Value::Null),
            "content_scope": source.get("content_scope").cloned().unwrap_or(Value::Null),
            "payload": payload.clone(),
        });
        let digest = format!(
            "sha256:{:x}",
            base16ct::HexDisplay(&Sha256::digest(canonical_json(&semantic_identity)?))
        );
        (
            digest.clone(),
            format!(
                "source\0{}\0{}\0{}",
                kind.unwrap_or_default(),
                qualified_id,
                digest
            ),
        )
    } else {
        let digest = source
            .get("value_digest")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                canonical_json(source)
                    .map(|bytes| {
                        format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)))
                    })
                    .unwrap_or_else(|_| "sha256:invalid".into())
            });
        (
            digest.clone(),
            format!("source\0{}\0{}", qualified_id, digest),
        )
    };
    let record = json!({
        "record_type": "authorized_source",
        "qualified_id": qualified_id,
        "local_id": source.get("local_id").cloned().unwrap_or(Value::Null),
        "kind": source.get("kind").cloned().unwrap_or(Value::Null),
        "read_scope": source.get("read_scope").cloned().unwrap_or(Value::Null),
        "content_scope": source.get("content_scope").cloned().unwrap_or(Value::Null),
        "value_digest": value_digest,
        "payload": payload,
    });
    let bytes = canonical_json(&record)?;
    Ok(Some((record_key, bytes)))
}

fn experience_record(experience: &Value) -> Result<(String, Vec<u8>)> {
    let bytes = canonical_json(experience)?;
    let memory_id = experience
        .get("memory_id")
        .and_then(Value::as_str)
        .unwrap_or_else(|| "anonymous");
    let digest = format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes)));
    let record = json!({
        "record_type": "authorized_experience",
        "memory_id": memory_id,
        "content_digest": digest,
        "content": experience,
    });
    let record_bytes = canonical_json(&record)?;
    Ok((
        format!("experience\0{}\0{}", memory_id, digest),
        record_bytes,
    ))
}

fn append_history(
    envelope: &Value,
    role: ResearchRole,
    principal: &str,
    stable_prefix: &str,
    actor_state: Option<&Value>,
) -> Result<ProductHistorySnapshot> {
    let sources = envelope
        .get("context")
        .and_then(|context| context.get("visible_sources"))
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let mut authorization_scope = BTreeMap::new();
    for source in sources {
        let (id, scope) = source_scope(source)?;
        authorization_scope.insert(id, scope);
    }
    let key = history_stream_key(envelope, role, principal, stable_prefix)?;
    let registry = product_history_registry();
    let mut streams = registry.lock().map_err(|_| Error::new("STORAGE_ERROR"))?;
    let stream = streams.entry(key).or_insert_with(ProductHistoryStream::new);
    // A bounded selection is a complete head-local manifest. Never let
    // evicted records re-enter via a process-local prefix from an earlier head.
    if actor_state.is_some_and(|s| s["bounded_observations"] == true) {
        stream.reset();
    }
    stream.update_authorization_scope(&authorization_scope);

    let mut ordered_sources = sources
        .iter()
        .filter(|source| source.get("kind").and_then(Value::as_str) != Some("pack_rule"))
        .cloned()
        .collect::<Vec<_>>();
    ordered_sources.sort_by(|left, right| {
        left.get("qualified_id")
            .and_then(Value::as_str)
            .cmp(&right.get("qualified_id").and_then(Value::as_str))
    });
    for source in &ordered_sources {
        if source.get("kind").and_then(Value::as_str) == Some("persisted_open_projection") {
            stream.append_projection_delta(source)?;
        } else if let Some((record_key, record)) = source_record(source)? {
            stream.append(record_key, record);
        }
    }
    if let Some(experiences) = actor_state
        .and_then(|state| state.get("recent_experiences"))
        .and_then(Value::as_array)
    {
        for experience in experiences {
            let (record_key, record) = experience_record(experience)?;
            stream.append(record_key, record);
        }
    }
    stream.snapshot()
}

fn ordered_dynamic_state(actor_state: Option<&Value>) -> Result<String> {
    let fields = [
        "actor_id",
        "current_location",
        "reachable_location_ids",
        "recent_action_results",
        "received_messages",
        "deliveries",
        "historical_receipt_ids",
        "effective_local_rules",
        "scoped_precedents",
        "current_goal",
        "completed_items",
        "unresolved_questions",
        "known_beliefs",
        "known_relationships",
        "strategy",
        "personality",
        "mind_state_version",
        "personal_context",
        "natural_language_input",
        "player_identity",
        "player_intent",
        "ordinary_play",
        "mind_retry_instruction",
    ];
    let ordered = fields
        .iter()
        .filter_map(|field| {
            actor_state
                .and_then(|state| state.get(*field))
                .filter(|value| !value.is_null())
                .map(|value| json!({"name": field, "value": value}))
        })
        .collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&json!({
        "wire_schema": PRODUCT_MODEL_WIRE_SCHEMA,
        "section": "dynamic_state",
        "fields": ordered,
    }))
    .map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    String::from_utf8(bytes).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

fn ordered_current_task(
    envelope: &Value,
    role: ResearchRole,
    principal: &str,
    actor_state: Option<&Value>,
) -> Result<String> {
    let context = envelope
        .get("context")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let sources = context
        .get("visible_sources")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let task = context
        .get("product_mind_task")
        .or_else(|| context.get("decision_task"))
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "role": role.as_str(),
                "actor_id": principal,
                "instruction": "Choose the next authorized decision from the current state."
            })
        });
    let mut refs = Vec::new();
    let mut ref_ids = BTreeSet::new();
    let mut add_source_ref = |source: &Value| {
        let Some(qualified_id) = source.get("qualified_id").and_then(Value::as_str) else {
            return;
        };
        if ref_ids.insert(qualified_id.to_owned()) {
            refs.push(json!({
                "qualified_id": qualified_id,
                "local_id": source.get("local_id").cloned().unwrap_or(Value::Null),
                "kind": source.get("kind").cloned().unwrap_or(Value::Null),
            }));
        }
    };
    // Keep identifiers explicitly required by the current task.  The full
    // authorized source payload is already in the immutable history stream;
    // repeating every visible source ID here made the dynamic suffix grow on
    // every turn without adding model-visible claims.
    for field in [
        "source_refs",
        "evidence_refs",
        "required_source_refs",
        "opportunity_source_refs",
        "current_position_source_ref",
    ] {
        let values = match task.get(field) {
            Some(Value::Array(values)) => values.clone(),
            Some(Value::String(value)) => vec![Value::String(value.clone())],
            _ => Vec::new(),
        };
        for value in values {
            let Some(reference) = value.as_str() else {
                continue;
            };
            if let Some(source) = sources.iter().find(|source| {
                source.get("qualified_id").and_then(Value::as_str) == Some(reference)
                    || source.get("local_id").and_then(Value::as_str) == Some(reference)
            }) {
                add_source_ref(source);
            }
        }
    }
    // Keep a small deterministic tail of current non-rule references so a
    // model can cite a fresh projection/receipt without replaying the entire
    // visible-source index.  Older receipts remain available in history.
    let recent_non_rule_sources = sources
        .iter()
        .filter(|source| source.get("kind").and_then(Value::as_str) != Some("pack_rule"))
        .rev()
        .take(4)
        .collect::<Vec<_>>();
    for source in recent_non_rule_sources.into_iter().rev() {
        add_source_ref(source);
    }
    let mut wrapper = json!({
        "wire_schema": PRODUCT_MODEL_WIRE_SCHEMA,
        "section": "current_task",
        "task": task,
        "authorized_source_refs": refs,
    });
    if let Some(input) = actor_state
        .and_then(|state| state.get("natural_language_input"))
        .filter(|value| !value.is_null())
    {
        wrapper["player_input"] = input.clone();
    }
    let bytes = serde_json::to_vec(&wrapper).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    String::from_utf8(bytes).map_err(|_| Error::new("SERIALIZE_ERROR"))
}

/// Build the ordered provider messages.  The original envelope remains a
/// host-side audit object; it is never reused as the model's user message.
/// Stable rules are in one system message, authorized history is a sequence of
/// immutable append-only batch messages, and the changing state/task are always
/// at the end of the message array.
pub(crate) fn build_ordered_product_messages(
    envelope: &Value,
    model: &str,
    role: ResearchRole,
    contract: &str,
    actor_state: Option<&Value>,
) -> Result<(Vec<Value>, String)> {
    let context = envelope
        .get("context")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let principal = context
        .get("principal")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_RESEARCH_ENVELOPE_INVALID"))?;
    let stable_prefix = stable_prefix_content(envelope, role)?;
    let history = append_history(envelope, role, principal, &stable_prefix, actor_state)?;
    let dynamic = ordered_dynamic_state(actor_state)?;
    let task = ordered_current_task(envelope, role, principal, actor_state)?;
    let cache_key = prompt_cache_key(model, role, contract, &stable_prefix)?;
    let mut messages = vec![
        json!({"role": "system", "content": contract}),
        json!({"role": "system", "content": stable_prefix}),
    ];
    messages.push(json!({
        "role": "system",
        "content": String::from_utf8(history.header).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
    }));
    for record in history.records {
        messages.push(json!({
            "role": "system",
            "content": String::from_utf8(record).map_err(|_| Error::new("SERIALIZE_ERROR"))?,
        }));
    }
    messages.push(json!({"role": "user", "content": dynamic}));
    messages.push(json!({"role": "user", "content": task}));
    Ok((messages, cache_key))
}

pub(crate) fn prompt_cache_key(
    model: &str,
    role: ResearchRole,
    contract: &str,
    stable_prefix: &str,
) -> Result<String> {
    if model.is_empty() || contract.is_empty() || stable_prefix.is_empty() {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    let mut material = Vec::new();
    material.extend_from_slice(b"realworld-prompt-cache/v1\0");
    material.extend_from_slice(model.as_bytes());
    material.push(0);
    material.extend_from_slice(role.as_str().as_bytes());
    material.push(0);
    material.extend_from_slice(contract.as_bytes());
    material.push(0);
    material.extend_from_slice(stable_prefix.as_bytes());
    Ok(format!(
        "rw1-{:x}",
        base16ct::HexDisplay(&Sha256::digest(material))
    ))
}

/// Attach the cache-stable system segment and the provider's explicit cache
/// identity after the role contract has been placed at message index zero.
pub(crate) fn attach_stable_prefix(
    body: &mut Value,
    envelope: &Value,
    model: &str,
    role: ResearchRole,
    contract: &str,
) -> Result<()> {
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?;
    if messages
        .first()
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
        != Some("system")
    {
        return Err(Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"));
    }
    let stable_prefix = stable_prefix_content(envelope, role)?;
    let cache_key = prompt_cache_key(model, role, contract, &stable_prefix)?;
    messages.insert(1, json!({"role": "system", "content": stable_prefix}));
    body.as_object_mut()
        .ok_or_else(|| Error::new("PROVIDER_REQUEST_PROTOCOL_INVALID"))?
        .insert("prompt_cache_key".into(), Value::String(cache_key));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_messages_preserve_ordered_content_and_isolate_cache_key() {
        let standard = json!({
            "model": "fixture:chat",
            "stream": false,
            "prompt_cache_key": "rw1-0123456789abcdef",
            "messages": [
                {"role":"system","content":"contract"},
                {"role":"system","content":"stable prefix"},
                {"role":"system","content":"append-only history"},
                {"role":"user","content":"current state"},
                {"role":"user","content":"current task"}
            ]
        });
        let mut compatible = standard.clone();
        ProductPromptLayout::UserMessages
            .apply(&mut compatible)
            .unwrap();
        for (original, adapted) in standard["messages"]
            .as_array()
            .unwrap()
            .iter()
            .zip(compatible["messages"].as_array().unwrap())
        {
            assert_eq!(adapted["role"], "user");
            assert_eq!(adapted["content"], original["content"]);
        }
        assert_eq!(compatible["messages"].as_array().unwrap().len(), 5);
        assert_ne!(compatible["prompt_cache_key"], standard["prompt_cache_key"]);
        assert_eq!(compatible["model"], standard["model"]);
        assert_eq!(compatible["stream"], standard["stream"]);
        let mut default = standard.clone();
        ProductPromptLayout::default().apply(&mut default).unwrap();
        assert_eq!(default, standard);
    }

    fn envelope(final_input: Value, request_id: &str, head_seq: &str, principal: &str) -> Value {
        json!({
            "protocol_version": "research.protocol/1",
            "role": "ActorIntent",
            "job_id": format!("job-{request_id}"),
            "context": {
                "version": "research.context/1",
                "request_id": request_id,
                "role": "ActorIntent",
                "principal": principal,
                "head": {"world_id":"world","branch_id":"branch","record_seq":head_seq},
                "visible_sources": [
                    {"qualified_id":"world/branch/rule-a","kind":"pack_rule","payload":{"text":"A stable rule"}},
                    {"qualified_id":"world/branch/projection","kind":"projection","payload":{"record_seq":head_seq}}
                ],
                "context_digest": format!("sha256:{request_id}"),
                "final_input": final_input
            }
        })
    }

    #[test]
    fn oversized_mandatory_profile_cannot_cross_the_final_wire_budget() {
        let body = canonical_json(&json!({
            "model":"fixture","messages":[{"role":"user","content":"x".repeat(128*1024)}]
        }))
        .unwrap();
        let request =
            ModelRequest::new("request", "job", ResearchRole::ActorIntent, "fixture", body)
                .unwrap();
        let wire = ProductProviderWire {
            model: "fixture",
            layout: ProductPromptLayout::default(),
            chat_extensions: false,
            actor_json_object: false,
            player_cause_only_v2: false,
            player_bound_action_v3: false,
            protocol: crate::provider::ProviderProtocol::ChatCompletions,
            chat_parameters: Default::default(),
        };
        assert_eq!(
            finalize_product_provider_request(request, 64, wire)
                .unwrap_err()
                .code(),
            "PRODUCT_CONTEXT_LIMIT"
        );
    }

    #[test]
    fn compaction_removes_numeric_witness_but_keeps_exact_audit_reference() {
        let original = b"{\"stable\":true}".to_vec();
        let mut value = envelope(
            Value::Array(original.iter().copied().map(|byte| json!(byte)).collect()),
            "request-a",
            "1",
            "npc-a",
        );
        compact_research_envelope_for_model(&mut value).unwrap();
        let context = &value["context"];
        assert!(context.get("final_input").is_none());
        assert_eq!(context["final_input_ref"]["bytes"], original.len());
        assert_eq!(
            context["final_input_ref"]["sha256"],
            format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(&original))
            )
        );
    }

    #[test]
    fn stable_prefix_and_key_ignore_per_call_metadata() {
        let a = envelope(json!([1]), "request-a", "1", "npc-a");
        let b = envelope(json!([2]), "request-b", "2", "npc-a");
        let prefix_a = stable_prefix_content(&a, ResearchRole::ActorIntent).unwrap();
        let prefix_b = stable_prefix_content(&b, ResearchRole::ActorIntent).unwrap();
        assert_eq!(prefix_a, prefix_b);
        assert_eq!(
            prompt_cache_key("model", ResearchRole::ActorIntent, "contract", &prefix_a).unwrap(),
            prompt_cache_key("model", ResearchRole::ActorIntent, "contract", &prefix_b).unwrap()
        );
        assert!(!prefix_a.contains("request-a"));
        assert!(!prefix_a.contains("record_seq"));
    }

    #[test]
    fn ordered_mind_history_keeps_separate_product_sessions_isolated() {
        let mut first = envelope(json!([1]), "mind-history-isolation-first", "1", "npc-a");
        first["job_id"] = json!("product-mind-product-session-isolation-a-s0-npc-a");
        first["context"]["visible_sources"] = json!([{
            "qualified_id": "world/branch/isolation-receipt",
            "local_id": "isolation-receipt",
            "kind": "scoped_retrieval",
            "read_scope": "actor:npc-a",
            "content_scope": "actor:npc-a",
            "value_digest": "sha256:receipt-a",
            "payload": {"content":"only-in-isolation-session-a"}
        }]);
        let prompts = |envelope: &Value| {
            build_ordered_product_messages(
                envelope,
                "model",
                ResearchRole::MindInterpreter,
                "contract",
                None,
            )
            .unwrap()
            .0
            .iter()
            .map(|v| v["content"].as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n")
        };
        let marker = "only-in-isolation-session-a";
        assert!(prompts(&first).contains(marker));

        let mut later = first.clone();
        later["job_id"] = json!("product-mind-product-session-isolation-a-s1-npc-a");
        later["context"]["visible_sources"] = json!([]);
        assert!(prompts(&later).contains(marker));

        later["job_id"] = json!("product-mind-product-session-isolation-b-s0-npc-a");
        assert!(!prompts(&later).contains(marker));
    }

    #[test]
    fn stable_prefix_keeps_private_material_role_scoped() {
        let mut a = envelope(json!([1]), "request-a", "1", "npc-a");
        a["context"]["visible_sources"] = json!([
            {"qualified_id":"world/branch/private-a","kind":"pack_rule","content_scope":"actor:npc-a","payload":{"secret":"a"}}
        ]);
        let mut b = envelope(json!([1]), "request-b", "1", "npc-b");
        b["context"]["visible_sources"] = json!([
            {"qualified_id":"world/branch/private-b","kind":"pack_rule","content_scope":"actor:npc-b","payload":{"secret":"b"}}
        ]);
        let prefix_a = stable_prefix_content(&a, ResearchRole::ActorIntent).unwrap();
        let prefix_b = stable_prefix_content(&b, ResearchRole::ActorIntent).unwrap();
        assert!(prefix_a.contains("private-a"));
        assert!(!prefix_a.contains("private-b"));
        assert!(prefix_b.contains("private-b"));
        assert!(!prefix_b.contains("private-a"));
    }

    #[test]
    fn ordered_product_messages_remove_audit_fields_and_do_not_repeat_stable_rules() {
        let mut value = envelope(json!([1, 2, 3]), "request-ordered-a", "1", "npc-a");
        value["job_id"] = json!("product-session-ordered-a-r0-s0-npc-a");
        value["context"]["visible_sources"] = json!([
            {"qualified_id":"world/branch/rule-a","local_id":"rule-a","kind":"pack_rule","read_scope":"public","content_scope":"public","payload":{"text":"stable rule"}},
            {"qualified_id":"world/branch/projection","local_id":"projection","kind":"persisted_open_projection","read_scope":"public","content_scope":"public","value_digest":"sha256:projection-1","payload":{"fact":"one"}},
            {"qualified_id":"world/branch/receipt-a","local_id":"receipt-a","kind":"scoped_retrieval","read_scope":"actor:npc-a","content_scope":"actor:npc-a","value_digest":"sha256:receipt-1","payload":{"claim":"authorized"}}
        ]);
        value["context"]["decision_task"] =
            json!({"kind":"actor_decision","source_refs":["world/branch/projection"]});
        let state = json!({
            "actor_id":"npc-a",
            "current_location":"loc-commons",
            "current_goal":"check the register",
            "known_beliefs":["one"],
            "recent_experiences":[{"event_id":"open-event-1"}],
            "actor_private_profile":{"secret":"must stay in stable source"}
        });
        let (messages, _) = build_ordered_product_messages(
            &value,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            Some(&state),
        )
        .unwrap();
        assert!(messages.iter().filter(|m| m["role"] == "system").count() >= 4);
        assert_eq!(
            messages.last().and_then(|m| m["role"].as_str()),
            Some("user")
        );
        let stable = messages[1]["content"].as_str().unwrap();
        let history = messages
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap())
            .collect::<Vec<_>>();
        let dynamic = messages
            .iter()
            .find(|message| {
                message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("\"section\":\"dynamic_state\""))
            })
            .and_then(|message| message["content"].as_str())
            .unwrap();
        let task = messages
            .iter()
            .find(|message| {
                message["content"]
                    .as_str()
                    .is_some_and(|content| content.contains("\"section\":\"current_task\""))
            })
            .and_then(|message| message["content"].as_str())
            .unwrap();
        assert!(stable.contains("stable rule"));
        assert!(!dynamic.contains("stable rule"));
        assert!(
            history
                .iter()
                .all(|content| !content.contains("stable rule"))
        );
        for audit_only in [
            "context_digest",
            "final_input_ref",
            "request-ordered-a",
            "product-session-ordered-a-r0-s0-npc-a",
            "visible_sources",
        ] {
            assert!(!dynamic.contains(audit_only), "dynamic leaked {audit_only}");
            assert!(!task.contains(audit_only), "task leaked {audit_only}");
        }
        assert!(task.contains("world/branch/projection"));
        assert!(dynamic.contains("current_location"));
    }

    #[test]
    fn ordered_product_history_reuses_exact_prefix_and_appends_new_records() {
        let mut first = envelope(json!([1]), "request-history-a", "1", "npc-a");
        first["job_id"] = json!("product-session-history-a-r0-s0-npc-a");
        first["context"]["visible_sources"] = json!([
            {"qualified_id":"world/branch/rule-a","local_id":"rule-a","kind":"pack_rule","read_scope":"public","content_scope":"public","payload":{"text":"stable"}},
            {"qualified_id":"world/branch/projection","local_id":"projection","kind":"persisted_open_projection","read_scope":"public","content_scope":"public","value_digest":"sha256:projection-1","payload":{"world_facts":[{"kind":"product_public_state","material":{"facts":[{"fact_id":"projection-fact","value":"one"}]}}]}}
        ]);
        let (messages_a, _) = build_ordered_product_messages(
            &first,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_a = messages_a
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();

        let mut second = first.clone();
        second["job_id"] = json!("product-session-history-a-r1-s0-npc-a");
        second["context"]["request_id"] = json!("request-history-b");
        second["context"]["head"]["record_seq"] = json!("2");
        second["context"]["visible_sources"][1]["value_digest"] = json!("sha256:projection-2");
        second["context"]["visible_sources"][1]["payload"]["world_facts"][0]["material"]["facts"]
            [0]["value"] = json!("two");
        let (messages_b, _) = build_ordered_product_messages(
            &second,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_b = messages_b
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert!(history_b.len() > history_a.len());
        assert_eq!(&history_b[..history_a.len()], history_a.as_slice());
        assert!(
            history_b
                .iter()
                .any(|content| content.contains("\"value\":\"two\""))
        );
    }

    #[test]
    fn ordered_product_history_isolated_by_actor_and_authorization_reset() {
        let mut a = envelope(json!([1]), "request-isolation-a", "1", "npc-a");
        a["job_id"] = json!("product-session-isolation-a-r0-s0-npc-a");
        a["context"]["visible_sources"] = json!([
            {"qualified_id":"world/branch/rule-a","local_id":"rule-a","kind":"pack_rule","read_scope":"actor:npc-a","content_scope":"actor:npc-a","payload":{"secret":"A"}},
            {"qualified_id":"world/branch/receipt-a","local_id":"receipt-a","kind":"scoped_retrieval","read_scope":"actor:npc-a","content_scope":"actor:npc-a","value_digest":"sha256:receipt-a","payload":{"secret":"A-history"}}
        ]);
        let (messages_a, _) = build_ordered_product_messages(
            &a,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let stable_a = messages_a[1]["content"].as_str().unwrap();
        let history_a = messages_a
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(stable_a.contains("secret"));
        assert!(
            history_a
                .iter()
                .any(|content| content.contains("A-history"))
        );

        let mut b = a.clone();
        b["job_id"] = json!("product-session-isolation-b-r0-s0-npc-b");
        b["context"]["principal"] = json!("npc-b");
        b["context"]["visible_sources"][0]["qualified_id"] = json!("world/branch/rule-b");
        b["context"]["visible_sources"][0]["local_id"] = json!("rule-b");
        b["context"]["visible_sources"][0]["read_scope"] = json!("actor:npc-b");
        b["context"]["visible_sources"][0]["content_scope"] = json!("actor:npc-b");
        b["context"]["visible_sources"][0]["payload"]["secret"] = json!("B");
        b["context"]["visible_sources"][1]["qualified_id"] = json!("world/branch/receipt-b");
        b["context"]["visible_sources"][1]["local_id"] = json!("receipt-b");
        b["context"]["visible_sources"][1]["read_scope"] = json!("actor:npc-b");
        b["context"]["visible_sources"][1]["content_scope"] = json!("actor:npc-b");
        b["context"]["visible_sources"][1]["value_digest"] = json!("sha256:receipt-b");
        b["context"]["visible_sources"][1]["payload"]["secret"] = json!("B-history");
        let (messages_b, _) = build_ordered_product_messages(
            &b,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        assert!(
            !messages_b[1]["content"]
                .as_str()
                .unwrap()
                .contains("rule-a")
        );
        assert!(
            !messages_b[1]["content"]
                .as_str()
                .unwrap()
                .contains("\"secret\":\"A\"")
        );
        let history_b = messages_b
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(
            history_b
                .iter()
                .all(|content| !content.contains("receipt-a"))
        );
        assert!(
            history_b
                .iter()
                .all(|content| !content.contains("A-history"))
        );
        assert!(
            history_b
                .iter()
                .any(|content| content.contains("B-history"))
        );
    }

    #[test]
    fn projection_topology_is_stable_and_not_repeated_in_history() {
        let mut value = envelope(json!([1]), "request-projection-topology", "1", "npc-a");
        value["job_id"] = json!("product-session-projection-topology-r0-s0-npc-a");
        value["context"]["visible_sources"] = json!([
            {
                "qualified_id":"world/branch/rule-a",
                "kind":"pack_rule",
                "read_scope":"public",
                "content_scope":"public",
                "payload":{"text":"stable rule"}
            },
            {
                "qualified_id":"world/branch/projection",
                "local_id":"projection",
                "kind":"persisted_open_projection",
                "read_scope":"public",
                "content_scope":"public",
                "value_digest":"sha256:projection-1",
                "payload":{
                    "schema":"realworld-demo.authoritative-public/1",
                    "actor":"npc-a",
                    "world_facts":[{
                        "kind":"product_public_topology",
                        "material":{"actors":[{"id":"npc-a","name":"A"}],"objects":[{"id":"key","kind":"item"}]}
                    }],
                    "source_provenance":{"projection_digest":"sha256:projection-1"},
                    "open_head":{"projection_digest":"sha256:projection-1"}
                }
            }
        ]);
        let stable = stable_prefix_content(&value, ResearchRole::ActorIntent).unwrap();
        assert!(stable.contains("product_public_topology"));
        assert!(stable.contains("npc-a"));
        assert!(!stable.contains("source_provenance"));
        assert!(!stable.contains("open_head"));

        let (messages, _) = build_ordered_product_messages(
            &value,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history = messages
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(
            history
                .iter()
                .all(|content| !content.contains("product_public_topology"))
        );
        assert!(
            history
                .iter()
                .all(|content| !content.contains("projection_digest"))
        );
    }

    #[test]
    fn projection_history_appends_only_changed_dynamic_facts() {
        let projection = |head: &str, digest: &str, changed: &str| {
            json!({
                "qualified_id":"world/branch/projection-delta",
                "local_id":"projection-delta",
                "kind":"persisted_open_projection",
                "read_scope":"public",
                "content_scope":"public",
                "value_digest":format!("sha256:{digest}"),
                "payload":{
                    "schema":"realworld-demo.authoritative-public/1",
                    "actor":"npc-a",
                    "world_facts":[
                        {"kind":"product_public_topology","material":{"locations":["commons","mirror"]}},
                        {"kind":"product_public_state","material":{"facts":[
                            {"fact_id":"fact-unchanged","predicate":"position","object":"commons"},
                            {"fact_id":"fact-changed","predicate":"status","object":changed}
                        ]}},
                    ],
                    "source_provenance":{"event_head_digest":head,"projection_digest":digest},
                    "open_head":{"head_digest":head,"projection_digest":digest}
                }
            })
        };
        let mut first = envelope(json!([1]), "request-projection-delta-a", "1", "npc-a");
        first["job_id"] = json!("product-session-projection-delta-r0-s0-npc-a");
        first["context"]["visible_sources"] = json!([projection("head-1", "projection-1", "open")]);
        let (messages_a, _) = build_ordered_product_messages(
            &first,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_a = messages_a
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let joined_a = history_a.join("\n");
        assert!(joined_a.contains("fact-unchanged"));
        assert!(joined_a.contains("fact-changed"));
        assert!(!joined_a.contains("product_public_topology"));

        let mut second = first.clone();
        second["job_id"] = json!("product-session-projection-delta-r1-s0-npc-a");
        second["context"]["request_id"] = json!("request-projection-delta-b");
        second["context"]["head"]["record_seq"] = json!("2");
        second["context"]["visible_sources"] =
            json!([projection("head-2", "projection-2", "closed")]);
        let (messages_b, _) = build_ordered_product_messages(
            &second,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_b = messages_b
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(&history_b[..history_a.len()], history_a.as_slice());
        let appended = history_b[history_a.len()..].join("\n");
        assert!(appended.contains("fact-changed"));
        assert!(appended.contains("closed"));
        assert!(!appended.contains("fact-unchanged"));
    }

    #[test]
    fn mind_and_retrieval_audit_changes_do_not_repeat_semantic_history() {
        let sources = |head: &str, digest: &str| {
            json!([
                {
                    "qualified_id":"world/branch/mind:npc-a:1",
                    "local_id":"mind:npc-a:1",
                    "kind":"scoped_memory",
                    "read_scope":"actor:npc-a",
                    "content_scope":"actor:npc-a",
                    "value_digest":format!("sha256:mind-{digest}"),
                    "payload":{
                        "schema":"g2.scoped.mind/1",
                        "owner":"npc-a",
                        "layer":"memory",
                        "mind_state":"{\"current_goal\":\"check register\"}",
                        "content_digest":"sha256:mind-content",
                        "source_event_id":"open-event-1",
                        "source_receipt_refs":["receipt-1"],
                        "open_head":{"head_digest":head,"projection_digest":digest}
                    }
                },
                {
                    "qualified_id":"world/branch/retrieval:1",
                    "local_id":"retrieval:1",
                    "kind":"scoped_retrieval",
                    "read_scope":"actor:npc-a",
                    "content_scope":"actor:npc-a",
                    "value_digest":format!("sha256:retrieval-{digest}"),
                    "payload":{
                        "schema":"g2.scoped.retrieval/1",
                        "owner":"npc-a",
                        "permitted_payload":{"claims":["authorized claim"]},
                        "source_event_id":"open-event-1",
                        "source_receipt_refs":["receipt-1"],
                        "source_provenance":{"head_digest":head,"projection_digest":digest},
                        "open_head":{"head_digest":head,"projection_digest":digest}
                    }
                }
            ])
        };
        let mut first = envelope(json!([1]), "request-semantic-source-a", "1", "npc-a");
        first["job_id"] = json!("product-session-semantic-source-r0-s0-npc-a");
        first["context"]["visible_sources"] = sources("head-1", "projection-1");
        let (messages_a, _) = build_ordered_product_messages(
            &first,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_a = messages_a
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();

        let mut second = first.clone();
        second["job_id"] = json!("product-session-semantic-source-r1-s0-npc-a");
        second["context"]["request_id"] = json!("request-semantic-source-b");
        second["context"]["head"]["record_seq"] = json!("2");
        second["context"]["visible_sources"] = sources("head-2", "projection-2");
        let (messages_b, _) = build_ordered_product_messages(
            &second,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_b = messages_b
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(history_b, history_a);
        assert!(
            history_b
                .iter()
                .all(|content| !content.contains("open_head"))
        );
        assert!(
            history_b
                .iter()
                .all(|content| !content.contains("source_provenance"))
        );
    }

    #[test]
    fn projection_retraction_and_scope_change_drop_stale_history() {
        let projection = |facts: Value| {
            json!({
                "qualified_id":"world/branch/projection-retraction",
                "local_id":"projection-retraction",
                "kind":"persisted_open_projection",
                "read_scope":"public",
                "content_scope":"public",
                "payload":{
                    "world_facts":[
                        {"kind":"product_public_topology","material":{"locations":["commons"]}},
                        {"kind":"product_public_state","material":{"facts":facts}}
                    ]
                }
            })
        };
        let retrieval = |scope: &str, claim: &str, head: &str| {
            json!({
                "qualified_id":"world/branch/retrieval-retraction",
                "local_id":"retrieval-retraction",
                "kind":"scoped_retrieval",
                "read_scope":scope,
                "content_scope":scope,
                "payload":{
                    "permitted_payload":{"claims":[claim]},
                    "open_head":{"head_digest":head},
                    "source_provenance":{"head_digest":head}
                }
            })
        };
        let make_envelope = |request_id: &str, job_id: &str, sources: Value| {
            let mut value = envelope(json!([1]), request_id, "1", "npc-a");
            value["job_id"] = json!(job_id);
            value["context"]["visible_sources"] = sources;
            value
        };

        let first = make_envelope(
            "request-retraction-a",
            "product-session-retraction-r0-s0-npc-a",
            json!([
                projection(json!([{"fact_id":"fact-old","value":"old"}])),
                retrieval("actor:npc-a", "old claim", "head-1")
            ]),
        );
        let (messages_a, _) = build_ordered_product_messages(
            &first,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_a = messages_a
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert!(history_a.join("\n").contains("old claim"));
        assert!(history_a.join("\n").contains("fact-old"));

        let second = make_envelope(
            "request-retraction-b",
            "product-session-retraction-r1-s0-npc-a",
            json!([
                projection(json!([])),
                retrieval("actor:npc-a", "old claim", "head-2")
            ]),
        );
        let (messages_b, _) = build_ordered_product_messages(
            &second,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_b = messages_b
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let appended_b = history_b[history_a.len()..].join("\n");
        assert!(appended_b.contains("retracted"));
        assert!(appended_b.contains("fact-old"));

        let third = make_envelope(
            "request-retraction-c",
            "product-session-retraction-r2-s0-npc-a",
            json!([
                projection(json!([])),
                retrieval("actor:npc-b", "new claim", "head-3")
            ]),
        );
        let (messages_c, _) = build_ordered_product_messages(
            &third,
            "model",
            ResearchRole::ActorIntent,
            "contract",
            None,
        )
        .unwrap();
        let history_c = messages_c
            .iter()
            .filter(|message| message["role"] == "system")
            .skip(2)
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let joined_c = history_c.join("\n");
        assert!(!joined_c.contains("old claim"));
        assert!(!joined_c.contains("fact-old"));
        assert!(joined_c.contains("new claim"));
    }
}
