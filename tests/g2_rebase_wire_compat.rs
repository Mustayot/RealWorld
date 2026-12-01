use realworld::{OPEN_SCHEMA_VERSION, OpenCandidateKind, OpenProposal};
use serde_json::json;

#[test]
fn accepted_g2_provider_action_wire_is_parseable() {
    let raw = serde_json::to_vec(&json!({
        "schema_version": OPEN_SCHEMA_VERSION,
        "job_ref": "provider-job",
        "candidate_id": "provider-action-response",
        "candidate_kind": "provider_action",
        "disposition": "propose",
        "reasoning_summary": "accepted provider ActorIntent through the bounded reducer",
        "evidence_refs": ["world:g2"],
        "unknowns": [],
        "changes": [],
    }))
    .expect("wire JSON");

    let proposal = OpenProposal::parse(&raw).expect("provider action wire");
    assert_eq!(proposal.candidate_kind, OpenCandidateKind::ProviderAction);
    assert!(proposal.changes.is_empty());
}
