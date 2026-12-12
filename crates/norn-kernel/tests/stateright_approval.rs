//! Each initial state is a parked call with a candidate pair of identities.
//! Only retry executes. Flags record self-approval and, on execution, staleness.
use super::*;
use stateright::{Checker, HasDiscoveries::AnyFailures, Model, Property};
type Person = Option<&'static str>;
const VALID: [Person; 2] = [Some("person:alice"), Some("person:bob")];
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
enum Stage {
    Parked(Person, Person),
    Granted(bool),
    Renewed(bool),
    Executed(bool, bool),
}
use Stage::*;
#[derive(PartialEq)]
enum Fence {
    Clean,
    AllowSelf,
    DropDigest,
}
impl Model for Fence {
    type State = Stage;
    type Action = bool;
    fn init_states(&self) -> Vec<Stage> {
        let [alice, bob] = VALID;
        let invalid = [
            Some(" person:alice"),
            Some("person:e\u{301}"),
            Some("person:\u{202e}x"),
        ];
        let ids = [None, Some(""), alice, bob].into_iter().chain(invalid);
        ids.clone()
            .flat_map(|a| ids.clone().map(move |b| Parked(a, b)))
            .collect()
    }
    fn actions(&self, state: &Stage, out: &mut Vec<bool>) {
        match state {
            Parked(..) => out.push(false),
            Granted(_) => out.extend([false, true]),
            Executed(..) | Renewed(_) => {}
        }
    }
    fn next_state(&self, state: &Stage, rewrite: bool) -> Option<Stage> {
        if let Parked(a, b) = *state {
            let valid = VALID.contains(&a) && VALID.contains(&b);
            assert_eq!(validate_accountable_person(a).is_some(), VALID.contains(&a));
            assert_eq!(retained_person_matches(a, b), a.is_none() || a == b);
            let grant = independent_accountable_people(a, b);
            assert_eq!(grant, valid && a != b);
            return (grant || *self == Self::AllowSelf && valid).then_some(Granted(a == b));
        }
        let Granted(same) = *state else { return None };
        let defs = order_types();
        let cat = TypeCatalog::new(&defs);
        let action = approve_cmd("input.so_number");
        let mut req = call(&action, "SO-1", "a1");
        let (mut cell, key) = draft_order("SO-1");
        grant(&cell, &cat, &mut req, &AllowWithNamingSeries);
        assert_eq!(cell.ledger().len(), 1);
        if *self == Self::DropDigest {
            req.approved_intent = None;
        }
        if rewrite {
            let row = fact_values(&cell, &key);
            cell.commit(put_commit(key, FV(1), row)).unwrap();
        }
        let before = cell.ledger().len();
        let result = commit_action(&mut cell, &cat, &req, &AllowWithNamingSeries);
        if matches!(result, Err(AR::ApprovedIntentChanged)) {
            assert!(rewrite && cell.ledger().len() == before);
            let old = req.approved_intent.take();
            grant(&cell, &cat, &mut req, &AllowWithNamingSeries);
            assert_ne!(old, req.approved_intent);
            assert!(matches!(ca(&mut cell, &cat, &req), AO::Committed { .. }));
            return Some(Renewed(same));
        }
        assert!(matches!(result, Ok(AO::Committed { .. })));
        Some(Executed(same, rewrite))
    }
    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::<Self>::always("independent", |_, s| {
                !matches!(s, Executed(true, _) | Renewed(true))
            }),
            Property::<Self>::always("current", |_, s| !matches!(s, Executed(_, true))),
        ]
    }
}
#[test]
fn stateright_approval() {
    use Fence::*;
    let clean = Clean.checker().threads(1).spawn_bfs().join();
    clean.assert_properties();
    assert!(clean.is_done());
    assert_eq!(clean.unique_state_count(), 52);
    for (fault, name) in [(AllowSelf, "independent"), (DropDigest, "current")] {
        let search = fault.checker().threads(1).finish_when(AnyFailures);
        assert!(search.spawn_bfs().join().discovery(name).is_some());
    }
}
