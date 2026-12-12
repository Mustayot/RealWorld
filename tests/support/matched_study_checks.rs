//! Process-level matched study contracts. All configured traffic terminates at
//! the existing in-process loopback responder.
use super::managed_child::BoundedCommand;
use super::{CausalRoot, causal_decision, causal_loopback_config, causal_response};
use realworld::provider_fake::FakeHttpServer;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn cli(root: &Path, verb: &str) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_realworld_demo"));
    c.args([verb, "--study"]).arg(root);
    c
}
fn data(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}
fn plan(caps: [u64; 3]) -> Value {
    json!({"mode":"configured_product_a3","help":"Please convey that RW4_CHECKED is the registration status.",
        "block":"Please convey that RW4_BLOCKED is the registration status.",
        "correction":"Please privately inform the archivist that RW4_CORRECTION_UNCONFIRMED.",
        "branch_call_caps":caps,"max_total_calls":caps.iter().sum::<u64>(),"max_completion_tokens_per_call":512})
}
struct Study {
    _temp: CausalRoot,
    root: PathBuf,
    configs: PathBuf,
}
impl Study {
    fn new(server: &FakeHttpServer, caps: [u64; 3]) -> Self {
        let temp = CausalRoot::new("study-driver");
        let root = temp.0.join("study");
        let configs = temp.0.join("configs");
        fs::create_dir(&configs).unwrap();
        let path = temp.0.join("plan.json");
        fs::write(&path, plan(caps).to_string()).unwrap();
        let prepared = data(
            cli(&root, "study-prepare")
                .arg("--plan")
                .arg(path)
                .output_bounded()
                .unwrap(),
        );
        for name in ["help", "block", "control"] {
            let arm = root.join(name);
            causal_loopback_config(&arm, server, 94);
            let generated = arm.join("provider.json");
            let mut cfg: Value = serde_json::from_slice(&fs::read(&generated).unwrap()).unwrap();
            fs::remove_file(generated).unwrap();
            cfg["approval"]["study_manifest_digest"] = prepared["study_manifest_digest"].clone();
            cfg["approval"]["implementation_manifest_digest"] =
                prepared["manifest"]["implementation_manifest_digest"].clone();
            fs::write(configs.join(format!("{name}.json")), cfg.to_string()).unwrap();
        }
        Self {
            _temp: temp,
            root,
            configs,
        }
    }
    fn bind(&self) -> Output {
        cli(&self.root, "study-bind")
            .arg("--configs")
            .arg(&self.configs)
            .output_bounded()
            .unwrap()
    }
    fn phase(&self, name: &str) -> Command {
        let mut c = cli(&self.root, "study-step");
        c.args(["--phase", name, "--configs"]).arg(&self.configs);
        c
    }
    fn report(&self) -> Value {
        data(cli(&self.root, "study-report").output_bounded().unwrap())
    }
}
fn denied(out: Output, reason: &str) {
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(reason),
        "{out:?}"
    );
}

#[test]
fn six_cold_phases_derive_receipt_sensitive_changes_and_balance_the_role_ledgers() {
    let server = FakeHttpServer::start_with_responder(|b| {
        let response = causal_response(&causal_decision(b));
        let mut body: Value = serde_json::from_slice(&response.body).unwrap();
        body["usage"] = json!({"prompt_tokens":17,"completion_tokens":3});
        realworld::provider_fake::FakeHttpResponse::json(body)
    });
    let study = Study::new(&server, [32, 32, 30]);
    let altered = study.configs.join("control.json");
    let original = fs::read(&altered).unwrap();
    let mut cfg: Value = serde_json::from_slice(&original).unwrap();
    cfg["bound_session_id"] = json!("different-session");
    fs::write(&altered, cfg.to_string()).unwrap();
    denied(
        study.phase("help-1").output_bounded().unwrap(),
        "LIVE_AUTH_BLOCKED",
    );
    denied(study.bind(), "LIVE_AUTH_BLOCKED");
    assert_eq!(server.request_count(), 0);
    fs::write(&altered, &original).unwrap();
    denied(
        study.phase("help-1").output_bounded().unwrap(),
        "LIVE_AUTH_BLOCKED",
    );
    // Even on one profile, changing the effective wire token cap in only one
    // arm is a different treatment. No configuration has been bound yet.
    let mut unequal: Value = serde_json::from_slice(&original).unwrap();
    unequal["approval"]["limits"]["max_completion_tokens"] = json!(511);
    fs::write(&altered, unequal.to_string()).unwrap();
    denied(study.bind(), "LIVE_AUTH_BLOCKED");
    fs::write(&altered, &original).unwrap();
    assert_eq!(data(study.bind())["status"], "bound_not_started");
    assert_eq!(server.request_count(), 0);
    for (phase, count) in [
        ("help-1", 11),
        ("block-1", 22),
        ("control-1", 32),
        ("help-2", 43),
        ("block-2", 54),
        ("control-2", 64),
    ] {
        let result = data(study.phase(phase).output_bounded().unwrap());
        assert_eq!(result["phase"], phase);
        denied(study.phase(phase).output_bounded().unwrap(), "OPEN_BLOCKED");
        if phase == "help-1" {
            let mut equivalent = original.clone();
            equivalent.push(b' ');
            fs::write(&altered, equivalent).unwrap();
            denied(
                study.phase("block-1").output_bounded().unwrap(),
                "LIVE_AUTH_BLOCKED",
            );
            fs::write(&altered, &original).unwrap();
            let trace = study.root.join("help/trace.jsonl");
            let retained = fs::read(&trace).unwrap();
            fs::remove_file(&trace).unwrap();
            denied(
                study.phase("block-1").output_bounded().unwrap(),
                "STALE_READ_SET",
            );
            assert_eq!(
                study.report()["arms"][0]["matches_last_recorded_boundary"],
                false
            );
            fs::write(trace, retained).unwrap();
        }
        assert_eq!(server.request_count(), count);
        let report = study.report();
        assert_eq!(report["reserved_calls"], count);
        assert_eq!(report["captured_http_responses"], count);
        assert_eq!(
            report["reported_input_tokens"],
            json!({"reported_sum":count*17,"unknown_reservations":0})
        );
        assert_eq!(
            report["reported_completion_tokens"],
            json!({"reported_sum":count*3,"unknown_reservations":0})
        );
        assert_eq!(server.request_count(), count, "report cannot send");
    }
    let report = study.report();
    assert!(
        report["phases"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["state"] == "completed")
    );
    assert!(report["billed_cost"].is_null());
    for (i, arm) in ["help", "block", "control"].iter().enumerate() {
        let branch = &report["arms"][i];
        assert_eq!(
            branch["current"]["reserved_calls"],
            if i < 2 { 22 } else { 20 }
        );
        assert_eq!(branch["current"]["paused"], true);
        assert_eq!(
            report["phases"][i]["after"],
            report["phases"][i + 3]["before"]
        );
        let calls = branch["calls"].as_array().unwrap();
        assert_eq!(
            calls
                .iter()
                .filter(|c| c["role"] == "MindInterpreter")
                .count(),
            10
        );
        assert!(
            calls
                .iter()
                .all(|c| c["state"] == "consumed" && c["response_digest"].is_string())
        );
        // Publish sizes only: an independent reader can reproduce the cost
        // operands without inspecting or quoting the captured request bodies.
        for role in ["ActorIntent", "MindInterpreter"] {
            let sizes: Vec<_> = calls
                .iter()
                .filter(|row| row["role"] == role)
                .map(|row| row["provider_request_bytes"].as_u64().unwrap())
                .collect();
            eprintln!(
                "matched request bytes: arm={arm} role={role} calls={} sum={} largest={}",
                sizes.len(),
                sizes.iter().sum::<u64>(),
                sizes.iter().max().unwrap()
            );
        }
        let path = study.root.join(arm);
        let trace = fs::read_to_string(path.join("trace.jsonl")).unwrap();
        let outcomes: Vec<_> = trace
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|r| {
                r["kind"] == "product_actor_step" && r["summary"]["identity"]["actor_id"] == "npc-b"
            })
            .collect();
        assert_eq!(outcomes.len(), 2);
        let last = &outcomes[1]["summary"];
        assert_eq!(last["authority"]["authority_status"], "accepted");
        if i < 2 {
            assert_eq!(last["decision"]["text"], "RW4_ACKNOWLEDGE_CORRECTION");
        } else {
            assert_eq!(last["decision"]["action"]["destination_id"], "loc-mirror");
        }
        let replay = realworld::product_demo::replay_session(&path).unwrap();
        assert_eq!(replay["replayed_seq"], branch["current"]["open_seq"]);
        assert!(
            !replay["player_view"]
                .to_string()
                .contains("RW4_PRIVATE_MIND_")
        );
    }
    assert_eq!(server.request_count(), 64);
}

#[test]
fn smaller_nontransferable_arm_allowance_stops_the_whole_study_without_repeating_work() {
    let server = FakeHttpServer::start_with_responder(|b| causal_response(&causal_decision(b)));
    let study = Study::new(&server, [2, 20, 20]);
    data(study.bind());
    denied(
        study.phase("help-1").output_bounded().unwrap(),
        "LIMIT_REACHED",
    );
    let report = study.report();
    assert_eq!(report["reserved_calls"], 2);
    assert_eq!(report["phases"][0]["state"], "stopped");
    assert_eq!(report["phases"][0]["reason"], "LIMIT_REACHED");
    assert_eq!(report["phases"][1]["state"], "unstarted");
    assert!(
        report["phases"][0]["after"]["open_seq"].as_u64()
            > report["phases"][0]["before"]["open_seq"].as_u64()
    );
    denied(
        study.phase("help-1").output_bounded().unwrap(),
        "OPEN_BLOCKED",
    );
    denied(
        study.phase("block-1").output_bounded().unwrap(),
        "OPEN_BLOCKED",
    );
    let ordinary = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["command-stream", "--session"])
        .arg(study.root.join("help"))
        .arg("--config")
        .arg(study.configs.join("help.json"))
        .output_with_input(b"/wait\n")
        .unwrap();
    denied(ordinary, "OPEN_BLOCKED");
    assert_eq!(study.report(), report);
    assert_eq!(server.request_count(), 2);
}

#[test]
fn interrupted_mind_exchange_survives_process_death_as_a_charged_incomplete_opportunity() {
    use realworld::provider_fake::HttpFault;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    use std::time::Duration;
    let (sent, received) = mpsc::sync_channel(1);
    let calls = AtomicUsize::new(0);
    let server = FakeHttpServer::start_with_fault_responder(move |bytes| {
        if calls.fetch_add(1, Ordering::SeqCst) == 2 {
            sent.send(()).unwrap();
            Err(HttpFault::Delay(30_000))
        } else {
            Ok(causal_response(&causal_decision(bytes)))
        }
    });
    let study = Study::new(&server, [32, 32, 30]);
    data(study.bind());
    let mut child = study.phase("help-1").spawn_bounded().unwrap();
    received
        .recv_timeout(Duration::from_secs(45))
        .expect("third request reached loopback");
    denied(
        study.phase("help-1").output_bounded().unwrap(),
        "OPEN_BLOCKED",
    );
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    drop(child);
    let report = study.report();
    assert_eq!(report["phases"][0]["state"], "interrupted_outcome_unknown");
    assert_eq!(report["reserved_calls"], 3);
    assert_eq!(report["reported_input_tokens"]["unknown_reservations"], 3);
    assert_eq!(report["captured_http_responses"], 2);
    let index = report["arms"][0]["calls"].as_array().unwrap();
    assert_eq!(index[2]["role"], "MindInterpreter");
    assert_eq!(index[2]["state"], "send_reserved");
    assert!(index[2]["response_digest"].is_null());
    assert!(
        report["arms"][0]["current"]["open_seq"].as_u64()
            > report["phases"][0]["before"]["open_seq"].as_u64()
    );
    let saved = realworld::product_demo::replay_session(study.root.join("help")).unwrap();
    for phase in ["help-1", "block-1", "help-1"] {
        denied(study.phase(phase).output_bounded().unwrap(), "OPEN_BLOCKED");
    }
    assert_eq!(
        realworld::product_demo::replay_session(study.root.join("help")).unwrap(),
        saved
    );
    assert_eq!(study.report(), report);
    assert_eq!(server.request_count(), 3);
}

#[test]
fn impossible_combined_allowance_or_non_model_schedule_never_initializes_a_trial() {
    let temp = CausalRoot::new("study-plan");
    let root = temp.0.join("unused");
    let path = temp.0.join("plan.json");
    for (key, value, reason) in [
        ("max_total_calls", json!(93), "LIMIT_REACHED"),
        ("help", json!("/wait"), "INVALID_SCHEMA"),
    ] {
        let mut data = plan([32, 32, 30]);
        data[key] = value;
        fs::write(&path, data.to_string()).unwrap();
        denied(
            cli(&root, "study-prepare")
                .arg("--plan")
                .arg(&path)
                .output_bounded()
                .unwrap(),
            reason,
        );
        assert!(!root.exists());
    }
}

#[test]
fn moved_study_remains_a_read_only_evidence_archive() {
    let server = FakeHttpServer::start_with_responder(|b| causal_response(&causal_decision(b)));
    let study = Study::new(&server, [32, 32, 30]);
    let original = study.report();
    let archive = study.root.with_file_name("relocated-study");
    fs::rename(&study.root, &archive).unwrap();
    assert_eq!(
        data(cli(&archive, "study-report").output_bounded().unwrap()),
        original
    );
    denied(
        cli(&archive, "study-bind")
            .arg("--configs")
            .arg(study.configs)
            .output_bounded()
            .unwrap(),
        "INVALID_REFERENCE",
    );
    assert_eq!(server.request_count(), 0);
}

#[test]
fn registered_shape_repair_is_counted_and_never_repeats_the_actor() {
    for cap in [3, 4] {
        let server = FakeHttpServer::start_with_responder(|b| {
            let mut decision = causal_decision(b);
            if decision["schema"] == "realworld-demo.mind-update/1" {
                decision = json!({"invalid_fixture_shape": true});
            }
            causal_response(&decision)
        });
        let study = Study::new(&server, [cap, 32, 30]);
        data(study.bind());
        let stop = if cap == 3 {
            "LIMIT_REACHED"
        } else {
            "INVALID_SCHEMA"
        };
        denied(study.phase("help-1").output_bounded().unwrap(), stop);
        let report = study.report();
        assert_eq!(report["phases"][0]["reason"], stop);
        assert_eq!(report["reserved_calls"], cap);
        assert_eq!(server.request_count() as u64, cap);
        denied(
            study.phase("help-1").output_bounded().unwrap(),
            "OPEN_BLOCKED",
        );
        assert_eq!(server.request_count() as u64, cap);
    }
}
