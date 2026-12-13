#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use norn_canonical::HashProfile;
use norn_ir::{ArtifactEnvelope, ArtifactKind as K};
use sha2::{Digest, Sha256};

type Fixture = (&'static str, String, K, &'static str, &'static str);

fn fixtures() -> Vec<Fixture> {
    let raw = include_str!("../../../verification/archive/rules-dmn-v1/fixtures/conformance.json");
    let conf: serde_json::Value = serde_json::from_str(raw).expect("conformance");
    let rule = serde_json::to_string(conf.get("artifact").expect("artifact")).expect("encode");
    vec![
        (
            "retail-inventory.connector",
            include_str!("../../../fixtures/ir/retail-inventory.connector.json").into(),
            K::Connector,
            "b1a8fa96a78bf57965f7ca1c781f288576a6f94c6de28897f7f634f23c92d385",
            "5c437c145523f7c7b001aa128c2603b8d12622c8b29a63f969c750b2af3a537a",
        ),
        (
            "retail-replenishment.widget",
            include_str!("../../../fixtures/ir/retail-replenishment.widget.json").into(),
            K::Widget,
            "2c540e4263a1ce3348dd4c6e9de1377b55ed3a992045412a26e7f3057464d092",
            "021e7fd928650433149762a9ad487ad4f2259e7c52b7cf5ad71b1ff84d2c813e",
        ),
        (
            "retail-sku.entity",
            include_str!("../../../fixtures/ir/retail-sku.entity.json").into(),
            K::Entity,
            "65d8dc7acc7c1f2c22b10527551a1dee79ed170a70c2cbeb42375bf9ee61d612",
            "df8b153b0dcbcaa9cd690f22b84691be9aece2d83d1296bcf8a404df187f58f5",
        ),
        (
            "retail-sku-v2.entity",
            include_str!("../../../fixtures/ir/retail-sku-v2.entity.json").into(),
            K::Entity,
            "822ebc201d170716422002625588cfd8d82e14d84061c04831017c7b84dd9556",
            "3c0a934bcf67957a6fdbb211dabe8dbd8c265837fb3d4f6cb480cd36b05ec4cd",
        ),
        (
            "retail-sku-supplier.relation",
            include_str!("../../../fixtures/ir/retail-sku-supplier.relation.json").into(),
            K::Relation,
            "1d5efb861aba212fcbd426e8f3f1e64548ecd6100ae4eff3a4ee3cc4eee4fbe4",
            "77f6f8e9a58f76ec4ccaba651a246b900ae54c209f2a3c6f4597ab241a4fe0fb",
        ),
        (
            "company-commerce-v0/pack",
            include_str!("../../../verification/ontology/packs/company-commerce-v0/pack.json")
                .into(),
            K::BusinessPack,
            "ac62a2d1cd4e3eea1e3f1132d91be9cc587aa714510c2558f2a4ff8929ded202",
            "9a6d080b78efb01d865d81b9a1396585f19b808a0acbf23a2092e60f5a9c774c",
        ),
        (
            "quantity-units-v0/pack",
            include_str!("../../../verification/ontology/packs/quantity-units-v0/pack.json").into(),
            K::BusinessPack,
            "264c2007efbc6b81feeb55688456b81be7701c1a8771fc0709dc5c339af382aa",
            "432c879d0d6bd69db783dd3d47af9473d7ebac68a35af14f958ea2c64fab1985",
        ),
        (
            "conformance#artifact",
            rule,
            K::Rule,
            "524b3f6aa2a26011d6d84f7964abf2df06c9c2436e97f1aa52734b34d922a2bc",
            "2604d7652824296331a973db13eae72d12e9834e3afa9aa1feeafec6ac9c6682",
        ),
    ]
}

#[test]
fn every_envelope_fixture_roundtrips_with_pinned_hashes() {
    use hegel::generators as gs;
    let fixtures = fixtures();
    let last = u8::try_from(fixtures.len().saturating_sub(1)).expect("few");
    crate::assert_hegel(64, |tc| {
        let (name, orig, kind, canon, raw_sha) =
            &fixtures[usize::from(tc.draw(gs::integers::<u8>().max_value(last)))];
        let gaps = tc.draw(
            gs::vecs(gs::from_regex("[ \t\n\r]{1,3}").fullmatch(true))
                .min_size(1)
                .max_size(8),
        );
        let source = super::support::respaced_json(orig, &gaps);
        let env: ArtifactEnvelope =
            serde_json::from_str(&source).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((env.kind(), env.payload.kind()), (*kind, *kind), "{name}");
        let reserialized = serde_json::to_vec(&env).expect("serialize");
        let h_src = HashProfile::Norn1.hash_json(source.as_bytes()).expect("h");
        let h_re = HashProfile::Norn1.hash_json(&reserialized).expect("h");
        let raw_out = format!("{:x}", Sha256::digest(&reserialized));
        assert_eq!(
            (h_re.as_str(), h_src.as_str(), raw_out.as_str()),
            (*canon, *canon, *raw_sha),
            "{name}"
        );
        assert_ne!(
            Sha256::digest(source.as_bytes()),
            Sha256::digest(orig.as_bytes()),
            "{name}"
        );
        let again: ArtifactEnvelope = serde_json::from_slice(&reserialized).expect("again");
        assert_eq!(again, env, "{name}");
    });
}
