#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! Golden round-trip for every checked-in `ArtifactEnvelope` fixture.
//!
//! Each fixture must decode into the closed `ArtifactPayload` root selected by
//! its `kind`, re-encode to the same canonical JSON (`norn-canonical` Norn1
//! hash unchanged), and retain the exact `serde_json::to_vec(artifact)` bytes
//! used for definition hashes. Integral metadata now emits integer tokens.
//! The SKU v2 fixture also pins its typed computed program.

use norn_canonical::HashProfile;
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use sha2::{Digest, Sha256};

struct Fixture {
    name: &'static str,
    source: String,
    kind: ArtifactKind,
    /// Norn1 canonical JSON hash of the source fixture.
    canonical_hash: &'static str,
    /// SHA-256 of `serde_json::to_vec(&envelope)` for the current typed wire format.
    raw_sha256: &'static str,
}

fn fixtures() -> Vec<Fixture> {
    let conformance: serde_json::Value = serde_json::from_str(include_str!(
        "../../../verification/archive/rules-dmn-v1/fixtures/conformance.json"
    ))
    .expect("rule conformance fixture should decode");
    let rule_artifact = serde_json::to_string(
        conformance
            .get("artifact")
            .expect("rule conformance fixture should contain an artifact"),
    )
    .expect("nested rule artifact should encode");

    vec![
        Fixture {
            name: "fixtures/ir/retail-inventory.connector.json",
            source: include_str!("../../../fixtures/ir/retail-inventory.connector.json").into(),
            kind: ArtifactKind::Connector,
            canonical_hash: "b1a8fa96a78bf57965f7ca1c781f288576a6f94c6de28897f7f634f23c92d385",
            raw_sha256: "5c437c145523f7c7b001aa128c2603b8d12622c8b29a63f969c750b2af3a537a",
        },
        Fixture {
            name: "fixtures/ir/retail-replenishment.widget.json",
            source: include_str!("../../../fixtures/ir/retail-replenishment.widget.json").into(),
            kind: ArtifactKind::Widget,
            canonical_hash: "2c540e4263a1ce3348dd4c6e9de1377b55ed3a992045412a26e7f3057464d092",
            raw_sha256: "021e7fd928650433149762a9ad487ad4f2259e7c52b7cf5ad71b1ff84d2c813e",
        },
        Fixture {
            name: "fixtures/ir/retail-sku.entity.json",
            source: include_str!("../../../fixtures/ir/retail-sku.entity.json").into(),
            kind: ArtifactKind::Entity,
            canonical_hash: "65d8dc7acc7c1f2c22b10527551a1dee79ed170a70c2cbeb42375bf9ee61d612",
            raw_sha256: "df8b153b0dcbcaa9cd690f22b84691be9aece2d83d1296bcf8a404df187f58f5",
        },
        Fixture {
            name: "fixtures/ir/retail-sku-v2.entity.json",
            source: include_str!("../../../fixtures/ir/retail-sku-v2.entity.json").into(),
            kind: ArtifactKind::Entity,
            canonical_hash: "822ebc201d170716422002625588cfd8d82e14d84061c04831017c7b84dd9556",
            raw_sha256: "3c0a934bcf67957a6fdbb211dabe8dbd8c265837fb3d4f6cb480cd36b05ec4cd",
        },
        Fixture {
            name: "fixtures/ir/retail-sku-supplier.relation.json",
            source: include_str!("../../../fixtures/ir/retail-sku-supplier.relation.json").into(),
            kind: ArtifactKind::Relation,
            canonical_hash: "1d5efb861aba212fcbd426e8f3f1e64548ecd6100ae4eff3a4ee3cc4eee4fbe4",
            raw_sha256: "77f6f8e9a58f76ec4ccaba651a246b900ae54c209f2a3c6f4597ab241a4fe0fb",
        },
        Fixture {
            name: "verification/ontology/packs/company-commerce-v0/pack.json",
            source: include_str!(
                "../../../verification/ontology/packs/company-commerce-v0/pack.json"
            )
            .into(),
            kind: ArtifactKind::BusinessPack,
            canonical_hash: "ac62a2d1cd4e3eea1e3f1132d91be9cc587aa714510c2558f2a4ff8929ded202",
            raw_sha256: "9a6d080b78efb01d865d81b9a1396585f19b808a0acbf23a2092e60f5a9c774c",
        },
        Fixture {
            name: "verification/ontology/packs/quantity-units-v0/pack.json",
            source: include_str!(
                "../../../verification/ontology/packs/quantity-units-v0/pack.json"
            )
            .into(),
            kind: ArtifactKind::BusinessPack,
            canonical_hash: "264c2007efbc6b81feeb55688456b81be7701c1a8771fc0709dc5c339af382aa",
            raw_sha256: "432c879d0d6bd69db783dd3d47af9473d7ebac68a35af14f958ea2c64fab1985",
        },
        Fixture {
            name: "verification/archive/rules-dmn-v1/fixtures/conformance.json#artifact",
            source: rule_artifact,
            kind: ArtifactKind::Rule,
            canonical_hash: "524b3f6aa2a26011d6d84f7964abf2df06c9c2436e97f1aa52734b34d922a2bc",
            raw_sha256: "2604d7652824296331a973db13eae72d12e9834e3afa9aa1feeafec6ac9c6682",
        },
    ]
}

#[test]
fn every_envelope_fixture_roundtrips_with_pinned_hashes() {
    crate::check_property(fixtures(), |fixture| {
        let envelope: ArtifactEnvelope = serde_json::from_str(&fixture.source)
            .unwrap_or_else(|error| panic!("{} should deserialize: {error}", fixture.name));
        assert_eq!(envelope.kind(), fixture.kind, "{} kind", fixture.name);
        assert_eq!(
            envelope.payload.kind(),
            fixture.kind,
            "{} payload root",
            fixture.name
        );

        let reserialized = serde_json::to_vec(&envelope)
            .unwrap_or_else(|error| panic!("{} should serialize: {error}", fixture.name));
        let source_hash = HashProfile::Norn1
            .hash_json(fixture.source.as_bytes())
            .expect("source fixture should canonicalize");
        let reserialized_hash = HashProfile::Norn1
            .hash_json(&reserialized)
            .expect("reserialized fixture should canonicalize");
        let raw_sha256 = format!("{:x}", Sha256::digest(&reserialized));

        assert_eq!(
            reserialized_hash, source_hash,
            "{} canonical JSON changed after round-trip",
            fixture.name
        );
        assert_eq!(
            source_hash, fixture.canonical_hash,
            "{} canonical hash drifted",
            fixture.name
        );
        assert_eq!(
            raw_sha256, fixture.raw_sha256,
            "{} raw serde_json bytes drifted",
            fixture.name
        );

        let again: ArtifactEnvelope = serde_json::from_slice(&reserialized)
            .unwrap_or_else(|error| panic!("{} should re-deserialize: {error}", fixture.name));
        assert_eq!(again, envelope, "{} typed round-trip", fixture.name);
    });
}
