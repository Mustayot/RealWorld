use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use realworld::{canonical_json, parse_json_strict};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const MAX_FILE_BYTES: usize = 65_536;
const MAX_SECTION_BYTES: usize = 655_360;
const USAGE: &str = "Usage: bundle-format-guard --bundle-dir <EXISTING_DIRECTORY>\n       bundle-format-guard --help\n";

const EXPECTED_CAPABILITIES: [&str; 4] = [
    "branch.lineage.verify",
    "history.read",
    "mind.private.preserve",
    "resume.frontier.verify",
];

struct SectionSpec {
    path: &'static str,
    role: &'static str,
    schema_version: &'static str,
    privacy: &'static str,
}

const SECTION_SPECS: [SectionSpec; 10] = [
    SectionSpec {
        path: "sections/01_identity.json",
        role: "identity",
        schema_version: "rw.identity/0.1-draft",
        privacy: "restricted",
    },
    SectionSpec {
        path: "sections/02_history.json",
        role: "history",
        schema_version: "rw.history/0.1-draft",
        privacy: "restricted",
    },
    SectionSpec {
        path: "sections/03_lineage.json",
        role: "lineage",
        schema_version: "rw.lineage/0.1-draft",
        privacy: "restricted",
    },
    SectionSpec {
        path: "sections/04_minds.json",
        role: "minds",
        schema_version: "rw.minds/0.1-draft",
        privacy: "private",
    },
    SectionSpec {
        path: "sections/05_mind_jobs.json",
        role: "mind_jobs",
        schema_version: "rw.mind-jobs/0.1-draft",
        privacy: "private",
    },
    SectionSpec {
        path: "sections/06_observations.json",
        role: "observations",
        schema_version: "rw.observations/0.1-draft",
        privacy: "restricted",
    },
    SectionSpec {
        path: "sections/07_scheduler.json",
        role: "scheduler",
        schema_version: "rw.scheduler/0.1-draft",
        privacy: "restricted",
    },
    SectionSpec {
        path: "sections/08_resources.json",
        role: "resources",
        schema_version: "rw.resources/0.1-draft",
        privacy: "restricted",
    },
    SectionSpec {
        path: "sections/09_recovery.json",
        role: "recovery",
        schema_version: "rw.recovery/0.1-draft",
        privacy: "host",
    },
    SectionSpec {
        path: "sections/10_integrity.json",
        role: "integrity",
        schema_version: "rw.integrity/0.1-draft",
        privacy: "restricted",
    },
];

struct GuardError {
    code: &'static str,
    exit: i32,
}

#[derive(Clone)]
struct Descriptor {
    path: String,
    role: String,
    schema_version: String,
    encoding: String,
    critical: bool,
    privacy: String,
    byte_length: u64,
    digest: String,
}

struct ManifestView {
    manifest_core: Value,
    root_digest: String,
    descriptors: Vec<Descriptor>,
}

enum Arguments {
    Help,
    BundleDir(PathBuf),
}

fn main() {
    let exit = match run() {
        Ok(()) => 0,
        Err(error) => {
            emit_failure(error.code);
            error.exit
        }
    };
    std::process::exit(exit);
}

fn run() -> Result<(), GuardError> {
    match parse_args()? {
        Arguments::Help => {
            print!("{USAGE}");
            Ok(())
        }
        Arguments::BundleDir(root) => {
            let root_digest = guard_bundle(&root)?;
            emit_success(&root_digest);
            Ok(())
        }
    }
}

fn guard_bundle(root: &Path) -> Result<String, GuardError> {
    validate_bundle_root(root)?;

    let manifest_path = root.join("manifest.json");
    ensure_regular_file(&manifest_path)?;
    let manifest_raw = read_limited(&manifest_path)?;
    let manifest = parse_canonical(&manifest_raw)?;
    let view = validate_manifest(&manifest)?;

    validate_descriptors_and_directory(root, &view.descriptors)?;
    verify_root(&view.manifest_core, &view.root_digest)?;
    verify_sections(root, &view.descriptors)?;

    Ok(view.root_digest)
}

fn parse_args() -> Result<Arguments, GuardError> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--help" {
        return Ok(Arguments::Help);
    }
    if args.len() != 2 || args[0] != "--bundle-dir" {
        return Err(failure("ARGUMENT_ERROR"));
    }
    let path = args[1].to_str().ok_or_else(|| failure("ARGUMENT_ERROR"))?;
    if path.is_empty() || path.starts_with("--") {
        return Err(failure("ARGUMENT_ERROR"));
    }
    Ok(Arguments::BundleDir(PathBuf::from(path)))
}

fn validate_bundle_root(path: &Path) -> Result<(), GuardError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| failure("INPUT_UNAVAILABLE"))?;
    if metadata.file_type().is_symlink() {
        return Err(failure("SYMLINK_REJECTED"));
    }
    if !metadata.is_dir() {
        return Err(failure("INPUT_UNAVAILABLE"));
    }
    Ok(())
}

fn ensure_regular_file(path: &Path) -> Result<(), GuardError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| failure("INPUT_UNAVAILABLE"))?;
    if metadata.file_type().is_symlink() {
        return Err(failure("SYMLINK_REJECTED"));
    }
    if !metadata.is_file() {
        return Err(failure("INPUT_UNAVAILABLE"));
    }
    Ok(())
}

fn read_limited(path: &Path) -> Result<Vec<u8>, GuardError> {
    let file = fs::File::open(path).map_err(|_| failure("INPUT_UNAVAILABLE"))?;
    let metadata = file.metadata().map_err(|_| failure("INPUT_UNAVAILABLE"))?;
    if metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(failure("LIMIT_REACHED"));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| failure("INPUT_UNAVAILABLE"))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(failure("LIMIT_REACHED"));
    }
    Ok(bytes)
}

fn parse_canonical(raw: &[u8]) -> Result<Value, GuardError> {
    if raw.len() > MAX_FILE_BYTES {
        return Err(failure("LIMIT_REACHED"));
    }
    let value = parse_json_strict(raw).map_err(|error| parser_failure(error.code()))?;
    let canonical = canonical_json(&value).map_err(|error| parser_failure(error.code()))?;
    if raw != canonical {
        return Err(failure("NON_CANONICAL_JSON"));
    }
    if contains_json_number(&value) {
        return Err(failure("INVALID_FIELD_TYPE"));
    }
    Ok(value)
}

fn parser_failure(code: &'static str) -> GuardError {
    match code {
        "DUPLICATE_KEY" => failure("DUPLICATE_KEY"),
        "LIMIT_REACHED" => failure("LIMIT_REACHED"),
        "FLOAT_JSON" | "NONINTEGER_JSON" | "OVERFLOW" => failure("INVALID_FIELD_TYPE"),
        _ => failure("INVALID_JSON"),
    }
}

fn contains_json_number(value: &Value) -> bool {
    match value {
        Value::Number(_) => true,
        Value::Array(values) => values.iter().any(contains_json_number),
        Value::Object(values) => values.values().any(contains_json_number),
        Value::Null | Value::Bool(_) | Value::String(_) => false,
    }
}

fn validate_manifest(value: &Value) -> Result<ManifestView, GuardError> {
    let envelope = expect_object(value)?;
    ensure_exact_keys(envelope, &["manifest_core", "root_digest"])?;
    let manifest_core = field_value(envelope, "manifest_core")?.clone();
    let root_digest = field_string(envelope, "root_digest")?.to_owned();
    validate_digest(&root_digest)?;

    let core = expect_object(&manifest_core)?;
    ensure_exact_keys(
        core,
        &[
            "format_version",
            "profile",
            "world_id",
            "branch_id",
            "snapshot_id",
            "pause_fence_id",
            "source",
            "versions",
            "capabilities_required",
            "closure",
            "sections",
        ],
    )?;
    if field_string(core, "format_version")? != "rw.bundle/0.1-draft" {
        return Err(failure("UNSUPPORTED_VERSION"));
    }
    if field_string(core, "profile")? != "RESUMABLE_PAUSED" {
        return Err(failure("UNSUPPORTED_PROFILE"));
    }
    for key in ["world_id", "branch_id", "snapshot_id", "pause_fence_id"] {
        validate_identifier(field_string(core, key)?)?;
    }

    let source = field_object(core, "source")?;
    ensure_exact_keys(
        source,
        &[
            "producer_revision",
            "producer_kind",
            "source_db_sha256",
            "source_registry_sha256",
        ],
    )?;
    validate_ascii_nonempty(field_string(source, "producer_revision")?)?;
    if field_string(source, "producer_kind")? != "realworld-r1" {
        return Err(failure("INVALID_FIELD_TYPE"));
    }
    validate_optional_digest(source.get("source_db_sha256").expect("checked key"))?;
    validate_optional_digest(source.get("source_registry_sha256").expect("checked key"))?;

    let versions = field_object(core, "versions")?;
    ensure_exact_keys(
        versions,
        &[
            "world_schema",
            "bundle_schema",
            "registry_version",
            "ownership_protocol",
        ],
    )?;
    if field_string(versions, "bundle_schema")? != "rw.bundle/0.1-draft"
        || field_string(versions, "world_schema")? != "wp3c.protocol/0.1"
        || field_string(versions, "ownership_protocol")? != "rw.transfer/0.1-draft"
    {
        return Err(failure("UNSUPPORTED_VERSION"));
    }
    validate_ascii_nonempty(field_string(versions, "registry_version")?)?;

    let closure = field_object(core, "closure")?;
    ensure_exact_keys(
        closure,
        &[
            "event_head_seq",
            "event_head_digest",
            "snapshot_sim_time_ms",
        ],
    )?;
    parse_u64_string(field_string(closure, "event_head_seq")?)?;
    parse_u64_string(field_string(closure, "snapshot_sim_time_ms")?)?;
    validate_digest(field_string(closure, "event_head_digest")?)?;

    let capabilities = field_array(core, "capabilities_required")?;
    let mut capability_values = Vec::with_capacity(capabilities.len());
    for capability in capabilities {
        capability_values.push(
            capability
                .as_str()
                .ok_or_else(|| failure("INVALID_FIELD_TYPE"))?,
        );
    }
    if capability_values != EXPECTED_CAPABILITIES {
        return Err(failure("UNSUPPORTED_CAPABILITY"));
    }

    let sections = field_array(core, "sections")?;
    let mut descriptors = Vec::with_capacity(sections.len());
    for section in sections {
        let section = expect_object(section)?;
        ensure_exact_keys(
            section,
            &[
                "path",
                "role",
                "schema_version",
                "encoding",
                "critical",
                "privacy",
                "byte_length",
                "digest",
            ],
        )?;
        let byte_length = parse_u64_string(field_string(section, "byte_length")?)?;
        let digest = field_string(section, "digest")?.to_owned();
        validate_digest(&digest)?;
        descriptors.push(Descriptor {
            path: field_string(section, "path")?.to_owned(),
            role: field_string(section, "role")?.to_owned(),
            schema_version: field_string(section, "schema_version")?.to_owned(),
            encoding: field_string(section, "encoding")?.to_owned(),
            critical: field_bool(section, "critical")?,
            privacy: field_string(section, "privacy")?.to_owned(),
            byte_length,
            digest,
        });
    }

    Ok(ManifestView {
        manifest_core,
        root_digest,
        descriptors,
    })
}

fn validate_descriptors_and_directory(
    root: &Path,
    descriptors: &[Descriptor],
) -> Result<(), GuardError> {
    let mut seen_paths = HashSet::new();
    for descriptor in descriptors {
        validate_descriptor_path(&descriptor.path)?;
        if !seen_paths.insert(descriptor.path.to_ascii_lowercase()) {
            return Err(failure("INVALID_SECTION_DESCRIPTOR"));
        }
    }
    for pair in descriptors.windows(2) {
        if pair[0].path >= pair[1].path {
            return Err(failure("INVALID_SECTION_DESCRIPTOR"));
        }
    }
    if descriptors.len() != SECTION_SPECS.len() {
        return Err(failure("MISSING_REQUIRED_SECTION"));
    }
    for descriptor in descriptors {
        if !descriptor.critical {
            return Err(failure("CRITICAL_SECTION_MISMARKED"));
        }
        let spec = SECTION_SPECS
            .iter()
            .find(|spec| spec.path == descriptor.path)
            .ok_or_else(|| failure("UNKNOWN_CRITICAL_SECTION"))?;
        if descriptor.role != spec.role || descriptor.schema_version != spec.schema_version {
            return Err(failure("UNKNOWN_CRITICAL_SECTION"));
        }
        if descriptor.encoding != "jcs-json" || descriptor.privacy != spec.privacy {
            return Err(failure("INVALID_SECTION_DESCRIPTOR"));
        }
    }

    let mut expected_paths = HashSet::new();
    for spec in SECTION_SPECS {
        expected_paths.insert(spec.path);
    }
    let mut expected_descriptor_paths = HashSet::new();
    for descriptor in descriptors {
        expected_descriptor_paths.insert(descriptor.path.as_str());
    }
    if expected_descriptor_paths != expected_paths {
        return Err(failure("MISSING_REQUIRED_SECTION"));
    }

    let mut root_entries = HashSet::new();
    for entry in fs::read_dir(root).map_err(|_| failure("INPUT_UNAVAILABLE"))? {
        let entry = entry.map_err(|_| failure("INPUT_UNAVAILABLE"))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| failure("UNDECLARED_ENTRY"))?;
        if name != "manifest.json" && name != "sections" {
            return Err(failure("UNDECLARED_ENTRY"));
        }
        let metadata =
            fs::symlink_metadata(entry.path()).map_err(|_| failure("INPUT_UNAVAILABLE"))?;
        if metadata.file_type().is_symlink() {
            return Err(failure("SYMLINK_REJECTED"));
        }
        if name == "manifest.json" && !metadata.is_file() {
            return Err(failure("INPUT_UNAVAILABLE"));
        }
        if name == "sections" && !metadata.is_dir() {
            return Err(failure("INPUT_UNAVAILABLE"));
        }
        root_entries.insert(name);
    }
    if !root_entries.contains("manifest.json") || !root_entries.contains("sections") {
        return Err(failure("INPUT_UNAVAILABLE"));
    }

    let sections_root = root.join("sections");
    let mut section_entries = HashSet::new();
    for entry in fs::read_dir(&sections_root).map_err(|_| failure("INPUT_UNAVAILABLE"))? {
        let entry = entry.map_err(|_| failure("INPUT_UNAVAILABLE"))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| failure("UNDECLARED_ENTRY"))?;
        let expected_path = format!("sections/{name}");
        if !expected_descriptor_paths.contains(expected_path.as_str()) {
            return Err(failure("UNDECLARED_ENTRY"));
        }
        let metadata =
            fs::symlink_metadata(entry.path()).map_err(|_| failure("INPUT_UNAVAILABLE"))?;
        if metadata.file_type().is_symlink() {
            return Err(failure("SYMLINK_REJECTED"));
        }
        if !metadata.is_file() {
            return Err(failure("INPUT_UNAVAILABLE"));
        }
        section_entries.insert(name);
    }

    for descriptor in descriptors {
        let mut current = root.to_path_buf();
        let parts: Vec<&str> = descriptor.path.split('/').collect();
        for (index, part) in parts.iter().enumerate() {
            current.push(part);
            let metadata =
                fs::symlink_metadata(&current).map_err(|_| failure("INPUT_UNAVAILABLE"))?;
            if metadata.file_type().is_symlink() {
                return Err(failure("SYMLINK_REJECTED"));
            }
            let is_last = index + 1 == parts.len();
            if is_last && !metadata.is_file() {
                return Err(failure("INPUT_UNAVAILABLE"));
            }
            if !is_last && !metadata.is_dir() {
                return Err(failure("INPUT_UNAVAILABLE"));
            }
        }
        let file_name = parts.last().expect("descriptor path is non-empty");
        if !section_entries.contains(*file_name) {
            return Err(failure("INPUT_UNAVAILABLE"));
        }
    }
    Ok(())
}

fn validate_descriptor_path(path: &str) -> Result<(), GuardError> {
    if !path.is_ascii()
        || path.len() > 256
        || path != path.to_ascii_lowercase()
        || path.contains(['\\', ':', '%'])
        || path.bytes().any(|byte| byte < 0x20)
    {
        return Err(failure("UNSAFE_PATH"));
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.is_empty() || parts.len() > 16 {
        return Err(failure("UNSAFE_PATH"));
    }
    for part in parts {
        if part.is_empty() || part == "." || part == ".." {
            return Err(failure("UNSAFE_PATH"));
        }
        let bytes = part.as_bytes();
        if !bytes[0].is_ascii_alphanumeric()
            || !bytes.iter().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || *byte == b'.'
                    || *byte == b'_'
                    || *byte == b'-'
            })
        {
            return Err(failure("UNSAFE_PATH"));
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
        if matches!(
            stem.as_str(),
            "CON"
                | "NUL"
                | "AUX"
                | "PRN"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        ) {
            return Err(failure("UNSAFE_PATH"));
        }
    }
    Ok(())
}

fn verify_root(manifest_core: &Value, declared: &str) -> Result<(), GuardError> {
    let canonical = canonical_json(manifest_core).map_err(|error| parser_failure(error.code()))?;
    if sha256_digest(&canonical) != declared {
        return Err(failure("ROOT_DIGEST_MISMATCH"));
    }
    Ok(())
}

fn verify_sections(root: &Path, descriptors: &[Descriptor]) -> Result<(), GuardError> {
    let mut total = 0usize;
    for descriptor in descriptors {
        if descriptor.byte_length > MAX_FILE_BYTES as u64 {
            return Err(failure("LIMIT_REACHED"));
        }
        let path = root.join(&descriptor.path);
        ensure_regular_file(&path)?;
        let raw = read_limited(&path)?;
        total = total
            .checked_add(raw.len())
            .ok_or_else(|| failure("LIMIT_REACHED"))?;
        if total > MAX_SECTION_BYTES {
            return Err(failure("LIMIT_REACHED"));
        }
        if raw.len() as u64 != descriptor.byte_length {
            return Err(failure("SECTION_LENGTH_MISMATCH"));
        }
        if sha256_digest(&raw) != descriptor.digest {
            return Err(failure("SECTION_DIGEST_MISMATCH"));
        }
        let section = parse_canonical(&raw)?;
        let section_object = expect_object(&section)?;
        if descriptor.path == "sections/10_integrity.json"
            && [
                "root_digest",
                "manifest_digest",
                "self_digest",
                "section_digest",
                "bundle_root_digest",
            ]
            .iter()
            .any(|key| section_object.contains_key(*key))
        {
            return Err(failure("SELF_REFERENTIAL_DIGEST"));
        }
    }
    Ok(())
}

fn expect_object(value: &Value) -> Result<&Map<String, Value>, GuardError> {
    value
        .as_object()
        .ok_or_else(|| failure("INVALID_FIELD_TYPE"))
}

fn field_value<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a Value, GuardError> {
    map.get(key)
        .ok_or_else(|| failure("MISSING_REQUIRED_FIELD"))
}

fn field_object<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a Map<String, Value>, GuardError> {
    expect_object(field_value(map, key)?)
}

fn field_array<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a Vec<Value>, GuardError> {
    field_value(map, key)?
        .as_array()
        .ok_or_else(|| failure("INVALID_FIELD_TYPE"))
}

fn field_string<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a str, GuardError> {
    field_value(map, key)?
        .as_str()
        .ok_or_else(|| failure("INVALID_FIELD_TYPE"))
}

fn field_bool(map: &Map<String, Value>, key: &str) -> Result<bool, GuardError> {
    field_value(map, key)?
        .as_bool()
        .ok_or_else(|| failure("INVALID_FIELD_TYPE"))
}

fn ensure_exact_keys(map: &Map<String, Value>, expected: &[&str]) -> Result<(), GuardError> {
    for key in expected {
        if !map.contains_key(*key) {
            return Err(failure("MISSING_REQUIRED_FIELD"));
        }
    }
    for key in map.keys() {
        if !expected.iter().any(|expected| *expected == key.as_str()) {
            return Err(failure("UNKNOWN_FIELD"));
        }
    }
    Ok(())
}

fn validate_ascii_nonempty(value: &str) -> Result<(), GuardError> {
    if value.is_empty() || !value.is_ascii() {
        return Err(failure("INVALID_FIELD_TYPE"));
    }
    Ok(())
}

fn validate_identifier(value: &str) -> Result<(), GuardError> {
    if value.is_empty()
        || value.len() > 128
        || !value.is_ascii()
        || value == "."
        || value == ".."
        || !value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_' || byte == b'-'
        })
    {
        return Err(failure("INVALID_FIELD_TYPE"));
    }
    Ok(())
}

fn parse_u64_string(value: &str) -> Result<u64, GuardError> {
    let bytes = value.as_bytes();
    if bytes.is_empty()
        || (bytes.len() > 1 && bytes[0] == b'0')
        || (!bytes.is_empty() && bytes[0] != b'0' && !bytes[0].is_ascii_digit())
        || !bytes.iter().all(u8::is_ascii_digit)
    {
        return Err(failure("INVALID_CANONICAL_INTEGER"));
    }
    value
        .parse::<u64>()
        .map_err(|_| failure("INVALID_CANONICAL_INTEGER"))
}

fn validate_digest(value: &str) -> Result<(), GuardError> {
    if value.len() != 71
        || !value.starts_with("sha256:")
        || !value.as_bytes()[7..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    {
        return Err(failure("INVALID_FIELD_TYPE"));
    }
    Ok(())
}

fn validate_optional_digest(value: &Value) -> Result<(), GuardError> {
    match value {
        Value::Null => Ok(()),
        Value::String(value) => validate_digest(value),
        _ => Err(failure("INVALID_FIELD_TYPE")),
    }
}

fn sha256_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    format!("sha256:{:x}", base16ct::HexDisplay(&digest))
}

fn failure(code: &'static str) -> GuardError {
    let exit = match code {
        "ARGUMENT_ERROR" => 2,
        "UNSAFE_PATH" | "SYMLINK_REJECTED" | "UNDECLARED_ENTRY" => 4,
        "INPUT_UNAVAILABLE" | "LIMIT_REACHED" => 6,
        _ => 3,
    };
    GuardError { code, exit }
}

fn emit_failure(code: &'static str) {
    let mut payload = Map::new();
    payload.insert("code".to_owned(), Value::String(code.to_owned()));
    payload.insert(
        "format_integrity".to_owned(),
        Value::String("FAIL".to_owned()),
    );
    payload.insert(
        "world_data_portability".to_owned(),
        Value::String("NOT_EVALUATED".to_owned()),
    );
    payload.insert(
        "process_resumability".to_owned(),
        Value::String("NOT_EVALUATED".to_owned()),
    );
    payload.insert(
        "writer_authority".to_owned(),
        Value::String("NOT_GRANTED".to_owned()),
    );
    payload.insert("checked_sections".to_owned(), Value::String("0".to_owned()));
    payload.insert("root_digest".to_owned(), Value::Null);
    emit_payload(Value::Object(payload));
}

fn emit_success(root_digest: &str) {
    let mut payload = Map::new();
    payload.insert(
        "code".to_owned(),
        Value::String("FORMAT_INTEGRITY_OK".to_owned()),
    );
    payload.insert(
        "format_integrity".to_owned(),
        Value::String("PASS".to_owned()),
    );
    payload.insert(
        "world_data_portability".to_owned(),
        Value::String("NOT_EVALUATED".to_owned()),
    );
    payload.insert(
        "process_resumability".to_owned(),
        Value::String("NOT_EVALUATED".to_owned()),
    );
    payload.insert(
        "writer_authority".to_owned(),
        Value::String("NOT_GRANTED".to_owned()),
    );
    payload.insert(
        "checked_sections".to_owned(),
        Value::String("10".to_owned()),
    );
    payload.insert(
        "root_digest".to_owned(),
        Value::String(root_digest.to_owned()),
    );
    emit_payload(Value::Object(payload));
}

fn emit_payload(payload: Value) {
    let bytes = canonical_json(&payload).expect("fixed result is canonicalizable");
    let mut stdout = io::stdout().lock();
    stdout.write_all(&bytes).expect("stdout should be writable");
    stdout.write_all(b"\n").expect("stdout should be writable");
}
