#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! Technical lineage: "why is order on hold?" is a
//! traversal over ledger commits, observation provenance, and ordinary
//! technical-view links that returns the causal chain with stable ids; and
//! one artifact set projects to distinct business and technical views.

use norn_ir::{
    FactRef, InstanceProvenance, LineageInput, MappingVersion, ObjectTypeName, ProvenancedInstance,
    SourceRecordRef, UtcTimestamp,
};
use norn_projections::{LineageError, explain, explain_latest};

const ORDER_ON_HOLD: &str =
    include_str!("../../../fixtures/lineage/order-1001-on-hold.lineage.json");
const TECHNICAL: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/technical-view.object-types.json");
const BUSINESS: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/business.object-types.json");

fn input() -> LineageInput {
    serde_json::from_str(ORDER_ON_HOLD).expect("lineage fixture decodes")
}

fn order() -> ObjectTypeName {
    ObjectTypeName("commerce.SalesOrder".to_owned())
}

#[test]
fn lineage_is_deterministic_under_input_order() {
    let forward = input();
    let mut reversed = forward.clone();
    reversed.commits.reverse();
    reversed.observations.reverse();
    reversed.objects.reverse();
    let fact = FactRef::new("commerce.SalesOrder", "1001", 2);
    assert_eq!(
        explain(&forward, &fact).expect("ok"),
        explain(&reversed, &fact).expect("ok")
    );
}

#[test]
fn lineage_follows_stored_instance_provenance() {
    let mut input = input();
    let fact = FactRef::new("crm.CreditExposure", "C-77", 1);
    input.instances.push(ProvenancedInstance {
        fact: fact.clone(),
        provenance: vec![InstanceProvenance {
            source: SourceRecordRef::new("ERPNext", "Customer/CUST-77"),
            mapping_version: MappingVersion("erpnext.customer@2".into()),
            transform: None,
            observed_at: None,
            recorded_at: UtcTimestamp("2026-09-30T08:00:02Z".into()),
            source_fields: Vec::new(),
            markings: Vec::new(),
            upstream: vec![FactRef::new("crm.Customer", "C-77", 1)],
        }],
    });
    let chain = explain(&input, &fact).expect("stored provenance");
    let causes: Vec<_> = chain
        .causes("fact:crm.CreditExposure/C-77@v1")
        .map(|e| (e.to.as_str(), e.kind.name()))
        .collect();
    assert_eq!(
        causes,
        [
            ("source:ERPNext/Customer/CUST-77", "observedFrom"),
            ("object:technical.Mapping/erpnext.customer@2", "mappedBy"),
            ("fact:crm.Customer/C-77@v1", "derivedFrom")
        ]
    );
    assert!(chain.node("commit:main/1").is_some());
}

#[test]
fn lineage_refuses_unknown_and_ambiguous_input() {
    let inp = input();
    let fact2 = FactRef::new("commerce.SalesOrder", "1001", 2);
    assert_eq!(
        explain(&inp, &FactRef::new("commerce.SalesOrder", "1001", 9)),
        Err(LineageError::UnknownFact {
            fact: "fact:commerce.SalesOrder/1001@v9".into()
        })
    );
    assert_eq!(
        explain_latest(&inp, &order(), "9999"),
        Err(LineageError::UnknownObject {
            object: "object:commerce.SalesOrder/9999".into()
        })
    );
    let mut dup_w = inp.clone();
    let mut second = dup_w.commits[0].clone();
    second.seq = 4;
    dup_w.commits.push(second);
    assert_eq!(
        explain(&dup_w, &fact2),
        Err(LineageError::DuplicateWriter {
            fact: "fact:commerce.SalesOrder/1001@v2".into()
        })
    );
    let mut dup_c = inp;
    let mut again = dup_c.commits[1].clone();
    again.written.clear();
    dup_c.commits.push(again);
    assert_eq!(
        explain(&dup_c, &fact2),
        Err(LineageError::DuplicateCommit {
            commit: "commit:main/1".into()
        })
    );
}
