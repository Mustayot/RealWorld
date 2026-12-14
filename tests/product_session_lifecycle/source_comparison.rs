//! Exercise the author console and its read-only comparison without a provider.
use super::*;

const NOTES: &str = "Jun and Liv work in the Salt Yard beside Bell Loft.\nThe kiln has two doors.\nThe sea wall was patched.\nWhistles keep the smaller lamps lit.\nNo one knows what sank the ferry.\nA storm will arrive.";

fn authored(path: &Path) -> PathBuf {
    fs::create_dir_all(path).unwrap();
    let source = path.join("notes.txt");
    fs::write(&source, NOTES).unwrap();
    let edition = path.join("edition");
    let answers = "499 500\nSalt Yard\nOpen kettles.\nBell Loft\nA bell above the stairs.\n\n\
        1 2\n2 1\n\nJun\nworker\n1\n\nLiv\nkeeper\n1\n\n\n1 2\n\
        2\n\n1\n2\nI lifted a floor tile.\n10\n\n900\n500\n\
        3\n\n1\np\nWe watched the repair.\n0\n\n500\n0\n0\n\
        4\n\n2\np\nA posted notice.\n500\n\n0\n500\n0\n\
        5\n\n6\nh\n0\n\n0\n0\n6\n\n8\n0\nyes\nyes\n";
    let output = Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["create", "--output"])
        .arg(&edition)
        .args(["--timeline", "--source"])
        .arg(&source)
        .output_with_input(answers.as_bytes())
        .unwrap();
    assert_success(&output);
    edition.join("review.json")
}

fn compare(path: &Path, starts: [&str; 2], extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_realworld_demo"))
        .args(["source-compare", "--input"])
        .arg(path)
        .arg("--starts")
        .args(starts)
        .args(extra)
        .output_with_input(&[])
        .unwrap()
}

fn checked(path: &Path, starts: [&str; 2]) -> Value {
    let output = compare(path, starts, &[]);
    assert_success(&output);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report.get("accept").is_none());
    assert!(report["from"].get("accept").is_none());
    assert!(report["to"].get("accept").is_none());
    report
}

fn snapshot(path: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut result = std::collections::BTreeMap::new();
    let mut dirs = vec![path.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for row in fs::read_dir(dir).unwrap() {
            let file = row.unwrap().path();
            if file.is_dir() {
                dirs.push(file);
            } else {
                result.insert(file.clone(), fs::read(file).unwrap());
            }
        }
    }
    result
}

#[test]
fn compare_a_single_authored_dossier_without_recreating_or_publishing_it() {
    let f = Fixture::empty("compare-authored");
    let source = authored(&f.0);
    let before = snapshot(&f.0);
    let report = checked(&source, ["1", "2"]);
    assert_eq!(report["from"]["origin_ms"], 499);
    assert_eq!(report["from"]["entry_id"], "start");
    assert_eq!(report["to"]["origin_ms"], 500);
    assert_eq!(report["to"]["entry_id"], "start-2");
    assert_eq!(report["from"]["unresolved"], json!([]));
    assert_eq!(report["to"]["unresolved"], json!([]));
    assert_eq!(report["settings_changed"], json!([]));
    assert_eq!(report["assertions_unchanged"], 2);
    let changed = report["assertions_changed"].as_array().unwrap();
    assert_eq!(changed.len(), 3);
    assert_eq!(changed[0]["assertion_id"], "claim-1");
    assert_eq!(changed[0]["statement_text"], "The kiln has two doors.");
    assert_eq!(changed[0]["source_passage"], "The kiln has two doors.");
    assert!(changed[0].get("quote").is_none());
    assert_eq!(changed[0]["source_line"], 3);
    assert_eq!(changed[0]["revealed_ms"], 900);
    assert_eq!(changed[0]["learned_ms"], 500);
    assert_eq!(
        changed[0]["from"],
        json!({"disposition":"active","entry_scope":"hidden",
        "source_disclosed_by_start":false,"recorded_learning_by_start":false})
    );
    assert_eq!(
        changed[0]["to"],
        json!({"disposition":"active","entry_scope":"private:person-2",
        "source_disclosed_by_start":false,"recorded_learning_by_start":true})
    );
    assert_eq!(changed[1]["assertion_id"], "claim-2");
    assert_eq!(changed[1]["from"]["source_disclosed_by_start"], false);
    assert_eq!(changed[1]["to"]["source_disclosed_by_start"], true);
    assert_eq!(
        changed[1]["from"]["entry_scope"],
        changed[1]["to"]["entry_scope"]
    );
    assert_eq!(changed[2]["assertion_id"], "claim-3");
    assert_eq!(
        changed[2]["from"],
        json!({"disposition":"outside_interval","entry_scope":null,
        "source_disclosed_by_start":true,"recorded_learning_by_start":null})
    );
    assert_eq!(changed[2]["to"]["disposition"], "active");

    let same = checked(&source, ["2", "2"]);
    assert_eq!(same["from"], same["to"]);
    assert_eq!(same["assertions_changed"], json!([]));
    assert_eq!(same["settings_changed"], json!([]));
    assert_eq!(same["assertions_unchanged"], 5);
    let reversed = checked(&source, ["2", "1"]);
    let other = reversed["assertions_changed"].as_array().unwrap();
    for (forwards, backwards) in changed.iter().zip(other) {
        assert_eq!(forwards["assertion_id"], backwards["assertion_id"]);
        assert_eq!(forwards["from"], backwards["to"]);
        assert_eq!(forwards["to"], backwards["from"]);
    }
    assert_eq!(checked(&source, ["1", "2"]), report);
    assert_eq!(snapshot(&f.0), before);
}

#[test]
fn comparison_distinguishes_interpreted_statements_from_source_passages() {
    let f = Fixture::empty("compare-source-passage");
    fs::create_dir_all(&f.0).unwrap();
    let source = f.0.join("review.json");
    fs::write(
        &source,
        include_bytes!("../../docs/examples/source-review.json"),
    )
    .unwrap();
    let before = snapshot(&f.0);
    let report = checked(&source, ["1", "2"]);
    let changed = report["assertions_changed"].as_array().unwrap();
    let charter = changed
        .iter()
        .find(|row| row["assertion_id"] == "old-charter")
        .unwrap();
    assert_eq!(
        charter["statement_text"],
        "Countersigns may change hands through 1500 ms inclusive."
    );
    assert_eq!(charter["source_line"], 3);
    assert_eq!(
        charter["source_passage"],
        "Each countersign may change hands only through the 1500th millisecond, inclusive."
    );
    assert!(charter.get("quote").is_none());
    assert_ne!(charter["statement_text"], charter["source_passage"]);
    assert_eq!(snapshot(&f.0), before);
}

#[test]
fn comparison_reports_unresolved_rows_and_changed_setup_without_approving_them() {
    let f = Fixture::empty("compare-unresolved");
    let source = authored(&f.0);
    let mut dossier: Value = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
    dossier["assertions"][2]["decision"] = json!("pending");
    dossier["entries"][1]["actors"][0]["location"] = json!("place-2");
    let draft = f.0.join("unresolved.json");
    fs::write(&draft, serde_json::to_vec(&dossier).unwrap()).unwrap();
    let before = snapshot(&f.0);
    let report = checked(&draft, ["1", "2"]);
    assert_eq!(report["from"]["unresolved"], json!([]));
    assert_eq!(report["to"]["unresolved"], json!(["claim-3"]));
    assert_eq!(report["settings_changed"].as_array().unwrap().len(), 1);
    assert_eq!(report["settings_changed"][0]["section"], "actors");
    assert_eq!(
        report["settings_changed"][0]["from"][0]["location"],
        "place-1"
    );
    assert_eq!(
        report["settings_changed"][0]["to"][0]["location"],
        "place-2"
    );
    let pending = &report["assertions_changed"][2]["to"];
    assert_eq!(pending["disposition"], "pending");
    assert_eq!(pending["entry_scope"], Value::Null);
    assert_eq!(pending["recorded_learning_by_start"], Value::Null);

    for (file, starts, extra) in [
        (&draft, ["0", "2"], &[][..]),
        (&draft, ["1", "3"], &[][..]),
        (&draft, ["1", "18446744073709551616"], &[][..]),
        (&draft, ["1", "2"], &["--accept", "unused"][..]),
    ] {
        let out = compare(file, starts, extra);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            "ERROR INVALID_SCHEMA",
            "{starts:?} {extra:?}"
        );
    }
    assert_eq!(snapshot(&f.0), before);
    let invalid = f.0.join("invalid.json");
    fs::write(&invalid, "{").unwrap();
    let out = compare(&invalid, ["1", "2"], &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("INVALID_PRODUCT_FIXTURE"));
    let too_long = f.0.join("oversized.json");
    fs::write(&too_long, vec![b' '; 1_048_577]).unwrap();
    let out = compare(&too_long, ["1", "2"], &[]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("LIMIT_REACHED"));
}
