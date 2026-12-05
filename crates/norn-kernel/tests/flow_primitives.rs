//! FLOW-KEY-1, FLOW-TIME-1 and FLOW-ORDER-1 correspondence scenarios.
#![allow(clippy::expect_used, missing_docs, reason = "integration assertions")]

use norn_kernel::flow_identity::FlowStepIdentity;
use norn_kernel::timer_schedule::{TimerDeadline, deadline, effective_now, next_due};
use norn_testkit::proptest::prelude::*;

fn identity<'a>(instance: &'a str, step: &'a str) -> FlowStepIdentity<'a> {
    FlowStepIdentity {
        scope: "tenant/dev",
        world: "main",
        flow: "test.retry",
        version: "1",
        instance,
        step,
    }
}

#[test]
fn persisted_keys_and_component_framing() {
    let attempt = |s: &FlowStepIdentity<'_>, n| s.attempt_key(n).expect("key");
    let op = |s: &FlowStepIdentity<'_>| s.operation_key().expect("key");
    let step = identity("run", "charge");
    assert_eq!(
        attempt(&step, 0).0,
        "flow-attempt:d3f593d10af0d6af9ec828637045c52c7137042cc35a845172f077403ed50e15"
    );
    assert_eq!(
        op(&step).0,
        "flow-operation:897f14ae62ab4734acf38ac72358e00126d48ce577f75fdb2284a7c1c698c3e3"
    );
    let (left, right) = (identity("a:b", "c"), identity("a", "b:c"));
    assert_ne!(attempt(&left, 0), attempt(&right, 0));
    assert_ne!(attempt(&left, 0), attempt(&left, 1));
    assert_ne!(op(&left), attempt(&left, 0));
    assert_eq!(op(&left), op(&left));
    let variants: [fn(&mut FlowStepIdentity<'static>); 6] = [
        |s| s.scope = "other/dev",
        |s| s.world = "fork",
        |s| s.flow = "test.other",
        |s| s.version = "2",
        |s| s.instance = "other",
        |s| s.step = "other",
    ];
    for mutate in variants {
        let mut changed = left;
        mutate(&mut changed);
        assert_ne!(attempt(&left, 0), attempt(&changed, 0));
        assert_ne!(op(&left), op(&changed));
    }
}

#[test]
fn virtual_time_boundary_ties_backwards_clock_and_overflow() {
    let mk = |due, id| TimerDeadline { due, id };
    let timers = [mk(10, "b"), mk(10, "a")];
    assert_eq!(next_due(&timers, 9, 0), None);
    assert_eq!(next_due(&timers, 10, 0).map(|t| t.id), Some("a"));
    assert_eq!(next_due(&timers, 0, 10).map(|t| t.id), Some("a"));
    assert_eq!(next_due(&[], u64::MAX, 0), None);
    assert_eq!(deadline(0, 10, 0), Some(10));
    assert_eq!(deadline(0, u64::MAX, 1), None);
    let dues = [0_u64, 1, 2, u64::MAX - 1, u64::MAX];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for (sample, floor) in [
        (0, 0),
        (0, 1),
        (2, 1),
        (1, 2),
        (u64::MAX - 1, 0),
        (0, u64::MAX),
    ] {
        let now = effective_now(sample, floor);
        for (da, db, dc) in dues.into_iter().flat_map(|a| {
            dues.into_iter()
                .flat_map(move |b| dues.into_iter().map(move |c| (a, b, c)))
        }) {
            let base = [mk(da, "a"), mk(db, "b"), mk(dc, "c")];
            let selected = next_due(&base, sample, floor).copied();
            for perm in perms.map(|p| p.map(|i| base[i])) {
                assert_eq!(selected, next_due(&perm, sample, floor).copied());
            }
            for t in base.into_iter().filter(|t| t.due <= now) {
                let chosen = selected.expect("eligible timer must be selected");
                assert!((chosen.due, chosen.id) <= (t.due, t.id));
            }
            assert!(selected.is_none_or(|chosen| chosen.due <= now));
        }
    }
}

proptest! {
    #[test]
    fn keys_are_stable_and_distinguish_generated_intents(
        a in ("[a-z:]{1,20}", "[a-z:]{1,20}", any::<u64>()),
        b in ("[a-z:]{1,20}", "[a-z:]{1,20}", any::<u64>()),
    ) {
        let ka = identity(&a.0, &a.1).attempt_key(a.2).expect("canonical");
        prop_assert_eq!(&ka, &identity(&a.0, &a.1).attempt_key(a.2).expect("canonical"));
        let kb = identity(&b.0, &b.1).attempt_key(b.2).expect("canonical");
        prop_assert_eq!(ka == kb, a == b);
    }

    #[test]
    fn scheduling_matches_wide_arithmetic(sample: u64, floor: u64, delay: u64) {
        let expected = u128::from(sample.max(floor)).checked_add(u128::from(delay)).expect("two u64 values fit u128");
        prop_assert_eq!(deadline(sample, floor, delay), u64::try_from(expected).ok());
    }

    #[test]
    fn due_selection_is_permutation_invariant(
        entries in prop::collection::vec((any::<u64>(), "[a-z]{1,10}"), 0..64),
        sample: u64, floor: u64,
    ) {
        let mut timers: Vec<_> = entries.iter().map(|(due, id)| TimerDeadline { due: *due, id }).collect();
        let selected = next_due(&timers, sample, floor).copied();
        timers.reverse();
        prop_assert_eq!(selected, next_due(&timers, sample, floor).copied());
        let expected = entries.iter().filter(|(due, _)| *due <= effective_now(sample, floor)).min();
        prop_assert_eq!(selected.map(|t| (t.due, t.id)), expected.map(|(due, id)| (*due, id.as_str())));
    }
}
