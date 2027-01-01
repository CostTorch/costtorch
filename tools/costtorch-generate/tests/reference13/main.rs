//! CostTorch validation of generated FOCUS 1.3 reference artifacts.

use costtorch_ingest::focus13::invoice_evidence::{ArtifactEncoding, EvidenceArtifact};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod reference13;
mod reference13_catalog;
mod reference13_charges;
mod reference13_contracts;
mod reference13_entity;
mod reference13_presentations;

fn original(name: &str, raw: &[u8]) -> EvidenceArtifact {
    EvidenceArtifact::from_bytes(
        name.to_owned(),
        ArtifactEncoding::Csv,
        raw,
        &hex::encode(Sha256::digest(raw)),
    )
    .unwrap()
}

// Keep the evidence bound to the edited CSV so validation reaches the semantic rules.
fn rebind_usage(raw: &[u8], sidecar: &mut Value) -> EvidenceArtifact {
    let artifact = original("cost_and_usage.csv", raw);
    let hash = &artifact.identity().sha256;
    sidecar["instances"][0]["artifact"]["sha256"] = json!(hash);
    for charge in sidecar["charges"].as_array_mut().unwrap() {
        charge["location"]["artifact"]["sha256"] = json!(hash);
    }
    artifact
}
