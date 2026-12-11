//! Divergence witnesses establish identity through object keys or declared
//! canon keys, never by assumption (norn#79, norn#63 ).

use std::collections::BTreeMap;

use norn_checker::consistency::{
    CanonKey, ChaseBudget, ChaseError, Divergence, MappedObservation, WitnessIdentity,
    find_divergences,
};

fn observed(key: &str, values: &[(&str, &str)]) -> MappedObservation {
    MappedObservation {
        object_type: "shop.Order".to_owned(),
        key: key.to_owned(),
        values: values
            .iter()
            .map(|(property, value)| ((*property).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn canon(key: &str, property: &str) -> CanonKey {
    CanonKey {
        type_name: "shop.Order".to_owned(),
        key: key.to_owned(),
        properties: vec![property.to_owned()],
    }
}

fn shared(key: &str) -> WitnessIdentity {
    WitnessIdentity::SharedKey("shop.Order".to_owned(), key.to_owned())
}

fn order(key: &str, number: &str, total: &str) -> MappedObservation {
    observed(key, &[("orderNumber", number), ("total", total)])
}

/// ERP `SO-1` and storefront `1001` are one order only through its number.
fn erp_and_storefront() -> Vec<MappedObservation> {
    vec![
        order("erp:SO-1", "\"SO-1001\"", "114"),
        order("shopify:1001", "\"SO-1001\"", "100"),
        order("shopify:1002", "\"SO-1002\"", "50"),
    ]
}

#[test]
fn a_shared_canon_key_establishes_identity_and_the_divergence() {
    let keys = [canon("by_number", "orderNumber")];
    let found = find_divergences(&erp_and_storefront(), &keys, ChaseBudget::default()).unwrap();
    assert_eq!(
        found,
        [Divergence {
            type_name: "shop.Order".to_owned(),
            property: "total".to_owned(),
            identity: shared("by_number"),
            left: (0, "114".to_owned()),
            right: (1, "100".to_owned()),
        }]
    );
}

#[test]
fn unlinked_objects_and_agreeing_observations_report_no_divergence() {
    let agreeing = vec![
        order("erp:SO-1", "\"SO-1001\"", "114"),
        order("shopify:1001", "\"SO-1001\"", "114"),
    ];
    for (observations, keys) in [
        (erp_and_storefront(), vec![]),
        (agreeing, vec![canon("by_number", "orderNumber")]),
    ] {
        let found = find_divergences(&observations, &keys, ChaseBudget::default()).unwrap();
        assert_eq!(found, [], "{found:?}");
    }
}

#[test]
fn an_exhausted_budget_is_a_refusal() {
    let budget = ChaseBudget {
        max_steps: 2,
        ..ChaseBudget::default()
    };
    let keys = [canon("by_number", "orderNumber")];
    assert!(find_divergences(&erp_and_storefront(), &keys, budget).is_err());
}

#[test]
fn identity_through_a_chain_of_records_fails_closed() {
    let observations = [
        observed("a", &[("email", "\"e\""), ("total", "1")]),
        observed("b", &[("email", "\"e\""), ("phone", "\"p\"")]),
        observed("c", &[("phone", "\"p\""), ("total", "2")]),
    ];
    let keys = [canon("by_email", "email"), canon("by_phone", "phone")];
    assert!(matches!(
        find_divergences(&observations, &keys, ChaseBudget::default()),
        Err(ChaseError::Internal(_))
    ));
}

#[test]
fn the_same_object_key_is_identity_and_attributes_each_record() {
    for observations in [
        vec![
            observed("SO-9", &[("status", "\"invoiced\"")]),
            observed("SO-9", &[("status", "\"draft\"")]),
            observed("SO-9", &[("status", "\"cancelled\"")]),
            observed("SO-8", &[("status", "\"draft\"")]),
        ],
        vec![
            observed("SO-7", &[("total", "1")]),
            observed("SO-7", &[("total", "2")]),
            observed("SO-7", &[("total", "2")]),
        ],
    ] {
        let found = find_divergences(&observations, &[], ChaseBudget::default()).unwrap();
        let pairs: Vec<_> = found
            .iter()
            .map(|d| (d.identity.clone(), d.left.0, d.right.0))
            .collect();
        let same = WitnessIdentity::SameObjectKey;
        assert_eq!(pairs, [(same.clone(), 0, 1), (same, 0, 2)]);
    }
}

#[test]
fn a_canon_key_pair_ignores_identical_third_facts_and_observation_order() {
    let keys = [canon("by_email", "email")];
    let without_email = observed("a", &[("total", "1")]);
    let with_email = observed("a", &[("email", "\"e\""), ("total", "1")]);
    let linked = observed("c", &[("email", "\"e\""), ("total", "2")]);
    let duplicate_email = observed("a", &[("email", "\"e\"")]);
    let linked_b = observed("b", &[("email", "\"e\""), ("total", "2")]);
    for (observations, expected) in [
        ([duplicate_email, with_email.clone(), linked_b], (1, 2)),
        (
            [without_email.clone(), with_email.clone(), linked.clone()],
            (1, 2),
        ),
        ([with_email, without_email, linked], (0, 2)),
    ] {
        let found = find_divergences(&observations, &keys, ChaseBudget::default()).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].left.0, found[0].right.0), expected);
        assert_eq!(found[0].identity, shared("by_email"));
    }
}
