#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use std::{fs, path::Path};

use hegel::generators as gs;
use norn_ir::mapping::MappingIr;

#[test]
fn malformed_documents_fail_to_decode() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mapping/erpnext.mapping.json");
    let document: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).expect("fixture")).expect("JSON");
    assert!(serde_json::from_value::<MappingIr>(document.clone()).is_ok());
    crate::assert_hegel(64, |tc| {
        let index = usize::from(tc.draw(gs::integers::<u8>().max_value(1)));
        let member = tc.draw(gs::from_regex("nestedIn|x[A-Z][a-z]{0,10}"));
        let value = tc
            .draw(gs::optional(gs::integers::<i64>()))
            .map_or(serde_json::Value::Null, serde_json::Value::from);
        let mut source = document.clone();
        source["maps"][index]["source"][member.as_str()] = value.clone();
        assert!(serde_json::from_value::<MappingIr>(source).is_err());
        let mut map = document.clone();
        map["maps"][index][member.as_str()] = value;
        assert!(serde_json::from_value::<MappingIr>(map).is_err());
    });
}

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
        let pin = tc.draw(gs::integers::<u16>().min_value(2));
        let occurrence = tc.draw(gs::from_regex("[a-z]{1,8}"));
        tc.assume(occurrence != "first");
        let (mut source, mut mapping, mut observed) =
            (target.clone(), target.clone(), target.clone());
        source.provenance.source.system = other_source;
        mapping.provenance.mapping_version.0 = format!("synthetic.mapping@{pin}");
        observed.observation_id = format!("mapping-bundle:{occurrence}");
        for changed in [source, mapping, observed] {
            assert_ne!(target.id().expect("id"), changed.id().expect("changed"));
        }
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
