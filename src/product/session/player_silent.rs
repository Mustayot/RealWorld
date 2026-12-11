//! Two-phase, no-network mechanical calibration. Study scoring is separate.
//! The normal product CLI cannot select this policy for an interactive session.
mod policy;

use super::{
    ProductRunMode, ProductSession, init_session, read_json, read_product_player, replay_session,
    write_json_atomically,
};
use crate::{Action, ActionIntent, ActionStep, AuthContext, Error, ModelRequest, Result};
use serde_json::{Value, json};
use std::{fs, path::Path};

const ARMS: [(&str, &str); 2] = [("witness", "loc-archive"), ("no-witness", "loc-commons")];

pub(super) fn wire_decision(request: &ModelRequest, actor: &str) -> Result<Value> {
    policy::decision(request, actor)
}

fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error::new("OPEN_BLOCKED"))
    }
}

fn snapshot(s: &ProductSession) -> Result<Value> {
    let mut v = s.status()?;
    v["writer_generation"] = json!(s.host.head().writer_generation);
    let projection = s.runtime.projection()?;
    v["sim_time_ms"] = json!(projection.sim_time_ms);
    v["projection_digest"] = json!(projection.semantic_digest()?);
    Ok(v)
}

fn control_session(path: &Path) -> Result<ProductSession> {
    let mut s = ProductSession::open(path, None)?;
    require(
        matches!(s.mode, ProductRunMode::OfflineFixture) && s.runtime.branch_origin()?.is_some(),
    )?;
    s.player_silent_control = true;
    // Exercise the actual product writer lock, not a boolean in its status.
    require(matches!(ProductSession::open(path,None), Err(e) if e.code() == "WRITER_NOT_ACTIVE"))?;
    Ok(s)
}

fn two_rounds(s: &mut ProductSession, first: usize) -> Result<()> {
    require(s.cursor.next_step == first * 5)?;
    for round in first..first + 2 {
        let result = s.wait_round()?;
        require(
            result["round"] == round
                && result["actors_stepped"] == 5
                && result["real_post_count"] == 0
                && result["http_response_count"] == 0
                && s.slots.unknown_slots().is_empty(),
        )?;
    }
    Ok(())
}

fn begin(root: &Path) -> Result<()> {
    // create_dir is exclusive. Never reuse or overwrite a previous experiment.
    fs::create_dir(root).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            Error::new("OUTPUT_NOT_EMPTY")
        } else {
            Error::new("STORAGE_ERROR")
        }
    })?;
    let source = root.join("parent");
    init_session(&source)?;
    let mut parent = ProductSession::open(&source, None)?;
    let initial = snapshot(&parent)?;
    let mut forks = Vec::new();
    for (arm, destination) in ARMS {
        let path = root.join(arm);
        forks.push(
            parent.fork(
                path.to_str()
                    .ok_or_else(|| Error::new("INVALID_REFERENCE"))?,
            )?,
        );
        let mut s = control_session(&path)?;
        let placement = ActionIntent::with_id(
            "calibration-observer-placement",
            vec![ActionStep {
                step_id: "observer-position".into(),
                depends_on: vec![],
                action: Action::Move {
                    destination_id: destination.into(),
                },
            }],
        )?;
        // Matched *setup*, never counted as spontaneous behavior. Neither
        // the actor policy nor its model-visible prompt receives the arm label.
        let result = s.runtime.product_submit_actor_action(
            AuthContext::Npc("npc-b".into()),
            "initial observer placement",
            placement,
            None,
        )?;
        let event = result.event.ok_or_else(|| Error::new("OPEN_BLOCKED"))?;
        let view = crate::product_view::read_product_actor(&s.runtime, &s.fixture, "npc-b")?;
        require(!event.idempotent_replay && view.location_id.as_deref() == Some(destination))?;
        let setup = snapshot(&s)?;
        two_rounds(&mut s, 0)?;
        let before = snapshot(&s)?;
        s.pause()?;
        let paused = snapshot(&s)?;
        require(
            matches!(s.wait_round(), Err(e) if e.code() == "WRITER_NOT_ACTIVE")
                && paused == snapshot(&s)?,
        )?;
        write_json_atomically(
            &path.join("calibration-pause.json"),
            &json!({
                "setup_event":event.event_id,"setup_digest":event.event_digest,
                "setup":setup,"before":before,"paused":paused
            }),
        )?;
    }
    require(
        forks[0]["source_checkpoint_id"] == forks[1]["source_checkpoint_id"]
            && forks[0]["common_history_open_head_digest"]
                == forks[1]["common_history_open_head_digest"]
            && forks[0]["branch_id"] != forks[1]["branch_id"]
            && initial == snapshot(&parent)?,
    )?;
    write_json_atomically(
        &root.join("calibration.json"),
        &json!({
            "protocol":"player-silent-calibration/1","synthetic":true,"forks":forks,"parent":initial
        }),
    )
}

fn finish(root: &Path) -> Result<()> {
    let manifest: Value = read_json(&root.join("calibration.json"))?;
    require(
        manifest["protocol"] == "player-silent-calibration/1" && manifest["synthetic"] == true,
    )?;
    // Verify both expected children before continuing either. An interrupted or
    // hand-rearranged pair is a retained incomplete block, not a retry request.
    let forks = manifest["forks"]
        .as_array()
        .ok_or_else(|| Error::new("INVALID_REFERENCE"))?;
    require(forks.len() == 2 && forks[0]["branch_id"] != forks[1]["branch_id"])?;
    for ((arm, _), registered) in ARMS.iter().zip(forks) {
        let path = root.join(arm);
        let meta: super::SessionMeta = read_json(&path.join(super::META_FILE))?;
        let cursor: super::CursorFile = read_json(&path.join(super::CURSOR_FILE))?;
        let world: Value = read_json(&path.join("world.json"))?;
        require(
            registered["branch_id"] == meta.branch_id
                && registered["session_id"] == meta.session_id
                && registered["source_checkpoint_id"].is_string()
                && world["fork_origin"]["source_checkpoint_id"]
                    == registered["source_checkpoint_id"]
                && cursor.paused
                && !cursor.clean_stop
                && cursor.next_step == 10
                && !path
                    .join("calibration-finish.json")
                    .try_exists()
                    .map_err(|_| Error::new("STORAGE_ERROR"))?,
        )?;
    }
    for (arm, _) in ARMS {
        let path = root.join(arm);
        let prior: Value = read_json(&path.join("calibration-pause.json"))?;
        let mut s = control_session(&path)?;
        let reopened = snapshot(&s)?;
        let paused = &prior["paused"];
        for k in [
            "world_id",
            "branch_id",
            "open_seq",
            "open_head_digest",
            "projection_digest",
            "sim_time_ms",
            "next_step",
            "research_record_seq",
            "research_record_digest",
            "open_run_epoch",
            "research_run_epoch",
            "paused",
        ] {
            require(!reopened[k].is_null() && reopened[k] == paused[k])?;
        }
        require(reopened["paused"] == true && reopened["next_step"] == 10)?;
        s.resume()?;
        two_rounds(&mut s, 2)?;
        let terminal = snapshot(&s)?;
        let view = read_product_player(&s.runtime, &s.fixture)?;
        require(
            s.runtime.projection()? == s.runtime.replay_offline()?
                && s.host.projection() == s.host.replay_projection()?,
        )?;
        s.pause()?;
        drop(s);
        let replay = replay_session(&path)?;
        require(
            replay["live_posts"] == 0
                && replay["replayed_seq"] == terminal["open_seq"]
                && replay["player_view"] == json!(view),
        )?;
        write_json_atomically(
            &path.join("calibration-finish.json"),
            &json!({
                "reopened":reopened, "terminal":terminal,"replay":replay
            }),
        )?;
    }
    Ok(())
}

pub(super) fn command(args: &[String]) -> Result<()> {
    let [phase, path] = args else {
        return Err(Error::new("INVALID_SCHEMA"));
    };
    let root = Path::new(path);
    match phase.as_str() {
        "begin" => begin(root)?,
        "finish" => finish(root)?,
        _ => return Err(Error::new("INVALID_SCHEMA")),
    }
    println!(
        "{}",
        json!({"phase":phase,"mode":"OFFLINE_CALIBRATION","real_model_calls":0,"autonomy":"NOT_TESTED"})
    );
    Ok(())
}
