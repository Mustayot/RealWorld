#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use realworld::{
    Action, ActionIntent, ActionStep, AuthContext, BarrierChoice, Binding, BranchRewriteSpec,
    ConfigPatch, DecisionOpportunitySpec, FaultPoint, GoalPlanSpec, GoalPlanStep,
    InterventionEffect, MockEffect, Runtime, Statement, StepBudget, SummaryInput,
};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

const HOT_JOURNAL_DB_ENV: &str = "REALWORLD_WP5B4A_HOT_JOURNAL_DB";
const HOT_JOURNAL_STATUS_ENV: &str = "REALWORLD_WP5B4A_HOT_JOURNAL_STATUS";

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "realworld-wp5b4a-{label}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("temporary root");
        Self { path }
    }

    fn db(&self, name: &str) -> PathBuf {
        self.path.join(format!("{name}.sqlite"))
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn mark_managed(path: &Path, version: Option<&str>, digest: Option<&str>) {
    let conn = Connection::open(path).expect("marker connection");
    insert_markers(&conn, version, digest);
}

fn insert_markers(conn: &Connection, version: Option<&str>, digest: Option<&str>) {
    for (key, value) in [
        ("authority_contract_version", version),
        ("authority_key_digest", digest),
    ] {
        if let Some(value) = value {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                params![key, value],
            )
            .expect("marker row");
        }
    }
}

fn wal_world(name: &str, version: Option<&str>, digest: Option<&str>) -> (TempRoot, PathBuf) {
    let root = TempRoot::new(name);
    let (path, runtime) = world(&root, name);
    drop(runtime);
    let conn = Connection::open(&path).expect("wal fixture connection");
    conn.pragma_update(None, "journal_mode", "WAL")
        .expect("enable WAL");
    insert_markers(&conn, version, digest);
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint WAL fixture");
    drop(conn);
    let header = std::fs::read(&path).expect("WAL fixture header");
    assert_eq!(&header[..16], b"SQLite format 3\0");
    assert_eq!(header[18], 2);
    assert_eq!(header[19], 2);
    assert!(
        !path
            .with_file_name(format!("{}-wal", path.display()))
            .exists(),
        "WAL fixture must be quiescent"
    );
    assert!(
        !path
            .with_file_name(format!("{}-shm", path.display()))
            .exists(),
        "WAL fixture must be quiescent"
    );
    (root, path)
}

fn directory_snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(root)
        .expect("directory snapshot")
        .map(|entry| {
            let entry = entry.expect("directory entry");
            let file_type = entry.file_type().expect("file type");
            assert!(file_type.is_file(), "unexpected directory entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = std::fs::read(entry.path()).expect("directory bytes");
            (name, bytes)
        })
        .collect()
}

fn print_directory_snapshot(label: &str, snapshot: &BTreeMap<String, Vec<u8>>) {
    println!("WAL_EVIDENCE label={label} file_count={}", snapshot.len());
    for (name, bytes) in snapshot {
        println!(
            "WAL_EVIDENCE label={label} file={name} bytes={} sha256={:x}",
            bytes.len(),
            base16ct::HexDisplay(&Sha256::digest(bytes))
        );
    }
}

fn persist_fixture_evidence(
    env_name: &str,
    source_path: &Path,
    label: &str,
    snapshot: &BTreeMap<String, Vec<u8>>,
) {
    let Some(base) = std::env::var_os(env_name) else {
        return;
    };
    let directory = PathBuf::from(base).join(label);
    std::fs::create_dir_all(&directory).expect("WAL evidence directory");
    let mut file_set = String::new();
    for (name, bytes) in snapshot {
        std::fs::write(directory.join(name), bytes).expect("WAL evidence bytes");
        file_set.push_str(&format!(
            "{name}\tbytes={}\tsha256={:x}\n",
            bytes.len(),
            base16ct::HexDisplay(&Sha256::digest(bytes))
        ));
    }
    std::fs::write(directory.join("file-set-sha256.txt"), file_set).expect("WAL evidence file set");
    if label == "before" {
        let header = std::fs::read(source_path).expect("WAL evidence header");
        let signature = header[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let header_report = format!(
            "signature_hex={signature}\nheader_offset_18={}\nheader_offset_19={}\nsha256={:x}\n",
            header[18],
            header[19],
            base16ct::HexDisplay(&Sha256::digest(&header))
        );
        std::fs::write(directory.join("sqlite-header.txt"), header_report)
            .expect("WAL evidence header report");
    }
    println!(
        "WAL_EVIDENCE fixture_dir={} label={label}",
        directory.display()
    );
}

fn persist_wal_evidence(source_path: &Path, label: &str, snapshot: &BTreeMap<String, Vec<u8>>) {
    persist_fixture_evidence(
        "REALWORLD_WP5B4A_WAL_FIXTURE_DIR",
        source_path,
        label,
        snapshot,
    );
}

fn persist_secondary_wal_evidence(
    source_path: &Path,
    label: &str,
    snapshot: &BTreeMap<String, Vec<u8>>,
) {
    persist_fixture_evidence(
        "REALWORLD_WP5B4A_SECONDARY_WAL_FIXTURE_DIR",
        source_path,
        label,
        snapshot,
    );
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().expect("database file name").to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

fn rollback_journal_header_is_ready(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.file_type().is_file() || metadata.len() <= 512 {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    bytes.len() >= 16
        && bytes[..8] == [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]
        && bytes[8..16].iter().any(|byte| *byte != 0)
}

fn stage_path_from_registry(registry: &Path, operation_id: &str) -> PathBuf {
    let conn = Connection::open(registry).expect("external registry connection");
    let stage_path: String = conn
        .query_row(
            "SELECT json_extract(json, '$.stage_path') FROM registry_operations WHERE operation_id = ?1",
            params![operation_id],
            |row| row.get(0),
        )
        .expect("stage path");
    PathBuf::from(stage_path)
}

fn final_path_from_source(source: &Path, branch_id: &str) -> PathBuf {
    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .expect("source database stem");
    source.with_file_name(format!("{stem}.{branch_id}.sqlite"))
}

fn delete_external_operation_and_branch(registry: &Path, operation_id: &str, branch_id: &str) {
    let mut conn = Connection::open(registry).expect("external registry connection");
    let tx = conn
        .transaction()
        .expect("external registry delete transaction");
    assert_eq!(
        tx.execute(
            "DELETE FROM registry_operations WHERE operation_id = ?1",
            params![operation_id],
        )
        .expect("delete operation row"),
        1
    );
    assert_eq!(
        tx.execute(
            "DELETE FROM registry_branches WHERE branch_id = ?1",
            params![branch_id],
        )
        .expect("delete child branch row"),
        1
    );
    tx.commit().expect("commit external registry deletes");
}

fn assert_external_operation_and_branch_rows(registry: &Path, operation_id: &str, branch_id: &str) {
    let conn = Connection::open(registry).expect("external registry connection");
    let operation_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM registry_operations WHERE operation_id = ?1",
            params![operation_id],
            |row| row.get(0),
        )
        .expect("count operation rows");
    let child_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM registry_branches WHERE branch_id = ?1",
            params![branch_id],
            |row| row.get(0),
        )
        .expect("count child branch rows");
    let source_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM registry_branches WHERE branch_id = 'branch-baseline'",
            [],
            |row| row.get(0),
        )
        .expect("count source branch rows");
    assert_eq!(operation_count, 0, "operation row was recreated");
    assert_eq!(child_count, 0, "child branch row was recreated");
    assert_eq!(source_count, 1, "source/genesis branch row disappeared");
}

#[test]
fn managed_hot_journal_child() {
    let Some(db) = std::env::var_os(HOT_JOURNAL_DB_ENV) else {
        return;
    };
    let Some(status_path) = std::env::var_os(HOT_JOURNAL_STATUS_ENV) else {
        return;
    };
    let db = PathBuf::from(db);
    let status_path = PathBuf::from(status_path);
    let journal = sibling_path(&db, "-journal");
    let result = (|| -> std::result::Result<(), String> {
        let started = Instant::now();
        eprintln!("W13 hot-journal child started");
        let mut conn = Connection::open(&db).map_err(|error| format!("open: {error}"))?;
        conn.pragma_update(None, "journal_mode", "DELETE")
            .map_err(|error| format!("journal mode: {error}"))?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|error| format!("synchronous: {error}"))?;
        conn.pragma_update(None, "cache_size", -1_i64)
            .map_err(|error| format!("cache size: {error}"))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS wp5b4a_hot_journal_probe(
                 id INTEGER PRIMARY KEY,
                 payload BLOB NOT NULL
             )",
        )
        .map_err(|error| format!("probe table: {error}"))?;
        // Commit the complete seed together before the separate transaction
        // that will deliberately leave an uncommitted rollback journal.
        let seed = conn
            .transaction()
            .map_err(|error| format!("begin probe seed: {error}"))?;
        for id in 1_i64..=64 {
            seed.execute(
                "INSERT OR REPLACE INTO wp5b4a_hot_journal_probe(id, payload) VALUES (?1, ?2)",
                params![id, vec![b'A'; 900]],
            )
            .map_err(|error| format!("probe seed {id}: {error}"))?;
        }
        seed.commit()
            .map_err(|error| format!("commit probe seed: {error}"))?;
        eprintln!("W13 probe seed committed after {:?}", started.elapsed());
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|error| format!("begin immediate: {error}"))?;
        for id in 1_i64..=64 {
            conn.execute(
                "UPDATE wp5b4a_hot_journal_probe SET payload = ?1 WHERE id = ?2",
                params![vec![b'B'; 900], id],
            )
            .map_err(|error| format!("probe update {id}: {error}"))?;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if rollback_journal_header_is_ready(&journal) {
                std::fs::write(&status_path, b"READY")
                    .map_err(|error| format!("ready: {error}"))?;
                loop {
                    thread::sleep(Duration::from_secs(60));
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err("valid non-zero rollback-journal header was not observed".into())
    })();
    if let Err(reason) = result {
        let _ = std::fs::write(&status_path, format!("ERROR {reason}"));
        std::process::exit(2);
    }
}

fn external_registry_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().expect("database stem").to_os_string();
    let mut name = stem;
    name.push(".wp3c-registry.sqlite");
    path.with_file_name(name)
}

fn convert_to_wal(path: &Path) {
    let conn = Connection::open(path).expect("WAL conversion connection");
    conn.pragma_update(None, "journal_mode", "WAL")
        .expect("enable WAL");
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint converted database");
    drop(conn);
    let header = std::fs::read(path).expect("converted header");
    assert_eq!(&header[..16], b"SQLite format 3\0");
    assert_eq!(header[18], 2);
    assert_eq!(header[19], 2);
    assert!(!sibling_path(path, "-wal").exists());
    assert!(!sibling_path(path, "-shm").exists());
}

fn directory_identity_snapshot(root: &Path) -> BTreeMap<String, String> {
    std::fs::read_dir(root)
        .expect("directory identity snapshot")
        .map(|entry| {
            let entry = entry.expect("directory identity entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let metadata = std::fs::symlink_metadata(entry.path()).expect("identity metadata");
            let file_type = metadata.file_type();
            let identity = if file_type.is_symlink() {
                format!(
                    "symlink:{}",
                    std::fs::read_link(entry.path())
                        .expect("symlink target")
                        .display()
                )
            } else if file_type.is_file() {
                let bytes = std::fs::read(entry.path()).expect("identity bytes");
                format!(
                    "file:{}:{:x}",
                    bytes.len(),
                    base16ct::HexDisplay(&Sha256::digest(bytes))
                )
            } else {
                format!("other:{}", metadata.len())
            };
            (name, identity)
        })
        .collect()
}

fn try_create_file_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
}

fn world(root: &TempRoot, name: &str) -> (PathBuf, Runtime) {
    let path = root.db(name);
    let runtime =
        Runtime::create_administration_scenario(&path, 41, realworld::MockScenario::default())
            .expect("legacy world");
    (path, runtime)
}

fn current_binding(runtime: &Runtime) -> Binding {
    let status = runtime.status().expect("status");
    Binding {
        run_epoch: status.run_epoch,
        writer_generation: status.writer_generation,
    }
}

fn marked_world(name: &str) -> (TempRoot, PathBuf, Runtime, Binding) {
    let root = TempRoot::new(name);
    let (path, runtime) = world(&root, name);
    let binding = current_binding(&runtime);
    mark_managed(&path, Some("wp5b3b/managed"), Some("digest"));
    (root, path, runtime, binding)
}

fn file_family_snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(root)
        .expect("file family")
        .map(|entry| {
            let entry = entry.expect("file family entry");
            let file_type = entry.file_type().expect("file type");
            assert!(file_type.is_file(), "unexpected directory entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = std::fs::read(entry.path()).expect("file bytes");
            (name, bytes)
        })
        .collect()
}

fn assert_code<T: std::fmt::Debug>(result: realworld::Result<T>, code: &str) {
    assert_eq!(result.expect_err("operation must fail").code(), code);
}

#[test]
fn legacy_world_remains_writable() {
    let root = TempRoot::new("legacy");
    let (_path, mut runtime) = world(&root, "legacy");
    let binding = runtime.run().expect("legacy run");
    assert_eq!(binding.writer_generation, 1);
    runtime.pause("user").expect("legacy pause");
}

#[test]
fn wal_marked_open_rejects_before_sqlite_sidecar_creation() {
    let (root, path) = wal_world("wal-open", Some("wp5b3b/managed"), Some("digest"));
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("before-open", &before);
    persist_wal_evidence(&path, "before", &before);
    let header = std::fs::read(&path).expect("header before open");
    println!(
        "WAL_EVIDENCE header18={} header19={} sha256={:x}",
        header[18],
        header[19],
        base16ct::HexDisplay(&Sha256::digest(&header))
    );
    assert_code(Runtime::open(&path), "SOURCE_FILE_FAMILY_UNCERTAIN");
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("after-open", &after);
    persist_wal_evidence(&path, "after", &after);
    assert_eq!(before, after, "Runtime::open changed WAL file family");
}

#[test]
fn wal_marked_read_only_open_rejects_before_sqlite_sidecar_creation() {
    let (root, path) = wal_world("wal-read-only", Some("wp5b3b/managed"), Some("digest"));
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("before-read-only", &before);
    assert_code(
        Runtime::open_read_only(&path),
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("after-read-only", &after);
    assert_eq!(before, after, "read-only open changed WAL file family");
}

#[test]
fn wal_partial_markers_fail_closed_before_authority_marker_read() {
    for (name, version, digest) in [
        ("wal-version-only", Some("wp5b3b/managed"), None),
        ("wal-digest-only", None, Some("digest")),
        ("wal-empty-version", Some(""), None),
        ("wal-empty-digest", None, Some("")),
    ] {
        let (root, path) = wal_world(name, version, digest);
        let before = directory_snapshot(&root.path);
        assert_code(Runtime::open(&path), "SOURCE_FILE_FAMILY_UNCERTAIN");
        assert_code(
            Runtime::open_read_only(&path),
            "SOURCE_FILE_FAMILY_UNCERTAIN",
        );
        assert_eq!(
            before,
            directory_snapshot(&root.path),
            "WAL family changed {name}"
        );
    }
}

#[test]
fn non_wal_marked_world_preserves_authority_guard_and_read_only_access() {
    let root = TempRoot::new("non-wal-managed");
    let (path, runtime) = world(&root, "non-wal-managed");
    drop(runtime);
    mark_managed(&path, Some("wp5b3b/managed"), Some("digest"));
    let before = directory_snapshot(&root.path);
    assert_code(Runtime::open(&path), "AUTHORITY_REQUIRED");
    Runtime::open_read_only(&path).expect("non-WAL marked world remains readable");
    assert_eq!(before, directory_snapshot(&root.path));
}

#[test]
fn existing_sidecars_reject_before_sqlite_open_without_file_changes() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let root = TempRoot::new(&format!("sidecar-{}", suffix.trim_start_matches('-')));
        let (path, runtime) = world(&root, "sidecar");
        drop(runtime);
        let sidecar = sibling_path(&path, suffix);
        let sidecar_bytes = format!("unsafe-sidecar:{suffix}").into_bytes();
        std::fs::write(&sidecar, &sidecar_bytes).expect("sidecar bytes");
        let before = directory_snapshot(&root.path);
        assert_code(Runtime::open(&path), "SOURCE_FILE_FAMILY_UNCERTAIN");
        assert_code(
            Runtime::open_read_only(&path),
            "SOURCE_FILE_FAMILY_UNCERTAIN",
        );
        assert_eq!(before, directory_snapshot(&root.path));
        assert_eq!(
            sidecar_bytes,
            std::fs::read(&sidecar).expect("sidecar after")
        );
    }
}

#[test]
fn symlink_sidecar_rejects_before_sqlite_open_when_supported() {
    let root = TempRoot::new("symlink-sidecar");
    let (path, runtime) = world(&root, "symlink-sidecar");
    drop(runtime);
    let target = root.path.join("sidecar-target");
    std::fs::write(&target, b"symlink target").expect("symlink target");
    let sidecar = sibling_path(&path, "-wal");
    if let Err(error) = try_create_file_symlink(&target, &sidecar) {
        println!("W06 symlink=SKIPPED error={error:?}");
        return;
    }
    let before = directory_identity_snapshot(&root.path);
    assert_code(Runtime::open(&path), "SOURCE_FILE_FAMILY_UNCERTAIN");
    assert_code(
        Runtime::open_read_only(&path),
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
    assert_eq!(before, directory_identity_snapshot(&root.path));
    println!("W06 symlink=REJECTED");
}

#[test]
fn external_registry_wal_rejects_read_only_open_before_sidecars() {
    let root = TempRoot::new("external-registry-wal-read-only");
    let (path, runtime) = world(&root, "external-registry-wal-read-only");
    drop(runtime);
    let registry = external_registry_path(&path);
    convert_to_wal(&registry);
    let before = directory_snapshot(&root.path);
    persist_secondary_wal_evidence(&registry, "before", &before);
    assert_code(
        Runtime::open_read_only(&path),
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
    let after = directory_snapshot(&root.path);
    persist_secondary_wal_evidence(&registry, "after", &after);
    assert_eq!(before, after);
}

#[test]
fn external_registry_wal_rejects_legacy_open_before_any_world_mutation() {
    let root = TempRoot::new("external-registry-wal-open");
    let (path, runtime) = world(&root, "external-registry-wal-open");
    drop(runtime);
    let registry = external_registry_path(&path);
    convert_to_wal(&registry);
    let before = directory_snapshot(&root.path);
    assert_code(Runtime::open(&path), "SOURCE_FILE_FAMILY_UNCERTAIN");
    assert_eq!(before, directory_snapshot(&root.path));
}

#[test]
fn external_registry_sidecars_reject_both_public_opens_without_changes() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let root = TempRoot::new(&format!(
            "external-registry-sidecar-{}",
            suffix.trim_start_matches('-')
        ));
        let (path, runtime) = world(&root, "external-registry-sidecar");
        drop(runtime);
        let registry = external_registry_path(&path);
        let sidecar = sibling_path(&registry, suffix);
        std::fs::write(&sidecar, format!("external-registry-sidecar:{suffix}")).expect("sidecar");
        let before = directory_snapshot(&root.path);
        assert_code(Runtime::open(&path), "SOURCE_FILE_FAMILY_UNCERTAIN");
        assert_code(
            Runtime::open_read_only(&path),
            "SOURCE_FILE_FAMILY_UNCERTAIN",
        );
        assert_eq!(before, directory_snapshot(&root.path));
    }
}

#[test]
fn external_registry_symlink_rejects_both_public_opens_when_supported() {
    let root = TempRoot::new("external-registry-symlink");
    let (path, runtime) = world(&root, "external-registry-symlink");
    drop(runtime);
    let registry = external_registry_path(&path);
    let target = root.path.join("external-registry-target.sqlite");
    std::fs::rename(&registry, &target).expect("move registry target");
    if let Err(error) = try_create_file_symlink(&target, &registry) {
        println!("W11 external-registry-symlink=SKIPPED error={error:?}");
        return;
    }
    let before = directory_identity_snapshot(&root.path);
    assert_code(Runtime::open(&path), "SOURCE_FILE_FAMILY_UNCERTAIN");
    assert_code(
        Runtime::open_read_only(&path),
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
    assert_eq!(before, directory_identity_snapshot(&root.path));
    println!("W11 external-registry-symlink=REJECTED");
}

#[test]
fn published_child_wal_rejects_before_branch_verification_sidecars() {
    let root = TempRoot::new("published-child-wal");
    let (_path, mut runtime) = world(&root, "published-child-wal");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(
            &AuthContext::Administrator,
            &fence,
            "published-child-wal-cp",
        )
        .expect("checkpoint source");
    let ack = runtime
        .rewrite_history(
            &AuthContext::Administrator,
            &fence,
            BranchRewriteSpec {
                checkpoint_id: checkpoint.checkpoint_id,
                new_branch_id: "branch-published-child-wal".into(),
                operation_id: "published-child-wal-op".into(),
                reason: "W12 WAL branch verification".into(),
                replacement_effect: None,
            },
        )
        .expect("publish child");
    drop(runtime);
    let child = PathBuf::from(&ack.branch_path);
    convert_to_wal(&child);
    let before = directory_snapshot(&root.path);
    assert_code(
        Runtime::open_read_only(&child),
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
    assert_eq!(before, directory_snapshot(&root.path));
}

#[test]
fn published_child_external_registry_wal_rejects_before_lineage_sidecars() {
    let root = TempRoot::new("published-child-registry-wal");
    let (path, mut runtime) = world(&root, "published-child-registry-wal");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(
            &AuthContext::Administrator,
            &fence,
            "published-child-registry-wal-cp",
        )
        .expect("checkpoint source");
    let ack = runtime
        .rewrite_history(
            &AuthContext::Administrator,
            &fence,
            BranchRewriteSpec {
                checkpoint_id: checkpoint.checkpoint_id,
                new_branch_id: "branch-published-child-registry-wal".into(),
                operation_id: "published-child-registry-wal-op".into(),
                reason: "W12 registry WAL branch verification".into(),
                replacement_effect: None,
            },
        )
        .expect("publish child");
    drop(runtime);
    let child = PathBuf::from(&ack.branch_path);
    let registry = external_registry_path(&path);
    convert_to_wal(&registry);
    let before = directory_snapshot(&root.path);
    assert_code(
        Runtime::open_read_only(&child),
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
    assert_eq!(before, directory_snapshot(&root.path));
}

#[test]
fn w13_hot_rollback_journal_stage_retry_is_terminal_and_side_effect_free() {
    let root = TempRoot::new("w13-hot-journal");
    let (path, mut runtime) = world(&root, "w13-hot-journal");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(&AuthContext::Administrator, &fence, "w13-hot-journal-cp")
        .expect("checkpoint source");
    let spec = BranchRewriteSpec {
        checkpoint_id: checkpoint.checkpoint_id.clone(),
        new_branch_id: "branch-w13-hot-journal".into(),
        operation_id: "w13-hot-journal-op".into(),
        reason: "W13 real hot rollback journal".into(),
        replacement_effect: None,
    };
    runtime.set_fault(Some(FaultPoint::BranchStageCreated));
    let first = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
        .expect_err("stage fault must leave a valid STAGED artifact");
    assert_eq!(first.code(), "INJECTED_FAULT");
    runtime.set_fault(None);

    let registry = external_registry_path(&path);
    let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
    assert!(stage_path.exists(), "fault must leave Stage main file");
    let journal = sibling_path(&stage_path, "-journal");
    assert!(!journal.exists(), "hot-journal child must start clean");
    let status_path = root.path.join("w13-hot-journal.status");
    let mut child = Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", "managed_hot_journal_child", "--nocapture"])
        .env(HOT_JOURNAL_DB_ENV, &stage_path)
        .env(HOT_JOURNAL_STATUS_ENV, &status_path)
        .spawn_bounded()
        .expect("spawn hot-journal child");
    // Allow the loaded runner to launch the harness, seed the database and
    // publish the journal status. The managed child has its own 120 s limit.
    let started = Instant::now();
    let deadline = started + Duration::from_secs(60);
    let status = loop {
        // Read the status once more even when the deadline has just expired.
        let expired = Instant::now() >= deadline;
        if let Ok(status) = std::fs::read_to_string(&status_path) {
            if status == "READY" || status.starts_with("ERROR ") {
                break Some(status);
            }
        }
        if let Some(exit) = child.try_wait().expect("poll hot-journal child") {
            break Some(format!("child exited before readiness: {exit}"));
        }
        if expired {
            break None;
        }
        thread::sleep(Duration::from_millis(20));
    };
    if status.as_deref() != Some("READY") {
        let reason = status.unwrap_or_else(|| "child readiness timed out".into());
        eprintln!(
            "W13 hot-journal readiness failed after {:?}: {reason}",
            started.elapsed()
        );
        if let Err(error) = child.kill() {
            eprintln!("W13 hot-journal child termination failed: {error}");
        }
        let output = child
            .wait_with_output()
            .expect("collect failed hot-journal child");
        panic!(
            "W13 hot-journal child did not reach READY after {:?}: reason={} exit={} journal_bytes={:?}\nstdout:\n{}\nstderr:\n{}",
            started.elapsed(),
            reason,
            output.status,
            std::fs::metadata(&journal)
                .ok()
                .map(|metadata| metadata.len()),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    println!("W13 hot-journal child READY after {:?}", started.elapsed());

    child
        .kill()
        .expect("kill hot-journal child after readiness");
    let exit = child.wait().expect("wait for killed hot-journal child");
    assert!(
        !exit.success(),
        "killed hot-journal child unexpectedly exited successfully: {exit}"
    );
    let journal_before = std::fs::read(&journal).expect("hot journal bytes after child kill");
    assert!(
        rollback_journal_header_is_ready(&journal),
        "killed child must leave a valid hot rollback journal"
    );
    assert!(
        stage_path.exists(),
        "Stage main must remain after child kill"
    );
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("W13-before", &before);
    let retry = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec)
        .expect_err("file-family uncertainty must stop Stage retry");
    assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("W13-after", &after);
    assert_eq!(before, after, "W13 retry changed the complete source root");
    assert_eq!(
        journal_before,
        std::fs::read(&journal).expect("journal after retry")
    );
    assert!(stage_path.exists(), "W13 retry must retain the Stage main");
    assert!(
        !root
            .path
            .read_dir()
            .expect("root entries")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".incomplete"))
    );
    println!("W13 status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true");
}

#[test]
fn w16_published_retry_preserves_file_family_uncertainty() {
    let root = TempRoot::new("w16-published-journal");
    let (_path, mut runtime) = world(&root, "w16-published-journal");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(
            &AuthContext::Administrator,
            &fence,
            "w16-published-journal-cp",
        )
        .expect("checkpoint source");
    let spec = BranchRewriteSpec {
        checkpoint_id: checkpoint.checkpoint_id,
        new_branch_id: "branch-w16-published-journal".into(),
        operation_id: "w16-published-journal-op".into(),
        reason: "W16 published retry error propagation".into(),
        replacement_effect: None,
    };
    let ack = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
        .expect("publish child");
    let child = PathBuf::from(&ack.branch_path);
    let sidecar = sibling_path(&child, "-journal");
    std::fs::write(&sidecar, b"W16 external journal sidecar").expect("published sidecar");
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("W16-before", &before);
    let retry = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec)
        .expect_err("published retry must preserve file-family uncertainty");
    assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("W16-after", &after);
    assert_eq!(before, after);
    println!("W16 status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true");
}

#[test]
fn w14_orphaned_stage_sidecars_without_main_are_terminal_and_side_effect_free() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let label = format!("w14-orphaned-{}", suffix.trim_start_matches('-'));
        let root = TempRoot::new(&label);
        let (path, mut runtime) = world(&root, &label);
        runtime.run().expect("run source");
        let fence = runtime.pause("user").expect("pause source");
        let checkpoint = runtime
            .create_checkpoint(&AuthContext::Administrator, &fence, &format!("{label}-cp"))
            .expect("checkpoint source");
        let spec = BranchRewriteSpec {
            checkpoint_id: checkpoint.checkpoint_id,
            new_branch_id: format!("branch-{label}"),
            operation_id: format!("{label}-op"),
            reason: "W14 orphaned Stage sidecar".into(),
            replacement_effect: None,
        };
        runtime.set_fault(Some(FaultPoint::BranchStageCreated));
        let first = runtime
            .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
            .expect_err("stage fault must leave a valid STAGED artifact");
        assert_eq!(first.code(), "INJECTED_FAULT");
        runtime.set_fault(None);

        let registry = external_registry_path(&path);
        let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
        let quarantine = root.path.join(format!("{label}.quarantine.sqlite"));
        std::fs::rename(&stage_path, &quarantine).expect("move Stage main only");
        let sidecar = sibling_path(&stage_path, suffix);
        let sidecar_bytes = format!("W14 orphaned sidecar {suffix}").into_bytes();
        std::fs::write(&sidecar, &sidecar_bytes).expect("orphaned sidecar");
        let before = directory_snapshot(&root.path);
        print_directory_snapshot(&format!("W14-{suffix}-before"), &before);
        let retry = runtime
            .rewrite_history(&AuthContext::Administrator, &fence, spec)
            .expect_err("orphaned sidecar must stop missing-main Stage creation");
        assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
        let after = directory_snapshot(&root.path);
        print_directory_snapshot(&format!("W14-{suffix}-after"), &after);
        assert_eq!(before, after);
        assert!(
            !stage_path.exists(),
            "orphaned-sidecar retry created Stage main"
        );
        assert!(quarantine.exists(), "test quarantine main disappeared");
        assert_eq!(
            sidecar_bytes,
            std::fs::read(&sidecar).expect("sidecar after retry")
        );
        println!(
            "W14 suffix={suffix} status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true"
        );
    }
}

#[test]
fn w17_orphaned_stage_sidecar_without_operation_row_is_terminal_and_side_effect_free() {
    let root = TempRoot::new("w17-orphaned-operation");
    let (path, mut runtime) = world(&root, "w17-orphaned-operation");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(
            &AuthContext::Administrator,
            &fence,
            "w17-orphaned-operation-cp",
        )
        .expect("checkpoint source");
    let spec = BranchRewriteSpec {
        checkpoint_id: checkpoint.checkpoint_id,
        new_branch_id: "branch-w17-orphaned-operation".into(),
        operation_id: "w17-orphaned-operation-op".into(),
        reason: "W17 orphaned Stage sidecar without operation row".into(),
        replacement_effect: None,
    };
    runtime.set_fault(Some(FaultPoint::BranchStageCreated));
    let first = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
        .expect_err("stage fault must leave a valid STAGED artifact");
    assert_eq!(first.code(), "INJECTED_FAULT");
    runtime.set_fault(None);

    let registry = external_registry_path(&path);
    let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
    let quarantine = root.path.join("w17-stage-quarantine.sqlite");
    std::fs::rename(&stage_path, &quarantine).expect("move Stage main to test quarantine");
    delete_external_operation_and_branch(&registry, &spec.operation_id, &spec.new_branch_id);
    let sidecar = sibling_path(&stage_path, "-journal");
    let sidecar_bytes = b"W17 orphaned sidecar without operation row".to_vec();
    std::fs::write(&sidecar, &sidecar_bytes).expect("orphaned sidecar");
    assert_external_operation_and_branch_rows(&registry, &spec.operation_id, &spec.new_branch_id);
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("W17-before", &before);

    let retry = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec)
        .expect_err("W17 orphaned sidecar must stop before registry recreation");
    assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("W17-after", &after);
    assert_eq!(before, after, "W17 retry changed the complete source root");
    assert_external_operation_and_branch_rows(
        &registry,
        "w17-orphaned-operation-op",
        "branch-w17-orphaned-operation",
    );
    assert!(!stage_path.exists(), "W17 retry created Stage main");
    assert!(quarantine.exists(), "W17 test quarantine main disappeared");
    assert_eq!(
        sidecar_bytes,
        std::fs::read(&sidecar).expect("W17 sidecar after retry")
    );
    println!("W17 status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true");
}

#[test]
fn w18_existing_stage_sidecar_without_operation_row_is_terminal_and_side_effect_free() {
    let root = TempRoot::new("w18-existing-operation");
    let (path, mut runtime) = world(&root, "w18-existing-operation");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(
            &AuthContext::Administrator,
            &fence,
            "w18-existing-operation-cp",
        )
        .expect("checkpoint source");
    let spec = BranchRewriteSpec {
        checkpoint_id: checkpoint.checkpoint_id,
        new_branch_id: "branch-w18-existing-operation".into(),
        operation_id: "w18-existing-operation-op".into(),
        reason: "W18 existing Stage sidecar without operation row".into(),
        replacement_effect: None,
    };
    runtime.set_fault(Some(FaultPoint::BranchStageCreated));
    let first = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
        .expect_err("stage fault must leave a valid STAGED artifact");
    assert_eq!(first.code(), "INJECTED_FAULT");
    runtime.set_fault(None);

    let registry = external_registry_path(&path);
    let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
    delete_external_operation_and_branch(&registry, &spec.operation_id, &spec.new_branch_id);
    let sidecar = sibling_path(&stage_path, "-journal");
    let sidecar_bytes = b"W18 existing Stage sidecar without operation row".to_vec();
    std::fs::write(&sidecar, &sidecar_bytes).expect("Stage sidecar");
    assert_external_operation_and_branch_rows(&registry, &spec.operation_id, &spec.new_branch_id);
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("W18-before", &before);

    let retry = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec)
        .expect_err("W18 Stage sidecar must stop before registry recreation");
    assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("W18-after", &after);
    assert_eq!(before, after, "W18 retry changed the complete source root");
    assert_external_operation_and_branch_rows(
        &registry,
        "w18-existing-operation-op",
        "branch-w18-existing-operation",
    );
    assert!(stage_path.exists(), "W18 Stage main disappeared");
    assert_eq!(
        sidecar_bytes,
        std::fs::read(&sidecar).expect("W18 sidecar after retry")
    );
    println!("W18 status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true");
}

#[test]
fn w19_orphaned_final_sidecars_without_operation_row_are_terminal_and_side_effect_free() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let label = format!("w19-final-orphan-{}", suffix.trim_start_matches('-'));
        let root = TempRoot::new(&label);
        let (path, mut runtime) = world(&root, &label);
        runtime.run().expect("run source");
        let fence = runtime.pause("user").expect("pause source");
        let checkpoint = runtime
            .create_checkpoint(&AuthContext::Administrator, &fence, &format!("{label}-cp"))
            .expect("checkpoint source");
        let spec = BranchRewriteSpec {
            checkpoint_id: checkpoint.checkpoint_id,
            new_branch_id: format!("branch-{label}"),
            operation_id: format!("{label}-op"),
            reason: "W19 orphaned Final sidecar without operation row".into(),
            replacement_effect: None,
        };
        runtime.set_fault(Some(FaultPoint::BranchStageCreated));
        let first = runtime
            .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
            .expect_err("stage fault must leave a valid STAGED artifact");
        assert_eq!(first.code(), "INJECTED_FAULT");
        runtime.set_fault(None);

        let registry = external_registry_path(&path);
        let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
        let stage_quarantine = root.path.join(format!("{label}.stage-quarantine.sqlite"));
        std::fs::rename(&stage_path, &stage_quarantine).expect("move Stage main away");
        delete_external_operation_and_branch(&registry, &spec.operation_id, &spec.new_branch_id);

        let final_path = final_path_from_source(&path, &spec.new_branch_id);
        assert!(!final_path.exists(), "W19 Final main must start absent");
        let sidecar = sibling_path(&final_path, suffix);
        let sidecar_bytes = format!("W19 orphaned Final sidecar {suffix}").into_bytes();
        std::fs::write(&sidecar, &sidecar_bytes).expect("orphaned Final sidecar");
        assert_external_operation_and_branch_rows(
            &registry,
            &spec.operation_id,
            &spec.new_branch_id,
        );
        let before = directory_snapshot(&root.path);
        print_directory_snapshot(&format!("W19-{suffix}-before"), &before);

        let retry = runtime
            .rewrite_history(&AuthContext::Administrator, &fence, spec)
            .expect_err("W19 orphaned Final sidecar must stop before registry recreation");
        assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
        let after = directory_snapshot(&root.path);
        print_directory_snapshot(&format!("W19-{suffix}-after"), &after);
        assert_eq!(before, after, "W19 retry changed the complete source root");
        assert_external_operation_and_branch_rows(
            &registry,
            &format!("{label}-op"),
            &format!("branch-{label}"),
        );
        assert!(!stage_path.exists(), "W19 retry created Stage main");
        assert!(
            stage_quarantine.exists(),
            "W19 Stage quarantine disappeared"
        );
        assert!(!final_path.exists(), "W19 retry created Final main");
        assert_eq!(
            sidecar_bytes,
            std::fs::read(&sidecar).expect("W19 sidecar after retry")
        );
        println!(
            "W19 suffix={suffix} status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true"
        );
    }
}

#[test]
fn w20_existing_final_sidecar_without_operation_row_is_terminal_and_side_effect_free() {
    for suffix in ["-wal", "-shm", "-journal"] {
        let label = format!("w20-final-existing-{}", suffix.trim_start_matches('-'));
        let root = TempRoot::new(&label);
        let (path, mut runtime) = world(&root, &label);
        runtime.run().expect("run source");
        let fence = runtime.pause("user").expect("pause source");
        let checkpoint = runtime
            .create_checkpoint(&AuthContext::Administrator, &fence, &format!("{label}-cp"))
            .expect("checkpoint source");
        let spec = BranchRewriteSpec {
            checkpoint_id: checkpoint.checkpoint_id,
            new_branch_id: format!("branch-{label}"),
            operation_id: format!("{label}-op"),
            reason: "W20 existing Final sidecar without operation row".into(),
            replacement_effect: None,
        };
        runtime.set_fault(Some(FaultPoint::BranchStageCreated));
        let first = runtime
            .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
            .expect_err("stage fault must leave a valid STAGED artifact");
        assert_eq!(first.code(), "INJECTED_FAULT");
        runtime.set_fault(None);

        let registry = external_registry_path(&path);
        let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
        let final_path = final_path_from_source(&path, &spec.new_branch_id);
        std::fs::rename(&stage_path, &final_path).expect("install existing Final main");
        let final_bytes = std::fs::read(&final_path).expect("Final main bytes");
        delete_external_operation_and_branch(&registry, &spec.operation_id, &spec.new_branch_id);

        let sidecar = sibling_path(&final_path, suffix);
        let sidecar_bytes = format!("W20 existing Final sidecar {suffix}").into_bytes();
        std::fs::write(&sidecar, &sidecar_bytes).expect("Final sidecar");
        assert_external_operation_and_branch_rows(
            &registry,
            &spec.operation_id,
            &spec.new_branch_id,
        );
        let before = directory_snapshot(&root.path);
        print_directory_snapshot(&format!("W20-{suffix}-before"), &before);

        let retry = runtime
            .rewrite_history(&AuthContext::Administrator, &fence, spec)
            .expect_err("W20 Final sidecar must stop before registry recreation");
        assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
        let after = directory_snapshot(&root.path);
        print_directory_snapshot(&format!("W20-{suffix}-after"), &after);
        assert_eq!(before, after, "W20 retry changed the complete source root");
        assert_external_operation_and_branch_rows(
            &registry,
            &format!("{label}-op"),
            &format!("branch-{label}"),
        );
        assert_eq!(
            final_bytes,
            std::fs::read(&final_path).expect("Final main after retry")
        );
        assert_eq!(
            sidecar_bytes,
            std::fs::read(&sidecar).expect("W20 sidecar after retry")
        );
        println!(
            "W20 suffix={suffix} status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true"
        );
    }
}

#[test]
fn w21_corrupt_stage_main_is_quarantined_and_republished() {
    let root = TempRoot::new("w21-corrupt-stage");
    let (path, mut runtime) = world(&root, "w21-corrupt-stage");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(&AuthContext::Administrator, &fence, "w21-corrupt-stage-cp")
        .expect("checkpoint source");
    let spec = BranchRewriteSpec {
        checkpoint_id: checkpoint.checkpoint_id,
        new_branch_id: "branch-w21-corrupt-stage".into(),
        operation_id: "w21-corrupt-stage-op".into(),
        reason: "W21 ordinary corrupt Stage quarantine".into(),
        replacement_effect: None,
    };
    runtime.set_fault(Some(FaultPoint::BranchStageCreated));
    let first = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
        .expect_err("stage fault must leave a valid STAGED artifact");
    assert_eq!(first.code(), "INJECTED_FAULT");
    runtime.set_fault(None);

    let registry = external_registry_path(&path);
    let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(
            !sibling_path(&stage_path, suffix).exists(),
            "W21 Stage must not have a {suffix} sidecar"
        );
    }
    let corrupt_bytes = b"W21 deterministic invalid sqlite bytes".to_vec();
    std::fs::write(&stage_path, &corrupt_bytes).expect("install corrupt Stage main");
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("W21-before", &before);

    let ack = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec)
        .expect("ordinary corrupt Stage must quarantine and recover");
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("W21-after", &after);
    let quarantine = stage_path.with_file_name(format!(
        "{}.incomplete",
        stage_path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("Stage file name")
    ));
    assert_eq!(
        corrupt_bytes,
        std::fs::read(&quarantine).expect("quarantined corrupt Stage bytes")
    );
    let final_path = final_path_from_source(&path, "branch-w21-corrupt-stage");
    assert_eq!(PathBuf::from(&ack.branch_path), final_path);
    assert!(final_path.exists(), "W21 Final artifact missing");
    assert!(!stage_path.exists(), "W21 corrupt Stage survived recovery");
    Runtime::open_read_only(&final_path).expect("W21 final artifact opens read-only");
    assert!(
        after.keys().any(|name| name.contains(".incomplete")),
        "W21 quarantine missing from final snapshot"
    );
    println!("W21 status=PASS quarantine=ordinary-content final=published");
}

#[test]
fn w15_quiescent_wal_header_stage_retry_is_terminal_and_side_effect_free() {
    let root = TempRoot::new("w15-quiescent-wal");
    let (path, mut runtime) = world(&root, "w15-quiescent-wal");
    runtime.run().expect("run source");
    let fence = runtime.pause("user").expect("pause source");
    let checkpoint = runtime
        .create_checkpoint(&AuthContext::Administrator, &fence, "w15-quiescent-wal-cp")
        .expect("checkpoint source");
    let spec = BranchRewriteSpec {
        checkpoint_id: checkpoint.checkpoint_id,
        new_branch_id: "branch-w15-quiescent-wal".into(),
        operation_id: "w15-quiescent-wal-op".into(),
        reason: "W15 quiescent WAL header".into(),
        replacement_effect: None,
    };
    runtime.set_fault(Some(FaultPoint::BranchStageCreated));
    let first = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec.clone())
        .expect_err("stage fault must leave a valid STAGED artifact");
    assert_eq!(first.code(), "INJECTED_FAULT");
    runtime.set_fault(None);

    let registry = external_registry_path(&path);
    let stage_path = stage_path_from_registry(&registry, &spec.operation_id);
    let wal_fixture = root.path.join("w15-wal-fixture.sqlite");
    std::fs::copy(&stage_path, &wal_fixture).expect("copy Stage fixture");
    convert_to_wal(&wal_fixture);
    let header = std::fs::read(&wal_fixture).expect("WAL fixture header");
    assert_eq!(header[18], 2);
    assert_eq!(header[19], 2);
    assert!(!sibling_path(&wal_fixture, "-wal").exists());
    assert!(!sibling_path(&wal_fixture, "-shm").exists());
    std::fs::remove_file(&stage_path).expect("remove original Stage fixture");
    std::fs::rename(&wal_fixture, &stage_path).expect("install WAL-header Stage fixture");
    let before = directory_snapshot(&root.path);
    print_directory_snapshot("W15-before", &before);
    let retry = runtime
        .rewrite_history(&AuthContext::Administrator, &fence, spec)
        .expect_err("quiescent WAL header must stop Stage retry");
    assert_eq!(retry.code(), "SOURCE_FILE_FAMILY_UNCERTAIN");
    let after = directory_snapshot(&root.path);
    print_directory_snapshot("W15-after", &after);
    assert_eq!(before, after);
    println!("W15 status=PASS oracle=SOURCE_FILE_FAMILY_UNCERTAIN side_effect_free=true");
}

#[test]
fn static_retry_call_sites_preserve_file_family_uncertainty() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let runtime = std::fs::read_to_string(manifest.join("src/legacy/runtime/mod.rs"))
        .expect("runtime source");
    let stage_start = runtime
        .find("if stage_path.exists() && !final_path.exists()")
        .expect("Stage retry branch");
    let stage_end = runtime[stage_start..]
        .find("if !stage_path.exists() && !final_path.exists()")
        .map(|offset| stage_start + offset)
        .unwrap_or(runtime.len());
    let stage_branch = &runtime[stage_start..stage_end];
    assert!(
        stage_branch.contains("Err(error) if error.code() == \"SOURCE_FILE_FAMILY_UNCERTAIN\"")
    );
    assert!(stage_branch.contains("std::fs::rename(&stage_path, quarantine)"));

    let published_start = runtime
        .find("fn verify_published_branch_artifact(")
        .expect("published verifier");
    let published_body = &runtime[published_start..];
    assert!(published_body.contains(
        "let lineage_digest = verify_complete_branch_artifact(path, &record, None, None, &[\"PUBLISHED\"])\n        .map_err(|error|"
    ));
    let retry_start = runtime
        .find("fn validate_published_retry(")
        .expect("published retry");
    let retry_end = retry_start
        + runtime[retry_start..]
            .find("\nfn versions_valid")
            .expect("published retry end");
    let retry_body = &runtime[retry_start..retry_end];
    assert_eq!(
        retry_body
            .matches("error.code() == \"SOURCE_FILE_FAMILY_UNCERTAIN\"")
            .count(),
        2,
        "published retry must preserve the uncertainty at both wrappers"
    );
}

#[test]
fn readonly_branch_validation_preflights_before_sqlite_open() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let runtime = std::fs::read_to_string(manifest.join("src/legacy/runtime/mod.rs"))
        .expect("runtime source");
    for function in [
        "fn verify_complete_branch_artifact(",
        "fn verify_published_branch_artifact(",
        "fn read_branch_provenance_source_head_seq(",
    ] {
        let body = &runtime[runtime.find(function).expect("readonly helper")..];
        let preflight = body
            .find("storage::preflight_sqlite_file_family(path)")
            .expect("readonly helper preflight");
        let open = body
            .find("Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)")
            .expect("readonly helper open");
        assert!(
            preflight < open,
            "preflight must precede SQLite open in {function}"
        );
    }
    let storage =
        std::fs::read_to_string(manifest.join("src/legacy/storage.rs")).expect("storage source");
    let body = &storage[storage
        .find("pub(crate) fn open_external_registry_read_only(")
        .expect("registry readonly helper")..];
    let preflight = body
        .find("preflight_sqlite_file_family(path)")
        .expect("registry preflight");
    let open = body
        .find("Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)")
        .expect("registry readonly open");
    assert!(preflight < open);
}

#[test]
fn open_rejects_any_authority_marker_without_mutating_world() {
    for (name, version, digest) in [
        ("full", Some("wp5b3b/managed"), Some("digest")),
        ("version-only", Some("wp5b3b/managed"), None),
        ("digest-only", None, Some("digest")),
        ("empty-version", Some(""), None),
        ("empty-digest", None, Some("")),
    ] {
        let root = TempRoot::new(name);
        let (path, runtime) = world(&root, name);
        drop(runtime);
        mark_managed(&path, version, digest);
        let before = std::fs::read(&path).expect("before bytes");
        assert_code(Runtime::open(&path), "AUTHORITY_REQUIRED");
        let after = std::fs::read(&path).expect("after bytes");
        assert_eq!(before, after, "open changed marked world {name}");
        assert!(!PathBuf::from(format!("{}-journal", path.display())).exists());
        assert!(!PathBuf::from(format!("{}-wal", path.display())).exists());
    }
}

#[test]
fn stale_open_handle_rejects_run_and_fence_after_marker_insertion() {
    let root = TempRoot::new("stale-handle");
    let (path, mut runtime) = world(&root, "stale");
    mark_managed(&path, Some("wp5b3b/managed"), Some("digest"));
    let before = std::fs::read(&path).expect("before bytes");
    assert_code(runtime.run(), "AUTHORITY_REQUIRED");
    assert_code(runtime.pause("user"), "AUTHORITY_REQUIRED");
    assert_code(runtime.input_started(), "AUTHORITY_REQUIRED");
    assert_code(runtime.focus_lost(), "AUTHORITY_REQUIRED");
    assert_code(runtime.close(), "AUTHORITY_REQUIRED");
    drop(runtime);
    let after = std::fs::read(&path).expect("after bytes");
    assert_eq!(before, after, "stale handle changed marked world");
}

#[test]
fn read_only_open_remains_available_for_marked_world() {
    let root = TempRoot::new("read-only");
    let (path, runtime) = world(&root, "read-only");
    drop(runtime);
    mark_managed(&path, Some("wp5b3b/managed"), Some("digest"));
    Runtime::open_read_only(&path).expect("marked world remains readable");
}

#[test]
fn all_runtime_writer_groups_fail_closed_without_file_changes() {
    let (_root, path, mut runtime, binding) = marked_world("runtime-writers");
    let before = std::fs::read(&path).expect("before bytes");
    let fence = realworld::PauseAck {
        head_seq: 0,
        sim_time_ms: 0,
        run_epoch: binding.run_epoch,
    };
    assert_code(
        runtime.begin_mind(&AuthContext::Npc("npc-a".into()), &binding, "job"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.submit_mind(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            "attempt",
            b"{}",
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.create_checkpoint(&AuthContext::Administrator, &fence, "checkpoint"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.save_configuration(
            &AuthContext::Administrator,
            0,
            ConfigPatch {
                changes: BTreeMap::from([("model_profile_ref".into(), "ref:test".into())]),
            },
            "command",
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.draft_current_intervention(
            &AuthContext::Administrator,
            &fence,
            "draft",
            "reason",
            InterventionEffect::SetArchiveDoorLocked {
                expected_locked: true,
                new_locked: false,
            },
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.cancel_draft(&AuthContext::Administrator, "draft"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.apply_current_intervention(&AuthContext::Administrator, &fence, "draft", "apply"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.start_move(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            "move",
            "reading_room",
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.complete_move(&binding, "task"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.respond(&AuthContext::Player, "barrier", BarrierChoice::Allow),
        "AUTHORITY_REQUIRED",
    );
    assert_code(runtime.seal_frontier(&binding, 0), "AUTHORITY_REQUIRED");
    assert_code(
        runtime.step(&AuthContext::Player, StepBudget::candidate()),
        "AUTHORITY_REQUIRED",
    );
    drop(runtime);
    assert_eq!(before, std::fs::read(&path).expect("after bytes"));
}

#[test]
fn mock_writer_groups_fail_closed_without_file_changes() {
    let (_root, path, mut runtime, binding) = marked_world("mock-writers");
    let before = std::fs::read(&path).expect("before bytes");
    let effect = MockEffect::Marker { text: "x".into() };
    assert_code(
        runtime.create_decision_opportunity(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            DecisionOpportunitySpec {
                opportunity_id: "opportunity".into(),
                owner_id: "npc-a".into(),
                goal_id: "goal-npc-a".into(),
                due_sim_time_ms: 0,
                reason: "reason".into(),
                trigger_refs: vec!["genesis".into()],
                effect: effect.clone(),
                entity_ids: vec![],
                resource_ids: vec![],
                location_ids: vec![],
            },
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.propose_goal_plan(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            "opportunity",
            GoalPlanSpec {
                plan_id: "plan".into(),
                steps: vec![GoalPlanStep {
                    task_id: "task".into(),
                    due_sim_time_ms: 1,
                    effect: effect.clone(),
                    entity_ids: vec![],
                    resource_ids: vec![],
                    location_ids: vec![],
                }],
            },
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(runtime.run_mock_autonomy(&binding), "AUTHORITY_REQUIRED");
    assert_code(
        runtime.replan_goal_plan(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            "plan",
            "task",
            "reason",
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.return_mock(&binding, "task", effect),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.fail_mock(&binding, "task", "timeout"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(runtime.tick(&binding), "AUTHORITY_REQUIRED");
    drop(runtime);
    assert_eq!(before, std::fs::read(&path).expect("after bytes"));
}

#[test]
fn action_and_summary_writer_groups_fail_closed_without_file_changes() {
    let (_root, path, mut runtime, binding) = marked_world("action-summary-writers");
    let before = std::fs::read(&path).expect("before bytes");
    let intent = ActionIntent::with_id(
        "intent-guard",
        vec![ActionStep {
            step_id: "step-1".into(),
            depends_on: vec![],
            action: Action::wait(1),
        }],
    )
    .expect("action intent");
    assert_code(
        runtime.submit_statement(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            Statement::new("statement").expect("statement"),
        ),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.submit_action(&AuthContext::Npc("npc-a".into()), &binding, intent),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.continue_action(&AuthContext::Npc("npc-a".into()), &binding, "intent-guard"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.interrupt_action(&AuthContext::Npc("npc-a".into()), &binding, "intent-guard"),
        "AUTHORITY_REQUIRED",
    );
    assert_code(
        runtime.submit_summary(
            &AuthContext::Npc("npc-a".into()),
            &binding,
            SummaryInput {
                summary_id: "summary-guard".into(),
                text: "summary".into(),
                evidence_receipts: vec![],
                source_mode: "observation".into(),
                supersedes: vec![],
                revokes: vec![],
            },
        ),
        "AUTHORITY_REQUIRED",
    );
    drop(runtime);
    assert_eq!(before, std::fs::read(&path).expect("after bytes"));
}

#[test]
fn static_writer_inventory_routes_existing_world_immediate_transactions_through_guard() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let runtime = std::fs::read_to_string(manifest.join("src/legacy/runtime/mod.rs"))
        .expect("runtime source");
    let action =
        std::fs::read_to_string(manifest.join("src/legacy/action.rs")).expect("action source");
    let mock =
        std::fs::read_to_string(manifest.join("src/legacy/mock_runtime.rs")).expect("mock source");
    let summary =
        std::fs::read_to_string(manifest.join("src/legacy/summary.rs")).expect("summary source");
    // B4B superseding writer-ingress Oracle: count executable shared-gate
    // sites rather than preserving legacy writer spellings in comments.
    assert_eq!(runtime.matches("let tx = self.begin_write()?").count(), 13);
    assert_eq!(
        runtime
            .matches("storage::begin_legacy_write(&mut self.conn)")
            .count(),
        1
    );
    assert_eq!(mock.matches("let tx = self.begin_write()?").count(), 6);
    assert_eq!(action.matches("let tx = self.begin_write()?").count(), 4);
    assert_eq!(summary.matches("let tx = self.begin_write()?").count(), 1);
    assert!(
        !runtime
            .contains("let tx = self\n            .conn\n            .transaction_with_behavior")
    );
    assert!(!action.contains("transaction_with_behavior(TransactionBehavior::Immediate)"));
    assert!(!mock.contains("transaction_with_behavior(TransactionBehavior::Immediate)"));
    assert!(!summary.contains("transaction_with_behavior(TransactionBehavior::Immediate)"));
    assert!(
        std::fs::read_to_string(manifest.join("src/legacy/storage.rs"))
            .expect("storage source")
            .contains("pub(crate) fn begin_legacy_write")
    );
}

#[test]
fn rewrite_history_rejects_before_external_registry_or_stage_side_effects() {
    let root = TempRoot::new("rewrite");
    let (path, mut runtime) = world(&root, "rewrite");
    let fence = runtime.pause("user").expect("pause fence");
    runtime
        .create_checkpoint(&AuthContext::Administrator, &fence, "checkpoint")
        .expect("checkpoint");
    let registry = path.with_file_name("rewrite.wp3c-registry.sqlite");
    let registry_before = std::fs::read(&registry).expect("registry before");
    mark_managed(&path, Some("wp5b3b/managed"), Some("digest"));
    let source_before = std::fs::read(&path).expect("source before");
    let family_before = file_family_snapshot(&root.path);
    let spec = BranchRewriteSpec {
        checkpoint_id: "checkpoint".into(),
        new_branch_id: "branch-wp5b4a-test".into(),
        operation_id: "operation-wp5b4a-test".into(),
        reason: "writer ingress quarantine".into(),
        replacement_effect: None,
    };
    assert_code(
        runtime.rewrite_history(&AuthContext::Administrator, &fence, spec),
        "AUTHORITY_REQUIRED",
    );
    drop(runtime);
    assert_eq!(source_before, std::fs::read(&path).expect("source after"));
    assert_eq!(
        registry_before,
        std::fs::read(&registry).expect("registry after")
    );
    assert_eq!(family_before, file_family_snapshot(&root.path));
    assert!(
        !path
            .with_file_name("rewrite.branch-wp5b4a-test.sqlite")
            .exists()
    );
    assert!(
        !path
            .with_file_name(".rewrite.stage.operation-wp5b4a-test.sqlite")
            .exists()
    );
}

#[test]
fn two_preexisting_handles_both_reject_after_marker_insertion() {
    let root = TempRoot::new("two-handles");
    let (path, runtime) = world(&root, "two");
    drop(runtime);
    let first = Runtime::open(&path).expect("first legacy handle");
    let second = Runtime::open(&path).expect("second legacy handle");
    mark_managed(&path, Some("wp5b3b/managed"), Some("digest"));
    let before = std::fs::read(&path).expect("before bytes");
    let mut first = first;
    let mut second = second;
    assert_code(first.run(), "AUTHORITY_REQUIRED");
    assert_code(second.run(), "AUTHORITY_REQUIRED");
    assert_code(first.pause("user"), "AUTHORITY_REQUIRED");
    assert_code(second.close(), "AUTHORITY_REQUIRED");
    drop(first);
    drop(second);
    assert_eq!(before, std::fs::read(&path).expect("after bytes"));
}

#[test]
fn two_concurrent_handles_reject_after_marker_insertion() {
    let root = TempRoot::new("two-concurrent-handles");
    let (path, runtime) = world(&root, "two-concurrent");
    drop(runtime);
    let first = Runtime::open(&path).expect("first legacy handle");
    let second = Runtime::open(&path).expect("second legacy handle");
    mark_managed(&path, Some("wp5b3b/managed"), Some("digest"));
    let before = directory_snapshot(&root.path);
    let barrier = Arc::new(Barrier::new(3));
    let (first_result, second_result) = std::thread::scope(|scope| {
        let first_barrier = Arc::clone(&barrier);
        let first_handle = scope.spawn(move || {
            first_barrier.wait();
            let mut first = first;
            first.run()
        });
        let second_barrier = Arc::clone(&barrier);
        let second_handle = scope.spawn(move || {
            second_barrier.wait();
            let mut second = second;
            second.run()
        });
        barrier.wait();
        (
            first_handle.join().expect("first worker"),
            second_handle.join().expect("second worker"),
        )
    });
    assert_code(first_result, "AUTHORITY_REQUIRED");
    assert_code(second_result, "AUTHORITY_REQUIRED");
    assert_eq!(before, directory_snapshot(&root.path));
}
