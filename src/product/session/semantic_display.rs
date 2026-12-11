//! Player-readable changes, rendered from the accepted event and exact witnessed
//! claims. A proposal, model explanation, or op count is never display evidence.

use crate::{AuthContext, Error, OpenFact, OpenRuntime, Result};
use std::collections::BTreeSet;

/// The console links an asserted fact and its later retirement using the same
/// host-assigned ID. A retirement is not evidence that new assertions in its
/// batch are semantically correct; show the committed operations separately.
pub(super) fn witnessed_fact_notices(runtime: &OpenRuntime, event_id: &str) -> Result<Vec<String>> {
    let event = runtime
        .events()?
        .into_iter()
        .find(|e| e.event_id == event_id)
        .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
    let observations = runtime.read_player(&AuthContext::Player)?;
    let mut witnessed = BTreeSet::new();
    for observation in observations
        .iter()
        .filter(|o| o.source_event_refs == [event_id])
    {
        let payload = crate::wire::parse_json_persisted(observation.permitted_payload.as_bytes())?;
        if observation.observer_id != "player"
            || observation.world_id != event.world_id
            || observation.branch_id != event.branch_id
            || observation.source_receipt_refs.len() != 1
            || event
                .visibility_receipt_observers
                .get(&observation.source_receipt_refs[0])
                .map(String::as_str)
                != Some("player")
            || payload["observer_id"] != "player"
            || payload["source_event_ref"] != event_id
        {
            return Err(Error::new("UNAUTHORIZED_SOURCE"));
        }
        for claim in payload["claims"]
            .as_array()
            .ok_or_else(|| Error::new("CORRUPT_STATE"))?
        {
            let text = claim.as_str().ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            witnessed.insert(text.to_owned());
        }
    }
    let mut notices = Vec::new();
    for change in &event.normalized_changes {
        if !matches!(change.op.as_str(), "fact_assert" | "fact_retire") {
            continue;
        }
        let encoded = String::from_utf8(crate::canonical_json(&change.data)?)
            .map_err(|_| Error::new("CORRUPT_STATE"))?;
        if !witnessed.contains(&encoded) {
            continue;
        }
        if change.op == "fact_assert" {
            let fact: OpenFact = serde_json::from_value(change.data.clone())
                .map_err(|_| Error::new("CORRUPT_STATE"))?;
            notices.push(format!(
                "已记录 [{}]：{} / {} = {}",
                fact.fact_id,
                serde_json::Value::String(fact.subject_ref),
                serde_json::Value::String(fact.predicate),
                serde_json::Value::String(fact.object.value)
            ));
        } else {
            let id = change.data["fact_id"]
                .as_str()
                .ok_or_else(|| Error::new("CORRUPT_STATE"))?;
            notices.push(format!("已撤回事实 [{id}]；原记录仍保留。"));
        }
    }
    Ok(notices)
}
