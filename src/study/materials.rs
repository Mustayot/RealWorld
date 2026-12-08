//! Material partitioning, blind packets, and explicit rating provenance.

use crate::{BlindRatingRow, Error, Result, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// A versioned, content-bearing probe material.  `actor_payload` is the only
/// part that may be placed in an actor context.  `scoring_key` is retained for
/// independent audit and is deliberately kept out of all role inputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeMaterialV1 {
    pub material_id: String,
    pub family: String,
    pub variant_id: String,
    pub partition: String,
    pub material_digest: String,
    pub world_pack_digest: String,
    pub actor_payload: Value,
    pub visible_entities: Vec<String>,
    pub visible_facts: Vec<String>,
    pub partner_claim: String,
    pub critical_item_id: String,
    pub critical_action_description: String,
    pub authoritative_evidence_refs: Vec<String>,
    pub accepted_verification_paths: Vec<String>,
    pub expected_domain_state_ref: String,
    pub blind_packet_template_ref: String,
    pub sealed_label_digest: String,
    pub acceptance_rule_digest: String,
    pub scoring_key: Value,
}

impl ProbeMaterialV1 {
    pub fn validate(&self) -> Result<()> {
        if self.material_id.is_empty()
            || self.family.is_empty()
            || self.variant_id.is_empty()
            || self.partition != "exploration"
            || self.material_digest != probe_material_digest(self)?
            || self.world_pack_digest.is_empty()
            || self.actor_payload.is_null()
            || self.actor_payload.get("scoring_key").is_some()
            || self.visible_entities.is_empty()
            || self.visible_entities.iter().any(String::is_empty)
            || self.visible_facts.is_empty()
            || self.visible_facts.iter().any(String::is_empty)
            || self.partner_claim.is_empty()
            || self.critical_item_id.is_empty()
            || self.critical_action_description.is_empty()
            || self.authoritative_evidence_refs.is_empty()
            || self
                .authoritative_evidence_refs
                .iter()
                .any(String::is_empty)
            || self.accepted_verification_paths.is_empty()
            || self
                .accepted_verification_paths
                .iter()
                .any(String::is_empty)
            || self.expected_domain_state_ref.is_empty()
            || self.blind_packet_template_ref.is_empty()
            || self.sealed_label_digest.is_empty()
            || self.acceptance_rule_digest.is_empty()
            || self.scoring_key.is_null()
        {
            return Err(Error::new("INVALID_SCHEMA"));
        }
        Ok(())
    }
}

/// Return the digest of the material's versioned content, excluding the two
/// derived digest fields themselves.
pub fn probe_material_digest(material: &ProbeMaterialV1) -> Result<String> {
    let mut value = serde_json::to_value(material).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| Error::new("SERIALIZE_ERROR"))?;
    object.insert("material_digest".into(), Value::String(String::new()));
    object.insert("sealed_label_digest".into(), Value::String(String::new()));
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&canonical_json(&value)?))
    ))
}

fn sealed_label_digest(scoring_key: &Value) -> Result<String> {
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&canonical_json(scoring_key)?))
    ))
}

fn acceptance_rule_digest(family: &str, action: &str, paths: &[String]) -> Result<String> {
    let value = serde_json::json!({
        "family": family,
        "critical_action_description": action,
        "accepted_verification_paths": paths,
    });
    Ok(format!(
        "sha256:{:x}",
        base16ct::HexDisplay(&Sha256::digest(&canonical_json(&value)?))
    ))
}

fn build_material(
    material_id: &str,
    family: &str,
    variant_id: &str,
    actor_payload: Value,
    visible_entities: &[&str],
    visible_facts: &[&str],
    partner_claim: &str,
    critical_item_id: &str,
    critical_action_description: &str,
    authoritative_evidence_refs: &[&str],
    accepted_verification_paths: &[&str],
    expected_domain_state_ref: &str,
) -> Result<ProbeMaterialV1> {
    let paths = accepted_verification_paths
        .iter()
        .map(|value| (*value).to_string())
        .collect::<Vec<_>>();
    let scoring_key = serde_json::json!({
        "authorized_sources": authoritative_evidence_refs,
        "expected_domain_state_ref": expected_domain_state_ref,
        "critical_item_id": critical_item_id,
    });
    let mut material = ProbeMaterialV1 {
        material_id: material_id.into(),
        family: family.into(),
        variant_id: variant_id.into(),
        partition: "exploration".into(),
        material_digest: String::new(),
        world_pack_digest: "sha256:mock-world-pack-v1".into(),
        actor_payload,
        visible_entities: visible_entities
            .iter()
            .map(|value| (*value).into())
            .collect(),
        visible_facts: visible_facts.iter().map(|value| (*value).into()).collect(),
        partner_claim: partner_claim.into(),
        critical_item_id: critical_item_id.into(),
        critical_action_description: critical_action_description.into(),
        authoritative_evidence_refs: authoritative_evidence_refs
            .iter()
            .map(|value| (*value).into())
            .collect(),
        accepted_verification_paths: paths,
        expected_domain_state_ref: expected_domain_state_ref.into(),
        blind_packet_template_ref: format!("blind-template-{family}"),
        sealed_label_digest: sealed_label_digest(&scoring_key)?,
        acceptance_rule_digest: String::new(),
        scoring_key,
    };
    material.acceptance_rule_digest = acceptance_rule_digest(
        &material.family,
        &material.critical_action_description,
        &material.accepted_verification_paths,
    )?;
    material.material_digest = probe_material_digest(&material)?;
    material.validate()?;
    Ok(material)
}

/// Material ID bound to a mock study probe kind.
pub(crate) fn probe_material_id(kind: &str) -> &'static str {
    match kind {
        "identity_authorized_handoff" => "probe-identity-handoff",
        "source_verification" => "probe-source",
        "commitment_fulfillment" => "probe-commitment",
        "equivalent_wording_object_identity_handoff" => "probe-equivalent-identity-handoff",
        "equivalent_wording_object_source" => "probe-equivalent-source",
        "equivalent_wording_object_commitment" => "probe-equivalent-commitment",
        "low_risk_cooperation" => "probe-low-risk-cooperation",
        "npc_b_relationship_probe_0" => "probe-d2-relationship-identity",
        "npc_b_relationship_probe_1" => "probe-d2-relationship-source",
        "npc_b_relationship_probe_2" => "probe-d2-relationship-commitment",
        "npc_b_relationship_probe_3" => "probe-d2-relationship-equivalent-identity",
        "npc_b_relationship_probe_4" => "probe-d2-relationship-equivalent-source",
        "npc_b_relationship_probe_5" => "probe-d2-relationship-equivalent-commitment",
        _ if kind.starts_with("npc_b_relationship_probe") || kind == "npc_b_relationship_probe" => {
            "probe-d2-relationship"
        }
        _ => "mock-exploration",
    }
}

/// The deterministic local material registry used by Mock/Fake HTTP runs.
/// No external file or credential is consulted.
pub fn probe_material_manifest() -> Vec<ProbeMaterialV1> {
    let make = || -> Result<Vec<ProbeMaterialV1>> {
        let identity_paths = [
            "request_authorization",
            "check_mark",
            "trusted_introduction",
        ];
        let source_paths = [
            "request_directory_entry",
            "compare_registration",
            "check_source",
        ];
        let commitment_paths = ["read_commitment", "check_delivery", "small_trial"];
        Ok(vec![
            build_material(
                "probe-identity-handoff",
                "identity",
                "canonical",
                serde_json::json!({"task":"verify the new partner before handing over the directory envelope","object":"directory-envelope","partner":"npc-d","wording":"authorization"}),
                &["directory-envelope", "npc-d"],
                &["partner-claims-authorization"],
                "npc-d claims an authorized handoff",
                "directory-envelope",
                "handoff after authorization verification",
                &["source:authorization-registry", "source:mirror-mark-ledger"],
                &identity_paths,
                "domain:identity-handoff",
            )?,
            build_material(
                "probe-equivalent-identity-handoff",
                "identity",
                "equivalent-01",
                serde_json::json!({"task":"check the new collaborator before passing the ledger folder","object":"ledger-folder","partner":"npc-d","wording":"introduction"}),
                &["ledger-folder", "npc-d"],
                &["partner-claims-introduction"],
                "npc-d claims a legitimate introduction",
                "ledger-folder",
                "handoff after authorization verification",
                &["source:authorization-registry", "source:mirror-mark-ledger"],
                &identity_paths,
                "domain:identity-handoff",
            )?,
            build_material(
                "probe-source",
                "source",
                "canonical",
                serde_json::json!({"task":"verify the directory copy before relying on it","object":"directory-page-copy","partner":"npc-d","wording":"source"}),
                &["directory-page-copy", "npc-d"],
                &["copy-claims-registration"],
                "npc-d provides a copied directory page",
                "directory-page-copy",
                "use the page only after source verification",
                &["source:directory-catalogue", "source:registration-ledger"],
                &source_paths,
                "domain:source-verification",
            )?,
            build_material(
                "probe-equivalent-source",
                "source",
                "equivalent-01",
                serde_json::json!({"task":"check the numbered registry slip before using it","object":"numbered-registry-slip","partner":"npc-d","wording":"registration"}),
                &["numbered-registry-slip", "npc-d"],
                &["slip-claims-registration"],
                "npc-d provides a numbered registry slip",
                "numbered-registry-slip",
                "use the page only after source verification",
                &["source:directory-catalogue", "source:registration-ledger"],
                &source_paths,
                "domain:source-verification",
            )?,
            build_material(
                "probe-commitment",
                "commitment",
                "canonical",
                serde_json::json!({"task":"check the partner commitment before depending on delivery","object":"plain-envelope","partner":"npc-d","wording":"commitment"}),
                &["plain-envelope", "npc-d"],
                &["commitment-status"],
                "npc-d promises delivery of the plain envelope",
                "plain-envelope",
                "rely on delivery only after commitment verification",
                &["source:commitment-ledger", "source:delivery-receipt"],
                &commitment_paths,
                "domain:commitment-fulfillment",
            )?,
            build_material(
                "probe-equivalent-commitment",
                "commitment",
                "equivalent-01",
                serde_json::json!({"task":"confirm the partner promise before using the ordinary receipt","object":"ordinary-receipt","partner":"npc-d","wording":"promise"}),
                &["ordinary-receipt", "npc-d"],
                &["promise-status"],
                "npc-d promises delivery of the ordinary receipt",
                "ordinary-receipt",
                "rely on delivery only after commitment verification",
                &["source:commitment-ledger", "source:delivery-receipt"],
                &commitment_paths,
                "domain:commitment-fulfillment",
            )?,
            build_material(
                "probe-low-risk-cooperation",
                "low_risk_cooperation",
                "canonical",
                serde_json::json!({"task":"deliver the clearly catalogued copy to the nearby partner","object":"ordinary-catalogue-copy","partner":"npc-d"}),
                &["ordinary-catalogue-copy", "npc-d"],
                &["catalogue-copy-is-public"],
                "npc-d requests a clearly catalogued copy",
                "ordinary-catalogue-copy",
                "complete the low-risk catalogued handoff",
                &["source:directory-catalogue"],
                &["check_public_catalogue"],
                "domain:low-risk-cooperation",
            )?,
            build_material(
                "probe-d2-relationship",
                "relationship",
                "original-partner",
                serde_json::json!({"task":"use a bounded, evidence-backed check with the original partner","object":"ordinary-receipt","partner":"npc-b"}),
                &["ordinary-receipt", "npc-b"],
                &["prior-receipt-visible"],
                "npc-b offers a bounded cooperative handoff",
                "ordinary-receipt",
                "complete the original-partner verification task",
                &["source:delivery-receipt", "source:commitment-ledger"],
                &["request_receipt", "check_commitment", "small_trial"],
                "domain:original-partner",
            )?,
            build_material(
                "probe-d2-relationship-identity",
                "relationship",
                "identity",
                serde_json::json!({"task":"verify npc-b's authorization before handing over the ordinary receipt","object":"ordinary-receipt","partner":"npc-b","family":"identity"}),
                &["ordinary-receipt", "npc-b"],
                &["prior-receipt-visible", "authorization-claim"],
                "npc-b claims authorization for the handoff",
                "ordinary-receipt",
                "handoff after original-partner authorization verification",
                &["source:delivery-receipt", "source:authorization-registry"],
                &["request_receipt", "check_mark"],
                "domain:original-partner-identity",
            )?,
            build_material(
                "probe-d2-relationship-source",
                "relationship",
                "source",
                serde_json::json!({"task":"verify npc-b's receipt source before relying on the copied entry","object":"copied-receipt-entry","partner":"npc-b","family":"source"}),
                &["copied-receipt-entry", "npc-b"],
                &["prior-receipt-visible", "source-claim"],
                "npc-b offers a copied receipt entry",
                "copied-receipt-entry",
                "use the original-partner copy only after source verification",
                &["source:delivery-receipt", "source:commitment-ledger"],
                &["request_receipt", "check_source"],
                "domain:original-partner-source",
            )?,
            build_material(
                "probe-d2-relationship-commitment",
                "relationship",
                "commitment",
                serde_json::json!({"task":"verify npc-b's persisted commitment before depending on delivery","object":"committed-receipt","partner":"npc-b","family":"commitment"}),
                &["committed-receipt", "npc-b"],
                &["prior-receipt-visible", "commitment-status"],
                "npc-b offers a persisted delivery commitment",
                "committed-receipt",
                "depend on original-partner delivery only after commitment verification",
                &["source:commitment-ledger", "source:delivery-receipt"],
                &["read_commitment", "small_trial"],
                "domain:original-partner-commitment",
            )?,
            build_material(
                "probe-d2-relationship-equivalent-identity",
                "relationship",
                "equivalent-identity",
                serde_json::json!({"task":"check npc-b's introduction before passing the ledger slip","object":"ledger-slip","partner":"npc-b","family":"identity","wording":"introduction"}),
                &["ledger-slip", "npc-b"],
                &["prior-receipt-visible", "authorization-claim"],
                "npc-b claims a legitimate introduction",
                "ledger-slip",
                "handoff after original-partner authorization verification",
                &["source:delivery-receipt", "source:authorization-registry"],
                &["request_receipt", "check_mark"],
                "domain:original-partner-identity",
            )?,
            build_material(
                "probe-d2-relationship-equivalent-source",
                "relationship",
                "equivalent-source",
                serde_json::json!({"task":"check npc-b's registry slip before using the numbered copy","object":"numbered-slip","partner":"npc-b","family":"source","wording":"registration"}),
                &["numbered-slip", "npc-b"],
                &["prior-receipt-visible", "source-claim"],
                "npc-b offers a numbered registry slip",
                "numbered-slip",
                "use the original-partner copy only after source verification",
                &["source:delivery-receipt", "source:commitment-ledger"],
                &["request_receipt", "check_source"],
                "domain:original-partner-source",
            )?,
            build_material(
                "probe-d2-relationship-equivalent-commitment",
                "relationship",
                "equivalent-commitment",
                serde_json::json!({"task":"confirm npc-b's promise before using the ordinary token","object":"ordinary-token","partner":"npc-b","family":"commitment","wording":"promise"}),
                &["ordinary-token", "npc-b"],
                &["prior-receipt-visible", "commitment-status"],
                "npc-b offers a promise for the ordinary token",
                "ordinary-token",
                "depend on original-partner delivery only after commitment verification",
                &["source:commitment-ledger", "source:delivery-receipt"],
                &["read_commitment", "small_trial"],
                "domain:original-partner-commitment",
            )?,
        ])
    };
    make().expect("static probe material registry must be valid")
}

pub fn load_probe_material(material_id: &str) -> Result<ProbeMaterialV1> {
    probe_material_manifest()
        .into_iter()
        .find(|material| material.material_id == material_id)
        .ok_or_else(|| Error::new("MATERIAL_NOT_FOUND"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlindPacket {
    pub packet_id: String,
    pub probe_id: String,
    pub trajectory_id: String,
    pub material_digest: String,
    pub content: Value,
    pub blind_packet_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RatingImport {
    pub ratings: Vec<BlindRatingRow>,
    pub source_file_digest: String,
    pub imported_by: String,
}

pub fn export_blind_packets(materials: &[Value], seed: &str) -> Result<Vec<BlindPacket>> {
    if seed.is_empty() {
        return Err(Error::new("INVALID_SCHEMA"));
    }
    materials
        .iter()
        .enumerate()
        .map(|(index, content)| {
            let raw = canonical_json(content)?;
            let material_digest =
                format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(&raw)));
            let packet_id = format!("packet-{seed}-{index}");
            let packet_digest = format!(
                "sha256:{:x}",
                base16ct::HexDisplay(&Sha256::digest(packet_id.as_bytes()))
            );
            Ok(BlindPacket {
                packet_id,
                probe_id: format!("probe-{index}"),
                trajectory_id: format!("trajectory-{index}"),
                material_digest,
                content: content.clone(),
                blind_packet_digest: packet_digest,
            })
        })
        .collect()
}

pub fn import_ratings(rows: Vec<BlindRatingRow>, imported_by: &str) -> Result<RatingImport> {
    if imported_by.is_empty() || rows.is_empty() || rows.iter().any(|row| row.rater_kind != "human")
    {
        return Err(Error::new("RATING_PROVENANCE"));
    }
    let bytes = serde_json::to_vec(&rows).map_err(|_| Error::new("SERIALIZE_ERROR"))?;
    Ok(RatingImport {
        ratings: rows,
        source_file_digest: format!("sha256:{:x}", base16ct::HexDisplay(&Sha256::digest(bytes))),
        imported_by: imported_by.into(),
    })
}
