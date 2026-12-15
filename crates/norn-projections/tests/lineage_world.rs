#![allow(clippy::expect_used, clippy::indexing_slicing, reason = "tests")]
#![allow(clippy::pedantic, missing_docs, reason = "tests")]
#![deny(clippy::match_wildcard_for_single_variants, clippy::format_collect)]
#![deny(clippy::format_push_string, clippy::inefficient_to_string)]
#![deny(clippy::large_futures)]
#![deny(clippy::large_types_passed_by_value, clippy::needless_pass_by_value)]
use super::lineage::{ORDER_ON_HOLD, input};
use norn_ir::{FactRef, LineageInput, ObjectTypeName};
use norn_projections::{CausalChain, LineageError, explain, explain_latest};
use norn_testkit::hegel::{Hegel, TestCase, generators as gs};
fn world(tc: &TestCase) -> String {
    let prefix = ["", "scenario", "main"][tc.draw(gs::integers::<usize>().max_value(2))];
    format!("{prefix}{}", tc.draw(gs::integers::<u16>()))
}
#[test]
fn lineage_rejects_foreign_world_collisions_and_newer_versions() {
    Hegel::new(|tc| {
        let (mut input, actual) = (input(), world(&tc));
        let at = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let mut fork = input.commits[at(2)].clone();
        fork.world.clone_from(&actual);
        fork.written[0].version = tc.draw(gs::integers::<u64>());
        let fact = fork.written[0].clone();
        let commit = format!("commit:{actual}/{}", fork.seq);
        input.commits.insert(at(3), fork);
        let expected = LineageError::WorldMismatch {
            expected: "main".to_owned(),
            actual,
            commit,
        };
        assert_eq!(explain(&input, &fact), Err(expected.clone()));
        let latest = explain_latest(&input, &fact.object_type, &fact.key);
        assert_eq!(latest, Err(expected));
    })
    .run();
}
#[test]
fn lineage_explicit_fork_queries_stay_in_the_selected_world() {
    Hegel::new(|tc| {
        let mut input = input();
        input.world = world(&tc);
        for commit in &mut input.commits {
            commit.world.clone_from(&input.world);
        }
        let order = ObjectTypeName("commerce.SalesOrder".to_owned());
        let chain = explain_latest(&input, &order, "1001").expect("explainable");
        assert_eq!(chain.root, "fact:commerce.SalesOrder/1001@v2");
        let main = explain_latest(&super::lineage::input(), &order, "1001").expect("main");
        let renamed = |id: &str| id.replace(":main/", &format!(":{}/", input.world));
        let ids = |c: &CausalChain| c.nodes.iter().map(|n| renamed(&n.id)).collect::<Vec<_>>();
        assert!(chain.nodes.iter().map(|n| &n.id).eq(ids(&main).iter()));
    })
    .run();
}
#[test]
fn lineage_requires_an_explicit_world_even_without_commits() {
    super::check_property(1..=8, |version| {
        let mut input = input();
        input.world.clear();
        input.commits.clear();
        let fact = FactRef::new("commerce.SalesOrder", "1001", version);
        assert_eq!(explain(&input, &fact), Err(LineageError::MissingWorld));
        let latest = explain_latest(&input, &fact.object_type, &fact.key);
        assert_eq!(latest, Err(LineageError::MissingWorld));
        let mut wire: serde_json::Value =
            serde_json::from_str(ORDER_ON_HOLD).expect("fixture is JSON");
        let object = wire.as_object_mut().expect("fixture is an object");
        object.remove("world");
        assert!(serde_json::from_value::<LineageInput>(wire).is_err());
    });
}
