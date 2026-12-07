#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

struct CommandOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_guard(args: &[&str]) -> CommandOutput {
    run_guard_in(args, &std::env::temp_dir())
}

fn run_guard_in(args: &[&str], cwd: &std::path::Path) -> CommandOutput {
    let output = Command::new(env!("CARGO_BIN_EXE_bundle-format-guard"))
        .args(args)
        .current_dir(cwd)
        .output_bounded()
        .expect("bundle guard should execute");
    CommandOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

fn assert_exact_result_fields(payload: &Value) {
    let actual = payload
        .as_object()
        .expect("result payload should be an object")
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    let expected = [
        "checked_sections",
        "code",
        "format_integrity",
        "process_resumability",
        "root_digest",
        "world_data_portability",
        "writer_authority",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<BTreeSet<_>>();
    assert_eq!(actual, expected);
}

fn assert_json_failure(output: &CommandOutput, expected_exit: i32, expected_code: &str) {
    assert_eq!(output.status.code(), Some(expected_exit));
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
        1
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("failure must be JSON");
    assert_exact_result_fields(&payload);
    assert_eq!(payload["code"], expected_code);
    assert_eq!(payload["format_integrity"], "FAIL");
    assert_eq!(payload["world_data_portability"], "NOT_EVALUATED");
    assert_eq!(payload["process_resumability"], "NOT_EVALUATED");
    assert_eq!(payload["writer_authority"], "NOT_GRANTED");
    assert_eq!(payload["checked_sections"], "0");
    assert!(payload["root_digest"].is_null());
}

fn fixture_dir(relative: &str) -> PathBuf {
    let relative = relative
        .strip_prefix("fixtures/")
        .expect("fixture path should use the frozen fixtures/ prefix");
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("wp5b0")
        .join(relative)
}

fn unique_temp_dir(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the epoch")
        .as_nanos();
    let path = std::env::temp_dir().join(format!("wp5b0-{label}-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&path).expect("create test-owned temp directory");
    path
}

fn copy_tree(source: &std::path::Path, destination: &std::path::Path) {
    fs::create_dir_all(destination).expect("create copied fixture directory");
    for entry in fs::read_dir(source).expect("read fixture directory") {
        let entry = entry.expect("read fixture entry");
        let target = destination.join(entry.file_name());
        let metadata = fs::symlink_metadata(entry.path()).expect("read fixture metadata");
        if metadata.is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy fixture file");
        }
    }
}

fn copied_positive_fixture(label: &str) -> (PathBuf, PathBuf) {
    let parent = unique_temp_dir(label);
    let root = parent.join("bundle");
    copy_tree(
        &fixture_dir("fixtures/positive/FMT01_BASE_STRUCTURE"),
        &root,
    );
    (parent, root)
}

fn snapshot_tree(root: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(
        root: &std::path::Path,
        current: &std::path::Path,
        snapshot: &mut BTreeMap<String, Vec<u8>>,
    ) {
        for entry in fs::read_dir(current).expect("read snapshot directory") {
            let entry = entry.expect("read snapshot entry");
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).expect("read snapshot metadata");
            if metadata.is_dir() {
                visit(root, &path, snapshot);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("snapshot path should be under root")
                    .to_string_lossy()
                    .replace('\\', "/");
                snapshot.insert(relative, fs::read(path).expect("read snapshot file"));
            }
        }
    }

    let mut snapshot = BTreeMap::new();
    visit(root, root, &mut snapshot);
    snapshot
}

#[cfg(windows)]
fn make_dir_symlink(source: &std::path::Path, destination: &std::path::Path) -> Result<(), String> {
    std::os::windows::fs::symlink_dir(source, destination).map_err(|error| error.to_string())
}

#[cfg(unix)]
fn make_dir_symlink(source: &std::path::Path, destination: &std::path::Path) -> Result<(), String> {
    std::os::unix::fs::symlink(source, destination).map_err(|error| error.to_string())
}

#[cfg(not(any(windows, unix)))]
fn make_dir_symlink(
    _source: &std::path::Path,
    _destination: &std::path::Path,
) -> Result<(), String> {
    Err("symlink API is unsupported on this platform".to_owned())
}

#[cfg(windows)]
fn make_file_symlink(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> Result<(), String> {
    std::os::windows::fs::symlink_file(source, destination).map_err(|error| error.to_string())
}

#[cfg(unix)]
fn make_file_symlink(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> Result<(), String> {
    std::os::unix::fs::symlink(source, destination).map_err(|error| error.to_string())
}

#[cfg(not(any(windows, unix)))]
fn make_file_symlink(
    _source: &std::path::Path,
    _destination: &std::path::Path,
) -> Result<(), String> {
    Err("symlink API is unsupported on this platform".to_owned())
}

fn skip_if_symlink_unavailable(result: Result<(), String>, case_id: &str) -> bool {
    if let Err(error) = result {
        eprintln!("SKIP_WITH_EVIDENCE {case_id}: symlink creation unavailable: {error}");
        false
    } else {
        true
    }
}

fn assert_success(output: &CommandOutput, expected_root: &str) {
    assert_eq!(output.status.code(), Some(0));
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
        1
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("success must be JSON");
    assert_exact_result_fields(&payload);
    assert_eq!(payload["code"], "FORMAT_INTEGRITY_OK");
    assert_eq!(payload["format_integrity"], "PASS");
    assert_eq!(payload["world_data_portability"], "NOT_EVALUATED");
    assert_eq!(payload["process_resumability"], "NOT_EVALUATED");
    assert_eq!(payload["writer_authority"], "NOT_GRANTED");
    assert_eq!(payload["checked_sections"], "10");
    assert_eq!(payload["root_digest"], expected_root);
}

fn assert_case(
    relative: &str,
    expected_exit: i32,
    expected_code: &str,
    expected_root: Option<&str>,
) {
    let path = fixture_dir(relative);
    let path_string = path.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &path_string]);
    if expected_exit == 0 {
        assert_success(&output, expected_root.expect("success must have a root"));
    } else {
        assert_json_failure(&output, expected_exit, expected_code);
    }
}

fn temp_file_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("wp5b0-cli-{label}-{}", std::process::id()))
}

#[test]
fn help_is_the_only_non_json_output() {
    let output = run_guard(&["--help"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    assert!(output.stdout.ends_with(b"\n"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("--bundle-dir"));
    assert!(serde_json::from_slice::<Value>(&output.stdout).is_err());
}

#[test]
fn rejects_unknown_authority_flags() {
    for args in [
        ["--role", "administrator"],
        ["--source", "db"],
        ["--grant", "writer"],
        ["--resume", "yes"],
    ] {
        let output = run_guard(&args);
        assert_json_failure(&output, 2, "ARGUMENT_ERROR");
    }
}

#[test]
fn rejects_missing_duplicate_and_unknown_arguments() {
    for args in [
        vec!["--bundle-dir"],
        vec!["--bundle-dir", ".", "--bundle-dir", "."],
        vec!["--unknown"],
    ] {
        let output = run_guard(&args);
        assert_json_failure(&output, 2, "ARGUMENT_ERROR");
    }
}

#[test]
fn rejects_non_directory_bundle_root() {
    let path = temp_file_path("not-a-directory");
    fs::write(&path, b"owned by test")
        .unwrap_or_else(|error| panic!("create test input {path:?}: {error}"));

    let path_string = path.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &path_string]);
    assert_json_failure(&output, 6, "INPUT_UNAVAILABLE");
    assert_eq!(
        fs::read(&path).expect("test input should remain"),
        b"owned by test"
    );
    fs::remove_file(path).expect("remove test-owned input");
}

#[test]
fn positive_fixtures_report_format_pass() {
    assert_case(
        "fixtures/positive/FMT01_BASE_STRUCTURE",
        0,
        "FORMAT_INTEGRITY_OK",
        Some("sha256:c4e501cd8f57cf043a96fbc42813fb17bbcb29c5e7f67fc67ac1330a4029b5c4"),
    );
}

#[test]
fn utf16_jcs_fixture_is_accepted() {
    assert_case(
        "fixtures/positive/FMT02_UTF16_JCS",
        0,
        "FORMAT_INTEGRITY_OK",
        Some("sha256:ab1335afa3d7127bc58a44207e87f11dc5825ee5da8a6a5dae42a88def586ea0"),
    );
}

#[test]
fn known_path_unknown_role_maps_to_unknown_critical_section() {
    let (parent, root) = copied_positive_fixture("unknown-role");
    let manifest = root.join("manifest.json");
    let raw = fs::read_to_string(&manifest).expect("read copied manifest");
    let updated = raw.replacen("\"role\":\"identity\"", "\"role\":\"unknown_role\"", 1);
    assert_ne!(updated, raw);
    fs::write(&manifest, updated).expect("write copied manifest");
    let root_string = root.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &root_string]);
    assert_json_failure(&output, 3, "UNKNOWN_CRITICAL_SECTION");
    fs::remove_dir_all(parent).expect("remove test-owned unknown-role directory");
}

#[test]
fn known_path_unknown_schema_maps_to_unknown_critical_section() {
    let (parent, root) = copied_positive_fixture("unknown-schema");
    let manifest = root.join("manifest.json");
    let raw = fs::read_to_string(&manifest).expect("read copied manifest");
    let updated = raw.replacen(
        "\"schema_version\":\"rw.identity/0.1-draft\"",
        "\"schema_version\":\"rw.unknown/0.1-draft\"",
        1,
    );
    assert_ne!(updated, raw);
    fs::write(&manifest, updated).expect("write copied manifest");
    let root_string = root.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &root_string]);
    assert_json_failure(&output, 3, "UNKNOWN_CRITICAL_SECTION");
    fs::remove_dir_all(parent).expect("remove test-owned unknown-schema directory");
}

#[test]
fn manifest_phase_cases_use_the_frozen_error_matrix() {
    for (relative, code) in [
        ("fixtures/negative/BAD01_MANIFEST_DUPKEY", "DUPLICATE_KEY"),
        (
            "fixtures/negative/BAD02_MANIFEST_TRAILING",
            "NON_CANONICAL_JSON",
        ),
        (
            "fixtures/negative/BAD07_SECTION_NUMBER",
            "INVALID_FIELD_TYPE",
        ),
        (
            "fixtures/negative/BAD11_BAD_LENGTH_TYPE",
            "INVALID_FIELD_TYPE",
        ),
        (
            "fixtures/negative/BAD12_BAD_LENGTH_LEADING_ZERO",
            "INVALID_CANONICAL_INTEGER",
        ),
        (
            "fixtures/negative/BAD14_UNKNOWN_CAPABILITY",
            "UNSUPPORTED_CAPABILITY",
        ),
        (
            "fixtures/negative/BAD15_MISSING_REGISTRY_VERSION",
            "MISSING_REQUIRED_FIELD",
        ),
        (
            "fixtures/negative/BAD20_INVALID_PROFILE",
            "UNSUPPORTED_PROFILE",
        ),
        ("fixtures/negative/BAD21_UNKNOWN_FIELD", "UNKNOWN_FIELD"),
    ] {
        assert_case(relative, 3, code, None);
    }
}

#[test]
fn descriptor_and_directory_cases_use_the_frozen_error_matrix() {
    for (relative, code, exit) in [
        ("fixtures/negative/BAD08_UNSAFE_PATH", "UNSAFE_PATH", 4),
        (
            "fixtures/negative/BAD09_CRITICAL_FALSE",
            "CRITICAL_SECTION_MISMARKED",
            3,
        ),
        (
            "fixtures/negative/BAD10_UNKNOWN_SECTION",
            "UNKNOWN_CRITICAL_SECTION",
            3,
        ),
        (
            "fixtures/negative/BAD13_MISSING_SECTION_FILE",
            "INPUT_UNAVAILABLE",
            6,
        ),
        (
            "fixtures/negative/BAD16_MISSING_DESCRIPTOR",
            "MISSING_REQUIRED_SECTION",
            3,
        ),
        (
            "fixtures/negative/BAD17_UNDECLARED_EXTRA",
            "UNDECLARED_ENTRY",
            4,
        ),
    ] {
        assert_case(relative, exit, code, None);
    }
}

#[test]
fn integrity_cases_use_the_frozen_error_matrix() {
    for (relative, code) in [
        ("fixtures/negative/BAD03_ROOT_HASH", "ROOT_DIGEST_MISMATCH"),
        (
            "fixtures/negative/BAD04_SECTION_RAW_TAMPER",
            "SECTION_DIGEST_MISMATCH",
        ),
        ("fixtures/negative/BAD05_SECTION_DUPKEY", "DUPLICATE_KEY"),
        (
            "fixtures/negative/BAD06_SECTION_WHITESPACE",
            "NON_CANONICAL_JSON",
        ),
        (
            "fixtures/negative/BAD18_SECTION_LENGTH",
            "SECTION_LENGTH_MISMATCH",
        ),
        (
            "fixtures/negative/BAD19_SECTION_SELFREF",
            "SELF_REFERENTIAL_DIGEST",
        ),
        (
            "fixtures/negative/BAD22_INVALID_SECTION_UTF8",
            "INVALID_JSON",
        ),
        (
            "fixtures/negative/BAD23_SECTION_NONOBJECT",
            "INVALID_FIELD_TYPE",
        ),
    ] {
        assert_case(relative, 3, code, None);
    }
}

#[derive(Debug)]
struct FrozenCase {
    fixture: String,
    code: String,
    exit: i32,
    root: Option<String>,
}

fn frozen_cases() -> Vec<FrozenCase> {
    let csv = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/wp5b0/oracle/EXPECTED_CASES.csv"),
    )
    .expect("frozen expected cases should be readable");
    csv.lines()
        .skip(1)
        .map(|line| {
            let columns: Vec<&str> = line.splitn(7, ',').collect();
            assert_eq!(columns.len(), 7, "unexpected frozen CSV row: {line}");
            FrozenCase {
                fixture: columns[2].to_owned(),
                code: columns[3].to_owned(),
                exit: columns[4]
                    .parse()
                    .expect("frozen exit should be an integer"),
                root: (!columns[5].is_empty()).then(|| columns[5].to_owned()),
            }
        })
        .collect()
}

#[test]
fn all_frozen_cases_match_the_independent_oracle() {
    let cases = frozen_cases();
    assert_eq!(cases.len(), 25);
    for case in cases {
        assert_case(&case.fixture, case.exit, &case.code, case.root.as_deref());
    }
}

#[test]
fn dyn01_root_symlink_is_rejected() {
    let (parent, root) = copied_positive_fixture("dyn01");
    let link = parent.join("root-link");
    if !skip_if_symlink_unavailable(make_dir_symlink(&root, &link), "DYN01") {
        let _ = fs::remove_dir_all(parent);
        return;
    }
    let link_string = link.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &link_string]);
    assert_json_failure(&output, 4, "SYMLINK_REJECTED");
    fs::remove_dir_all(parent).expect("remove test-owned DYN01 directory");
}

#[test]
fn dyn02_section_symlink_is_rejected() {
    let (parent, root) = copied_positive_fixture("dyn02");
    let section = root.join("sections/04_minds.json");
    let target = root.join("sections/01_identity.json");
    fs::remove_file(&section).expect("remove copied DYN02 section");
    if !skip_if_symlink_unavailable(make_file_symlink(&target, &section), "DYN02") {
        let _ = fs::remove_dir_all(parent);
        return;
    }
    let root_string = root.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &root_string]);
    assert_json_failure(&output, 4, "SYMLINK_REJECTED");
    fs::remove_dir_all(parent).expect("remove test-owned DYN02 directory");
}

#[test]
fn dyn03_undeclared_directory_is_rejected() {
    let (parent, root) = copied_positive_fixture("dyn03");
    fs::create_dir(root.join("target")).expect("create DYN03 extra directory");
    let root_string = root.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &root_string]);
    assert_json_failure(&output, 4, "UNDECLARED_ENTRY");
    fs::remove_dir_all(parent).expect("remove test-owned DYN03 directory");
}

#[test]
fn dyn04_authority_flag_is_rejected() {
    let output = run_guard(&["--role", "administrator"]);
    assert_json_failure(&output, 2, "ARGUMENT_ERROR");
}

#[test]
fn dyn05_duplicate_bundle_dir_is_rejected() {
    let output = run_guard(&["--bundle-dir", ".", "--bundle-dir", "."]);
    assert_json_failure(&output, 2, "ARGUMENT_ERROR");
}

#[test]
fn dyn06_large_file_is_rejected() {
    let (parent, root) = copied_positive_fixture("dyn06");
    fs::write(root.join("sections/01_identity.json"), vec![b'x'; 65_537])
        .expect("write test-owned oversized section");
    let root_string = root.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &root_string]);
    assert_json_failure(&output, 6, "LIMIT_REACHED");
    fs::remove_dir_all(parent).expect("remove test-owned DYN06 directory");
}

#[test]
fn dyn07_external_cwd_is_read_only() {
    let (parent, root) = copied_positive_fixture("dyn07");
    let cwd = parent.join("outside-cwd");
    fs::create_dir(&cwd).expect("create external cwd");
    let before = snapshot_tree(&root);
    let root_string = root.to_string_lossy().into_owned();
    let absolute_output = run_guard_in(&["--bundle-dir", &root_string], &cwd);
    assert_success(
        &absolute_output,
        "sha256:c4e501cd8f57cf043a96fbc42813fb17bbcb29c5e7f67fc67ac1330a4029b5c4",
    );
    let relative_output = run_guard_in(&["--bundle-dir", "../bundle"], &cwd);
    assert_success(
        &relative_output,
        "sha256:c4e501cd8f57cf043a96fbc42813fb17bbcb29c5e7f67fc67ac1330a4029b5c4",
    );
    assert_eq!(snapshot_tree(&root), before);
    fs::remove_dir_all(parent).expect("remove test-owned DYN07 directory");
}

#[test]
fn dyn08_missing_root_is_unavailable() {
    let parent = unique_temp_dir("dyn08");
    let missing = parent.join("missing-root");
    let missing_string = missing.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &missing_string]);
    assert_json_failure(&output, 6, "INPUT_UNAVAILABLE");
    fs::remove_dir_all(parent).expect("remove test-owned DYN08 directory");
}

#[test]
fn dyn09_intermediate_symlink_is_rejected() {
    let (parent, root) = copied_positive_fixture("dyn09");
    let external_sections = parent.join("external-sections");
    copy_tree(&root.join("sections"), &external_sections);
    fs::remove_dir_all(root.join("sections")).expect("remove copied DYN09 sections");
    if !skip_if_symlink_unavailable(
        make_dir_symlink(&external_sections, &root.join("sections")),
        "DYN09",
    ) {
        let _ = fs::remove_dir_all(parent);
        return;
    }
    let root_string = root.to_string_lossy().into_owned();
    let output = run_guard(&["--bundle-dir", &root_string]);
    assert_json_failure(&output, 4, "SYMLINK_REJECTED");
    fs::remove_dir_all(parent).expect("remove test-owned DYN09 directory");
}

#[test]
fn dyn10_repeated_runs_are_deterministic_and_read_only() {
    let (parent, root) = copied_positive_fixture("dyn10");
    let root_string = root.to_string_lossy().into_owned();
    let before = snapshot_tree(&root);
    let outputs: Vec<Vec<u8>> = (0..3)
        .map(|_| {
            let output = run_guard(&["--bundle-dir", &root_string]);
            assert_success(
                &output,
                "sha256:c4e501cd8f57cf043a96fbc42813fb17bbcb29c5e7f67fc67ac1330a4029b5c4",
            );
            output.stdout
        })
        .collect();
    assert!(outputs.windows(2).all(|pair| pair[0] == pair[1]));
    assert_eq!(snapshot_tree(&root), before);
    fs::remove_dir_all(parent).expect("remove test-owned DYN10 directory");
}
