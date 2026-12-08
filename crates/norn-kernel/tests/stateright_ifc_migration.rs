//! Exhaustive Stateright BFS models for multi-actor IFC observational
//! equivalence (page-boundary classified links) and reveal-policy migrations.
use stateright::{Checker, Model, Property};
const LIMIT: u8 = 1;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct World(u8, u8, u8, bool);
impl World {
    fn obs(self, raw: bool) -> (u8, bool) {
        let v = if self.3 { self.1 } else { 0 };
        let sum = self.1.saturating_add(self.2);
        (v.min(LIMIT), (if raw { sum } else { v }) > LIMIT)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct IfcState(World, World, u8);
struct IfcM(bool);
impl Model for IfcM {
    type State = IfcState;
    type Action = u8;
    fn init_states(&self) -> Vec<Self::State> {
        let w = World(0, 0, 0, true);
        vec![IfcState(w, w, 0)]
    }
    fn actions(&self, s: &Self::State, acts: &mut Vec<u8>) {
        let cs = [
            (s.0.0 < 2, 0),
            (s.0.0 > 0 && s.0.1 < 2, 1),
            (s.1.0 > 0 && s.1.2 < 1, 2),
            (s.0.3, 3),
        ];
        acts.extend(cs.into_iter().filter_map(|(c, a)| c.then_some(a)));
        acts.extend(4..=8);
    }
    fn next_state(&self, last: &Self::State, act: u8) -> Option<Self::State> {
        let mut s = *last;
        match act {
            0 => (s.0.0, s.1.0) = (s.0.0.saturating_add(1), s.1.0.saturating_add(1)),
            1 => (s.0.1, s.1.1) = (s.0.1.saturating_add(1), s.1.1.saturating_add(1)),
            2 => s.1.2 = s.1.2.saturating_add(1),
            3 => (s.0.3, s.1.3) = (false, false),
            4 => s.2 |= 4,
            5 => {}
            _ => {
                s.2 |= u8::from(s.0.obs(self.0) != s.1.obs(self.0));
                s.2 |= if s.1.1 == LIMIT && s.1.2 > 0 { 2 } else { 0 };
            }
        }
        Some(s)
    }
    fn properties(&self) -> Vec<Property<Self>> {
        type P = Property<IfcM>;
        vec![
            P::always("uncleared-observational-equivalence", |_, s| (s.2 & 1) == 0),
            P::sometimes("hi-classified-link-at-boundary", |_, s| (s.2 & 2) != 0),
            P::sometimes("cleared-revealed", |_, s| (s.2 & 4) != 0),
        ]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MigState(bool, u8, u8, u8, u8);
struct MigM(bool);
impl Model for MigM {
    type State = MigState;
    type Action = u8;
    fn init_states(&self) -> Vec<Self::State> {
        vec![MigState(false, 0, 0, 0, 0), MigState(true, 0, 1, 0, 0)]
    }
    fn actions(&self, s: &Self::State, acts: &mut Vec<u8>) {
        if s.3 < 3 {
            let cs = [(s.1 == 0, 0), (s.1 == 1, 1), (s.1 != 0, 2)];
            acts.extend(cs.into_iter().filter_map(|(c, a)| c.then_some(a)));
        }
    }
    fn next_state(&self, last: &Self::State, act: u8) -> Option<Self::State> {
        let mut s = *last;
        s.3 = s.3.saturating_add(1);
        let bit = |b: u8| b.checked_shl(if s.0 { 3 } else { 0 }).unwrap_or(0);
        match act {
            0 => (s.1, s.4) = (s.1 | 1, s.4 | bit(1)),
            1 => (s.1, s.4) = (s.1 | 2, s.4 | bit(2)),
            _ => {
                s.1 = u8::from((s.1 & 2) != 0);
                s.2 &= if self.0 && s.0 { s.1 } else { u8::MAX };
                s.4 |= bit(4) | if s.0 && (s.2 & 1) == 0 { 64 } else { 0 };
            }
        }
        Some(s)
    }
    fn properties(&self) -> Vec<Property<Self>> {
        type P = Property<MigM>;
        vec![
            P::always("populated-markings-preserved", |_, s| (s.4 & 0x40) == 0),
            P::sometimes("empty-add-widen-tighten", |_, s| {
                !s.0 && (s.4 & 0x07) == 0x07
            }),
            P::sometimes("populated-add-widen-tighten", |_, s| {
                s.0 && (s.4 & 0x38) == 0x38
            }),
        ]
    }
}
#[test]
fn stateright_ifc_pair_and_reveal_migration() {
    macro_rules! bfs {
        ($m:expr, $n:expr) => {
            $m.checker()
                .threads(1)
                .target_state_count($n)
                .spawn_bfs()
                .join()
        };
    }
    let clean = bfs!(IfcM(false), 2_000);
    assert!(clean.unique_state_count() >= 20);
    clean.assert_properties();
    let d_i = bfs!(IfcM(true), 2_000).discovery("uncleared-observational-equivalence");
    assert!(d_i.is_some());
    bfs!(MigM(false), 500).assert_properties();
    let d_m = bfs!(MigM(true), 500).discovery("populated-markings-preserved");
    assert!(d_m.is_some());
}
