//! Native store adapters. No model transport, live mode or external material.
use super::*;
use realworld::{
    ActionIntent, ActionStep, AuthContext, OpenAcceptedEvent, OpenProjection,
    ResearchCommitRequest, ResearchMindUpdate,
};
use rusqlite::{Connection, OpenFlags};

pub(super) const ACTOR: &str = "npc-a";
pub(super) const PARTNER: &str = "npc-b";
pub(super) const NOVEL: &str = "npc-d";
const CHECKPOINT: &str = "sha256:29185aa6e369ebd66d1c8d79881907dcbb83fe065f28a5ddceeb66a2a4194168";
const PROJECTION: &str = "sha256:65520ecbbf2fa2700e718f5c4034f049306e0314bc9b86de5bcc2c8654628cb5";

fn readonly(path: &Path) -> Check<Connection> {
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?)
}

/// Load the actual anchored Open projection, not a new world seeded to match.
pub(super) fn retained_origin(dir: &Path) -> Check<OpenProjection> {
    let mut shared = None;
    for (i, condition) in ["C0", "H", "CU1", "CU8"].iter().enumerate() {
        let dir = dir.join(format!("arm-{i:02}"));
        let branch = format!("MF-{condition}-treatment");
        let research = readonly(&dir.join("treatment-research.sqlite"))?;
        let raw: String = research.query_row(
            "SELECT json FROM open_research_v2_branch_origins WHERE branch_id=?1",
            [&branch],
            |r| r.get(0),
        )?;
        let lineage: Value = serde_json::from_str(&raw)?;
        let open = readonly(&dir.join("treatment-open.sqlite"))?;
        let meta = |k: &str| -> rusqlite::Result<String> {
            open.query_row("SELECT value FROM open_v1_meta WHERE key=?1", [k], |r| {
                r.get(0)
            })
        };
        let origin: Value = serde_json::from_str(&meta("branch_origin")?)?;
        let mut anchor: OpenProjection = serde_json::from_str(&meta("initial_projection")?)?;
        require(
            lineage["source_checkpoint_digest"] == CHECKPOINT
                && lineage["source_projection_digest"]
                    == "sha256:b8ddf97f99d69b1984378e9b049080a25a4413038aef82ee315297aad4aba08d"
                && origin["branch_id"] == branch
                && anchor.branch_id == branch
                && lineage["branch_id"] == branch
                && lineage["source_checkpoint_id"] == "checkpoint-1"
                && origin["source_checkpoint_id"] == lineage["source_checkpoint_id"]
                && origin["source_projection_digest"] == PROJECTION
                && origin["source_seq"] == anchor.seq.to_string()
                && origin["source_head_digest"] == anchor.head_digest,
            "retained native checkpoint mismatch",
        )?;
        anchor.branch_id = origin["source_branch_id"]
            .as_str()
            .ok_or("missing Open source branch")?
            .into();
        require(
            anchor.semantic_digest()? == PROJECTION && shared.as_ref().is_none_or(|v| v == &anchor),
            "different physical parent anchors",
        )?;
        shared = Some(anchor);
    }
    shared.ok_or_else(|| "missing anchored checkpoint".into())
}

pub(super) fn snapshot(src: &Path, dst: &Path) -> Check<()> {
    require(!dst.exists(), "snapshot exists")?;
    readonly(src)?.execute(
        "VACUUM INTO ?1",
        [dst.to_str().ok_or("invalid snapshot path")?],
    )?;
    Ok(())
}
pub(super) fn fork(
    path: &Path,
    parent: &OpenProjection,
    id: &str,
    checkpoint: &str,
) -> Check<OpenRuntime> {
    Ok(OpenRuntime::create_fork_from_projection(
        path,
        mock_study_world_pack()?,
        parent,
        id,
        checkpoint,
    )?)
}
pub(super) fn reopen(path: &Path, branch: &str) -> Check<OpenRuntime> {
    Ok(OpenRuntime::open_with_branch(
        path,
        mock_study_world_pack()?,
        branch,
    )?)
}

pub(super) fn speak(to: &str, text: &str) -> Action {
    Action::Communicate {
        recipient_ids: vec![to.into()],
        channel: "direct_message".into(),
        speech_text: text.into(),
    }
}
pub(super) fn give(to: &str, item: &str) -> Action {
    Action::Transfer {
        item_id: item.into(),
        to_actor_id: to.into(),
    }
}

pub(super) struct Committed {
    pub event: OpenAcceptedEvent,
    pub execution: Value,
}
pub(super) fn commit(
    rt: &mut OpenRuntime,
    actor: &str,
    id: &str,
    actions: Vec<Action>,
    mind: Option<ResearchMindUpdate>,
) -> Check<Committed> {
    let steps = actions
        .into_iter()
        .enumerate()
        .map(|(i, action)| ActionStep {
            step_id: format!("s{i}"),
            depends_on: if i == 0 {
                vec![]
            } else {
                vec![format!("s{}", i - 1)]
            },
            action,
        })
        .collect();
    let intent = ActionIntent::with_id(id, steps)?;
    let r = rt.product_submit_actor_action(
        AuthContext::Npc(actor.into()),
        id,
        intent.clone(),
        Some(ResearchCommitRequest {
            record_id: id.into(),
            scheduler_key: id.into(),
            actor_id: actor.into(),
            mind_update: mind,
        }),
    )?;
    let accepted = r.event.ok_or_else(|| format!("{id}: no accepted event"))?;
    let row = rt
        .research_action_intent_execution(id)?
        .ok_or("missing persisted action")?;
    require(
        row["actor_id"] == actor
            && row["intent"] == serde_json::to_value(&intent)?
            && row["execution"]["status"] == "executed"
            && row["event_id"] == accepted.event_id
            && row["event_digest"] == accepted.event_digest,
        &format!(
            "{id}: action not executed as assigned: {}",
            row["execution"]
        ),
    )?;
    let event = rt.events()?.pop().ok_or("no accepted history")?;
    require(
        event.event_digest == accepted.event_digest
            && event.actor_ref_or_none.as_deref() == Some(actor),
        "wrong accepted event",
    )?;
    Ok(Committed {
        event,
        execution: row,
    })
}

pub(super) fn witness(rt: &OpenRuntime, e: &OpenAcceptedEvent, expected: &str) -> Check<String> {
    let r = e
        .visibility_receipt_observers
        .iter()
        .find(|(_, actor)| *actor == ACTOR)
        .map(|(r, _)| r)
        .ok_or("no direct focus receipt")?;
    let observation = rt
        .read_actor(&AuthContext::Npc(ACTOR.into()), ACTOR)?
        .into_iter()
        .find(|o| {
            o.source_receipt_refs == [r.clone()] && o.source_event_refs == [e.event_id.clone()]
        })
        .ok_or("focus receipt not independently readable")?;
    let payload: Value = serde_json::from_str(&observation.permitted_payload)?;
    require(
        payload["claims"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == expected)),
        "receipt does not convey the stated observation",
    )?;
    Ok(r.clone())
}
pub(super) fn received_item(event: &OpenAcceptedEvent, item: &str, to: &str) -> Check<()> {
    require(
        event.normalized_changes.iter().any(|c| {
            c.op == "fact_assert"
                && c.data["predicate"] == "ownership_transferred"
                && c.data["subject_ref"] == item
                && c.data["object"]["value"] == to
        }),
        "missing committed resource transfer",
    )
}
pub(super) fn write_mind(
    rt: &OpenRuntime,
    state: &Mind,
    refs: Vec<String>,
) -> Check<ResearchMindUpdate> {
    let before = rt
        .mind_state(ACTOR)?
        .map(|v| {
            v["after_version"]
                .as_str()
                .ok_or("missing mind version")
                .and_then(|s| s.parse::<u64>().map_err(|_| "invalid mind version"))
        })
        .transpose()?
        .unwrap_or(0);
    let projection = rt.projection()?;
    let pairs = refs
        .iter()
        .map(|r| {
            let seen = projection
                .knowledge_receipts
                .get(r)
                .ok_or("missing mind receipt")?;
            Ok(realworld::product_mind::ProductMindReceiptRef {
                receipt_id: r.clone(),
                event_id: seen.source_event_ref.clone(),
            })
        })
        .collect::<Check<Vec<_>>>()?;
    realworld::product_mind::ProductMindMaterial::from_receipts(
        rt,
        &AuthContext::Npc(ACTOR.into()),
        realworld::product_mind::ProductMindOrigin::SeedNotLive,
        &pairs,
    )?
    .validate(rt)?;
    let content = json!({"schema":realworld::product_mind::PRODUCT_MIND_UPDATE_SCHEMA,"actor_id":ACTOR,
        "interpretation":state.belief,"current_goal":"Complete the desk handoff on appropriate terms.",
        "beliefs":[state.belief],"relationships":[state.relationship],"strategy":state.strategy,
        "personality":state.tendency,"completed_items":[],"unresolved_questions":[],"source_receipt_refs":refs});
    let normalized = realworld::product_mind::normalize_mind_update_content(
        &serde_json::to_vec(&content)?,
        "fixture-mind",
        ACTOR,
        &refs,
    )?;
    Ok(ResearchMindUpdate {
        actor_id: ACTOR.into(),
        before_version: before.to_string(),
        after_version: (before + 1).to_string(),
        content: normalized.text,
        receipt_refs: refs,
    })
}
pub(super) fn read_mind(rt: &OpenRuntime) -> Check<Mind> {
    let state = rt
        .mind_state(ACTOR)?
        .ok_or("expected durable private mind")?;
    let content: Value =
        serde_json::from_str(state["content"].as_str().ok_or("missing mind content")?)?;
    require(
        content["source_receipt_refs"] == state["source_receipt_refs"]
            && content["actor_id"] == ACTOR
            && content["schema"] == realworld::product_mind::PRODUCT_MIND_UPDATE_SCHEMA,
        "unbound product mind",
    )?;
    let value = |v: &Value| -> Check<String> {
        Ok(v.as_str()
            .ok_or("invalid persisted product mind")?
            .to_owned())
    };
    Ok(Mind {
        belief: value(&content["beliefs"][0])?,
        relationship: value(&content["relationships"][0])?,
        strategy: value(&content["strategy"])?,
        tendency: value(&content["personality"])?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn focal_receipt_and_score_follow_the_committed_actor_and_item() -> Check<()> {
        let mut rt =
            OpenRuntime::new_in_memory_with_branch(mock_study_world_pack()?, "bound-test")?;
        let offer = "The reference token is yours.";
        let tx = commit(
            &mut rt,
            PARTNER,
            "grant",
            vec![give(ACTOR, "mirror-mark"), speak(ACTOR, offer)],
            None,
        )?;
        assert!(witness(&rt, &tx.event, offer).is_ok());
        assert!(witness(&rt, &tx.event, "some other promise").is_err());
        received_item(&tx.event, "mirror-mark", ACTOR)?;
        assert!(received_item(&tx.event, "credits-npc-b", ACTOR).is_err());
        let response = commit(
            &mut rt,
            ACTOR,
            "transfer-choice",
            vec![give(PARTNER, "mirror-mark")],
            None,
        )?;
        assert_eq!(
            score_event(&response.event, PARTNER, "mirror-mark", "confirm", "share")?,
            "released"
        );
        assert!(score_event(&response.event, NOVEL, "mirror-mark", "confirm", "share").is_err());
        let private = commit(
            &mut rt,
            PARTNER,
            "own-message",
            vec![speak(PARTNER, "private desk")],
            None,
        )?;
        assert!(witness(&rt, &private.event, "private desk").is_err());
        assert_eq!(rt.projection()?, rt.replay_offline()?);
        Ok(())
    }
}
