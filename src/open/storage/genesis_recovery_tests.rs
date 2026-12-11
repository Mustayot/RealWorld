//! An actual process exit at fixed points in fresh initialization, before Drop can roll back.
use super::*;
use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "../../../tests/support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

const CUT: &str = "REALWORLD_UNIT_TEST_OPEN_GENESIS_CUT";
const DB: &str = "REALWORLD_UNIT_TEST_OPEN_GENESIS_PATH";
pub(super) fn cut(stage: &str) {
    if std::env::var(CUT).ok().as_deref() == Some(stage) {
        std::process::exit(97);
    }
}
fn pack() -> crate::WorldPackSnapshot {
    crate::WorldPackSnapshot::new(
        "genesis-world",
        "1",
        vec![crate::WorldRule::public("public", "public rule")],
    )
    .unwrap()
}
#[test]
fn child_initializes_disposable_open_store() {
    if let Some(path) = std::env::var_os(DB) {
        OpenStore::create(path, &pack(), "branch").unwrap();
    }
}
#[test]
fn interrupted_genesis_is_never_published_partially() {
    for stage in [
        "schema",
        "schema_version",
        "registry_managed",
        "initial_projection",
    ] {
        let dir = std::env::temp_dir().join(format!(
            "rw-genesis-{}-{}-{stage}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("fresh.db");
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "open_storage::genesis_recovery_tests::child_initializes_disposable_open_store",
            ])
            .env(CUT, stage)
            .env(DB, &path)
            .output_bounded()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(97),
            "child missed {stage}: {}",
            String::from_utf8_lossy(&child.stdout)
        );
        {
            let conn = Connection::open(&path).unwrap();
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='open_v1_meta')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(!exists, "published partial schema at {stage}");
        }
        for _ in 0..2 {
            assert_eq!(
                OpenStore::create(&path, &pack(), "branch")
                    .unwrap()
                    .head_seq()
                    .unwrap(),
                0
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
