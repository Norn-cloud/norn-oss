use super::{Disclosure, RowEvidence, RowIdentity, RowValues, bind_row};
use std::collections::BTreeMap;

fn identity(id: &str) -> RowIdentity {
    RowIdentity {
        object_type: "Contact".to_owned(),
        id: id.to_owned(),
        scope: "org/dev".to_owned(),
    }
}

fn evidence(id: &str, version: u64) -> RowEvidence<BTreeMap<String, Vec<String>>> {
    RowEvidence {
        object_type: "Contact".to_owned(),
        id: id.to_owned(),
        scope: "org/dev".to_owned(),
        version,
        held: false,
        occurrence: true,
        markings: Some(BTreeMap::from([(
            "email".to_owned(),
            vec!["pii".to_owned()],
        )])),
    }
}

#[test]
fn row_binding_rejects_mixed_keys_and_preserves_matching_payloads() {
    let payload = |version, value: &str| RowValues {
        version,
        values: value.to_owned(),
    };
    let mismatch = |identity: RowIdentity, payload: RowValues<String>, evidence: RowEvidence<_>| {
        bind_row(true, identity, payload, evidence).is_none()
    };

    assert!(mismatch(identity("a"), payload(7, "a"), evidence("b", 7)));
    assert!(mismatch(identity("a"), payload(7, "a"), evidence("a", 8)));

    let wrong_type = RowEvidence {
        object_type: "Invoice".to_owned(),
        ..evidence("a", 7)
    };
    assert!(mismatch(identity("a"), payload(7, "a"), wrong_type));

    let wrong_scope = RowEvidence {
        scope: "other/dev".to_owned(),
        ..evidence("a", 7)
    };
    assert!(mismatch(identity("a"), payload(7, "a"), wrong_scope));

    let wrong_payload_revision = RowValues {
        version: 6,
        values: "a".to_owned(),
    };
    assert!(mismatch(
        identity("a"),
        wrong_payload_revision,
        evidence("a", 7)
    ));
    assert!(bind_row(true, identity("a"), payload(0, "a"), evidence("a", 0)).is_none());

    let rows = super::disclose_matching_rows(
        vec![
            (true, identity("a"), payload(7, "value-a")),
            (false, identity("b"), payload(7, "secret-b")),
        ],
        vec![evidence("a", 7), evidence("b", 7)],
    );
    assert!(matches!(rows.as_deref(),
        Some([Disclosure::Projected(a, data, markings), Disclosure::Withheld(b)])
            if a.id == "a" && data.values == "value-a" && data.version == 7
                && markings.contains_key("email") && b.id == "b"));
    for facts in [
        vec![evidence("b", 7), evidence("a", 7)],
        vec![evidence("a", 7)],
    ] {
        assert!(
            super::disclose_matching_rows(
                vec![
                    (true, identity("a"), payload(7, "value-a")),
                    (false, identity("b"), payload(7, "secret-b")),
                ],
                facts,
            )
            .is_none()
        );
    }
}
