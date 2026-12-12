//! Offline controls use the product interpreter and admission path, not a
//! replacement reducer. Decisions below cannot inspect a branch name.
use super::*;

const INPUT: &str = include_str!("../../../docs/examples/source-review.json");
const SECRET: &str = "The blue mark is hollow.";
const PREDICTION: &str = "All countersigns will return to the quay.";

fn init(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rw-source-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = root.with_extension("json");
    fs::write(&path, INPUT).unwrap();
    let review = ProductWorldFixture::interpret_source(&path, "early", None).unwrap();
    let accept: Value = serde_json::from_str(&review).unwrap();
    let document =
        ProductWorldFixture::interpret_source(&path, "early", accept["accept"].as_str()).unwrap();
    assert!(!document.contains(PREDICTION));
    fs::write(&path, document).unwrap();
    let fixture = ProductWorldFixture::from_reviewed(&path).unwrap();
    fs::remove_file(&path).unwrap();
    init_fixture(&root, fixture).unwrap();
    root
}

fn holdings(s: &ProductSession) -> Vec<(String, String)> {
    let mut rows: Vec<_> = s
        .runtime
        .projection()
        .unwrap()
        .current_facts
        .into_values()
        .filter(|f| !f.retired && f.predicate == "ownership_transferred")
        .map(|f| (f.subject_ref, f.object.value))
        .collect();
    rows.sort();
    rows
}

fn claim(s: &mut ProductSession, duplicate: bool) -> Value {
    let input = "I let the blue countersign fall into Ina's hand.";
    let view = product_player_sources(&s.runtime, &s.fixture).unwrap().view;
    let state = crate::product_view::witnessed_state(&s.runtime, &view, &[]).unwrap();
    let row = state["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["subject_ref"] == "blue")
        .unwrap();
    let witness = &row["receipt_id"];
    let mut changes = vec![];
    let mut keys = vec![];
    for target in if duplicate {
        &["ina", "sol"][..]
    } else {
        &["ina"][..]
    } {
        keys.push(*target);
        changes.push(
            json!({"op":"fact_assert","op_key":target,"subject_ref":"blue","source_refs":[witness],
            "predicate":"ownership_transferred","object":{"kind":"ref","value":target},
            "qualifiers":{"previous":row["fact_id"],"cause":"the sign falls"}}),
        );
    }
    consequence_tests::next_player(json!({"kind":"open_proposal","open_proposal":{
        "disposition":"propose","reasoning_summary":format!("{input}: the sign falls"),
        "evidence_refs":[witness],"unknowns":[],"changes":changes},
        "player_choice":{"attempt":input,"consequences":keys}}));
    s.dispatch(input).unwrap()
}

#[test]
fn scoped_deadline_and_competing_claims_are_atomic() {
    for (elapsed, duplicate, accepted) in [
        (1000, false, true),
        (1000, true, false),
        (1001, false, false),
    ] {
        let root = init("handoff");
        let mut s = ProductSession::open(&root, None).unwrap();
        s.dispatch(&format!("wait {elapsed} ms")).unwrap();
        let before = s.runtime.projection().unwrap();
        let result = claim(&mut s, duplicate);
        let expected = if accepted { "ina" } else { "player" };
        assert_eq!(
            holdings(&s),
            [
                ("blue".into(), expected.into()),
                ("green".into(), "ina".into())
            ],
            "{result}"
        );
        let after = s.runtime.projection().unwrap();
        if !accepted {
            assert_eq!(before, after);
        }
        drop(s);
        let replay = replay_session(&root).unwrap();
        assert_eq!(replay["replayed_seq"], after.seq);
        assert!(!replay.to_string().contains(SECRET));
        let reopened = ProductSession::open(&root, None).unwrap();
        assert_eq!(reopened.runtime.projection().unwrap(), after);
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
}
