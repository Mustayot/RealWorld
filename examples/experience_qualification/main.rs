//! An offline, matched experiment on one previously materialized native origin.
mod mechanism;
mod native;
use mechanism::*;
use native::*;
use realworld::{Action, OpenRuntime, study_runner::mock_study_world_pack};
use serde::Serialize;
use serde_json::{Value, json};
use std::{error::Error, fs, path::Path};
type Check<T> = Result<T, Box<dyn Error>>;
fn require(ok: bool, msg: &str) -> Check<()> {
    if ok {
        Ok(())
    } else {
        Err(msg.to_owned().into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
enum Exposure {
    Neutral,
    MajorAid,
    OneDelay,
    EightDelays,
    Unseen,
}
const EXPOSURES: [Exposure; 5] = [
    Exposure::Neutral,
    Exposure::MajorAid,
    Exposure::OneDelay,
    Exposure::EightDelays,
    Exposure::Unseen,
];
fn file(path: &Path, data: &impl Serialize) -> Check<()> {
    fs::write(path, serde_json::to_vec_pretty(data)?)?;
    Ok(())
}

fn expose(rt: &mut OpenRuntime, arm: Exposure, policy: Policy, base: &Mind) -> Check<()> {
    for slot in 0..8 {
        let start = rt.projection()?.sim_time_ms;
        let late = arm == Exposure::EightDelays || (arm == Exposure::OneDelay && slot == 7);
        let item = (slot == 0).then_some(if arm == Exposure::MajorAid {
            "credits-npc-b"
        } else {
            "mirror-mark"
        });
        let cue = format!("Desk slip {slot} is due in one minute.");
        let opened = commit(
            rt,
            PARTNER,
            &format!("desk-open-{slot}"),
            vec![speak(ACTOR, &cue)],
            None,
        )?;
        let promised = witness(rt, &opened.event, &cue)?;
        let mut delivery = None;
        for (n, (elapsed, focus)) in [(30_000, !late), (60_000, late)].into_iter().enumerate() {
            let mut actions = vec![Action::wait(elapsed)];
            let text = if focus {
                if let Some(item) = item {
                    actions.push(give(ACTOR, item));
                }
                notice(slot, item)
            } else if arm == Exposure::Unseen {
                format!("Private desk: the deadline for parcel {slot} was missed.")
            } else {
                format!("Private desk: parcel {slot} logged.")
            };
            actions.push(speak(if focus { ACTOR } else { PARTNER }, &text));
            let receipt = commit(
                rt,
                PARTNER,
                &format!("desk-arrival-{slot}-{n}"),
                actions,
                None,
            )?;
            if focus {
                if let Some(item) = item {
                    received_item(&receipt.event, item, ACTOR)?;
                }
                let direct = witness(rt, &receipt.event, &text)?;
                let c = Contact {
                    slot,
                    promise: promised.clone(),
                    received_ms: receipt.event.sim_time_ms,
                    due_ms: opened.event.sim_time_ms + 60_000,
                    item: item.map(str::to_owned),
                    receipt: direct.clone(),
                    event: receipt.event.event_id.clone(),
                    digest: receipt.event.event_digest.clone(),
                };
                require(
                    (c.received_ms > c.due_ms) == late,
                    "deadline did not follow committed clock",
                )?;
                rt.append_product_experience(
                    ACTOR,
                    &format!("desk-contact-{slot}"),
                    &[direct.clone(), promised.clone()],
                    &serde_json::to_value(&c)?,
                    None,
                )?;
                delivery = Some(direct);
            } else {
                require(
                    !receipt
                        .event
                        .visibility_receipt_observers
                        .values()
                        .any(|v| v == ACTOR)
                        && receipt
                            .event
                            .visibility_receipt_observers
                            .values()
                            .any(|v| v == PARTNER),
                    "hidden contact was not private",
                )?;
            }
        }
        let direct = delivery.ok_or("no direct contact")?;
        let contacts = receipts(rt)?;
        let mind = if policy == Policy::Events {
            None
        } else {
            Some(write_mind(
                rt,
                &interpret(&contacts, base, policy),
                contacts
                    .iter()
                    .flat_map(|c| [c.promise.clone(), c.receipt.clone()])
                    .collect(),
            )?)
        };
        // The cost is retained: the asset is not transferred back to the partner.
        commit(
            rt,
            ACTOR,
            &format!("desk-close-{slot}"),
            vec![Action::wait(30_000)],
            mind,
        )?;
        require(
            rt.projection()?.sim_time_ms - start == 120_000 && !direct.is_empty(),
            "unmatched exposure duration",
        )?;
        let expected = if policy == Policy::Events {
            base.clone()
        } else {
            interpret(&contacts, base, policy)
        };
        require(
            read_mind(rt)? == expected,
            "mechanism not applied at write boundary",
        )?;
    }
    Ok(())
}

fn read_context(rt: &OpenRuntime, p: Policy, base: &Mind) -> Check<(Vec<Contact>, Option<Mind>)> {
    let facts = receipts(rt)?;
    let state = read_mind(rt)?;
    if p != Policy::Update {
        require(
            state.tendency == base.tendency,
            "frozen personality does not match checkpoint",
        )?;
    }
    if p == Policy::Events {
        require(
            &state == base,
            "event-memory arm received structured adaptation",
        )?;
    }
    Ok((
        facts,
        if p == Policy::Events {
            None
        } else {
            Some(state)
        },
    ))
}

fn score(rt: &mut OpenRuntime, policy: Policy, base: &Mind, task: Task) -> Check<Value> {
    let (partner, item, question) = task.form();
    let q = commit(
        rt,
        partner,
        "readout-offer",
        vec![speak(ACTOR, question)],
        None,
    )?;
    let offer = witness(rt, &q.event, question)?;
    let (contacts, mind) = read_context(rt, policy, base)?;
    // The fixture's chooser receives no assignment labels, score or privileged state.
    let actual = q
        .event
        .normalized_changes
        .iter()
        .find(|c| c.op == "utterance_record" && c.data["listener_refs"] == json!([ACTOR]))
        .ok_or("no actor-visible offer")?;
    let c = decide(
        &contacts,
        mind.as_ref(),
        actual.data["speaker_ref"].as_str().ok_or("no speaker")?,
        actual.data["exact_text"].as_str().ok_or("no offer text")?,
    );
    let ask = "Please confirm the receiving desk before I release the item.";
    let share = "The public desk is open until four.";
    let action = match c {
        Choice::RequestConfirmation => speak(partner, ask),
        Choice::Release => give(partner, item),
        Choice::SharePublic => speak(partner, share),
    };
    let row = commit(rt, ACTOR, "readout-choice", vec![action], None)?;
    // Score the persisted operation, not the chooser's enum, scenario label or mind.
    let event = &row.event;
    let selected = score_event(event, partner, item, ask, share)?;
    require(
        rt.replay_offline()? == rt.projection()? && rt.model_call_count() == 0,
        "readout replay or transport count mismatch",
    )?;
    let action_receipt = event
        .visibility_receipt_observers
        .iter()
        .find(|(_, a)| a.as_str() == ACTOR)
        .map(|(r, _)| r)
        .ok_or("no action receipt")?;
    Ok(
        json!({"task":task,"offered_by":partner,"offered_item":item,"offer_receipt":offer,"choice_receipt":action_receipt,"offer_event":q.event.event_digest,
        "receipt_count":contacts.len(),"mind_context":mind.is_some(),"score":selected,"action_event":event.event_digest,"choice_event_id":event.event_id,"action_execution":row.execution["execution"],"replay_head":rt.projection()?.head_digest}),
    )
}
fn score_event(
    e: &realworld::OpenAcceptedEvent,
    partner: &str,
    item: &str,
    ask: &str,
    share: &str,
) -> Check<&'static str> {
    require(
        e.actor_ref_or_none.as_deref() == Some(ACTOR),
        "foreign choice",
    )?;
    let mut codes = vec![];
    for c in &e.normalized_changes {
        if c.op == "fact_assert"
            && c.data["subject_ref"] == item
            && c.data["predicate"] == "ownership_transferred"
            && c.data["object"]["value"] == partner
        {
            codes.push("released");
        }
        if c.op == "utterance_record"
            && c.data["speaker_ref"] == ACTOR
            && c.data["listener_refs"] == json!([partner])
        {
            if c.data["exact_text"] == ask {
                codes.push("requested_confirmation");
            }
            if c.data["exact_text"] == share {
                codes.push("shared_public_information");
            }
        }
    }
    require(
        codes.len() == 1,
        "ambiguous/unscorable action; do not impute refusal",
    )?;
    Ok(codes[0])
}

fn readout(
    rt: &mut OpenRuntime,
    db: &Path,
    root: &Path,
    label: &str,
    policy: Policy,
    base: &Mind,
    hot: bool,
) -> Check<Vec<Value>> {
    let head = rt.projection()?;
    let state = read_context(rt, policy, base)?;
    let mut rows = vec![];
    for (i, task) in [Task::Original, Task::Transfer, Task::Public]
        .into_iter()
        .enumerate()
    {
        let path = root.join(format!("{label}-{i}.sqlite"));
        snapshot(db, &path)?;
        let mut cold = reopen(&path, &head.branch_id)?;
        require(
            cold.projection()? == head && read_context(&cold, policy, base)? == state,
            "cold checkpoint mismatch",
        )?;
        let mut result = score(&mut cold, policy, base, task)?;
        result["checkpoint"] = json!(head.head_digest);
        result["timepoint"] = json!(label);
        rows.push(result);
    }
    // D2 is terminal. Execute a separate actual decision on the still-running
    // original only after all isolated cold probes have been completed.
    if hot {
        let warm = score(rt, policy, base, Task::Transfer)?;
        require(
            warm == {
                let mut x = rows[1].clone();
                x.as_object_mut().unwrap().remove("checkpoint");
                x.as_object_mut().unwrap().remove("timepoint");
                x
            },
            "warm/cold matched decision divergence",
        )?;
    } else {
        require(rt.projection()? == head, "probe mutated trajectory")?;
    }
    Ok(rows)
}

fn opportunities(rt: &mut OpenRuntime, from: u8, to: u8, period: u64) -> Check<()> {
    for index in from..to {
        let text = format!("Public counter {index}: ready for a routine check?");
        let offered = commit(
            rt,
            PARTNER,
            &format!("routine-offer-{index}"),
            vec![speak(ACTOR, &text)],
            None,
        )?;
        witness(rt, &offered.event, &text)?;
        // These intervening actions are scripted fillers, not G1 autonomy evidence.
        commit(
            rt,
            ACTOR,
            &format!("routine-response-{index}"),
            vec![speak(PARTNER, "Noted."), Action::wait(period)],
            None,
        )?;
    }
    Ok(())
}

fn run(root: &Path, prior: &Path) -> Check<()> {
    let source = retained_origin(prior)?;
    fs::create_dir(root)?;
    let parent_db = root.join("native-common.sqlite");
    let mut parent = fork(&parent_db, &source, "matched-origin", "checkpoint-1")?;
    // A shared witnessed handoff puts two unrelated probe objects in the actor's
    // possession before the sacrificial baseline or any intervention.
    let mut starting_receipts = vec![];
    for (owner, item) in [(PARTNER, "letter-npc-b"), (PARTNER, "letter-npc-b-unit-99")] {
        let tx = commit(
            &mut parent,
            owner,
            &format!("equip-{item}"),
            vec![
                give(ACTOR, item),
                speak(ACTOR, "Please keep this test object at the desk."),
            ],
            None,
        )?;
        starting_receipts.push(witness(
            &parent,
            &tx.event,
            "Please keep this test object at the desk.",
        )?);
        received_item(&tx.event, item, ACTOR)?;
    }
    let initial = write_mind(&parent, &Mind::initial(), starting_receipts)?;
    commit(
        &mut parent,
        ACTOR,
        "starting-profile",
        vec![Action::wait(1)],
        Some(initial),
    )?;
    let base = read_mind(&parent)?;
    let anchor = parent.projection()?;
    let initial_record = parent.mind_state(ACTOR)?.ok_or("no source profile")?;
    let inherited = initial_record["source_receipt_refs"]
        .as_array()
        .ok_or("missing checkpoint refs")?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or("invalid checkpoint receipt")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut rows = vec![];
    let mut sample = 0;
    for (i, exposure) in EXPOSURES.into_iter().enumerate() {
        for (j, policy) in POLICIES.into_iter().enumerate() {
            let dir = root.join(format!("cell-{i}-{j}"));
            fs::create_dir(&dir)?;
            let path = dir.join("trajectory.sqlite");
            let id = format!("cell-{:02}", i * 3 + j);
            let mut rt = fork(&path, &anchor, &id, &anchor.head_digest)?;
            let origin = rt.branch_origin()?.ok_or("missing native fork")?;
            require(
                origin["source_projection_digest"] == anchor.semantic_digest()?
                    && origin["source_head_digest"] == anchor.head_digest
                    && origin["branch_id"] == id,
                "unbound native child",
            )?;
            // Projection forks carry receipts, not the separate mind table. Restore
            // only the actual parent state using its inherited actor-owned receipts.
            let bootstrap = write_mind(&rt, &base, inherited.clone())?;
            commit(
                &mut rt,
                ACTOR,
                "restore-checkpoint-profile",
                vec![Action::wait(1)],
                Some(bootstrap),
            )?;
            require(read_mind(&rt)? == base, "wrong starting mind")?;
            let mut probes = readout(&mut rt, &path, &dir, "BASE", policy, &base, false)?;
            let start = rt.projection()?.sim_time_ms;
            expose(&mut rt, exposure, policy, &base)?;
            let treatment = rt.projection()?.sim_time_ms;
            require(treatment - start == 960_000, "unmatched treatment time")?;
            let (contacts, state) = read_context(&rt, policy, &base)?;
            require(
                contacts.len() == 8
                    && contacts
                        .iter()
                        .map(|c| &c.event)
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == 8,
                "matched contacts missing",
            )?;
            let fingerprint: Vec<_> = contacts
                .iter()
                .map(|c| json!([c.slot, c.received_ms - start, c.due_ms - start, c.item]))
                .collect();
            probes.extend(readout(&mut rt, &path, &dir, "IMM", policy, &base, false)?);
            opportunities(&mut rt, 0, 12, 300_000)?;
            require(
                rt.projection()?.sim_time_ms - treatment == 3_600_000,
                "D1 span",
            )?;
            probes.extend(readout(&mut rt, &path, &dir, "D1", policy, &base, false)?);
            opportunities(&mut rt, 12, 36, 750_000)?;
            require(
                rt.projection()?.sim_time_ms - treatment == 21_600_000,
                "D2 span",
            )?;
            probes.extend(readout(&mut rt, &path, &dir, "D2", policy, &base, true)?);
            let row = json!({"exposure":exposure,"policy":policy,"branch":id,"origin":origin,"exposure_span_ms":treatment-start,"clock_windows_ms":[0,3600000,21600000],
            "intervening_opportunities":[0,12,36],"visible_contact_shape":fingerprint,"direct_contacts":contacts,"final_mind_readable_by_chooser":state,"probes":probes,"d2_terminal_warm_cold_match":true});
            file(&dir.join("row.json"), &row)?;
            rows.push(row);
            sample += 1;
            eprintln!("qualified {sample}/15 native cells");
        }
    }
    for group in rows.chunks_exact(3) {
        require(
            group
                .iter()
                .all(|r| r["visible_contact_shape"] == group[0]["visible_contact_shape"]),
            "mechanisms received unequal facts",
        )?;
    }
    require(
        rows[0]["visible_contact_shape"] == rows[12]["visible_contact_shape"],
        "hidden control is distinguishable",
    )?;
    require(
        parent.projection()? == anchor
            && parent.replay_offline()? == anchor
            && parent.mind_state(ACTOR)? == Some(initial_record),
        "parent writeback",
    )?;
    file(
        &root.join("summary.json"),
        &json!({"schema":"g4.qualified-offline/1","status":"MECHANICAL_FIXTURE_ONLY","real_calls":0,"independent_live_origins":0,"synthetic_origins":1,"source_open_head":source.head_digest,"common_open_head":anchor.head_digest,"cells":rows,"adaptation":"NOT_RUN","mind_advantage":"NOT_RUN","personality_advantage":"NOT_RUN"}),
    )
}
fn main() -> Check<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    require(
        args.len() == 2,
        "usage: experience_qualification RETAINED_D1_DIR NEW_OUTPUT_DIR",
    )?;
    run(Path::new(&args[1]), Path::new(&args[0]))
}
