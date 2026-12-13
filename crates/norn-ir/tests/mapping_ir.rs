#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! `MappingIR`: the published JSON Schema is checked in
//! and current, the `ERPNext` fixture decodes and round-trips, and malformed
//! documents (`tests/fixtures/mapping/invalid/validation.invalid_document.*`)
//! fail to decode; the other invalid fixtures are `norn-checker` findings.

use std::{fs, path::Path};

use hegel::generators as gs;
use norn_ir::mapping::{MappingIr, mapping_ir_schema};

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mapping")
}

fn read_json(path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("{} should be readable: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} should be JSON: {error}", path.display()))
}

#[test]
fn mapping_ir_schema_is_checked_in_and_current() {
    super::support::assert_oracle(
        [("mapping_ir.schema.json", mapping_ir_schema())],
        "mapping_ir::",
    );
}

#[test]
fn malformed_documents_fail_to_decode() {
    let mut seen = 0_u32;
    crate::check_property(
        fs::read_dir(fixture_dir().join("invalid")).expect("fixtures should be listable"),
        |entry| {
            let path = entry.expect("entry should be readable").path();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .expect("fixture names are UTF-8")
                .to_owned();
            let decoded = serde_json::from_value::<MappingIr>(read_json(&path));
            if name.starts_with("validation.invalid_document.") {
                assert!(decoded.is_err(), "{name} should fail to decode");
                seen = seen.saturating_add(1);
            } else {
                assert!(
                    decoded.is_ok(),
                    "{name} should decode (its finding is the checker's): {decoded:?}"
                );
            }
        },
    );
    assert!(seen >= 2, "every malformed-document fixture was exercised");
}

/// One mapped source with an explicit endpoint and an observed nullable-role clear.
fn link_record() -> norn_ir::mapping::MappedRecord {
    use norn_ir::mapping::{ActionInvocation, LinkPatch, MappedRecord};
    use norn_ir::{LinkId, ObjectTypeName};
    let provenance: norn_ir::InstanceProvenance = serde_json::from_value(serde_json::json!({
        "source":{"system":"synthetic-a","record":"rows/one"},
        "mappingVersion":"synthetic.mapping@1", "sourceFields":["target"],
        "transform":"row.target", "recordedAt":"2026-11-03T00:00:00Z"
    }))
    .expect("provenance");
    MappedRecord {
        map: "row".into(),
        object_type: ObjectTypeName("test.Source".into()),
        key: "one".into(),
        invocations: vec![ActionInvocation {
            action_id: "observe".into(),
            input: std::collections::BTreeMap::new(),
        }],
        lifecycle_snapshots: vec![],
        links: vec![LinkPatch {
            object_type: ObjectTypeName("test.Source".into()),
            key: "one".into(),
            link: LinkId("target".into()),
            target_type: ObjectTypeName("test.Target".into()),
            target_key: "two".into(),
            provenance: provenance.clone(),
        }],
        cleared_links: vec![LinkId("optional".into())],
        field_patches: std::collections::BTreeMap::new(),
        property_provenance: std::collections::BTreeMap::new(),
        provenance,
    }
}

#[test]
fn obs_link_identity_retains_explicit_targets_and_nullable_clears() {
    crate::assert_hegel(64, |tc| {
        let other_source = tc.draw(gs::from_regex("synthetic-[b-z][a-z0-9]{0,6}"));
        let record = link_record();
        let claims = record.link_claims("mapping-bundle:first", "synthetic");
        assert_eq!(claims.len(), 2);
        let target = claims
            .iter()
            .find(|c| c.role.as_str() == "target")
            .expect("target");
        assert_eq!(
            target.target.as_ref().expect("explicit endpoint").key,
            "two"
        );
        assert_eq!(
            target.provenance,
            record.links.first().expect("patch").provenance
        );
        let clear = claims
            .iter()
            .find(|c| c.role.as_str() == "optional")
            .expect("clear");
        assert!(clear.target.is_none());
        let values = clear.values().expect("registry projection");
        assert!(values.get("target_type").expect("target type").is_null());
        assert!(values.get("target_key").expect("target key").is_null());
        let evidence = values
            .get("evidence")
            .and_then(norn_ir::RuntimeValue::as_str)
            .expect("preimage");
        assert_eq!(
            evidence.as_bytes(),
            norn_canonical::canonical_json_exact_of(clear)
                .expect("exact canonical preimage")
                .as_slice()
        );
        let projected: norn_ir::mapping::ObservedLinkClaim =
            serde_json::from_str(evidence).expect("typed preimage");
        assert_eq!(&projected, clear);
        assert_eq!(clear.provenance.transform.as_deref(), Some("row.optional"));
        assert_ne!(target.id().expect("id"), clear.id().expect("id"));
        let mut changed = target.clone();
        changed.provenance.source.system = other_source;
        assert_ne!(
            target.id().expect("id"),
            changed.id().expect("other source")
        );
        changed = target.clone();
        changed.provenance.mapping_version.0 = "synthetic.mapping@2".into();
        assert_ne!(
            target.id().expect("id"),
            changed.id().expect("other mapping pin")
        );
        changed = target.clone();
        changed.observation_id = "mapping-bundle:second".into();
        assert_ne!(
            target.id().expect("id"),
            changed.id().expect("other observation")
        );
        let encoded = serde_json::to_value(target).expect("encode");
        assert_eq!(
            serde_json::from_value::<norn_ir::mapping::ObservedLinkClaim>(encoded).expect("decode"),
            *target
        );
    });
}

#[test]
fn obs_link_claim_ids_are_order_and_redelivery_independent() {
    use std::collections::BTreeSet;
    crate::assert_hegel(256, |tc| {
        let targets = tc.draw(
            gs::vecs(gs::from_regex("[a-z]{1,12}"))
                .min_size(1)
                .max_size(19),
        );
        let repeats = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
        let mut record = link_record();
        let template = record.links.first().expect("patch").clone();
        record.links = targets
            .into_iter()
            .map(|key| {
                let mut patch = template.clone();
                patch.target_key = key;
                patch
            })
            .collect();
        let expected: BTreeSet<_> = record
            .link_claims("observation", "synthetic")
            .iter()
            .map(|c| c.id().expect("id"))
            .collect();
        record.links.reverse();
        let repeated: BTreeSet<_> = (0..repeats)
            .flat_map(|_| record.link_claims("observation", "synthetic"))
            .map(|c| c.id().expect("id"))
            .collect();
        assert_eq!(expected, repeated);
    });
}

#[test]
fn obs_link_contribution_identity_survives_retarget_clear_and_version_changes() {
    crate::assert_hegel(256, |tc| {
        let version = tc.draw(gs::integers::<u16>().min_value(1).max_value(999));
        let target = tc.draw(gs::from_regex("[a-z]{1,12}"));
        let clear = tc.draw(gs::booleans());
        let mut old = link_record()
            .link_claims("old occurrence", "synthetic")
            .remove(0);
        old.provenance.mapping_version.0 = format!("test.mapping@{version}");
        let mut new = old.clone();
        new.observation_id = "new occurrence".into();
        new.provenance.mapping_version.0 =
            format!("test.mapping@{}", version.checked_add(1).expect("version"));
        new.target = (!clear).then(|| norn_ir::mapping::ObservedLinkTarget {
            object_type: norn_ir::ObjectTypeName("test.Target".into()),
            key: target,
        });
        assert_eq!(
            old.contribution_id().expect("old"),
            new.contribution_id().expect("new")
        );
        assert_ne!(old.id().expect("old"), new.id().expect("new"));
        new.source_scope.push_str("_different");
        assert_ne!(
            old.contribution_id().expect("old"),
            new.contribution_id().expect("other capture namespace")
        );
        new.source_scope = old.source_scope.clone();
        new.provenance.source.system.push_str("_different");
        assert_ne!(
            old.contribution_id().expect("old"),
            new.contribution_id().expect("other source")
        );
    });
}
