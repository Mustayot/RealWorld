#[path = "support/managed_child.rs"]
mod managed_child;
use managed_child::BoundedCommand;

use realworld::bundle::{ExportOptions, export};
use realworld::bundle_import::{ImportOptions, import, parse_cli};
use realworld::{AuthContext, ConfigPatch, InterventionEffect, MockScenario, Runtime};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "wp5b2b-{label}-{}-{}",
            std::process::id(),
            unique_suffix()
        ));
        std::fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn unique_suffix() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos()
}

fn options(bundle_dir: &Path, target_dir: &Path) -> ImportOptions {
    ImportOptions {
        bundle_dir: bundle_dir.to_path_buf(),
        target_dir: target_dir.to_path_buf(),
    }
}

fn valid_bundle(temp: &TempDir, name: &str) -> PathBuf {
    valid_bundle_with_registry(temp, name, true)
}

fn valid_bundle_with_registry(temp: &TempDir, name: &str, with_registry: bool) -> PathBuf {
    let source = temp.join(&format!("{name}.sqlite"));
    let output = temp.join(&format!("{name}-bundle"));
    let runtime = Runtime::create_administration_scenario(&source, 0, MockScenario::default())
        .expect("source fixture");
    drop(runtime);
    if !with_registry {
        let registry = source.with_file_name(format!(
            "{}.wp3c-registry.sqlite",
            source.file_stem().expect("source stem").to_string_lossy()
        ));
        std::fs::remove_file(registry).expect("remove source registry");
    }
    export(ExportOptions {
        source_db: source,
        output_dir: output.clone(),
        profile: "WORLD_DATA".into(),
        producer_revision: "608d69dc3b1c159a946b20d30cef117f277aa9d1".into(),
    })
    .expect("bundle fixture");
    output
}

fn eventful_bundle(temp: &TempDir, name: &str) -> PathBuf {
    let source = temp.join(&format!("{name}.sqlite"));
    let output = temp.join(&format!("{name}-bundle"));
    let mut runtime = Runtime::create_administration_scenario(&source, 0, MockScenario::default())
        .expect("eventful source fixture");
    let admin = AuthContext::Administrator;
    let fence = runtime.pause("user").expect("eventful fence");
    runtime
        .draft_current_intervention(
            &admin,
            &fence,
            "wp5b2b-event-draft",
            "WP5B2B eventful source",
            InterventionEffect::SetArchiveDoorLocked {
                expected_locked: true,
                new_locked: false,
            },
        )
        .expect("eventful draft");
    runtime
        .apply_current_intervention(&admin, &fence, "wp5b2b-event-draft", "wp5b2b-event-command")
        .expect("eventful event");
    drop(runtime);
    export(ExportOptions {
        source_db: source,
        output_dir: output.clone(),
        profile: "WORLD_DATA".into(),
        producer_revision: "8622ce0000000000000000000000000000000000".into(),
    })
    .expect("eventful bundle");
    output
}

fn rich_bundle(temp: &TempDir, name: &str) -> PathBuf {
    let source = temp.join(&format!("{name}.sqlite"));
    let output = temp.join(&format!("{name}-bundle"));
    let mut runtime = Runtime::create_administration_scenario(&source, 0, MockScenario::default())
        .expect("rich source fixture");
    let admin = AuthContext::Administrator;
    runtime.pause("user").expect("initial pause fence");
    runtime
        .save_configuration(
            &admin,
            0,
            ConfigPatch {
                changes: BTreeMap::from([("model_profile_ref".to_owned(), "ref:demo".to_owned())]),
            },
            "wp5b2b-config-command",
        )
        .expect("configuration row");
    let fence = runtime.pause("user").expect("checkpoint fence");
    runtime
        .create_checkpoint(&admin, &fence, "wp5b2b-checkpoint")
        .expect("checkpoint row");
    let fence = runtime.pause("user").expect("admin fence");
    runtime
        .draft_current_intervention(
            &admin,
            &fence,
            "wp5b2b-draft",
            "WP5B2B test intervention",
            InterventionEffect::SetArchiveDoorLocked {
                expected_locked: true,
                new_locked: false,
            },
        )
        .expect("admin draft");
    runtime
        .apply_current_intervention(&admin, &fence, "wp5b2b-draft", "wp5b2b-admin-command")
        .expect("admin intervention");
    drop(runtime);
    export(ExportOptions {
        source_db: source,
        output_dir: output.clone(),
        profile: "WORLD_DATA".into(),
        producer_revision: "8622ce0000000000000000000000000000000000".into(),
    })
    .expect("rich bundle");
    output
}

#[test]
fn cli_parser_accepts_only_stage_import_flags() {
    let parsed = parse_cli(&[
        "--bundle-dir".into(),
        "bundle".into(),
        "--target-dir".into(),
        "target".into(),
    ])
    .expect("valid CLI");
    assert_eq!(parsed.unwrap().bundle_dir, PathBuf::from("bundle"));

    assert!(parse_cli(&["--help".into()]).expect("help").is_none());
}

#[test]
fn binary_outputs_exact_success_and_failure_fields() {
    let temp = TempDir::new("binary-output");
    let bundle_dir = valid_bundle(&temp, "binary-output");
    let target_dir = temp.join("target");
    let output = Command::new(env!("CARGO_BIN_EXE_bundle-stage-import"))
        .args([
            "--bundle-dir",
            bundle_dir.to_str().expect("bundle path"),
            "--target-dir",
            target_dir.to_str().expect("target path"),
        ])
        .output_bounded()
        .expect("stage import binary");
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let success: Value = serde_json::from_slice(&output.stdout).expect("success JSON");
    assert_eq!(
        json_keys(&success),
        [
            "activation",
            "code",
            "process_resumability",
            "receipt_file",
            "registry_db_file",
            "root_digest",
            "run_state",
            "stage_db_file",
            "stage_status",
            "writer_ownership",
            "writer_state",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
    assert_eq!(success["code"], "BUNDLE_STAGE_IMPORT_OK");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("S-DEMO"));

    let missing_bundle = temp.join("missing-bundle");
    let failed_target = temp.join("failed-target");
    let output = Command::new(env!("CARGO_BIN_EXE_bundle-stage-import"))
        .args([
            "--bundle-dir",
            missing_bundle.to_str().expect("missing bundle path"),
            "--target-dir",
            failed_target.to_str().expect("failed target path"),
        ])
        .output_bounded()
        .expect("stage import rejection");
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let failure: Value = serde_json::from_slice(&output.stderr).expect("failure JSON");
    assert_eq!(
        json_keys(&failure),
        ["code".to_owned()].into_iter().collect()
    );
    assert_eq!(failure["code"], "INPUT_UNAVAILABLE");
    assert!(!failed_target.exists());
}

#[test]
fn cli_parser_rejects_unknown_duplicate_missing_empty_and_forbidden_flags() {
    for args in [
        vec!["--unknown".into(), "x".into()],
        vec![
            "--bundle-dir".into(),
            "a".into(),
            "--bundle-dir".into(),
            "b".into(),
            "--target-dir".into(),
            "c".into(),
        ],
        vec!["--bundle-dir".into(), "a".into()],
        vec![
            "--bundle-dir".into(),
            "".into(),
            "--target-dir".into(),
            "c".into(),
        ],
        vec![
            "--bundle-dir".into(),
            "a".into(),
            "--target-dir".into(),
            "c".into(),
            "--activate".into(),
            "yes".into(),
        ],
        vec!["--help".into(), "extra".into()],
    ] {
        let error = parse_cli(&args).expect_err("invalid CLI");
        assert_eq!(error.code(), "ARGUMENT_ERROR");
    }
}

#[test]
fn missing_bundle_is_rejected_before_target_creation() {
    let temp = TempDir::new("missing-bundle");
    let bundle_dir = temp.join("missing-bundle");
    let target_dir = temp.join("target");

    let error = import(options(&bundle_dir, &target_dir)).expect_err("missing bundle");
    assert_eq!(error.code(), "INPUT_UNAVAILABLE");
    assert!(!target_dir.exists());
}

#[test]
fn existing_target_is_rejected_before_any_bundle_read() {
    let temp = TempDir::new("existing-target");
    let bundle_dir = temp.join("missing-bundle");
    let target_dir = temp.join("target");
    std::fs::create_dir_all(&target_dir).expect("target");

    let error = import(options(&bundle_dir, &target_dir)).expect_err("existing target");
    assert_eq!(error.code(), "OUTPUT_ALREADY_EXISTS");
    assert!(target_dir.is_dir());
}

fn write_canonical(path: &Path, value: &Value) {
    std::fs::write(
        path,
        realworld::canonical_json(value).expect("canonical JSON"),
    )
    .expect("write canonical JSON");
}

fn rewrite_manifest(bundle_dir: &Path, mutate: impl FnOnce(&mut Value)) {
    let path = bundle_dir.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("manifest")).expect("manifest JSON");
    mutate(&mut manifest["manifest_core"]);
    manifest["root_digest"] = json!(
        realworld::bundle::canonical_digest(&manifest["manifest_core"]).expect("root digest")
    );
    write_canonical(&path, &manifest);
}

fn rewrite_section(bundle_dir: &Path, role: &str, mutate: impl FnOnce(&mut Value)) {
    let manifest_path = bundle_dir.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest"))
            .expect("manifest JSON");
    let descriptor = manifest["manifest_core"]["sections"]
        .as_array_mut()
        .expect("section descriptors")
        .iter_mut()
        .find(|descriptor| descriptor["role"] == role)
        .expect("section descriptor");
    let path = descriptor["path"]
        .as_str()
        .expect("section path")
        .to_owned();
    let section_path = bundle_member_path(bundle_dir, &path);
    let mut section: Value =
        serde_json::from_slice(&std::fs::read(&section_path).expect("section"))
            .expect("section JSON");
    mutate(&mut section);
    let bytes = realworld::canonical_json(&section).expect("section canonical JSON");
    std::fs::write(&section_path, &bytes).expect("section bytes");
    descriptor["byte_length"] = json!(bytes.len().to_string());
    descriptor["digest"] = json!(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&bytes))
    ));
    manifest["root_digest"] = json!(
        realworld::bundle::canonical_digest(&manifest["manifest_core"]).expect("root digest")
    );
    write_canonical(&manifest_path, &manifest);
}

fn rewrite_config_object(bundle_dir: &Path, mutate: impl FnOnce(&mut Value)) {
    let manifest_path = bundle_dir.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest"))
            .expect("manifest JSON");
    let descriptor = manifest["manifest_core"]["sections"]
        .as_array_mut()
        .expect("section descriptors")
        .iter_mut()
        .find(|descriptor| descriptor["role"] == "lineage")
        .expect("lineage descriptor");
    let section_path = bundle_dir.join("sections/03_lineage.json");
    let mut section: Value =
        serde_json::from_slice(&std::fs::read(&section_path).expect("lineage"))
            .expect("lineage JSON");
    let old_reference = section["config_revision_object"]
        .as_str()
        .expect("config reference")
        .to_owned();
    let old_path = object_path(bundle_dir, &old_reference);
    let mut object: Value =
        serde_json::from_slice(&std::fs::read(&old_path).expect("config object"))
            .expect("config object JSON");
    mutate(&mut object);
    let bytes = realworld::canonical_json(&object).expect("config canonical JSON");
    let new_hex = format!("{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes)));
    let new_reference = format!("sha256:{new_hex}");
    std::fs::write(bundle_dir.join("objects/sha256").join(&new_hex), &bytes)
        .expect("new config object");
    std::fs::remove_file(old_path).expect("old config object");
    section["config_revision_object"] = json!(new_reference);
    let section_bytes = realworld::canonical_json(&section).expect("lineage canonical JSON");
    std::fs::write(&section_path, &section_bytes).expect("lineage bytes");
    descriptor["byte_length"] = json!(section_bytes.len().to_string());
    descriptor["digest"] = json!(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&section_bytes))
    ));
    manifest["root_digest"] = json!(
        realworld::bundle::canonical_digest(&manifest["manifest_core"]).expect("root digest")
    );
    write_canonical(&manifest_path, &manifest);
}

/// Resolve a manifest-declared relative member path.
///
/// The bundle manifest always spells member paths with `/` separators, and the
/// format forbids `\` (see `validate_descriptor_path` in
/// `src/bin/bundle_format_guard.rs`). `Path::join` keeps separators that are
/// already inside the pushed component, so joining the manifest spelling
/// directly is the portable resolution; rewriting `/` to the local separator
/// instead produced a literal backslash file name on Unix and every helper
/// below failed with `NotFound`.
fn bundle_member_path(bundle_dir: &Path, relative: &str) -> PathBuf {
    let mut path = bundle_dir.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
    }
    path
}

fn object_path(bundle_dir: &Path, reference: &str) -> PathBuf {
    bundle_dir
        .join("objects")
        .join("sha256")
        .join(reference.strip_prefix("sha256:").expect("object reference"))
}

fn replace_exact_reference(value: &mut Value, old_reference: &str, new_reference: &str) {
    match value {
        Value::Object(object) => {
            for child in object.values_mut() {
                replace_exact_reference(child, old_reference, new_reference);
            }
        }
        Value::Array(items) => {
            for child in items {
                replace_exact_reference(child, old_reference, new_reference);
            }
        }
        Value::String(value) if value == old_reference => {
            *value = new_reference.to_owned();
        }
        _ => {}
    }
}

fn readdress_referenced_object(
    bundle_dir: &Path,
    old_reference: &str,
    replacement_bytes: &[u8],
) -> String {
    let new_hex = format!(
        "{:x}",
        base16ct::HexDisplay(&Sha256::digest(replacement_bytes))
    );
    let new_reference = format!("sha256:{new_hex}");
    std::fs::write(
        bundle_dir.join("objects/sha256").join(&new_hex),
        replacement_bytes,
    )
    .expect("replacement object");

    let manifest_path = bundle_dir.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest JSON");
    for descriptor in manifest["manifest_core"]["sections"]
        .as_array_mut()
        .expect("section descriptors")
    {
        let path = descriptor["path"]
            .as_str()
            .expect("section path")
            .to_owned();
        let section_path = bundle_member_path(bundle_dir, &path);
        let mut section: Value =
            serde_json::from_slice(&std::fs::read(&section_path).expect("section bytes"))
                .expect("section JSON");
        let before = section.clone();
        replace_exact_reference(&mut section, old_reference, &new_reference);
        if section != before {
            let bytes = realworld::canonical_json(&section).expect("section canonical JSON");
            std::fs::write(&section_path, &bytes).expect("section rewrite");
            descriptor["byte_length"] = json!(bytes.len().to_string());
            descriptor["digest"] = json!(format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(&bytes))
            ));
        }
    }
    manifest["root_digest"] = json!(
        realworld::bundle::canonical_digest(&manifest["manifest_core"]).expect("root digest")
    );
    write_canonical(&manifest_path, &manifest);
    if old_reference != new_reference {
        std::fs::remove_file(object_path(bundle_dir, old_reference)).expect("old object");
    }
    new_reference
}

fn rewrite_projection_object(bundle_dir: &Path, mutate: impl FnOnce(&mut Value)) -> String {
    let identity: Value = serde_json::from_slice(
        &std::fs::read(bundle_dir.join("sections/01_identity.json")).expect("identity"),
    )
    .expect("identity JSON");
    let old_reference = identity["projection_object"]
        .as_str()
        .expect("projection reference")
        .to_owned();
    let mut projection: Value = serde_json::from_slice(
        &std::fs::read(object_path(bundle_dir, &old_reference)).expect("projection object"),
    )
    .expect("projection JSON");
    mutate(&mut projection);
    let mut semantic = projection.clone();
    semantic["world_identity"]
        .as_object_mut()
        .expect("identity")
        .remove("branch_id");
    let semantic_hash =
        realworld::bundle::canonical_digest(&semantic).expect("projection semantic hash");
    let bytes = realworld::canonical_json(&projection).expect("projection canonical JSON");
    let new_reference = readdress_referenced_object(bundle_dir, &old_reference, &bytes);
    rewrite_section(bundle_dir, "integrity", |section| {
        section["digests"]["semantic_hash"] = json!(semantic_hash);
    });
    new_reference
}

fn readdress_object(bundle_dir: &Path, reference: &str, leading_whitespace: bool) -> String {
    let old_path = object_path(bundle_dir, reference);
    let bytes = std::fs::read(&old_path).expect("object bytes");
    let bytes = if leading_whitespace {
        let mut rewritten = Vec::with_capacity(bytes.len() + 4);
        rewritten.extend_from_slice(b" \n");
        rewritten.extend_from_slice(&bytes);
        rewritten.extend_from_slice(b"\n ");
        rewritten
    } else {
        bytes
    };
    let hex = format!("{:x}", base16ct::HexDisplay(&Sha256::digest(&bytes)));
    std::fs::write(bundle_dir.join("objects/sha256").join(&hex), &bytes)
        .expect("readdressed object");
    format!("sha256:{hex}")
}

fn readdress_section_source_object(bundle_dir: &Path, role: &str, source: &str) {
    let section_path = bundle_dir.join(format!(
        "sections/{}.json",
        match role {
            "identity" => "01_identity",
            "history" => "02_history",
            "lineage" => "03_lineage",
            "minds" => "04_minds",
            "mind_jobs" => "05_mind_jobs",
            "observations" => "06_observations",
            "scheduler" => "07_scheduler",
            "resources" => "08_resources",
            "recovery" => "09_recovery",
            "integrity" => "10_integrity",
            _ => panic!("unsupported section role"),
        }
    ));
    let mut section: Value =
        serde_json::from_slice(&std::fs::read(&section_path).expect("section bytes"))
            .expect("section JSON");
    let old_reference = section[format!("{source}_object")]
        .as_str()
        .expect("source object reference")
        .to_owned();
    let new_reference = readdress_object(bundle_dir, &old_reference, true);
    section[format!("{source}_object")] = json!(new_reference);
    for reference in section["references"].as_array_mut().into_iter().flatten() {
        if reference["source"] == source {
            reference["object"] = json!(new_reference);
        }
    }
    let bytes = realworld::canonical_json(&section).expect("section canonical JSON");
    std::fs::write(&section_path, &bytes).expect("section rewrite");
    let manifest_path = bundle_dir.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("manifest bytes"))
            .expect("manifest JSON");
    let descriptor = manifest["manifest_core"]["sections"]
        .as_array_mut()
        .expect("descriptors")
        .iter_mut()
        .find(|descriptor| descriptor["role"] == role)
        .expect("descriptor");
    descriptor["byte_length"] = json!(bytes.len().to_string());
    descriptor["digest"] = json!(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&bytes))
    ));
    manifest["root_digest"] = json!(
        realworld::bundle::canonical_digest(&manifest["manifest_core"]).expect("root digest")
    );
    write_canonical(&manifest_path, &manifest);
}

fn mutate_reference(bundle_dir: &Path, role: &str, field: &str, mutate: impl FnOnce(&mut Value)) {
    rewrite_section(bundle_dir, role, |section| {
        let reference = section["references"]
            .as_array_mut()
            .expect("references")
            .iter_mut()
            .find(|reference| reference["field"] == field)
            .expect("reference");
        mutate(reference);
    });
}

#[test]
fn remediation_missing_required_typed_reference_is_rejected() {
    let temp = TempDir::new("remediation-ref-missing");
    let bundle_dir = valid_bundle(&temp, "remediation-ref-missing");
    rewrite_section(&bundle_dir, "minds", |section| {
        section["references"]
            .as_array_mut()
            .expect("references")
            .retain(|reference| reference["field"] != "affect");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_wrong_typed_reference_pointer_is_rejected() {
    let temp = TempDir::new("remediation-ref-pointer");
    let bundle_dir = valid_bundle(&temp, "remediation-ref-pointer");
    mutate_reference(&bundle_dir, "minds", "affect", |reference| {
        reference["pointer"] = json!("/personality");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_duplicate_typed_reference_is_rejected() {
    let temp = TempDir::new("remediation-ref-duplicate");
    let bundle_dir = valid_bundle(&temp, "remediation-ref-duplicate");
    rewrite_section(&bundle_dir, "minds", |section| {
        let references = section["references"].as_array_mut().expect("references");
        let affect = references
            .iter()
            .find(|reference| reference["field"] == "affect")
            .expect("affect")
            .clone();
        references.push(affect);
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_unknown_typed_reference_field_is_rejected() {
    let temp = TempDir::new("remediation-ref-unknown");
    let bundle_dir = valid_bundle(&temp, "remediation-ref-unknown");
    rewrite_section(&bundle_dir, "minds", |section| {
        let references = section["references"].as_array_mut().expect("references");
        let mut unknown = references
            .iter()
            .find(|reference| reference["field"] == "affect")
            .expect("affect")
            .clone();
        unknown["field"] = json!("future_reference");
        references.push(unknown);
        references.sort_by_key(|reference| reference["field"].as_str().expect("field").to_owned());
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_required_typed_reference_cannot_be_absent() {
    let temp = TempDir::new("remediation-ref-required-absent");
    let bundle_dir = valid_bundle(&temp, "remediation-ref-required-absent");
    mutate_reference(&bundle_dir, "minds", "affect", |reference| {
        reference["default_semantics"] = json!("EMPTY_MAP");
        reference["pointer"] = Value::Null;
        reference["presence"] = json!("ABSENT_OPTIONAL");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_optional_default_semantics_are_fixed() {
    let temp = TempDir::new("remediation-ref-default");
    let bundle_dir = valid_bundle(&temp, "remediation-ref-default");
    mutate_reference(&bundle_dir, "minds", "summaries", |reference| {
        reference["default_semantics"] = json!("NONE");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_present_optional_reference_cannot_be_marked_absent() {
    let temp = TempDir::new("remediation-ref-present-optional");
    let bundle_dir = valid_bundle(&temp, "remediation-ref-present-optional");
    mutate_reference(
        &bundle_dir,
        "scheduler",
        "a3_progress_budget",
        |reference| {
            reference["default_semantics"] = json!("NONE");
            reference["pointer"] = Value::Null;
            reference["presence"] = json!("ABSENT_OPTIONAL");
        },
    );
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_projection_object_must_match_identity_for_all_roles() {
    for role in [
        "minds",
        "mind_jobs",
        "observations",
        "scheduler",
        "resources",
        "recovery",
    ] {
        let temp = TempDir::new(&format!("remediation-ref-projection-{role}"));
        let bundle_dir = valid_bundle(&temp, &format!("remediation-ref-projection-{role}"));
        readdress_section_source_object(&bundle_dir, role, "projection");
        expect_import_error(
            &bundle_dir,
            &temp.join("target"),
            "REFERENCE_CLOSURE_FAILED",
        );
    }
}

#[test]
fn remediation_control_object_must_match_recovery() {
    for role in ["mind_jobs", "scheduler"] {
        let temp = TempDir::new(&format!("remediation-ref-control-{role}"));
        let bundle_dir = valid_bundle(&temp, &format!("remediation-ref-control-{role}"));
        readdress_section_source_object(&bundle_dir, role, "control");
        expect_import_error(
            &bundle_dir,
            &temp.join("target"),
            "REFERENCE_CLOSURE_FAILED",
        );
    }
}

#[test]
fn remediation_duplicate_resource_key_is_rejected() {
    let temp = TempDir::new("remediation-resource-duplicate");
    let bundle_dir = valid_bundle(&temp, "remediation-resource-duplicate");
    rewrite_section(&bundle_dir, "resources", |section| {
        let first = section["resource_manifest"]
            .as_array()
            .expect("resource manifest")
            .first()
            .expect("resource row")
            .clone();
        section["resource_manifest"]
            .as_array_mut()
            .expect("resource manifest")
            .push(first);
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_extra_resource_key_is_rejected() {
    let temp = TempDir::new("remediation-resource-extra");
    let bundle_dir = valid_bundle(&temp, "remediation-resource-extra");
    rewrite_section(&bundle_dir, "resources", |section| {
        section["resource_manifest"][0]["key"] = json!("unknown-resource");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_resource_metadata_is_rejected() {
    let temp = TempDir::new("remediation-resource-metadata");
    let bundle_dir = valid_bundle(&temp, "remediation-resource-metadata");
    rewrite_section(&bundle_dir, "resources", |section| {
        section["resource_manifest"][0]["license_status"] = json!("CHANGED");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_manifest_resource_portability_must_match_section() {
    let temp = TempDir::new("remediation-resource-portability");
    let bundle_dir = valid_bundle(&temp, "remediation-resource-portability");
    rewrite_manifest(&bundle_dir, |core| {
        core["data_portability"] = json!("DATA_PORTABLE_CANDIDATE");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_integrity_history_hash_must_match_history_replay() {
    let temp = TempDir::new("remediation-integrity-history");
    let bundle_dir = valid_bundle(&temp, "remediation-integrity-history");
    rewrite_section(&bundle_dir, "integrity", |section| {
        section["digests"]["history_hash"] =
            json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "DIGEST_MISMATCH");
}

#[test]
fn remediation_history_replay_hash_must_match_manifest_closure() {
    let temp = TempDir::new("remediation-history-closure-hash");
    let bundle_dir = valid_bundle(&temp, "remediation-history-closure-hash");
    rewrite_section(&bundle_dir, "history", |section| {
        section["replay"]["history_hash"] =
            json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "HISTORY_INVALID");
}

#[test]
fn remediation_history_replay_head_must_match_manifest_closure() {
    let temp = TempDir::new("remediation-history-closure-head");
    let bundle_dir = valid_bundle(&temp, "remediation-history-closure-head");
    rewrite_manifest(&bundle_dir, |core| {
        core["closure"]["event_head_seq"] = json!("1");
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "HISTORY_INVALID");
}

#[test]
fn remediation_integrity_capabilities_must_match_manifest() {
    let temp = TempDir::new("remediation-integrity-capabilities");
    let bundle_dir = valid_bundle(&temp, "remediation-integrity-capabilities");
    rewrite_section(&bundle_dir, "integrity", |section| {
        section["capabilities_required"][4] = json!("history.read");
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "UNSUPPORTED_CAPABILITY");
}

#[test]
fn remediation_snapshot_sim_time_must_match_control_and_projection() {
    let temp = TempDir::new("remediation-snapshot-time");
    let bundle_dir = valid_bundle(&temp, "remediation-snapshot-time");
    rewrite_manifest(&bundle_dir, |core| {
        core["closure"]["snapshot_sim_time_ms"] = json!("1");
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "HISTORY_INVALID");
}

#[test]
fn remediation_missing_actor_fairness_source_with_present_reference_is_rejected() {
    let temp = TempDir::new("remediation-actor-fairness-present-missing");
    let bundle_dir = valid_bundle(&temp, "remediation-actor-fairness-present-missing");
    rewrite_projection_object(&bundle_dir, |projection| {
        projection
            .as_object_mut()
            .expect("projection object")
            .remove("a3_actor_fairness");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_present_actor_fairness_cannot_be_marked_absent() {
    let temp = TempDir::new("remediation-actor-fairness-present-absent");
    let bundle_dir = valid_bundle(&temp, "remediation-actor-fairness-present-absent");
    mutate_reference(&bundle_dir, "scheduler", "a3_actor_fairness", |reference| {
        reference["default_semantics"] = json!("EMPTY_MAP");
        reference["pointer"] = Value::Null;
        reference["presence"] = json!("ABSENT_OPTIONAL");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn remediation_noncanonical_raw_object_is_accepted() {
    let temp = TempDir::new("remediation-object-noncanonical");
    let bundle_dir = valid_bundle(&temp, "remediation-object-noncanonical");
    let identity: Value = serde_json::from_slice(
        &std::fs::read(bundle_dir.join("sections/01_identity.json")).expect("identity"),
    )
    .expect("identity JSON");
    let projection_reference = identity["projection_object"]
        .as_str()
        .expect("projection reference")
        .to_owned();
    let original =
        std::fs::read(object_path(&bundle_dir, &projection_reference)).expect("projection object");
    let mut noncanonical = Vec::with_capacity(original.len() + 4);
    noncanonical.extend_from_slice(b" \n");
    noncanonical.extend_from_slice(&original);
    noncanonical.extend_from_slice(b"\n ");
    readdress_referenced_object(&bundle_dir, &projection_reference, &noncanonical);
    let target = temp.join("target");
    let report = import(options(&bundle_dir, &target)).expect("noncanonical object import");
    let conn = Connection::open_with_flags(
        target.join(&report.stage_db_file),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("stage DB");
    let projection: String = conn
        .query_row("SELECT json FROM projection WHERE id = 0", [], |row| {
            row.get(0)
        })
        .expect("projection row");
    let projection: Value = serde_json::from_str(&projection).expect("projection JSON");
    assert_eq!(
        projection["world_identity"]["world_id"],
        "world-r1-baseline"
    );
    assert_eq!(projection["sim_time_ms"], "0");
}

#[test]
fn remediation_duplicate_key_raw_object_is_rejected() {
    let temp = TempDir::new("remediation-object-duplicate-key");
    let bundle_dir = valid_bundle(&temp, "remediation-object-duplicate-key");
    let identity: Value = serde_json::from_slice(
        &std::fs::read(bundle_dir.join("sections/01_identity.json")).expect("identity"),
    )
    .expect("identity JSON");
    let projection_reference = identity["projection_object"]
        .as_str()
        .expect("projection reference")
        .to_owned();
    readdress_referenced_object(
        &bundle_dir,
        &projection_reference,
        br#"{"duplicate":1,"duplicate":2}"#,
    );
    expect_import_error(&bundle_dir, &temp.join("target"), "DUPLICATE_KEY");
}

#[test]
fn remediation_raw_object_bytes_changed_without_digest_update_are_rejected() {
    let temp = TempDir::new("remediation-object-digest");
    let bundle_dir = valid_bundle(&temp, "remediation-object-digest");
    let identity: Value = serde_json::from_slice(
        &std::fs::read(bundle_dir.join("sections/01_identity.json")).expect("identity"),
    )
    .expect("identity JSON");
    let projection_reference = identity["projection_object"]
        .as_str()
        .expect("projection reference")
        .to_owned();
    let path = object_path(&bundle_dir, &projection_reference);
    let mut bytes = std::fs::read(&path).expect("projection object");
    bytes.extend_from_slice(b" ");
    std::fs::write(path, bytes).expect("tampered object");
    expect_import_error(&bundle_dir, &temp.join("target"), "DIGEST_MISMATCH");
}

fn expect_import_error(bundle_dir: &Path, target_dir: &Path, expected: &str) {
    let error = import(options(bundle_dir, target_dir)).expect_err("import rejection");
    assert_eq!(error.code(), expected);
    assert!(!target_dir.exists(), "rejection must not publish target");
}

#[test]
fn unknown_manifest_core_key_is_rejected_before_target_creation() {
    let temp = TempDir::new("unknown-manifest-key");
    let bundle_dir = valid_bundle(&temp, "unknown-manifest-key");
    rewrite_manifest(&bundle_dir, |core| {
        core["future_critical_field"] = json!(true)
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "UNKNOWN_FIELD");
}

#[test]
fn unknown_descriptor_key_is_rejected_before_target_creation() {
    let temp = TempDir::new("unknown-descriptor-key");
    let bundle_dir = valid_bundle(&temp, "unknown-descriptor-key");
    rewrite_manifest(&bundle_dir, |core| {
        core["sections"][0]["future_descriptor_field"] = json!(true)
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "UNKNOWN_FIELD");
}

#[test]
fn unknown_capability_is_rejected_before_target_creation() {
    let temp = TempDir::new("unknown-capability");
    let bundle_dir = valid_bundle(&temp, "unknown-capability");
    rewrite_manifest(&bundle_dir, |core| {
        core["capabilities_required"][4] = json!("future.capability")
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "UNSUPPORTED_CAPABILITY");
}

#[test]
fn unknown_critical_section_role_is_rejected_before_target_creation() {
    let temp = TempDir::new("unknown-section");
    let bundle_dir = valid_bundle(&temp, "unknown-section");
    rewrite_manifest(&bundle_dir, |core| {
        core["sections"][0]["role"] = json!("future_section")
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "UNKNOWN_CRITICAL_SECTION",
    );
}

#[test]
fn object_bytes_tampering_is_rejected_before_target_creation() {
    let temp = TempDir::new("object-tamper");
    let bundle_dir = valid_bundle(&temp, "object-tamper");
    let identity: Value = serde_json::from_slice(
        &std::fs::read(bundle_dir.join("sections/01_identity.json")).expect("identity"),
    )
    .expect("identity JSON");
    let reference = identity["genesis_object"].as_str().expect("genesis ref");
    let path = object_path(&bundle_dir, reference);
    let mut object: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("object")).expect("object JSON");
    object["world_identity"]["world_id"] = json!("tampered-world");
    write_canonical(&path, &object);
    expect_import_error(&bundle_dir, &temp.join("target"), "DIGEST_MISMATCH");
}

#[test]
fn section_bytes_tampering_is_rejected_before_target_creation() {
    let temp = TempDir::new("section-tamper");
    let bundle_dir = valid_bundle(&temp, "section-tamper");
    let path = bundle_dir.join("sections/01_identity.json");
    let mut section: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("section")).expect("section JSON");
    section["section"] = json!("tampered_identity");
    write_canonical(&path, &section);
    expect_import_error(&bundle_dir, &temp.join("target"), "DIGEST_MISMATCH");
}

#[test]
fn root_digest_tampering_is_rejected_before_target_creation() {
    let temp = TempDir::new("root-tamper");
    let bundle_dir = valid_bundle(&temp, "root-tamper");
    let path = bundle_dir.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("manifest")).expect("manifest JSON");
    manifest["root_digest"] =
        json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
    write_canonical(&path, &manifest);
    expect_import_error(&bundle_dir, &temp.join("target"), "DIGEST_MISMATCH");
}

#[test]
fn extra_file_is_rejected_before_target_creation() {
    let temp = TempDir::new("extra-file");
    let bundle_dir = valid_bundle(&temp, "extra-file");
    std::fs::write(bundle_dir.join("unexpected.txt"), b"extra").expect("extra file");
    expect_import_error(&bundle_dir, &temp.join("target"), "UNDECLARED_ENTRY");
}

#[test]
fn dangling_object_reference_is_rejected_before_target_creation() {
    let temp = TempDir::new("dangling-ref");
    let bundle_dir = valid_bundle(&temp, "dangling-ref");
    rewrite_section(&bundle_dir, "minds", |section| {
        section["references"][0]["object"] =
            json!("sha256:0000000000000000000000000000000000000000000000000000000000000000")
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn unsupported_profile_is_rejected_before_target_creation() {
    let temp = TempDir::new("unsupported-profile");
    let bundle_dir = valid_bundle(&temp, "unsupported-profile");
    rewrite_manifest(&bundle_dir, |core| core["profile"] = json!("OTHER_PROFILE"));
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "UNSUPPORTED_SCHEMA_VERSION",
    );
}

#[test]
fn downgraded_critical_section_is_rejected_before_target_creation() {
    let temp = TempDir::new("critical-section");
    let bundle_dir = valid_bundle(&temp, "critical-section");
    rewrite_manifest(&bundle_dir, |core| {
        core["sections"][0]["critical"] = json!(false)
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "CRITICAL_SECTION_MISMARKED",
    );
}

#[test]
fn unreferenced_object_is_rejected_before_target_creation() {
    let temp = TempDir::new("unreferenced-object");
    let bundle_dir = valid_bundle(&temp, "unreferenced-object");
    let bytes = br#"{}"#;
    let hex = format!("{:x}", base16ct::HexDisplay(&Sha256::digest(bytes)));
    std::fs::write(bundle_dir.join("objects/sha256").join(&hex), bytes)
        .expect("unreferenced object");
    expect_import_error(&bundle_dir, &temp.join("target"), "UNDECLARED_ENTRY");
}

#[test]
fn wrong_source_typed_reference_is_rejected_before_target_creation() {
    let temp = TempDir::new("wrong-source-ref");
    let bundle_dir = valid_bundle(&temp, "wrong-source-ref");
    rewrite_section(&bundle_dir, "minds", |section| {
        section["references"][0]["source"] = json!("control")
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "REFERENCE_CLOSURE_FAILED",
    );
}

#[test]
fn unsafe_section_path_is_rejected_before_target_creation() {
    let temp = TempDir::new("unsafe-section-path");
    let bundle_dir = valid_bundle(&temp, "unsafe-section-path");
    rewrite_manifest(&bundle_dir, |core| {
        core["sections"][0]["path"] = json!("../sections/01_identity.json")
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "UNSAFE_PATH");
}

#[test]
fn absolute_drive_unc_empty_and_dot_paths_are_rejected() {
    for (label, path) in [
        ("absolute", "/sections/01_identity.json"),
        ("drive", "C:/sections/01_identity.json"),
        ("unc", "//server/share/sections/01_identity.json"),
        ("empty-component", "sections//01_identity.json"),
        ("dot-component", "sections/./01_identity.json"),
        ("empty", ""),
    ] {
        let temp = TempDir::new(&format!("unsafe-path-{label}"));
        let bundle_dir = valid_bundle(&temp, label);
        rewrite_manifest(&bundle_dir, |core| {
            core["sections"][0]["path"] = json!(path);
        });
        expect_import_error(&bundle_dir, &temp.join("target"), "UNSAFE_PATH");
    }
}

#[test]
fn malformed_manifest_is_rejected_before_target_creation() {
    let temp = TempDir::new("malformed-manifest");
    let bundle_dir = valid_bundle(&temp, "malformed");
    let target_dir = temp.join("target");
    std::fs::write(bundle_dir.join("manifest.json"), br#"{"manifest_core":"#)
        .expect("malformed manifest");

    let error = import(options(&bundle_dir, &target_dir)).expect_err("malformed manifest");
    assert_eq!(error.code(), "INVALID_JSON");
    assert!(!target_dir.exists());
}

#[test]
fn external_registry_bundle_materializes_staged_database() {
    let temp = TempDir::new("stage-with-registry");
    let bundle_dir = valid_bundle_with_registry(&temp, "stage-with-registry", true);
    let target_dir = temp.join("target");

    let report = import(options(&bundle_dir, &target_dir)).expect("stage import");
    assert!(target_dir.is_dir());
    assert!(report.stage_db_file.contains(".stage."));
    let stage_db = target_dir.join(&report.stage_db_file);
    assert!(stage_db.is_file());
    let registry_name = report.registry_db_file.clone().expect("registry output");
    assert!(target_dir.join(&registry_name).is_file());

    let connection =
        Connection::open_with_flags(&stage_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("stage DB");
    let schema: String = connection
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .expect("schema");
    assert_eq!(schema, realworld::WP3C_PROTOCOL_VERSION);
    let branch: String = connection
        .query_row(
            "SELECT json FROM branch_registry WHERE branch_id = 'branch-baseline'",
            [],
            |row| row.get(0),
        )
        .expect("branch");
    let branch: Value = serde_json::from_str(&branch).expect("branch JSON");
    assert_eq!(branch["status"], "STAGED");
    assert!(
        branch["branch_path"]
            .as_str()
            .expect("branch path")
            .contains(".stage.")
    );
    let control: String = connection
        .query_row("SELECT json FROM control WHERE id = 0", [], |row| {
            row.get(0)
        })
        .expect("control");
    let control: Value = serde_json::from_str(&control).expect("control JSON");
    assert_eq!(control["run_state"], "PAUSED");
    assert_eq!(control["writer_state"], "REVOKED");
    assert_eq!(control["writer_generation"], "1");
    assert_eq!(control["run_epoch"], "0");

    let registry_path = target_dir.join(&registry_name);
    let external: String =
        Connection::open_with_flags(&registry_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("registry DB")
            .query_row(
                "SELECT json FROM registry_branches WHERE branch_id = 'branch-baseline'",
                [],
                |row| row.get(0),
            )
            .expect("external branch");
    let external: Value = serde_json::from_str(&external).expect("external branch JSON");
    assert_eq!(external["status"], "STAGED");
    assert_eq!(external["world_id"], branch["world_id"]);
    assert_eq!(external["branch_id"], branch["branch_id"]);
    assert_eq!(external["branch_path"], branch["branch_path"]);
    assert_eq!(external["branch_path"], stage_db.display().to_string());

    let before_stage = Sha256::digest(std::fs::read(&stage_db).expect("stage bytes"));
    let before_registry = Sha256::digest(std::fs::read(&registry_path).expect("registry bytes"));
    let error = match Runtime::open(&stage_db) {
        Ok(_) => panic!("staged runtime unexpectedly opened"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "BRANCH_NOT_PUBLISHED");
    let error = match Runtime::open_read_only(&stage_db) {
        Ok(_) => panic!("staged read-only runtime unexpectedly opened"),
        Err(error) => error,
    };
    assert_eq!(error.code(), "BRANCH_NOT_PUBLISHED");
    assert_eq!(
        Sha256::digest(std::fs::read(&stage_db).expect("stage bytes")),
        before_stage
    );
    assert_eq!(
        Sha256::digest(std::fs::read(&registry_path).expect("registry bytes")),
        before_registry
    );
    assert_no_sidecars(&stage_db);
    assert_no_sidecars(&registry_path);
}

#[test]
fn absent_registry_bundle_materializes_without_registry_file() {
    let temp = TempDir::new("stage-without-registry");
    let bundle_dir = valid_bundle_with_registry(&temp, "stage-without-registry", false);
    let target_dir = temp.join("target");
    let report = import(options(&bundle_dir, &target_dir)).expect("stage import");
    assert!(target_dir.join(&report.stage_db_file).is_file());
    assert!(report.registry_db_file.is_none());
    assert_eq!(
        std::fs::read_dir(&target_dir)
            .expect("target entries")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains("registry"))
            .count(),
        0
    );
}

#[test]
fn duplicate_manifest_key_is_rejected_before_target_creation() {
    let temp = TempDir::new("duplicate-manifest");
    let bundle_dir = valid_bundle(&temp, "duplicate");
    let target_dir = temp.join("target");
    std::fs::write(
        bundle_dir.join("manifest.json"),
        br#"{"manifest_core":{},"manifest_core":{}}"#,
    )
    .expect("duplicate manifest");

    let error = import(options(&bundle_dir, &target_dir)).expect_err("duplicate manifest");
    assert_eq!(error.code(), "DUPLICATE_KEY");
    assert!(!target_dir.exists());
}

#[test]
fn noncanonical_manifest_is_rejected_before_target_creation() {
    let temp = TempDir::new("noncanonical-manifest");
    let bundle_dir = valid_bundle(&temp, "noncanonical");
    let target_dir = temp.join("target");
    let manifest = std::fs::read(bundle_dir.join("manifest.json")).expect("manifest");
    let mut noncanonical = Vec::with_capacity(manifest.len() + 2);
    noncanonical.extend_from_slice(b" ");
    noncanonical.extend_from_slice(&manifest);
    noncanonical.extend_from_slice(b"\n");
    std::fs::write(bundle_dir.join("manifest.json"), noncanonical).expect("noncanonical manifest");

    let error = import(options(&bundle_dir, &target_dir)).expect_err("noncanonical manifest");
    assert_eq!(error.code(), "NON_CANONICAL_JSON");
    assert!(!target_dir.exists());
}

fn count_rows(connection: &Connection, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    connection
        .query_row(&sql, [], |row| row.get(0))
        .expect("row count")
}

fn read_receipt(target_dir: &Path, report: &realworld::bundle_import::ImportReport) -> Value {
    serde_json::from_slice(&std::fs::read(target_dir.join(&report.receipt_file)).expect("receipt"))
        .expect("receipt JSON")
}

fn bundle_file_map(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &Path, current: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(current).expect("bundle directory") {
            let path = entry.expect("bundle entry").path();
            let metadata = std::fs::symlink_metadata(&path).expect("bundle metadata");
            if metadata.is_dir() {
                visit(root, &path, files);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("bundle relative path")
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                files.insert(relative, std::fs::read(&path).expect("bundle file"));
            }
        }
    }

    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

fn normalize_stage_paths(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, child) in object.iter_mut() {
                if key == "branch_path" {
                    *child = json!("<STAGE_DB>");
                } else {
                    normalize_stage_paths(child);
                }
            }
        }
        Value::Array(values) => {
            for value in values {
                normalize_stage_paths(value);
            }
        }
        _ => {}
    }
}

fn normalize_json_cell(value: &str) -> String {
    let Ok(mut parsed) = serde_json::from_str::<Value>(value) else {
        return value.to_owned();
    };
    normalize_stage_paths(&mut parsed);
    String::from_utf8(realworld::canonical_json(&parsed).expect("canonical row JSON"))
        .expect("canonical row UTF-8")
}

fn quote_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn logical_db_state(path: &Path, registry: bool) -> BTreeMap<String, Vec<Value>> {
    let tables: &[&str] = if registry {
        &["registry_meta", "registry_branches", "registry_operations"]
    } else {
        &[
            "meta",
            "genesis",
            "projection",
            "control",
            "events",
            "receipts",
            "mind_jobs",
            "tasks",
            "cancelled_tasks",
            "outbox",
            "action_workflows",
            "action_candidates",
            "frontier_groups",
            "actor_fairness",
            "idempotency",
            "checkpoints",
            "config_revisions",
            "config_commands",
            "admin_drafts",
            "admin_audits",
            "branch_registry",
            "branch_operations",
            "branch_provenance",
        ]
    };
    let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("logical-state DB");
    let mut state = BTreeMap::new();
    for table in tables {
        let mut columns_statement = connection
            .prepare(&format!("PRAGMA table_info({})", quote_identifier(table)))
            .expect("table info");
        let columns = columns_statement
            .query_map([], |row| row.get::<_, String>(1))
            .expect("table columns")
            .collect::<Result<Vec<_>, _>>()
            .expect("table column values");
        let select = columns
            .iter()
            .map(|column| format!("CAST({} AS TEXT)", quote_identifier(column)))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {select} FROM {} ORDER BY rowid",
            quote_identifier(table)
        );
        let mut rows_statement = connection.prepare(&sql).expect("logical rows");
        let rows = rows_statement
            .query_map([], |row| {
                let mut object = serde_json::Map::new();
                for (index, column) in columns.iter().enumerate() {
                    let cell = row.get::<_, Option<String>>(index)?;
                    let cell = match cell {
                        None => Value::Null,
                        Some(_value) if column == "branch_path" => json!("<STAGE_DB>"),
                        Some(value) if column == "json" => json!(normalize_json_cell(&value)),
                        Some(value) => Value::String(value),
                    };
                    object.insert(column.clone(), cell);
                }
                Ok(Value::Object(object))
            })
            .expect("logical row query")
            .collect::<Result<Vec<_>, _>>()
            .expect("logical row values");
        state.insert((*table).to_owned(), rows);
    }
    state
}

fn assert_no_sidecars(path: &Path) {
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = path.with_file_name(format!(
            "{}{}",
            path.file_name().expect("database file").to_string_lossy(),
            suffix
        ));
        assert!(
            !sidecar.exists(),
            "unexpected SQLite sidecar: {}",
            sidecar.display()
        );
    }
}

fn json_keys(value: &Value) -> std::collections::BTreeSet<String> {
    value
        .as_object()
        .expect("JSON object")
        .keys()
        .cloned()
        .collect()
}

fn clear_resource_manifest(source: &Path) {
    let connection = Connection::open(source).expect("source DB");
    for table in ["genesis", "projection"] {
        let column = if table == "genesis" {
            "id = 0"
        } else {
            "id = 0"
        };
        let json_text: String = connection
            .query_row(
                &format!("SELECT json FROM {table} WHERE {column}"),
                [],
                |row| row.get(0),
            )
            .expect("state JSON");
        let mut value: Value = serde_json::from_str(&json_text).expect("state value");
        value["resource_manifest"] = json!({});
        let rewritten = serde_json::to_string(&value).expect("state rewrite");
        connection
            .execute(
                &format!("UPDATE {table} SET json = ?1 WHERE {column}"),
                params![rewritten],
            )
            .expect("state update");
        if table == "projection" {
            let mut semantic = value.clone();
            semantic["world_identity"]
                .as_object_mut()
                .expect("identity")
                .remove("branch_id");
            let digest = format!(
                "{:x}",
                base16ct::HexDisplay(&Sha256::digest(
                    &realworld::canonical_json(&semantic).expect("semantic JSON"),
                ))
            );
            connection
                .execute(
                    "UPDATE projection SET semantic_hash = ?1 WHERE id = 0",
                    params![digest],
                )
                .expect("semantic hash update");
        }
    }
}

#[test]
fn eventful_bundle_materializes_history_and_private_state() {
    let temp = TempDir::new("eventful");
    let bundle_dir = eventful_bundle(&temp, "eventful");
    let before = bundle_file_map(&bundle_dir);
    let target_dir = temp.join("target");
    let report = import(options(&bundle_dir, &target_dir)).expect("eventful import");
    let stage_db = target_dir.join(&report.stage_db_file);
    let connection =
        Connection::open_with_flags(&stage_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("stage DB");
    assert_eq!(count_rows(&connection, "events"), 1);
    let control: String = connection
        .query_row("SELECT json FROM control WHERE id = 0", [], |row| {
            row.get(0)
        })
        .expect("head");
    let control: Value = serde_json::from_str(&control).expect("control JSON");
    assert_eq!(control["head_seq"], "1");
    let projection: String = connection
        .query_row("SELECT json FROM projection WHERE id = 0", [], |row| {
            row.get(0)
        })
        .expect("projection");
    let projection: Value = serde_json::from_str(&projection).expect("projection JSON");
    assert_eq!(projection["physical_state"]["archive_door_locked"], false);
    let receipt = read_receipt(&target_dir, &report);
    assert_eq!(receipt["source_history_head_seq"], "1");
    assert_eq!(receipt["target_db_verification"], "PASS");
    assert_eq!(bundle_file_map(&bundle_dir), before);
}

#[test]
fn private_memory_and_receipt_objects_are_retained_without_stdout_leakage() {
    let temp = TempDir::new("private-state");
    let bundle_dir = valid_bundle(&temp, "private-state");
    let target_dir = temp.join("library-target");
    let report = import(options(&bundle_dir, &target_dir)).expect("private-state import");
    let stage_db = target_dir.join(&report.stage_db_file);
    let connection =
        Connection::open_with_flags(&stage_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("stage DB");
    let projection: String = connection
        .query_row("SELECT json FROM projection WHERE id = 0", [], |row| {
            row.get(0)
        })
        .expect("projection");
    let projection: Value = serde_json::from_str(&projection).expect("projection JSON");
    assert_eq!(
        projection["memories"]["memory-a-secret"]["text"],
        "密封信内容是S-DEMO-7Q"
    );
    let receipt: String = connection
        .query_row(
            "SELECT json FROM receipts WHERE id = 'receipt-a-secret'",
            [],
            |row| row.get(0),
        )
        .expect("private receipt");
    assert!(receipt.contains("S-DEMO-7Q"));

    let binary_target = temp.join("binary-target");
    let output = Command::new(env!("CARGO_BIN_EXE_bundle-stage-import"))
        .args([
            "--bundle-dir",
            bundle_dir.to_str().expect("bundle path"),
            "--target-dir",
            binary_target.to_str().expect("target path"),
        ])
        .output_bounded()
        .expect("private-state binary");
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("S-DEMO-7Q"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("S-DEMO-7Q"));
}

#[test]
fn duplicated_identical_objects_are_deduplicated_without_row_loss() {
    let temp = TempDir::new("duplicated-objects");
    let bundle_dir = valid_bundle(&temp, "duplicated-objects");
    let identity: Value = serde_json::from_slice(
        &std::fs::read(bundle_dir.join("sections/01_identity.json")).expect("identity"),
    )
    .expect("identity JSON");
    assert_eq!(identity["genesis_object"], identity["projection_object"]);
    let minds: Value = serde_json::from_slice(
        &std::fs::read(bundle_dir.join("sections/04_minds.json")).expect("minds"),
    )
    .expect("minds JSON");
    assert!(
        minds["references"]
            .as_array()
            .expect("mind references")
            .iter()
            .all(|reference| reference["object"] == identity["projection_object"])
    );

    let target_dir = temp.join("target");
    let report = import(options(&bundle_dir, &target_dir)).expect("duplicate-object import");
    let connection = Connection::open_with_flags(
        target_dir.join(&report.stage_db_file),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("stage DB");
    assert_eq!(count_rows(&connection, "genesis"), 1);
    assert_eq!(count_rows(&connection, "projection"), 1);
    assert_eq!(count_rows(&connection, "receipts"), 2);
}

#[test]
fn repeated_imports_have_identical_logical_database_state() {
    let temp = TempDir::new("repeat-import");
    let bundle_dir = valid_bundle(&temp, "repeat-import");
    let first_target = temp.join("first-target");
    let second_target = temp.join("second-target");
    let first = import(options(&bundle_dir, &first_target)).expect("first import");
    let second = import(options(&bundle_dir, &second_target)).expect("second import");
    assert_eq!(first.root_digest, second.root_digest);
    assert_eq!(first.stage_db_file, second.stage_db_file);
    assert_eq!(first.registry_db_file, second.registry_db_file);
    assert_eq!(
        logical_db_state(&first_target.join(&first.stage_db_file), false),
        logical_db_state(&second_target.join(&second.stage_db_file), false)
    );
    let first_registry = first_target.join(first.registry_db_file.expect("first registry"));
    let second_registry = second_target.join(second.registry_db_file.expect("second registry"));
    assert_eq!(
        logical_db_state(&first_registry, true),
        logical_db_state(&second_registry, true)
    );
    assert_eq!(
        std::fs::read(first_target.join("stage_receipt.json")).expect("first receipt"),
        std::fs::read(second_target.join("stage_receipt.json")).expect("second receipt")
    );
}

#[test]
fn rich_bundle_restores_checkpoint_config_and_admin_rows() {
    let temp = TempDir::new("rich");
    let bundle_dir = rich_bundle(&temp, "rich");
    let target_dir = temp.join("target");
    let report = import(options(&bundle_dir, &target_dir)).expect("rich import");
    let stage_db = target_dir.join(&report.stage_db_file);
    let connection =
        Connection::open_with_flags(&stage_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("stage DB");
    assert_eq!(count_rows(&connection, "checkpoints"), 1);
    assert_eq!(count_rows(&connection, "config_revisions"), 1);
    assert_eq!(count_rows(&connection, "config_commands"), 1);
    assert_eq!(count_rows(&connection, "admin_drafts"), 1);
    assert_eq!(count_rows(&connection, "admin_audits"), 1);
    let config: String = connection
        .query_row(
            "SELECT json FROM config_revisions WHERE id = 0",
            [],
            |row| row.get(0),
        )
        .expect("config");
    assert!(config.contains("ref:demo"));
    let draft: String = connection
        .query_row(
            "SELECT json FROM admin_drafts WHERE id = 'wp5b2b-draft'",
            [],
            |row| row.get(0),
        )
        .expect("draft");
    assert!(draft.contains("\"status\":\"applied\""));
    let receipt = read_receipt(&target_dir, &report);
    assert_eq!(receipt["stage_status"], "STAGED");
    assert_eq!(receipt["activation"], "NOT_ATTEMPTED");
}

#[test]
fn resource_portability_markers_and_empty_manifest_are_preserved() {
    let nonempty = TempDir::new("resource-nonempty");
    let nonempty_bundle = valid_bundle(&nonempty, "resource-nonempty");
    let resources: Value = serde_json::from_slice(
        &std::fs::read(nonempty_bundle.join("sections/08_resources.json")).expect("resources"),
    )
    .expect("resources JSON");
    assert_eq!(resources["data_portability"], "NOT_FULL_PORTABLE");
    assert_eq!(resources["resource_closure_status"], "UNRESOLVED");
    import(options(&nonempty_bundle, &nonempty.join("target"))).expect("nonempty import");

    let empty = TempDir::new("resource-empty");
    let source = empty.join("resource-empty.sqlite");
    let _runtime = Runtime::create_administration_scenario(&source, 0, MockScenario::default())
        .expect("empty-resource source");
    drop(_runtime);
    clear_resource_manifest(&source);
    let bundle = empty.join("resource-empty-bundle");
    export(ExportOptions {
        source_db: source,
        output_dir: bundle.clone(),
        profile: "WORLD_DATA".into(),
        producer_revision: "8622ce0000000000000000000000000000000000".into(),
    })
    .expect("empty-resource bundle");
    let resources: Value = serde_json::from_slice(
        &std::fs::read(bundle.join("sections/08_resources.json")).expect("resources"),
    )
    .expect("resources JSON");
    assert_eq!(resources["data_portability"], "DATA_PORTABLE_CANDIDATE");
    assert_eq!(resources["resource_closure_status"], "EMPTY_CLOSED");
    let target = empty.join("target");
    let report = import(options(&bundle, &target)).expect("empty-resource import");
    let projection: String = Connection::open_with_flags(
        target.join(&report.stage_db_file),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("stage DB")
    .query_row("SELECT json FROM projection WHERE id = 0", [], |row| {
        row.get(0)
    })
    .expect("projection");
    let projection: Value = serde_json::from_str(&projection).expect("projection JSON");
    assert_eq!(projection["resource_manifest"], json!({}));
}

#[test]
fn receipt_is_canonical_relative_and_non_activating() {
    let temp = TempDir::new("receipt");
    let bundle_dir = valid_bundle(&temp, "receipt");
    let target_dir = temp.join("target");
    let report = import(options(&bundle_dir, &target_dir)).expect("receipt import");
    let bytes = std::fs::read(target_dir.join(&report.receipt_file)).expect("receipt bytes");
    let value: Value = serde_json::from_slice(&bytes).expect("receipt JSON");
    assert_eq!(
        realworld::canonical_json(&value).expect("canonical receipt"),
        bytes
    );
    for key in ["stage_db_file", "receipt_file"] {
        let value = if key == "stage_db_file" {
            report.stage_db_file.as_str()
        } else {
            report.receipt_file.as_str()
        };
        assert!(!Path::new(value).is_absolute());
        assert!(!value.contains('\\'));
        assert!(!value.contains('/'));
    }
    assert_eq!(value["writer_ownership"], "NOT_GRANTED");
    assert_eq!(value["process_resumability"], "NOT_CLAIMED");
    assert_eq!(value["publication_durability"], "ATOMIC_RENAME_ONLY");
}

#[test]
fn registry_mismatch_is_rejected_before_target_creation() {
    let temp = TempDir::new("registry-mismatch");
    let bundle_dir = valid_bundle(&temp, "registry-mismatch");
    rewrite_section(&bundle_dir, "lineage", |section| {
        section["external_registry"]["branch"]["status"] = json!("BROKEN");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "SOURCE_REGISTRY_INCONSISTENT",
    );
}

#[test]
fn event_history_header_mismatch_is_rejected() {
    let temp = TempDir::new("history-mismatch");
    let bundle_dir = eventful_bundle(&temp, "history-mismatch");
    rewrite_section(&bundle_dir, "history", |section| {
        section["events"][0]["seq"] = json!("2");
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "HISTORY_INVALID");
}

#[test]
fn partial_auxiliary_write_is_cleaned_without_publishing_target() {
    let temp = TempDir::new("partial-cleanup");
    let bundle_dir = rich_bundle(&temp, "partial-cleanup");
    rewrite_section(&bundle_dir, "lineage", |section| {
        let reference = section["config_command_objects"][0].clone();
        section["config_command_objects"]
            .as_array_mut()
            .expect("config command refs")
            .push(reference);
    });
    let target = temp.join("target");
    let error = import(options(&bundle_dir, &target)).expect_err("duplicate auxiliary row");
    assert_eq!(error.code(), "REFERENCE_CLOSURE_FAILED");
    assert!(!target.exists());
    let owned_temps = std::fs::read_dir(temp.path.clone())
        .expect("temp root")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains("wp5b2b-stage-")
        })
        .count();
    assert_eq!(owned_temps, 0);
}

#[test]
fn secret_like_config_is_rejected_with_privacy_error() {
    let temp = TempDir::new("secret-config");
    let bundle_dir = rich_bundle(&temp, "secret-config");
    rewrite_config_object(&bundle_dir, |object| {
        object["credential_ref_only"] = json!(false);
        object["values"]["model_profile_ref"] = json!("sk-secret_sentinel");
    });
    expect_import_error(&bundle_dir, &temp.join("target"), "PRIVACY_SCOPE_VIOLATION");
}

#[test]
fn unsupported_ownership_protocol_is_rejected() {
    let temp = TempDir::new("unsupported-ownership");
    let bundle_dir = valid_bundle(&temp, "unsupported-ownership");
    rewrite_manifest(&bundle_dir, |core| {
        core["versions"]["ownership_protocol"] = json!("rw.transfer/9.9");
    });
    expect_import_error(
        &bundle_dir,
        &temp.join("target"),
        "UNSUPPORTED_SCHEMA_VERSION",
    );
}

#[test]
fn invalid_mirror_reference_is_rejected() {
    let temp = TempDir::new("mirror-invalid");
    let bundle_dir = eventful_bundle(&temp, "mirror-invalid");
    let recovery_path = bundle_dir.join("sections/09_recovery.json");
    let recovery: Value =
        serde_json::from_slice(&std::fs::read(&recovery_path).expect("recovery")).expect("JSON");
    let idempotency_reference = recovery["mirror_objects"]["idempotency"][0]
        .as_str()
        .expect("idempotency reference")
        .to_owned();
    rewrite_section(&bundle_dir, "recovery", |section| {
        section["mirror_objects"]["idempotency"] = json!([]);
    });
    std::fs::remove_file(object_path(&bundle_dir, &idempotency_reference))
        .expect("remove unreferenced mirror object");
    expect_import_error(&bundle_dir, &temp.join("target"), "MIRROR_MISMATCH");
}

#[test]
fn missing_section_file_is_rejected_before_target_creation() {
    let temp = TempDir::new("missing-section");
    let bundle_dir = valid_bundle(&temp, "missing-section");
    std::fs::remove_file(bundle_dir.join("sections/07_scheduler.json")).expect("remove section");
    expect_import_error(&bundle_dir, &temp.join("target"), "INPUT_UNAVAILABLE");
}
