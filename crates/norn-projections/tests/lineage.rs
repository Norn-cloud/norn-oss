#![allow(clippy::expect_used, clippy::panic, reason = "tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "tests")]
#![allow(clippy::pedantic, reason = "tests")]
#![deny(clippy::match_wildcard_for_single_variants, clippy::format_collect)]
#![deny(clippy::format_push_string, clippy::inefficient_to_string)]
#![deny(clippy::large_futures)]
#![deny(clippy::large_types_passed_by_value, clippy::needless_pass_by_value)]
//! Technical lineage traversal over ledger commits, observation provenance, and links.

use norn_ir::{
    FactRef, InstanceProvenance, LineageInput, MappingVersion, ProvenancedInstance,
    SourceRecordRef, UtcTimestamp,
};
use norn_projections::{LineageError, explain, explain_latest};
use norn_testkit::hegel::{Hegel, generators as gs};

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
    Hegel::new(|tc| {
        let (inp, flag) = (input(), || tc.draw(gs::booleans()));
        let turn = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let version = tc.draw(gs::integers::<u64>().max_value(4));
        let asked = FactRef::new("commerce.SalesOrder", "1001", version);
        let found = || explain(&inp, &asked);
        let fact = format!("fact:commerce.SalesOrder/1001@v{version}");
        let known = (1..=2).contains(&version);
        let unknown = (!known).then_some(LineageError::UnknownFact { fact });
        assert_eq!(found().err(), unknown);
        let mut shuffled = inp.clone();
        shuffled.commits.rotate_left(turn(2));
        shuffled.observations.rotate_left(turn(1));
        shuffled.objects.rotate_left(turn(10));
        shuffled.commits[..turn(3)].reverse();
        shuffled.objects[..turn(11)].reverse();
        assert_eq!(explain(&shuffled, &asked), found());
        let prefix = ["", "k"][usize::from(flag())];
        let key = format!("{prefix}{}", tc.draw(gs::integers::<u32>().min_value(1002)));
        let object = format!("object:commerce.SalesOrder/{key}");
        let missing = Err(LineageError::UnknownObject { object });
        assert_eq!(explain_latest(&inp, &asked.object_type, &key), missing);
        let mut extra = inp.commits[turn(2)].clone();
        extra.seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(6));
        extra.written.truncate(turn(1));
        let commit = format!("commit:main/{}", extra.seq);
        let fact = extra.written.first().map(FactRef::stable_id);
        let expected = match (inp.commits.iter().any(|c| c.seq == extra.seq), fact) {
            (true, _) => Err(LineageError::DuplicateCommit { commit }),
            (false, Some(fact)) => Err(LineageError::DuplicateWriter { fact }),
            (false, None) => found(),
        };
        let mut duplicated = inp.clone();
        duplicated.commits.push(extra);
        assert_eq!(explain(&duplicated, &asked), expected);
    })
    .run();
}
