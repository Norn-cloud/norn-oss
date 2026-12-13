#![allow(clippy::expect_used, clippy::panic, reason = "tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "tests")]
#![allow(clippy::pedantic, reason = "tests")]
#![deny(clippy::match_wildcard_for_single_variants, clippy::format_collect)]
#![deny(clippy::format_push_string, clippy::inefficient_to_string)]
#![deny(clippy::large_futures)]
#![deny(clippy::large_types_passed_by_value, clippy::needless_pass_by_value)]
//! Technical lineage traversal over ledger commits, observation provenance, and links.

use norn_ir::{
    FactRef, InstanceProvenance, LineageInput, MappingVersion, ObjectTypeName, ProvenancedInstance,
    SourceRecordRef, UtcTimestamp,
};
use norn_projections::{LineageError, explain, explain_latest};

pub(crate) const ORDER_ON_HOLD: &str =
    include_str!("../../../fixtures/lineage/order-1001-on-hold.lineage.json");

pub(crate) fn input() -> LineageInput {
    serde_json::from_str(ORDER_ON_HOLD).expect("lineage fixture decodes")
}
#[test]
fn lineage_follows_stored_instance_provenance() {
    crate::check_property(1..=4, |version| {
        let mut inp = input();
        let fact = FactRef::new("crm.CreditExposure", "C-77", version);
        inp.instances.push(ProvenancedInstance {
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
        let chain = explain(&inp, &fact).expect("stored provenance");
        let id = format!("fact:crm.CreditExposure/C-77@v{version}");
        let causes: Vec<_> = chain
            .causes(&id)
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
    });
}
#[test]
fn lineage_refuses_unknown_and_ambiguous_input() {
    crate::check_property(["9999", "9998", "missing"], |unknown| {
        let inp = input();
        let fact2 = FactRef::new("commerce.SalesOrder", "1001", 2);
        let mut rev = inp.clone();
        rev.commits.reverse();
        rev.observations.reverse();
        rev.objects.reverse();
        assert_eq!(
            explain(&inp, &fact2).expect("ok"),
            explain(&rev, &fact2).expect("ok")
        );
        let unk_f = FactRef::new("commerce.SalesOrder", "1001", 9);
        let exp_f = Err(LineageError::UnknownFact {
            fact: "fact:commerce.SalesOrder/1001@v9".into(),
        });
        assert_eq!(explain(&inp, &unk_f), exp_f);
        let ty = ObjectTypeName("commerce.SalesOrder".into());
        let exp_o = Err(LineageError::UnknownObject {
            object: format!("object:commerce.SalesOrder/{unknown}"),
        });
        assert_eq!(explain_latest(&inp, &ty, unknown), exp_o);
        let mut dup_w = inp.clone();
        let mut second = dup_w.commits[0].clone();
        second.seq = 4;
        dup_w.commits.push(second);
        let exp_w = Err(LineageError::DuplicateWriter {
            fact: "fact:commerce.SalesOrder/1001@v2".into(),
        });
        assert_eq!(explain(&dup_w, &fact2), exp_w);
        let mut dup_c = inp;
        let mut again = dup_c.commits[1].clone();
        again.written.clear();
        dup_c.commits.push(again);
        let exp_c = Err(LineageError::DuplicateCommit {
            commit: "commit:main/1".into(),
        });
        assert_eq!(explain(&dup_c, &fact2), exp_c);
    });
}
