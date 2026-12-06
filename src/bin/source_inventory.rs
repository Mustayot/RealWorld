use realworld::canonical_json;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process;

const LEGACY_CORE_TABLES: &[&str] = &["meta", "genesis", "control", "projection", "events"];
const OPEN_WORLD_CORE_TABLES: &[&str] = &["open_v1_meta", "open_v1_events", "open_v1_projections"];
const LEGACY_REGISTRY_TABLES: &[&str] =
    &["registry_meta", "registry_branches", "registry_operations"];
const OPEN_WORLD_REGISTRY_TABLES: &[&str] = &[
    "open_registry_meta",
    "open_registry_operations",
    "open_registry_writer_leases",
];
const ADMINISTRATION_WORLD_VERSION: &str = "wp3c.protocol/0.1";
const OPEN_WORLD_VERSION: &str = "r1.open/1.0";
const ADMINISTRATION_REGISTRY_VERSION: &str = "wp3c.registry/0.1";
const OPEN_WORLD_REGISTRY_VERSION: &str = "r1.open-registry/1.0";
const LEGACY_VERSIONS: &[&str] = &[
    "r1.protocol/0.1",
    "wp2.protocol/0.1",
    "wp2c.protocol/0.1",
    "wp3.protocol/0.1",
    "wp3a2.protocol/0.1",
    "wp3a3.protocol/0.1",
    "wp3b.protocol/0.1",
];

const INVENTORY_SCOPE: &str = "SQLITE_SCHEMA_ONLY";
const PASS: &str = "PASS";
const NOT_EVALUATED: &str = "NOT_EVALUATED";

#[derive(Clone, Copy)]
struct Failure {
    code: &'static str,
    exit_code: i32,
}

const ARGUMENT_ERROR: Failure = Failure {
    code: "ARGUMENT_ERROR",
    exit_code: 2,
};
const DUPLICATE_DATABASE_PATH: Failure = Failure {
    code: "DUPLICATE_DATABASE_PATH",
    exit_code: 2,
};
const SQLITE_READ_ONLY_OPEN_FAILED: Failure = Failure {
    code: "SQLITE_READ_ONLY_OPEN_FAILED",
    exit_code: 3,
};
const SCHEMA_INVENTORY_FAILED: Failure = Failure {
    code: "SCHEMA_INVENTORY_FAILED",
    exit_code: 3,
};
const SYMLINK_REJECTED: Failure = Failure {
    code: "SYMLINK_REJECTED",
    exit_code: 4,
};
const INPUT_UNAVAILABLE: Failure = Failure {
    code: "INPUT_UNAVAILABLE",
    exit_code: 6,
};
const SOURCE_FILE_FAMILY_UNCERTAIN: Failure = Failure {
    code: "SOURCE_FILE_FAMILY_UNCERTAIN",
    exit_code: 6,
};
const SOURCE_FILE_FAMILY_CHANGED: Failure = Failure {
    code: "SOURCE_FILE_FAMILY_CHANGED",
    exit_code: 6,
};

#[derive(Default)]
struct Arguments {
    open_world_db: Option<PathBuf>,
    administration_db: Option<PathBuf>,
    administration_registry: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FileState {
    Missing,
    Regular { byte_length: u64, sha256: String },
    Symlink,
    NonRegular,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileFamilySnapshot {
    members: [FileState; 4],
}

struct PreparedDatabase {
    role: &'static str,
    path: PathBuf,
    before: FileFamilySnapshot,
    present: bool,
}

#[derive(Clone)]
struct ColumnInfo {
    ordinal: i64,
    name: String,
    declared_type: String,
    not_null: bool,
    primary_key_ordinal: i64,
}

#[derive(Clone)]
struct TableInfo {
    name: String,
    columns: Vec<ColumnInfo>,
}

struct DatabaseInventory {
    schema_family: Option<&'static str>,
    schema_version: Option<String>,
    registry_schema_family: Option<&'static str>,
    registry_schema_version: Option<String>,
    journal_mode: String,
    tables: Vec<TableInfo>,
}

fn main() {
    let args = match parse_arguments() {
        Ok(Some(args)) => args,
        Ok(None) => {
            print_help();
            return;
        }
        Err(failure) => exit_with_failure(failure),
    };

    let result = run_inventory(args);
    match result {
        Ok(value) => {
            emit_json(&value);
        }
        Err(failure) => exit_with_failure(failure),
    }
}

fn parse_arguments() -> Result<Option<Arguments>, Failure> {
    let raw = std::env::args_os().skip(1).collect::<Vec<_>>();
    if raw.len() == 1 && raw[0] == OsStr::new("--help") {
        return Ok(None);
    }
    if raw.iter().any(|arg| arg == OsStr::new("--help")) {
        return Err(ARGUMENT_ERROR);
    }

    let mut arguments = Arguments::default();
    let mut index = 0;
    while index < raw.len() {
        let flag = raw[index].as_os_str();
        let target = match flag.to_str() {
            Some("--open-world-db") => &mut arguments.open_world_db,
            Some("--administration-db") => &mut arguments.administration_db,
            Some("--administration-registry") => &mut arguments.administration_registry,
            _ => return Err(ARGUMENT_ERROR),
        };
        if target.is_some() || index + 1 >= raw.len() || raw[index + 1].is_empty() {
            return Err(ARGUMENT_ERROR);
        }
        *target = Some(PathBuf::from(&raw[index + 1]));
        index += 2;
    }

    if arguments.open_world_db.is_none()
        || (arguments.administration_registry.is_some() && arguments.administration_db.is_none())
    {
        return Err(ARGUMENT_ERROR);
    }
    Ok(Some(arguments))
}

fn run_inventory(arguments: Arguments) -> Result<Value, Failure> {
    run_inventory_internal(arguments, None)
}

fn run_inventory_internal(
    arguments: Arguments,
    test_hook: Option<&dyn Fn()>,
) -> Result<Value, Failure> {
    let open_world_path = arguments.open_world_db.expect("validated open-world path");
    let administration_registry_path = derive_registry_path(&open_world_path);

    let mut paths = vec![
        ("r1_primary", open_world_path.clone()),
        ("wp3c_registry", administration_registry_path.clone()),
    ];
    if let Some(path) = arguments.administration_db.clone() {
        paths.push(("wp4a_primary", path));
    }
    if let Some(path) = arguments.administration_registry.clone() {
        paths.push(("wp4a_registry", path));
    }
    reject_duplicate_paths(&paths)?;

    let r1 = prepare_required("r1_primary", open_world_path)?;
    let wp3c_registry = prepare_optional("wp3c_registry", administration_registry_path)?;
    let administration_database = match arguments.administration_db {
        Some(path) => Some(prepare_required("wp4a_primary", path)?),
        None => None,
    };
    let administration_registry_database = match arguments.administration_registry {
        Some(path) => Some(prepare_required("wp4a_registry", path)?),
        None => None,
    };

    let mut prepared_databases = vec![r1, wp3c_registry];
    if let Some(prepared) = administration_database {
        prepared_databases.push(prepared);
    }
    if let Some(prepared) = administration_registry_database {
        prepared_databases.push(prepared);
    }
    let mut inventories = Vec::new();
    for prepared in &prepared_databases {
        if prepared.present {
            inventories.push((prepared.role, inspect_database(prepared)?));
        }
    }

    if let Some(test_hook) = test_hook {
        test_hook();
    }

    for prepared in &prepared_databases {
        let after = capture_family(&prepared.path).map_err(|_| SOURCE_FILE_FAMILY_CHANGED)?;
        verify_file_family_unchanged(&prepared.before, &after)?;
    }

    let mut databases = Vec::new();
    for role in [
        "r1_primary",
        "wp3c_registry",
        "wp4a_primary",
        "wp4a_registry",
    ] {
        if let Some(prepared) = prepared_databases
            .iter()
            .find(|candidate| candidate.role == role)
        {
            if prepared.present {
                let (_, inventory) = inventories
                    .iter()
                    .find(|(candidate, _)| *candidate == role)
                    .expect("present database should have an inventory");
                databases.push(present_database_value(role, prepared, inventory));
            } else {
                databases.push(absent_database_value(role, "ABSENT"));
            }
        } else {
            databases.push(absent_database_value(role, "NOT_SUPPLIED"));
        }
    }

    Ok(json!({
        "code": "SOURCE_SCHEMA_INVENTORY_OK",
        "inventory_scope": INVENTORY_SCOPE,
        "file_family_unchanged": PASS,
        "domain_integrity": NOT_EVALUATED,
        "process_resumability": NOT_EVALUATED,
        "world_data_portability": NOT_EVALUATED,
        "writer_authority": NOT_EVALUATED,
        "databases": databases,
    }))
}

fn reject_duplicate_paths(paths: &[(&str, PathBuf)]) -> Result<(), Failure> {
    let mut keys = Vec::new();
    for (_, path) in paths {
        let key = normalized_path_key(path);
        if keys.iter().any(|candidate| candidate == &key) {
            return Err(DUPLICATE_DATABASE_PATH);
        }
        keys.push(key);
    }
    Ok(())
}

fn normalized_path_key(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    let mut key = normalized.to_string_lossy().replace('/', "\\");
    if cfg!(windows) {
        key = key.to_ascii_lowercase();
    }
    key
}

fn derive_registry_path(database_path: &Path) -> PathBuf {
    let parent = database_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = database_path
        .file_stem()
        .unwrap_or_else(|| OsStr::new("database"));
    parent.join(format!("{}.wp3c-registry.sqlite", stem.to_string_lossy()))
}

fn prepare_required(role: &'static str, path: PathBuf) -> Result<PreparedDatabase, Failure> {
    let snapshot = capture_family(&path)?;
    validate_family(&snapshot, true)?;
    reject_wal_mode_header(&path, &snapshot)?;
    Ok(PreparedDatabase {
        role,
        path,
        before: snapshot,
        present: true,
    })
}

fn prepare_optional(role: &'static str, path: PathBuf) -> Result<PreparedDatabase, Failure> {
    let snapshot = capture_family(&path)?;
    if matches!(snapshot.members[0], FileState::Missing) {
        validate_family(&snapshot, false)?;
        return Ok(PreparedDatabase {
            role,
            path,
            before: snapshot,
            present: false,
        });
    }
    validate_family(&snapshot, true)?;
    reject_wal_mode_header(&path, &snapshot)?;
    Ok(PreparedDatabase {
        role,
        path,
        before: snapshot,
        present: true,
    })
}

fn validate_family(snapshot: &FileFamilySnapshot, required_main: bool) -> Result<(), Failure> {
    match snapshot.members[0] {
        FileState::Missing if required_main => return Err(INPUT_UNAVAILABLE),
        FileState::Symlink => return Err(SYMLINK_REJECTED),
        FileState::NonRegular => return Err(INPUT_UNAVAILABLE),
        _ => {}
    }
    for member in &snapshot.members[1..] {
        match member {
            FileState::Missing => {}
            FileState::Regular { .. } => return Err(SOURCE_FILE_FAMILY_UNCERTAIN),
            FileState::Symlink => return Err(SYMLINK_REJECTED),
            FileState::NonRegular => return Err(INPUT_UNAVAILABLE),
        }
    }
    Ok(())
}

fn capture_family(path: &Path) -> Result<FileFamilySnapshot, Failure> {
    let paths = family_paths(path);
    let mut members = Vec::with_capacity(paths.len());
    for member_path in paths {
        members.push(capture_file_state(&member_path)?);
    }
    let members: [FileState; 4] = members
        .try_into()
        .expect("file family always has four members");
    Ok(FileFamilySnapshot { members })
}

fn verify_file_family_unchanged(
    before: &FileFamilySnapshot,
    after: &FileFamilySnapshot,
) -> Result<(), Failure> {
    if before == after {
        Ok(())
    } else {
        Err(SOURCE_FILE_FAMILY_CHANGED)
    }
}

fn reject_wal_mode_header(path: &Path, snapshot: &FileFamilySnapshot) -> Result<(), Failure> {
    if !matches!(snapshot.members[0], FileState::Regular { .. }) {
        return Ok(());
    }
    let mut file = File::open(path).map_err(|_| INPUT_UNAVAILABLE)?;
    let mut header = [0_u8; 100];
    match file.read_exact(&mut header) {
        Ok(()) if &header[..16] == b"SQLite format 3\0" && header[18] == 2 && header[19] == 2 => {
            Err(SOURCE_FILE_FAMILY_UNCERTAIN)
        }
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
        Err(_) => Err(INPUT_UNAVAILABLE),
    }
}

fn family_paths(path: &Path) -> [PathBuf; 4] {
    [
        path.to_path_buf(),
        PathBuf::from(format!("{}-wal", path.to_string_lossy())),
        PathBuf::from(format!("{}-shm", path.to_string_lossy())),
        PathBuf::from(format!("{}-journal", path.to_string_lossy())),
    ]
}

fn capture_file_state(path: &Path) -> Result<FileState, Failure> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(FileState::Missing),
        Err(_) => return Err(INPUT_UNAVAILABLE),
    };
    if metadata.file_type().is_symlink() {
        return Ok(FileState::Symlink);
    }
    if !metadata.file_type().is_file() {
        return Ok(FileState::NonRegular);
    }
    let sha256 = hash_file(path).map_err(|_| INPUT_UNAVAILABLE)?;
    Ok(FileState::Regular {
        byte_length: metadata.len(),
        sha256,
    })
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&digest.finalize())
    ))
}

fn inspect_database(prepared: &PreparedDatabase) -> Result<DatabaseInventory, Failure> {
    let connection = Connection::open_with_flags(&prepared.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| SQLITE_READ_ONLY_OPEN_FAILED)?;
    let result = inspect_connection(&connection);
    drop(connection);
    result
}

fn inspect_connection(connection: &Connection) -> Result<DatabaseInventory, Failure> {
    let journal_mode = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
        .map_err(|_| SQLITE_READ_ONLY_OPEN_FAILED)?;
    let tables = read_tables(connection)?;
    let r1_version = read_key_value_version(connection, &tables, "meta")?;
    let open_world_version = read_key_value_version(connection, &tables, "open_v1_meta")?;
    let registry_version = read_single_column_version(connection, &tables, "registry_meta")?;
    let open_registry_version =
        read_single_column_version(connection, &tables, "open_registry_meta")?;
    let table_names = tables
        .iter()
        .map(|table| table.name.as_str())
        .collect::<Vec<_>>();
    let administration_world_match = contains_all(&table_names, LEGACY_CORE_TABLES)
        && r1_version.as_deref() == Some(ADMINISTRATION_WORLD_VERSION);
    let legacy_world_match = contains_all(&table_names, LEGACY_CORE_TABLES)
        && r1_version
            .as_deref()
            .is_some_and(|version| LEGACY_VERSIONS.contains(&version));
    let r1_match = administration_world_match || legacy_world_match;
    let open_world_match = contains_all(&table_names, OPEN_WORLD_CORE_TABLES)
        && open_world_version.as_deref() == Some(OPEN_WORLD_VERSION);
    let schema_family = match (r1_match, open_world_match) {
        (true, true) => Some("MIXED_R1_WP4A"),
        (true, false) if administration_world_match => Some("R1_WP3C"),
        (true, false) if legacy_world_match => Some("R1_LEGACY"),
        (false, true) => Some("WP4A_OPEN"),
        _ => None,
    };
    let schema_version = if r1_match {
        r1_version.clone()
    } else if open_world_match {
        open_world_version.clone()
    } else {
        r1_version.or(open_world_version)
    };

    let registry_schema_family = if contains_all(&table_names, LEGACY_REGISTRY_TABLES)
        && registry_version.as_deref() == Some(ADMINISTRATION_REGISTRY_VERSION)
    {
        Some("WP3C_REGISTRY")
    } else if contains_all(&table_names, OPEN_WORLD_REGISTRY_TABLES)
        && open_registry_version.as_deref() == Some(OPEN_WORLD_REGISTRY_VERSION)
    {
        Some("WP4A_OPEN_REGISTRY")
    } else {
        None
    };
    let registry_schema_version = if table_names.contains(&"registry_meta") {
        registry_version
    } else if table_names.contains(&"open_registry_meta") {
        open_registry_version
    } else {
        None
    };

    Ok(DatabaseInventory {
        schema_family,
        schema_version,
        registry_schema_family,
        registry_schema_version,
        journal_mode,
        tables,
    })
}

fn read_tables(connection: &Connection) -> Result<Vec<TableInfo>, Failure> {
    let mut statement = connection
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")
        .map_err(|_| SCHEMA_INVENTORY_FAILED)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|_| SCHEMA_INVENTORY_FAILED)?;
    let mut names = Vec::new();
    for row in rows {
        names.push(row.map_err(|_| SCHEMA_INVENTORY_FAILED)?);
    }
    names.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));

    names
        .into_iter()
        .map(|name| {
            let columns = read_columns(connection, &name)?;
            Ok(TableInfo { name, columns })
        })
        .collect()
}

fn read_columns(connection: &Connection, table_name: &str) -> Result<Vec<ColumnInfo>, Failure> {
    let sql = format!("PRAGMA table_info({})", quote_identifier(table_name));
    let mut statement = connection
        .prepare(&sql)
        .map_err(|_| SCHEMA_INVENTORY_FAILED)?;
    let rows = statement
        .query_map([], |row| {
            Ok(ColumnInfo {
                ordinal: row.get(0)?,
                name: row.get(1)?,
                declared_type: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                not_null: row.get::<_, i64>(3)? != 0,
                primary_key_ordinal: row.get(5)?,
            })
        })
        .map_err(|_| SCHEMA_INVENTORY_FAILED)?;
    let mut columns = Vec::new();
    for row in rows {
        columns.push(row.map_err(|_| SCHEMA_INVENTORY_FAILED)?);
    }
    columns.sort_by_key(|column| column.ordinal);
    Ok(columns)
}

fn read_key_value_version(
    connection: &Connection,
    tables: &[TableInfo],
    table_name: &str,
) -> Result<Option<String>, Failure> {
    let Some(table) = tables.iter().find(|table| table.name == table_name) else {
        return Ok(None);
    };
    let names = table
        .columns
        .iter()
        .map(|column| column.name.as_str())
        .collect::<Vec<_>>();
    if names != ["key", "value"] {
        return Ok(None);
    }
    let sql = format!(
        "SELECT value FROM {} WHERE key = 'schema_version' LIMIT 1",
        quote_identifier(table_name)
    );
    connection
        .query_row(&sql, [], |row| row.get::<_, Option<String>>(0))
        .optional()
        .map(|value| value.flatten())
        .map_err(|_| SCHEMA_INVENTORY_FAILED)
}

fn read_single_column_version(
    connection: &Connection,
    tables: &[TableInfo],
    table_name: &str,
) -> Result<Option<String>, Failure> {
    let Some(table) = tables.iter().find(|table| table.name == table_name) else {
        return Ok(None);
    };
    if !table.columns.iter().any(|column| column.name == "version") {
        return Ok(None);
    }
    let sql = format!(
        "SELECT version FROM {} LIMIT 1",
        quote_identifier(table_name)
    );
    connection
        .query_row(&sql, [], |row| row.get::<_, Option<String>>(0))
        .optional()
        .map(|value| value.flatten())
        .map_err(|_| SCHEMA_INVENTORY_FAILED)
}

fn quote_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn contains_all(table_names: &[&str], required: &[&str]) -> bool {
    required.iter().all(|name| table_names.contains(name))
}

fn present_database_value(
    role: &str,
    prepared: &PreparedDatabase,
    inventory: &DatabaseInventory,
) -> Value {
    let tables = inventory
        .tables
        .iter()
        .map(|table| {
            json!({
                "name": table.name,
                "columns": table
                    .columns
                    .iter()
                    .map(|column| {
                        json!({
                            "ordinal": column.ordinal,
                            "name": column.name,
                            "declared_type": column.declared_type,
                            "not_null": column.not_null,
                            "primary_key_ordinal": column.primary_key_ordinal,
                        })
                    })
                    .collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    let file_family = prepared
        .before
        .members
        .iter()
        .zip(["main", "wal", "shm", "journal"])
        .map(|(state, member)| match state {
            FileState::Regular {
                byte_length,
                sha256,
            } => json!({
                "member": member,
                "present": true,
                "byte_length": byte_length.to_string(),
                "sha256": sha256,
            }),
            FileState::Missing => json!({
                "member": member,
                "present": false,
                "byte_length": Value::Null,
                "sha256": Value::Null,
            }),
            FileState::Symlink | FileState::NonRegular => unreachable!("validated family"),
        })
        .collect::<Vec<_>>();
    let (schema_family, schema_version) = if role == "wp3c_registry" || role == "wp4a_registry" {
        (
            inventory
                .registry_schema_family
                .unwrap_or("UNKNOWN_REGISTRY"),
            inventory.registry_schema_version.clone(),
        )
    } else {
        (
            inventory.schema_family.unwrap_or("UNKNOWN"),
            inventory.schema_version.clone(),
        )
    };
    json!({
        "role": role,
        "status": "PRESENT",
        "schema_family": schema_family,
        "schema_version": schema_version,
        "journal_mode": inventory.journal_mode,
        "tables": tables,
        "file_family": file_family,
    })
}

fn absent_database_value(role: &str, status: &str) -> Value {
    json!({
        "role": role,
        "status": status,
        "schema_family": Value::Null,
        "schema_version": Value::Null,
        "journal_mode": Value::Null,
        "tables": [],
        "file_family": [],
    })
}

fn failure_value(code: &str) -> Value {
    json!({
        "code": code,
        "inventory_scope": INVENTORY_SCOPE,
        "file_family_unchanged": NOT_EVALUATED,
        "domain_integrity": NOT_EVALUATED,
        "process_resumability": NOT_EVALUATED,
        "world_data_portability": NOT_EVALUATED,
        "writer_authority": NOT_EVALUATED,
        "databases": [],
    })
}

fn emit_json(value: &Value) {
    let bytes = canonical_json(value).expect("inventory result should be canonical JSON");
    let text = String::from_utf8(bytes).expect("canonical JSON should be UTF-8");
    println!("{text}");
}

fn exit_with_failure(failure: Failure) -> ! {
    let value = failure_value(failure.code);
    emit_json(&value);
    process::exit(failure.exit_code);
}

fn print_help() {
    println!(
        "Usage: source-inventory --open-world-db <EXISTING_SQLITE_FILE> [--administration-db <EXISTING_SQLITE_FILE>] [--administration-registry <EXISTING_SQLITE_FILE>]"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_directory(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("test clock should be after epoch")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "source-inventory-remediation-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("test directory should be creatable");
        directory
    }

    fn simple_database(path: &Path) {
        let connection = Connection::open(path).expect("test database should open writable");
        connection
            .execute_batch("CREATE TABLE source_marker (id INTEGER);")
            .expect("test table should be creatable");
        drop(connection);
    }

    fn absent_registry_appearance_case() {
        let directory = test_directory("absent-registry");
        let primary = directory.join("world.sqlite");
        let registry = derive_registry_path(&primary);
        simple_database(&primary);
        assert!(!registry.exists());
        let hook = || {
            fs::write(&registry, b"appeared during inventory")
                .expect("test hook should create the derived registry");
        };
        let result = run_inventory_internal(
            Arguments {
                open_world_db: Some(primary),
                administration_db: None,
                administration_registry_database: None,
            },
            Some(&hook),
        );
        match result {
            Err(failure) => {
                eprintln!(
                    "absent-registry before=Missing/Missing/Missing/Missing mutation=Present verifier={}",
                    failure.code
                );
                assert_eq!(failure.code, SOURCE_FILE_FAMILY_CHANGED.code)
            }
            Ok(_) => panic!("an appearing absent registry must fail closed"),
        }
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn s27_absent_registry_appearance_is_rejected_by_production_path() {
        absent_registry_appearance_case();
    }

    #[test]
    fn dyn11_absent_registry_appearance_rechecks_production_snapshot() {
        absent_registry_appearance_case();
    }

    fn regular(byte_length: u64, sha256: &str) -> FileState {
        FileState::Regular {
            byte_length,
            sha256: sha256.to_owned(),
        }
    }

    fn snapshot(
        main: FileState,
        wal: FileState,
        shm: FileState,
        journal: FileState,
    ) -> FileFamilySnapshot {
        FileFamilySnapshot {
            members: [main, wal, shm, journal],
        }
    }

    fn assert_changed(before: &FileFamilySnapshot, after: &FileFamilySnapshot) {
        match verify_file_family_unchanged(before, after) {
            Err(failure) => assert_eq!(failure.code, SOURCE_FILE_FAMILY_CHANGED.code),
            Ok(()) => panic!("changed file families must fail closed"),
        }
    }

    #[test]
    fn dyn09_production_snapshot_verifier_covers_file_family_changes() {
        let missing = FileState::Missing;
        let base = snapshot(
            regular(10, "sha256:a"),
            missing.clone(),
            missing.clone(),
            missing.clone(),
        );
        assert!(verify_file_family_unchanged(&base, &base).is_ok());
        assert_changed(
            &base,
            &snapshot(
                regular(10, "sha256:b"),
                missing.clone(),
                missing.clone(),
                missing.clone(),
            ),
        );
        assert_changed(
            &base,
            &snapshot(
                regular(11, "sha256:a"),
                missing.clone(),
                missing.clone(),
                missing.clone(),
            ),
        );
        assert_changed(
            &base,
            &snapshot(
                FileState::Missing,
                missing.clone(),
                missing.clone(),
                missing.clone(),
            ),
        );
        let absent_registry = snapshot(
            FileState::Missing,
            missing.clone(),
            missing.clone(),
            missing.clone(),
        );
        assert_changed(
            &absent_registry,
            &snapshot(
                regular(8, "sha256:registry"),
                missing.clone(),
                missing.clone(),
                missing.clone(),
            ),
        );
        assert_changed(
            &base,
            &snapshot(
                regular(10, "sha256:a"),
                FileState::Symlink,
                missing.clone(),
                missing.clone(),
            ),
        );
        assert_changed(
            &base,
            &snapshot(
                regular(10, "sha256:a"),
                regular(4, "sha256:wal"),
                missing,
                FileState::Missing,
            ),
        );
    }
}
