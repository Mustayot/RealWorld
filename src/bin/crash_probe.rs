#[cfg(not(feature = "fault-injection"))]
fn main() {
    eprintln!("crash_probe is test-only; rebuild with --features fault-injection");
    std::process::exit(2);
}

#[cfg(feature = "fault-injection")]
fn main() {
    use realworld::{AuthContext, BranchRewriteSpec, PauseAck, Runtime};

    const KEY: &str = "wp1-fault-crash-move";
    let mut args = std::env::args_os().skip(1);
    let Some(db_path) = args.next() else {
        eprintln!(
            "usage: crash_probe <database-path> <phase> [checkpoint-id branch-id operation-id]"
        );
        std::process::exit(2);
    };
    let Some(phase) = args.next().and_then(|s| s.into_string().ok()) else {
        eprintln!("crash_probe requires one explicit phase");
        std::process::exit(2);
    };
    let trailing: Vec<String> = args
        .map(|value| value.into_string().unwrap_or_default())
        .collect();

    let allowed = [
        "AfterEvent",
        "AfterProjection",
        "AfterReceipts",
        "AfterTasks",
        "AfterIdempotency",
        "AfterOutbox",
        "AfterCommit",
        "BranchStageInitAfterCreate",
        "BranchStageCreated",
        "BranchStageVerified",
        "BranchRenameBefore",
        "BranchRenameAfter",
        "BranchRegistryPublishBefore",
        "BranchRegistryPublishAfter",
        "BranchAckBefore",
        "BranchAckAfter",
        "ChildEpochCommittedBeforeRegistryFollowup",
    ];
    if !allowed.contains(&phase.as_str()) {
        eprintln!("unsupported test phase: {phase}");
        std::process::exit(2);
    }
    if std::env::var("REALWORLD_WP1_CRASH_AT").ok().as_deref() != Some(phase.as_str()) {
        eprintln!("REALWORLD_WP1_CRASH_AT must exactly match phase {phase}");
        std::process::exit(2);
    }

    let fork_publish_phases = [
        "BranchStageInitAfterCreate",
        "BranchStageCreated",
        "BranchStageVerified",
        "BranchRenameBefore",
        "BranchRenameAfter",
        "BranchRegistryPublishBefore",
        "BranchRegistryPublishAfter",
        "BranchAckBefore",
        "BranchAckAfter",
    ];
    if fork_publish_phases.contains(&phase.as_str()) {
        if trailing.len() != 3 || trailing.iter().any(|value| value.is_empty()) {
            eprintln!(
                "usage: crash_probe <database-path> <fork-publish-phase> <checkpoint-id> <new-branch-id> <operation-id>"
            );
            std::process::exit(2);
        }
        let mut runtime = Runtime::open(db_path).unwrap_or_else(|error| {
            eprintln!("open failed: {}", error.code());
            std::process::exit(3);
        });
        let status = runtime.status().unwrap_or_else(|error| {
            eprintln!("status failed: {}", error.code());
            std::process::exit(4);
        });
        let fence = PauseAck {
            head_seq: status.head_seq,
            sim_time_ms: status.sim_time_ms,
            run_epoch: status.run_epoch,
        };
        let spec = BranchRewriteSpec {
            checkpoint_id: trailing[0].clone(),
            new_branch_id: trailing[1].clone(),
            operation_id: trailing[2].clone(),
            reason: "process interruption after stage create".into(),
            replacement_effect: None,
        };
        if let Err(error) = runtime.rewrite_history(&AuthContext::Administrator, &fence, spec) {
            eprintln!("stage rewrite returned: {}", error.code());
            std::process::exit(5);
        }
        std::process::exit(0);
    }

    if !trailing.is_empty() {
        eprintln!("crash_probe accepts only a database path and phase");
        std::process::exit(2);
    }

    let mut runtime = Runtime::open(db_path).unwrap_or_else(|error| {
        eprintln!("open failed: {}", error.code());
        std::process::exit(3);
    });
    let binding = runtime.run().unwrap_or_else(|error| {
        eprintln!("run failed: {}", error.code());
        std::process::exit(4);
    });
    if let Err(error) = runtime.start_move(
        &AuthContext::Npc("npc-a".into()),
        &binding,
        KEY,
        "reading_room",
    ) {
        eprintln!("start_move failed: {}", error.code());
        std::process::exit(5);
    }

    if phase == "AfterCommit" {
        std::process::exit(87);
    }

    // Reaching here means the requested transaction hook did not fire.
    std::process::exit(0);
}
