//! Durable-state quotient of commit-admission.qnt. Check transient verdicts on
//! every edge before deduplication. Only the storage seams are simulated.
#[path = "../src/commit_versions.rs"]
mod cas;
#[path = "../src/replay_decision.rs"]
mod replay;
#[path = "../src/version_check.rs"]
mod version;
use replay::{Recorded, RecordedCall, ReplayDecision, ReplaySlot};
use stateright::{Checker, HasDiscoveries::AnyFailures, Model, Property};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Call(bool, u64, u8);
impl RecordedCall for Call {
    fn same_call(&self, other: &Self) -> bool {
        let identity = |c: Call| replay::CallIdentity {
            action: (),
            object: c.0,
            input: (c.1, c.2),
            actor: (),
            rule_binding: (),
        };
        replay::same_call(&identity(*self), &identity(*other))
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Durable {
    rows: [(u64, u8); 2],
    receipts: [Option<Call>; 4],
    commits: u64,
    events: u64,
    effects: u64,
    mismatch: bool,
}
impl cas::CurrentVersion<usize, usize> for Durable {
    fn current(&mut self, owner: &usize) -> Result<u64, usize> {
        self.rows.get(*owner).map(|row| row.0).ok_or(*owner)
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Replay,
    Conflict,
    Stale,
    Rollback,
    LostAck,
    Commit,
}
use Verdict::{Commit, Conflict, LostAck, Replay, Rollback, Stale};
struct Admission(Verdict);
impl Model for Admission {
    type State = Durable;
    type Action = (usize, Call, u8);
    fn init_states(&self) -> Vec<Durable> {
        vec![Durable::default()]
    }
    fn actions(&self, _: &Durable, actions: &mut Vec<Self::Action>) {
        let start = actions.len();
        for key in 0..4 {
            for owner in [false, true] {
                for expected in 0..=4 {
                    for input in 1..=2 {
                        actions.extend((0..=6).map(|s| (key, Call(owner, expected, input), s)));
                    }
                }
            }
        }
        assert_eq!(actions.len().checked_sub(start), Some(560));
    }
    fn next_state(&self, before: &Durable, (key, call, seam): Self::Action) -> Option<Durable> {
        let Call(owner, expected, input) = call;
        let old = *before.receipts.get(key)?;
        let index = usize::from(owner);
        let current = before.rows.get(index)?.0;
        let oracle = match old {
            Some(c) if c == call => Replay,
            Some(_) => Conflict,
            None if expected != current => Stale,
            None if seam == 0 => Commit,
            None if seam == 6 => LostAck,
            None => Rollback,
        };
        let mut after = *before;
        let slot = replay::classify_replay_slot(u64::from(old.is_some()), old.is_some());
        let recorded = match slot {
            ReplaySlot::Empty => Recorded::Empty,
            ReplaySlot::Present => old.map_or(Recorded::Unreadable, Recorded::Record),
            ReplaySlot::Unreadable => Recorded::Unreadable,
        };
        let writes = [(index, expected)];
        let verdict = match replay::decide_replay(recorded, &call) {
            ReplayDecision::Replay(record) => {
                assert_eq!(record, call);
                Replay
            }
            ReplayDecision::Conflict => Conflict,
            ReplayDecision::Fresh => match cas::first_conflict(&mut after, &[], &writes) {
                Ok(None) => match seam {
                    1..=5 => Rollback,
                    6 => LostAck,
                    _ => Commit,
                },
                Ok(Some(conflict)) => {
                    assert_eq!(conflict, (index, expected, current));
                    Stale
                }
                Err(_) => unreachable!(),
            },
        };
        if matches!(verdict, Commit | LostAck) || (self.0 == Rollback && verdict == Rollback) {
            let Some(next) = version::checked_next_version(current) else {
                unreachable!("bounded version")
            };
            *after.rows.get_mut(index)? = (next, input);
            *after.receipts.get_mut(key)? = Some(call);
            after.commits = after.commits.saturating_add(1);
            after.events = after.events.saturating_add(1);
            if self.0 != LostAck || verdict != LostAck {
                after.effects = after.effects.saturating_add(1);
            }
        }
        after.mismatch = verdict != oracle
            || if matches!(oracle, Commit | LostAck) {
                expected != current
                    || after.receipts.get(key) != Some(&Some(call))
                    || after.rows.get(index) != Some(&(expected.saturating_add(1), input))
            } else {
                after != *before
            };
        Some(after)
    }
    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::<Self>::always("verdict and frame", |_, s| !s.mismatch),
            Property::<Self>::always("atomicity", |_, s| {
                s.commits == s.events
                    && s.events == s.effects
                    && s.rows[0].0.saturating_add(s.rows[1].0) == s.commits
            }),
            Property::<Self>::always("receipts once", |_, s| {
                usize::try_from(s.commits).ok() == Some(s.receipts.iter().flatten().count())
            }),
        ]
    }
}
#[test]
fn stateright_admission() {
    let mut host = Durable::default();
    let probe = |key| [(key, 1)];
    assert_eq!(cas::first_conflict(&mut host, &probe(2), &probe(3)), Err(2));
    let stale = cas::first_conflict(&mut host, &probe(0), &probe(3));
    assert_eq!(stale, Ok(Some((0, 1, 0))));
    let clean = Admission(Commit).checker().threads(1).spawn_bfs().join();
    clean.assert_properties();
    assert!(clean.is_done());
    assert_eq!(clean.unique_state_count(), 2849);
    for (fault, property) in [(Rollback, "verdict and frame"), (LostAck, "atomicity")] {
        let search = Admission(fault).checker().threads(1);
        let search = search.finish_when(AnyFailures);
        assert!(search.spawn_bfs().join().discovery(property).is_some());
    }
}
