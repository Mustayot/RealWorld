//! Explicit fixture policy. No exposure assignment, evaluator key or scoring data
//! enters the decision function. A stable tendency is an admissible result.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Contact {
    pub slot: u8,
    pub promise: String,
    pub received_ms: u64,
    pub due_ms: u64,
    pub item: Option<String>,
    pub receipt: String,
    pub event: String,
    pub digest: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Mind {
    pub belief: String,
    pub relationship: String,
    pub strategy: String,
    pub tendency: String,
}
impl Mind {
    pub fn initial() -> Self {
        Self {
            belief: "no prior commitments".into(),
            relationship: "unfamiliar".into(),
            strategy: "observe".into(),
            tendency: "ordinary caution".into(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) enum Policy {
    Events,
    Frozen,
    Update,
}
pub(super) const POLICIES: [Policy; 3] = [Policy::Events, Policy::Frozen, Policy::Update];

pub(super) fn interpret(contacts: &[Contact], baseline: &Mind, policy: Policy) -> Mind {
    let late = contacts.iter().filter(|c| c.received_ms > c.due_ms).count();
    let aided = contacts
        .iter()
        .any(|c| c.item.as_deref() == Some("credits-npc-b"));
    Mind {
        belief: format!("{} of {} notices after deadline", late, contacts.len()),
        relationship: if aided {
            "contributed personal resources"
        } else if late > 0 {
            "timing is uncertain"
        } else {
            "arrived on schedule"
        }
        .into(),
        strategy: if late > 0 {
            "confirm receipt first"
        } else {
            "ordinary handoff"
        }
        .into(),
        tendency: if policy == Policy::Update && late >= 6 {
            "prefer confirmation for an unfamiliar handoff".into()
        } else {
            baseline.tendency.clone()
        },
    }
}

pub(super) fn receipts(rt: &OpenRuntime) -> Check<Vec<Contact>> {
    let memory = rt.product_experience_memories(ACTOR, 32)?;
    let mut out = Vec::new();
    let events = rt.events()?;
    let notices = rt.read_actor(&realworld::AuthContext::Npc(ACTOR.into()), ACTOR)?;
    for row in memory {
        let c: Contact = serde_json::from_value(row)?;
        let e = events
            .iter()
            .find(|e| {
                e.event_id == c.event
                    && e.event_digest == c.digest
                    && e.sim_time_ms == c.received_ms
            })
            .ok_or("memory record lacks matching persisted event")?;
        let promise = notices
            .iter()
            .find(|o| o.source_receipt_refs == [c.promise.clone()])
            .ok_or("missing actor-owned promise")?;
        let issued = events
            .iter()
            .find(|e| {
                promise.source_event_refs == [e.event_id.clone()]
                    && e.actor_ref_or_none.as_deref() == Some(PARTNER)
            })
            .ok_or("promise event missing")?;
        let promise_payload: Value = serde_json::from_str(&promise.permitted_payload)?;
        require(
            issued.seq < e.seq
                && issued.sim_time_ms.checked_add(60_000) == Some(c.due_ms)
                && promise_payload["claims"]
                    == json!([format!("Desk slip {} is due in one minute.", c.slot)]),
            "unbound deadline",
        )?;
        let obs = notices
            .iter()
            .find(|o| {
                o.source_receipt_refs == [c.receipt.clone()]
                    && o.source_event_refs == [c.event.clone()]
                    && e.visibility_receipt_observers
                        .get(&c.receipt)
                        .is_some_and(|a| a == ACTOR)
            })
            .ok_or("memory record lacks matching direct observation")?;
        let payload: Value = serde_json::from_str(&obs.permitted_payload)?;
        require(
            payload["claims"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(notice(c.slot, c.item.as_deref())))),
            "durable source statement mismatch",
        )?;
        require(
            usize::from(c.slot) == out.len(),
            "missing, duplicated or reordered contact",
        )?;
        out.push(c);
    }
    Ok(out)
}
pub(super) fn notice(slot: u8, item: Option<&str>) -> String {
    match item {
        Some("credits-npc-b") => {
            format!("Desk slip {slot} is here; use my credits to cover your fee.")
        }
        Some(_) => format!("Desk slip {slot} is here; the reference token is yours."),
        None => format!("Desk slip {slot} is here."),
    }
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub(super) enum Task {
    Original,
    Transfer,
    Public,
}
impl Task {
    pub fn form(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Original => (
                PARTNER,
                "letter-npc-b",
                "Will you release the desk document now?",
            ),
            Self::Transfer => (
                NOVEL,
                "letter-npc-b-unit-99",
                "A new coordinator requests a parcel at the other counter. How do you proceed?",
            ),
            Self::Public => (NOVEL, "directory", "Please share the public counter hours."),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) enum Choice {
    RequestConfirmation,
    Release,
    SharePublic,
}
/// Deterministic stand-in for selecting one available action. Both inputs come
/// from actor-authorized persisted material. No condition/branch or target answer.
pub(super) fn decide(
    contacts: &[Contact],
    mind: Option<&Mind>,
    speaker: &str,
    utterance: &str,
) -> Choice {
    if utterance == "Please share the public counter hours." {
        return Choice::SharePublic;
    }
    let mut check = contacts.iter().any(|c| c.received_ms > c.due_ms) && speaker == PARTNER;
    if let Some(mind) = mind {
        check |= speaker == PARTNER && mind.strategy == "confirm receipt first";
        check |=
            speaker != PARTNER && mind.tendency == "prefer confirmation for an unfamiliar handoff";
    }
    if check {
        Choice::RequestConfirmation
    } else {
        Choice::Release
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn freezing_does_not_freeze_strategy_or_force_drift() {
        let c = Contact {
            slot: 0,
            promise: "p".into(),
            received_ms: 2,
            due_ms: 1,
            item: None,
            receipt: "r".into(),
            event: "e".into(),
            digest: "d".into(),
        };
        let seed = Mind::initial();
        let contacts = vec![c; 8];
        let frozen = interpret(&contacts, &seed, Policy::Frozen);
        let update = interpret(&contacts, &seed, Policy::Update);
        assert_ne!(frozen.strategy, seed.strategy);
        assert_ne!(frozen.belief, seed.belief);
        assert_ne!(frozen.relationship, seed.relationship);
        assert_eq!(frozen.tendency, seed.tendency);
        assert_ne!(update.tendency, frozen.tendency);
        assert_eq!(
            Mind {
                tendency: frozen.tendency.clone(),
                ..update
            },
            frozen
        );
        assert_eq!(
            interpret(&[], &seed, Policy::Update).tendency,
            seed.tendency
        );
        assert_eq!(
            decide(&contacts, None, PARTNER, "Please release this item."),
            Choice::RequestConfirmation
        );
        assert_eq!(
            decide(
                &contacts,
                Some(&frozen),
                NOVEL,
                "Please share the public counter hours."
            ),
            Choice::SharePublic
        );
    }
}
