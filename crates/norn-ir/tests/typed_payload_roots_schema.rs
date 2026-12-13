#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use norn_ir::{ArtifactKind, ArtifactPayload};

#[test]
fn defined_concept_kind_roundtrips_exact_identity_version_and_bounds() {
    use hegel::generators as gs;
    crate::assert_hegel(256, |tc| {
        let id = tc.draw(gs::from_regex("[A-Za-z][A-Za-z0-9_]{0,31}"));
        let part = || tc.draw(gs::integers::<u8>().max_value(9));
        let version = (part(), part(), part());
        let fixtures: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/ir/defined-concept-test-programs.json"
        ))
        .expect("programs");
        let root = serde_json::json!({
            "id":format!("test.{id}"), "version":format!("{}.{}.{}", version.0, version.1, version.2),
            "base":{"artifactId":"test.Item.entity","version":"1.0.0","member":{"kind":"type","typeName":"test.Item"}},
            "predicate": fixtures["programs"]["amount-gt-100"], "dependencies":[],
            "bounds":norn_ir::ResourceLimitProfile::norn_limits_v1()
        });
        let payload = ArtifactPayload::from_kind_json(
            &ArtifactKind::DefinedConcept,
            serde_json::from_value(root.clone()).expect("IR JSON"),
        )
        .expect("payload");
        assert_eq!(payload.kind(), ArtifactKind::DefinedConcept);
        let canonical =
            norn_canonical::canonical_json_of(&payload.to_json_value()).expect("canonical wire");
        assert_eq!(
            &canonical,
            &norn_canonical::canonical_json_of(&root).expect("canonical declaration")
        );
        let decoded: norn_ir::DefinedConceptRoot =
            serde_json::from_slice(&canonical).expect("typed canonical root");
        let mut legacy = root;
        legacy["predicate"] = serde_json::json!("self.amount > 100");
        assert!(serde_json::from_value::<norn_ir::DefinedConceptRoot>(legacy).is_err());
        assert_eq!(
            decoded.bounds,
            norn_ir::ResourceLimitProfile::norn_limits_v1()
        );
    });
}
