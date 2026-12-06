#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{SystemTime, UNIX_EPOCH};

use realworld::canonical_json;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const LEGACY_WORLD_TABLES: &[&str] = &[
    "meta",
    "genesis",
    "control",
    "projection",
    "events",
    "receipts",
    "tasks",
    "mind_jobs",
    "idempotency",
    "outbox",
    "cancelled_tasks",
    "action_workflows",
    "frontier_groups",
    "action_candidates",
    "actor_fairness",
    "config_revisions",
    "config_commands",
    "admin_drafts",
    "admin_audits",
    "checkpoints",
    "branch_registry",
    "branch_operations",
    "branch_provenance",
];

const LEGACY_REGISTRY_TABLES: &[&str] =
    &["registry_meta", "registry_branches", "registry_operations"];

const OPEN_WORLD_TABLES: &[&str] = &[
    "open_v1_meta",
    "open_v1_jobs",
    "open_v1_pending_jobs",
    "open_v1_events",
    "open_v1_projections",
    "open_v1_audit",
    "open_v1_narration",
    "open_v1_visibility",
    "open_v1_outbox",
    "open_v1_research_records",
    "open_v1_mind_updates",
    "open_v1_mind_state",
    "open_v1_pending_mind_intents",
    "open_v1_action_intents",
    "open_v1_candidate_groups",
    "open_v1_settlement_journal",
    "open_v2_dispatch_sets",
    "open_v2_candidates",
    "open_v2_settlement_journal",
    "open_v2_actor_fairness",
];

const OPEN_WORLD_REGISTRY_TABLES: &[&str] = &[
    "open_registry_meta",
    "open_registry_operations",
    "open_registry_writer_leases",
];

const RESULT_FIELDS: &[&str] = &[
    "code",
    "inventory_scope",
    "file_family_unchanged",
    "domain_integrity",
    "process_resumability",
    "world_data_portability",
    "writer_authority",
    "databases",
];

const DATABASE_FIELDS: &[&str] = &[
    "role",
    "status",
    "schema_family",
    "schema_version",
    "journal_mode",
    "tables",
    "file_family",
];

const COLUMN_FIELDS: &[&str] = &[
    "ordinal",
    "name",
    "declared_type",
    "not_null",
    "primary_key_ordinal",
];

const FILE_MEMBER_FIELDS: &[&str] = &["member", "present", "byte_length", "sha256"];

struct CommandOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after the epoch")
            .as_nanos();
        let path = env::temp_dir().join(format!("wp5b1a-{label}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&path).expect("create test-owned temp directory");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_inventory(args: &[&str]) -> CommandOutput {
    run_inventory_in(
        args,
        &env::current_dir().expect("current directory should be readable"),
    )
}

fn run_inventory_in(args: &[&str], cwd: &Path) -> CommandOutput {
    let executable = env::var("CARGO_BIN_EXE_source-inventory")
        .expect("Cargo should provide the inventory binary path");
    let output = Command::new(executable)
        .args(args)
        .current_dir(cwd)
        .output_bounded()
        .expect("inventory CLI should execute");
    CommandOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

fn assert_exact_fields(value: &Value, expected: &[&str]) {
    let actual = value
        .as_object()
        .expect("JSON value should be an object")
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    let expected = expected
        .iter()
        .map(|field| (*field).to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, expected);
}

fn parse_json_line(output: &CommandOutput) -> Value {
    assert!(
        output.stderr.is_empty(),
        "stderr leaked: {:?}",
        output.stderr
    );
    assert!(
        output.stdout.ends_with(b"\n"),
        "stdout must end with newline"
    );
    assert_eq!(
        output.stdout.iter().filter(|byte| **byte == b'\n').count(),
        1,
        "stdout must contain one JSON line"
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("stdout must be JSON");
    let canonical = canonical_json(&payload).expect("payload should be canonicalizable");
    assert_eq!(
        &output.stdout[..output.stdout.len() - 1],
        canonical.as_slice()
    );
    payload
}

fn assert_failure(output: &CommandOutput, exit: i32, code: &str) -> Value {
    assert_eq!(output.status.code(), Some(exit));
    let payload = parse_json_line(output);
    assert_exact_fields(&payload, RESULT_FIELDS);
    assert_eq!(payload["code"], code);
    assert_eq!(payload["inventory_scope"], "SQLITE_SCHEMA_ONLY");
    assert_eq!(payload["file_family_unchanged"], "NOT_EVALUATED");
    assert_eq!(payload["domain_integrity"], "NOT_EVALUATED");
    assert_eq!(payload["process_resumability"], "NOT_EVALUATED");
    assert_eq!(payload["world_data_portability"], "NOT_EVALUATED");
    assert_eq!(payload["writer_authority"], "NOT_EVALUATED");
    assert_eq!(payload["databases"], Value::Array(Vec::new()));
    payload
}

fn assert_success(output: &CommandOutput) -> Value {
    assert_eq!(output.status.code(), Some(0));
    let payload = parse_json_line(output);
    assert_exact_fields(&payload, RESULT_FIELDS);
    assert_eq!(payload["code"], "SOURCE_SCHEMA_INVENTORY_OK");
    assert_eq!(payload["inventory_scope"], "SQLITE_SCHEMA_ONLY");
    assert_eq!(payload["file_family_unchanged"], "PASS");
    assert_eq!(payload["domain_integrity"], "NOT_EVALUATED");
    assert_eq!(payload["process_resumability"], "NOT_EVALUATED");
    assert_eq!(payload["world_data_portability"], "NOT_EVALUATED");
    assert_eq!(payload["writer_authority"], "NOT_EVALUATED");
    assert!(payload["databases"].is_array());
    payload
}

fn database<'a>(payload: &'a Value, role: &str) -> &'a Value {
    payload["databases"]
        .as_array()
        .expect("databases should be an array")
        .iter()
        .find(|database| database["role"] == role)
        .unwrap_or_else(|| panic!("database role {role} should be present"))
}

fn assert_database_shape(database: &Value) {
    assert_exact_fields(database, DATABASE_FIELDS);
    for table in database["tables"]
        .as_array()
        .expect("tables should be array")
    {
        assert_exact_fields(table, &["name", "columns"]);
        for column in table["columns"]
            .as_array()
            .expect("columns should be array")
        {
            assert_exact_fields(column, COLUMN_FIELDS);
        }
    }
    for member in database["file_family"]
        .as_array()
        .expect("file_family should be array")
    {
        assert_exact_fields(member, FILE_MEMBER_FIELDS);
    }
}

fn assert_present_database(database: &Value, family: &str, version: Option<&str>) {
    assert_database_shape(database);
    assert_eq!(database["status"], "PRESENT");
    assert_eq!(database["schema_family"], family);
    match version {
        Some(version) => assert_eq!(database["schema_version"], version),
        None => assert!(database["schema_version"].is_null()),
    }
    assert_eq!(database["journal_mode"], "delete");
    let members = database["file_family"].as_array().unwrap();
    assert_eq!(
        members
            .iter()
            .map(|member| member["member"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["main", "wal", "shm", "journal"]
    );
    assert_eq!(members[0]["present"], true);
    assert!(
        members[0]["byte_length"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .is_ok()
    );
    assert!(
        members[0]["sha256"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    for member in &members[1..] {
        assert_eq!(member["present"], false);
        assert!(member["byte_length"].is_null());
        assert!(member["sha256"].is_null());
    }
}

fn assert_absent_database(database: &Value, status: &str) {
    assert_database_shape(database);
    assert_eq!(database["status"], status);
    assert!(database["schema_family"].is_null());
    assert!(database["schema_version"].is_null());
    assert!(database["journal_mode"].is_null());
    assert_eq!(database["tables"], Value::Array(Vec::new()));
    assert_eq!(database["file_family"], Value::Array(Vec::new()));
}

fn assert_table_name_set(database: &Value, expected: &[&str]) {
    let actual = database["tables"]
        .as_array()
        .expect("tables should be an array")
        .iter()
        .map(|table| table["name"].as_str().expect("table name should be text"))
        .collect::<BTreeSet<_>>();
    let expected = expected.iter().copied().collect::<BTreeSet<_>>();
    assert_eq!(actual, expected);
}

fn table<'a>(database: &'a Value, name: &str) -> &'a Value {
    database["tables"]
        .as_array()
        .expect("tables should be an array")
        .iter()
        .find(|table| table["name"] == name)
        .unwrap_or_else(|| panic!("table {name} should be present"))
}

fn assert_columns_exact(database: &Value, table_name: &str, expected: &[Value]) {
    assert_eq!(
        table(database, table_name)["columns"],
        Value::Array(expected.to_vec())
    );
}

fn sqlite_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('\"', "\"\""))
}

fn create_database(
    path: &Path,
    tables: &[&str],
    primary_version: Option<&str>,
    open_version: Option<&str>,
    registry_version: Option<&str>,
    sentinel: Option<&str>,
) {
    let connection = Connection::open(path).expect("test SQLite database should open writable");
    for table in tables {
        let columns = match *table {
            "meta" | "open_v1_meta" => "key TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL",
            "registry_meta" | "open_registry_meta" => "version TEXT NOT NULL",
            _ => "record_id TEXT, payload TEXT",
        };
        connection
            .execute_batch(&format!(
                "CREATE TABLE {} ({columns});",
                sqlite_identifier(table)
            ))
            .expect("test schema should be creatable");
    }
    if let Some(version) = primary_version {
        connection
            .execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
                params![version],
            )
            .expect("R1 schema version should be writable in test setup");
    }
    if let Some(version) = open_version {
        connection
            .execute(
                "INSERT INTO open_v1_meta (key, value) VALUES ('schema_version', ?1)",
                params![version],
            )
            .expect("WP4A schema version should be writable in test setup");
    }
    if let Some(version) = registry_version {
        let table = if tables.contains(&"registry_meta") {
            "registry_meta"
        } else {
            "open_registry_meta"
        };
        connection
            .execute(
                &format!(
                    "INSERT INTO {} (version) VALUES (?1)",
                    sqlite_identifier(table)
                ),
                params![version],
            )
            .expect("registry version should be writable in test setup");
    }
    if let Some(sentinel) = sentinel {
        if tables.contains(&"events") {
            connection
                .execute(
                    "INSERT INTO events (record_id, payload) VALUES (?1, ?1)",
                    params![sentinel],
                )
                .expect("sentinel event should be writable in test setup");
        }
    }
    drop(connection);
    remove_sidecars(path);
}

fn legacy_world_database(path: &Path, version: &str) {
    create_database(path, LEGACY_WORLD_TABLES, Some(version), None, None, None);
}

fn open_world_database(path: &Path) {
    create_database(
        path,
        OPEN_WORLD_TABLES,
        None,
        Some("r1.open/1.0"),
        None,
        None,
    );
}

fn mixed_database(path: &Path) {
    let mut tables = LEGACY_WORLD_TABLES.to_vec();
    tables.extend_from_slice(OPEN_WORLD_TABLES);
    create_database(
        path,
        &tables,
        Some("wp3c.protocol/0.1"),
        Some("r1.open/1.0"),
        None,
        None,
    );
}

fn unknown_database(path: &Path) {
    create_database(path, &["mystery"], None, None, None, None);
}

fn registry_database(path: &Path, wp4a: bool) {
    registry_database_version(
        path,
        wp4a,
        if wp4a {
            "r1.open-registry/1.0"
        } else {
            "wp3c.registry/0.1"
        },
    );
}

fn registry_database_version(path: &Path, wp4a: bool, version: &str) {
    create_database(
        path,
        if wp4a {
            OPEN_WORLD_REGISTRY_TABLES
        } else {
            LEGACY_REGISTRY_TABLES
        },
        None,
        None,
        Some(version),
        None,
    );
}

fn fidelity_database(path: &Path) {
    let connection = Connection::open(path).expect("fidelity SQLite database should open");
    connection
        .execute_batch(
            "CREATE TABLE column_fidelity_single (
                 id INTEGER NOT NULL PRIMARY KEY,
                 required_text TEXT NOT NULL,
                 optional_blob BLOB
             );
             CREATE TABLE column_fidelity_compound (
                 part_a TEXT NOT NULL,
                 part_b INTEGER NOT NULL,
                 PRIMARY KEY(part_a, part_b)
             );",
        )
        .expect("fidelity schema should be creatable");
    drop(connection);
    remove_sidecars(path);
}

fn wal_mode_database(path: &Path) {
    let connection = Connection::open(path).expect("WAL fixture should open writable");
    let mode: String = connection
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .expect("WAL mode should be enabled");
    assert_eq!(mode, "wal");
    connection
        .execute_batch(
            "CREATE TABLE wal_probe (id INTEGER PRIMARY KEY, value TEXT);
             INSERT INTO wal_probe(value) VALUES ('fixture');
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .expect("WAL fixture should commit and checkpoint");
    drop(connection);
    remove_sidecars(path);
    let header = fs::read(path).expect("WAL fixture header should be readable");
    assert!(header.len() >= 100);
    assert_eq!(&header[..16], b"SQLite format 3\0");
    assert_eq!(header[18], 2);
    assert_eq!(header[19], 2);
}

fn assert_argument_error(args: &[&str]) {
    assert_failure(&run_inventory(args), 2, "ARGUMENT_ERROR");
}

fn derived_registry_path(database: &Path) -> PathBuf {
    let stem = database
        .file_stem()
        .expect("test database should have a stem")
        .to_string_lossy();
    database
        .parent()
        .expect("test database should have a parent")
        .join(format!("{stem}.wp3c-registry.sqlite"))
}

fn sidecar_path(database: &Path, member: &str) -> PathBuf {
    PathBuf::from(format!("{}-{member}", database.to_string_lossy()))
}

fn remove_sidecars(database: &Path) {
    for member in ["wal", "shm", "journal"] {
        let _ = fs::remove_file(sidecar_path(database, member));
    }
}

fn file_family_snapshot(database: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut snapshot = BTreeMap::new();
    for member in ["main", "wal", "shm", "journal"] {
        let path = if member == "main" {
            database.to_path_buf()
        } else {
            sidecar_path(database, member)
        };
        if path.is_file() {
            snapshot.insert(
                member.to_owned(),
                fs::read(path).expect("snapshot file should read"),
            );
        }
    }
    snapshot
}

fn directory_file_snapshot(directory: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut snapshot = BTreeMap::new();
    for entry in fs::read_dir(directory).expect("test directory should be readable") {
        let entry = entry.expect("directory entry should be readable");
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let file_type = fs::symlink_metadata(&path)
            .expect("directory entry metadata should be readable")
            .file_type();
        let bytes = if file_type.is_file() {
            fs::read(&path).expect("directory file should be readable")
        } else if file_type.is_symlink() {
            b"<symlink>".to_vec()
        } else {
            b"<non-regular>".to_vec()
        };
        snapshot.insert(name, bytes);
    }
    snapshot
}

fn snapshot_summary(snapshot: &BTreeMap<String, Vec<u8>>) -> String {
    snapshot
        .iter()
        .map(|(member, bytes)| {
            format!(
                "{member}:{}:sha256:{:x}",
                bytes.len(),
                base16ct::HexDisplay(&Sha256::digest(bytes))
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn make_file_symlink(source: &Path, destination: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(source, destination).map_err(|error| error.to_string())
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, destination).map_err(|error| error.to_string())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (source, destination);
        Err("symlink API is unsupported on this platform".to_owned())
    }
}

fn assert_no_sensitive_output(output: &CommandOutput, sensitive: &[&str]) {
    let combined = [output.stdout.as_slice(), output.stderr.as_slice()].concat();
    for value in sensitive {
        assert!(
            !combined
                .windows(value.len())
                .any(|window| window == value.as_bytes())
        );
    }
}

#[test]
fn s01_r1_wp3c_primary_is_inventoried_completely() {
    let temp = TempDir::new("s01");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let path = database_path.to_string_lossy().into_owned();
    let output = run_inventory(&["--open-world-db", &path]);
    let payload = assert_success(&output);
    assert_present_database(
        database(&payload, "r1_primary"),
        "R1_WP3C",
        Some("wp3c.protocol/0.1"),
    );
    assert_table_name_set(database(&payload, "r1_primary"), LEGACY_WORLD_TABLES);
}

#[test]
fn s02_r1_legacy_schema_is_classified() {
    let temp = TempDir::new("s02");
    let database_path = temp.join("legacy.sqlite");
    legacy_world_database(&database_path, "wp3.protocol/0.1");
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_present_database(
        database(&payload, "r1_primary"),
        "R1_LEGACY",
        Some("wp3.protocol/0.1"),
    );
}

#[test]
fn s03_wp4a_primary_is_classified() {
    let temp = TempDir::new("s03");
    let database_path = temp.join("open.sqlite");
    open_world_database(&database_path);
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_present_database(
        database(&payload, "r1_primary"),
        "WP4A_OPEN",
        Some("r1.open/1.0"),
    );
    assert_table_name_set(database(&payload, "r1_primary"), OPEN_WORLD_TABLES);
}

#[test]
fn s04_mixed_r1_wp4a_is_classified() {
    let temp = TempDir::new("s04");
    let database_path = temp.join("mixed.sqlite");
    mixed_database(&database_path);
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_present_database(
        database(&payload, "r1_primary"),
        "MIXED_R1_WP4A",
        Some("wp3c.protocol/0.1"),
    );
}

#[test]
fn s05_unknown_schema_succeeds_without_semantic_inference() {
    let temp = TempDir::new("s05");
    let database_path = temp.join("unknown.sqlite");
    unknown_database(&database_path);
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_present_database(database(&payload, "r1_primary"), "UNKNOWN", None);
}

#[test]
fn s06_wp3c_registry_is_derived_from_open_world_path() {
    let temp = TempDir::new("s06");
    let database_path = temp.join("world.sqlite");
    let registry_path = derived_registry_path(&database_path);
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    registry_database(&registry_path, false);
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_present_database(
        database(&payload, "wp3c_registry"),
        "WP3C_REGISTRY",
        Some("wp3c.registry/0.1"),
    );
    assert_table_name_set(database(&payload, "wp3c_registry"), LEGACY_REGISTRY_TABLES);
}

#[test]
fn s07_missing_derived_registry_is_absent_without_creation() {
    let temp = TempDir::new("s07");
    let database_path = temp.join("world.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let registry_path = derived_registry_path(&database_path);
    assert!(!registry_path.exists());
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_absent_database(database(&payload, "wp3c_registry"), "ABSENT");
    assert!(!registry_path.exists());
}

#[test]
fn s08_wp4a_open_registry_is_classified() {
    let temp = TempDir::new("s08");
    let open_world_path = temp.join("r1.sqlite");
    let database_path = temp.join("open.sqlite");
    let registry_path = temp.join("open-registry.sqlite");
    legacy_world_database(&open_world_path, "wp3c.protocol/0.1");
    open_world_database(&database_path);
    registry_database(&registry_path, true);
    let open_world_path_text = open_world_path.to_string_lossy().into_owned();
    let database_path_text = database_path.to_string_lossy().into_owned();
    let registry_path_text = registry_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&[
        "--open-world-db",
        &open_world_path_text,
        "--administration-db",
        &database_path_text,
        "--administration-registry",
        &registry_path_text,
    ]));
    assert_present_database(
        database(&payload, "wp4a_registry"),
        "WP4A_OPEN_REGISTRY",
        Some("r1.open-registry/1.0"),
    );
    assert_table_name_set(
        database(&payload, "wp4a_registry"),
        OPEN_WORLD_REGISTRY_TABLES,
    );
}

#[test]
fn s09_unsupplied_wp4a_objects_have_fixed_shapes() {
    let temp = TempDir::new("s09");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_absent_database(database(&payload, "wp4a_primary"), "NOT_SUPPLIED");
    assert_absent_database(database(&payload, "wp4a_registry"), "NOT_SUPPLIED");
}

#[test]
fn s10_registry_without_wp4a_primary_is_argument_error() {
    let temp = TempDir::new("s10");
    let database_path = temp.join("r1.sqlite");
    let registry_path = temp.join("registry.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    registry_database(&registry_path, true);
    let database_path_text = database_path.to_string_lossy().into_owned();
    let registry_path_text = registry_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&[
            "--open-world-db",
            &database_path_text,
            "--administration-registry",
            &registry_path_text,
        ]),
        2,
        "ARGUMENT_ERROR",
    );
}

#[test]
fn s11_duplicate_database_paths_are_rejected() {
    let temp = TempDir::new("s11");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path, "--administration-db", &path]),
        2,
        "DUPLICATE_DATABASE_PATH",
    );
}

#[test]
fn s12_primary_symlink_is_rejected() {
    let temp = TempDir::new("s12");
    let real = temp.join("real.sqlite");
    let link = temp.join("link.sqlite");
    legacy_world_database(&real, "wp3c.protocol/0.1");
    if make_file_symlink(&real, &link).is_err() {
        eprintln!("SKIP_WITH_EVIDENCE S12: symlink creation unavailable");
        return;
    }
    let path = link.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        4,
        "SYMLINK_REJECTED",
    );
}

#[test]
fn s13_sidecar_symlink_is_rejected() {
    let temp = TempDir::new("s13");
    let database_path = temp.join("r1.sqlite");
    let target = temp.join("sidecar-target");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    fs::write(&target, b"sidecar").expect("sidecar target should be writable");
    if make_file_symlink(&target, &sidecar_path(&database_path, "wal")).is_err() {
        eprintln!("SKIP_WITH_EVIDENCE S13: symlink creation unavailable");
        return;
    }
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        4,
        "SYMLINK_REJECTED",
    );
}

#[test]
fn s14_journal_sidecar_is_uncertain_before_open() {
    let temp = TempDir::new("s14");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    fs::write(sidecar_path(&database_path, "journal"), b"journal")
        .expect("journal sidecar should be writable");
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        6,
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
}

#[test]
fn s15_wal_sidecar_is_uncertain_before_open() {
    let temp = TempDir::new("s15");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    fs::write(sidecar_path(&database_path, "wal"), b"wal").expect("wal sidecar should be writable");
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        6,
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
}

#[test]
fn s16_shm_sidecar_is_uncertain_before_open() {
    let temp = TempDir::new("s16");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    fs::write(sidecar_path(&database_path, "shm"), b"shm").expect("shm sidecar should be writable");
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        6,
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
}

#[test]
fn s17_wal_and_shm_together_are_uncertain() {
    let temp = TempDir::new("s17");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    fs::write(sidecar_path(&database_path, "wal"), b"wal").expect("wal should be writable");
    fs::write(sidecar_path(&database_path, "shm"), b"shm").expect("shm should be writable");
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        6,
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
}

#[test]
fn s18_missing_required_or_explicit_database_is_unavailable() {
    let temp = TempDir::new("s18");
    let missing = temp.join("missing.sqlite");
    let path = missing.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        6,
        "INPUT_UNAVAILABLE",
    );

    let r1 = temp.join("r1.sqlite");
    let open = temp.join("open.sqlite");
    legacy_world_database(&r1, "wp3c.protocol/0.1");
    let open_world_path = r1.to_string_lossy().into_owned();
    let open_path = open.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&[
            "--open-world-db",
            &open_world_path,
            "--administration-db",
            &open_path,
        ]),
        6,
        "INPUT_UNAVAILABLE",
    );
}

#[test]
fn s19_invalid_sqlite_is_read_only_open_failure() {
    let temp = TempDir::new("s19");
    let database_path = temp.join("not-sqlite.sqlite");
    fs::write(&database_path, b"not a sqlite database").expect("invalid database should write");
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        3,
        "SQLITE_READ_ONLY_OPEN_FAILED",
    );
}

#[test]
fn s20_relative_path_from_external_cwd_is_supported_without_path_leak() {
    let temp = TempDir::new("s20");
    let cwd = temp.join("caller");
    fs::create_dir(&cwd).expect("external cwd should be creatable");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let output = run_inventory_in(&["--open-world-db", "../r1.sqlite"], &cwd);
    let payload = assert_success(&output);
    assert_present_database(
        database(&payload, "r1_primary"),
        "R1_WP3C",
        Some("wp3c.protocol/0.1"),
    );
    let cwd_text = cwd.to_string_lossy().into_owned();
    assert_no_sensitive_output(&output, &[&cwd_text]);
}

#[test]
fn s21_tables_and_columns_are_sorted_deterministically() {
    let temp = TempDir::new("s21");
    let database_path = temp.join("sorted.sqlite");
    create_database(
        &database_path,
        &["zeta", "alpha", "middle"],
        None,
        None,
        None,
        None,
    );
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    let names = database(&payload, "r1_primary")["tables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|table| table["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["alpha", "middle", "zeta"]);
    let columns = database(&payload, "r1_primary")["tables"][0]["columns"]
        .as_array()
        .unwrap();
    assert_eq!(columns[0]["ordinal"], 0);
    assert_eq!(columns[1]["ordinal"], 1);
}

#[test]
fn s22_private_sentinel_never_reaches_output() {
    let temp = TempDir::new("s22");
    let database_path = temp.join("private.sqlite");
    let sentinel = "PRIVATE_SENTINEL_WP5B1A_7f7f";
    create_database(
        &database_path,
        LEGACY_WORLD_TABLES,
        Some("wp3c.protocol/0.1"),
        None,
        None,
        Some(sentinel),
    );
    let path = database_path.to_string_lossy().into_owned();
    let output = run_inventory(&["--open-world-db", &path]);
    assert_success(&output);
    assert_no_sensitive_output(&output, &[sentinel]);
}

#[test]
fn s23_repeated_inventory_is_byte_identical() {
    let temp = TempDir::new("s23");
    let database_path = temp.join("repeat.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let path = database_path.to_string_lossy().into_owned();
    let outputs = (0..3)
        .map(|_| {
            let output = run_inventory(&["--open-world-db", &path]);
            assert_success(&output);
            output.stdout
        })
        .collect::<Vec<_>>();
    assert!(outputs.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn s24_file_family_is_unchanged_before_and_after_inventory() {
    let temp = TempDir::new("s24");
    let database_path = temp.join("stable.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let before = file_family_snapshot(&database_path);
    let path = database_path.to_string_lossy().into_owned();
    assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_eq!(file_family_snapshot(&database_path), before);
}

#[test]
fn s25_failure_output_has_only_contract_fields() {
    let temp = TempDir::new("s25");
    let missing = temp.join("missing.sqlite");
    let path = missing.to_string_lossy().into_owned();
    let output = run_inventory(&["--open-world-db", &path]);
    let payload = assert_failure(&output, 6, "INPUT_UNAVAILABLE");
    assert_no_sensitive_output(&output, &[&path]);
    assert_eq!(payload["databases"].as_array().unwrap().len(), 0);
}

#[test]
fn s26_wal_mode_header_is_rejected_without_side_effects() {
    let temp = TempDir::new("s26");
    let database_path = temp.join("wal.sqlite");
    wal_mode_database(&database_path);
    let before = file_family_snapshot(&database_path);
    let directory_before = directory_file_snapshot(&temp.path);
    eprintln!("S26 before file_family={}", snapshot_summary(&before));
    eprintln!(
        "S26 before directory_files={}",
        snapshot_summary(&directory_before)
    );
    eprintln!("S26 before sidecars=wal:false,shm:false,journal:false");
    let path = database_path.to_string_lossy().into_owned();
    assert_failure(
        &run_inventory(&["--open-world-db", &path]),
        6,
        "SOURCE_FILE_FAMILY_UNCERTAIN",
    );
    let after = file_family_snapshot(&database_path);
    let directory_after = directory_file_snapshot(&temp.path);
    eprintln!("S26 after file_family={}", snapshot_summary(&after));
    eprintln!(
        "S26 after directory_files={}",
        snapshot_summary(&directory_after)
    );
    eprintln!("S26 after sidecars=wal:false,shm:false,journal:false");
    assert_eq!(after, before);
    assert_eq!(directory_after, directory_before);
    for member in ["wal", "shm", "journal"] {
        assert!(!sidecar_path(&database_path, member).exists());
    }
}

#[test]
fn s28_column_metadata_matches_table_info_exactly() {
    let temp = TempDir::new("s28");
    let database_path = temp.join("fidelity.sqlite");
    fidelity_database(&database_path);
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_columns_exact(
        database(&payload, "r1_primary"),
        "column_fidelity_single",
        &[
            json!({
                "ordinal": 0,
                "name": "id",
                "declared_type": "INTEGER",
                "not_null": true,
                "primary_key_ordinal": 1,
            }),
            json!({
                "ordinal": 1,
                "name": "required_text",
                "declared_type": "TEXT",
                "not_null": true,
                "primary_key_ordinal": 0,
            }),
            json!({
                "ordinal": 2,
                "name": "optional_blob",
                "declared_type": "BLOB",
                "not_null": false,
                "primary_key_ordinal": 0,
            }),
        ],
    );
    assert_columns_exact(
        database(&payload, "r1_primary"),
        "column_fidelity_compound",
        &[
            json!({
                "ordinal": 0,
                "name": "part_a",
                "declared_type": "TEXT",
                "not_null": true,
                "primary_key_ordinal": 1,
            }),
            json!({
                "ordinal": 1,
                "name": "part_b",
                "declared_type": "INTEGER",
                "not_null": true,
                "primary_key_ordinal": 2,
            }),
        ],
    );
}

#[test]
fn s29_unknown_registry_version_is_preserved() {
    let temp = TempDir::new("s29");
    let database_path = temp.join("world.sqlite");
    let registry_path = derived_registry_path(&database_path);
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    registry_database_version(&registry_path, false, "future.registry/9.9");
    let path = database_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
    assert_present_database(
        database(&payload, "wp3c_registry"),
        "UNKNOWN_REGISTRY",
        Some("future.registry/9.9"),
    );
    assert_table_name_set(database(&payload, "wp3c_registry"), LEGACY_REGISTRY_TABLES);
}

#[test]
fn s30_all_legacy_versions_remain_r1_legacy() {
    let temp = TempDir::new("s30");
    for (index, version) in [
        "r1.protocol/0.1",
        "wp2.protocol/0.1",
        "wp2c.protocol/0.1",
        "wp3.protocol/0.1",
        "wp3a2.protocol/0.1",
        "wp3a3.protocol/0.1",
        "wp3b.protocol/0.1",
    ]
    .iter()
    .enumerate()
    {
        let database_path = temp.path.join(format!("legacy-{index}.sqlite"));
        legacy_world_database(&database_path, version);
        let path = database_path.to_string_lossy().into_owned();
        let payload = assert_success(&run_inventory(&["--open-world-db", &path]));
        assert_present_database(database(&payload, "r1_primary"), "R1_LEGACY", Some(version));
    }
}

#[test]
fn s31_argument_parser_matrix_is_fail_closed() {
    let temp = TempDir::new("s31");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let path = database_path.to_string_lossy().into_owned();
    assert_argument_error(&["--unknown", "value"]);
    assert_argument_error(&["--open-world-db", &path, "--open-world-db", &path]);
    assert_argument_error(&[
        "--open-world-db",
        &path,
        "--administration-db",
        &path,
        "--administration-db",
        &path,
    ]);
    assert_argument_error(&["--open-world-db"]);
    assert_argument_error(&["--open-world-db", &path, "--administration-db"]);
    assert_argument_error(&["--help", "--open-world-db", &path]);
    assert_argument_error(&["--open-world-db", ""]);
}

#[test]
fn dyn12_all_present_database_families_remain_unchanged() {
    let temp = TempDir::new("dyn12");
    let open_world_path = temp.join("r1.sqlite");
    let r1_registry_path = derived_registry_path(&open_world_path);
    let wp4a_path = temp.join("open.sqlite");
    let administration_registry_path = temp.join("open-registry.sqlite");
    legacy_world_database(&open_world_path, "wp3c.protocol/0.1");
    registry_database(&r1_registry_path, false);
    open_world_database(&wp4a_path);
    registry_database(&administration_registry_path, true);
    let paths = [
        open_world_path.clone(),
        r1_registry_path.clone(),
        wp4a_path.clone(),
        administration_registry_path.clone(),
    ];
    let before = paths
        .iter()
        .map(|path| (path.clone(), file_family_snapshot(path)))
        .collect::<BTreeMap<_, _>>();
    let r1_text = open_world_path.to_string_lossy().into_owned();
    let wp4a_text = wp4a_path.to_string_lossy().into_owned();
    let registry_text = administration_registry_path.to_string_lossy().into_owned();
    let payload = assert_success(&run_inventory(&[
        "--open-world-db",
        &r1_text,
        "--administration-db",
        &wp4a_text,
        "--administration-registry",
        &registry_text,
    ]));
    for role in [
        "r1_primary",
        "wp3c_registry",
        "wp4a_primary",
        "wp4a_registry",
    ] {
        assert_eq!(database(&payload, role)["status"], "PRESENT");
    }
    let after = paths
        .iter()
        .map(|path| (path.clone(), file_family_snapshot(path)))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(before, after);
}

#[test]
fn dyn01_r1_three_runs_are_identical() {
    s23_repeated_inventory_is_byte_identical();
}

#[test]
fn dyn02_wp4a_three_runs_are_identical() {
    let temp = TempDir::new("dyn02");
    let database_path = temp.join("open.sqlite");
    open_world_database(&database_path);
    let path = database_path.to_string_lossy().into_owned();
    let outputs = (0..3)
        .map(|_| {
            let output = run_inventory(&["--open-world-db", &path]);
            assert_success(&output);
            output.stdout
        })
        .collect::<Vec<_>>();
    assert!(outputs.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn dyn03_all_file_family_members_are_unchanged() {
    s24_file_family_is_unchanged_before_and_after_inventory();
}

#[test]
fn dyn04_relative_path_from_external_cwd_does_not_write_cwd() {
    let temp = TempDir::new("dyn04");
    let cwd = temp.join("caller");
    fs::create_dir(&cwd).expect("external cwd should be creatable");
    let database_path = temp.join("r1.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let before = fs::read_dir(&cwd).unwrap().count();
    let output = run_inventory_in(&["--open-world-db", "../r1.sqlite"], &cwd);
    assert_success(&output);
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), before);
}

#[test]
fn dyn05_business_sentinel_is_not_emitted() {
    s22_private_sentinel_never_reaches_output();
}

#[test]
fn dyn06_read_only_helper_rejects_writes() {
    let temp = TempDir::new("dyn06");
    let database_path = temp.join("readonly.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let before = file_family_snapshot(&database_path);
    let connection = Connection::open_with_flags(&database_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("test read-only connection should open");
    assert!(
        connection
            .execute_batch("CREATE TABLE injected(id TEXT);")
            .is_err()
    );
    assert!(
        connection
            .execute("INSERT INTO meta (key, value) VALUES ('injected', 'x')", [])
            .is_err()
    );
    drop(connection);
    assert_eq!(file_family_snapshot(&database_path), before);
}

#[test]
fn dyn07_hot_sidecars_fail_closed() {
    for member in ["journal", "wal", "shm"] {
        let temp = TempDir::new("dyn07");
        let database_path = temp.join("hot.sqlite");
        legacy_world_database(&database_path, "wp3c.protocol/0.1");
        fs::write(sidecar_path(&database_path, member), member.as_bytes())
            .expect("sidecar should be writable");
        let path = database_path.to_string_lossy().into_owned();
        assert_failure(
            &run_inventory(&["--open-world-db", &path]),
            6,
            "SOURCE_FILE_FAMILY_UNCERTAIN",
        );
    }
}

#[test]
fn dyn08_symlink_injection_fails_closed() {
    s12_primary_symlink_is_rejected();
    s13_sidecar_symlink_is_rejected();
}

#[test]
fn legacy_integration_snapshot_helper_detects_injected_member() {
    let temp = TempDir::new("legacy-integration-snapshot");
    let database_path = temp.join("snapshot.sqlite");
    legacy_world_database(&database_path, "wp3c.protocol/0.1");
    let before = file_family_snapshot(&database_path);
    fs::write(sidecar_path(&database_path, "wal"), b"injected")
        .expect("injected sidecar should be writable");
    let after = file_family_snapshot(&database_path);
    assert_ne!(before, after);
}

#[test]
fn dyn10_success_and_failure_json_shapes_are_exact() {
    s01_r1_wp3c_primary_is_inventoried_completely();
    s25_failure_output_has_only_contract_fields();
}
