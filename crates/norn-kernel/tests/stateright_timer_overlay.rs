//! Exhaustive Stateright BFS protocol models and differential host checks for
//! `norn_kernel::timer_schedule` and `commit/overlay_core`.
use crate::support::{add_link, commit_writes_and_links, delete_fact, put_fact, remove_link};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::timer_schedule::{
    TimerDeadline, deadline, dispatch_window, earliest, effective_now, next_due, retry_attempt,
    retry_deadline, wake_after_turn,
};
use norn_kernel::{
    CellCommit, CellHost, CommitError, Effect, FactVersion, LinkKey, LogicalTime, Timer, TimerId,
};
use norn_testkit::cell_host::{
    LAW_LINK, LawCommand, LawEvent, LawInput, MemoryCell, SimulatedCell, law_key, law_values,
};
use stateright::{Checker, HasDiscoveries::AnyFailures, Model, Property};

/// Compile the private kernel selectors directly without widening the public API.
#[path = "../src/commit/overlay_core.rs"]
mod overlay_core;
use overlay_core::{
    EdgeDelta, EdgeMutation, EdgePresence, RowChange, RowSource, edge_delta, resolve,
};

const T_MONO: u16 = 1;
const T_CFIRE: u16 = 2;
const T_DUP: u16 = 4;
const T_ORD: u16 = 8;
const T_TIE: u16 = 16;
const T_RES: u16 = 32;
const T_COK: u16 = 64;
const T_CLAMP: u16 = 128;
const T_OVF: u16 = 256;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Slot {
    Absent(u8),
    Pending(u64, u8, bool),
    Cancelled(u64, u8),
    Fired(u8),
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TState {
    floor: u64,
    slots: (Slot, Slot),
    last: Option<u64>,
    flags: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TAct {
    Sched(bool, u64),
    Cancel(bool),
    Clock(u64),
    Ovf,
    Fire,
}
struct TModel(bool);
const fn tid(side: bool) -> &'static str {
    if side { "b" } else { "a" }
}
const fn get<T: Copy>(pair: (T, T), side: bool) -> T {
    if side { pair.1 } else { pair.0 }
}
const fn slot<T>(pair: &mut (T, T), side: bool) -> &mut T {
    if side { &mut pair.1 } else { &mut pair.0 }
}
impl TModel {
    fn fire(&self, st: &mut TState) -> Option<()> {
        let mut fwd = Vec::new();
        for side in [false, true] {
            match get(st.slots, side) {
                Slot::Pending(due, ..) => fwd.push(TimerDeadline { due, id: tid(side) }),
                Slot::Cancelled(due, _) if self.0 => {
                    fwd.push(TimerDeadline { due, id: tid(side) });
                }
                Slot::Absent(_) | Slot::Cancelled(..) | Slot::Fired(_) => {}
            }
        }
        let rev: Vec<_> = fwd.iter().copied().rev().collect();
        let wake = fwd.iter().fold(None, |acc, t| earliest(acc, Some(t.due)));
        let chosen = next_due(&fwd, st.floor, st.floor).copied();
        let expected = [false, true]
            .into_iter()
            .filter_map(|side| match get(st.slots, side) {
                Slot::Pending(due, ..) if due <= st.floor => Some((due, tid(side))),
                _ => None,
            })
            .min();
        if wake != fwd.iter().map(|t| t.due).min()
            || chosen != next_due(&rev, st.floor, st.floor).copied()
            || (!self.0 && chosen.map(|d| (d.due, d.id)) != expected)
        {
            st.flags |= T_ORD;
            return Some(());
        }
        let chosen = chosen?;
        let side = chosen.id != "a";
        if chosen.due > st.floor || st.last.is_some_and(|prev| st.floor < prev) {
            st.flags |= T_MONO;
        }
        if let Slot::Pending(other_due, ..) = get(st.slots, !side)
            && other_due == chosen.due
            && !side
        {
            st.flags |= T_TIE;
        }
        match get(st.slots, side) {
            Slot::Pending(_, inc, resched) => {
                if resched {
                    st.flags |= T_RES;
                }
                *slot(&mut st.slots, side) = Slot::Fired(inc);
                st.last = Some(st.floor);
            }
            Slot::Cancelled(..) => st.flags |= T_CFIRE,
            Slot::Fired(_) => st.flags |= T_DUP,
            Slot::Absent(_) => return None,
        }
        Some(())
    }
}
impl Model for TModel {
    type State = TState;
    type Action = TAct;
    fn init_states(&self) -> Vec<Self::State> {
        vec![TState {
            floor: 0,
            slots: (Slot::Absent(0), Slot::Absent(0)),
            last: None,
            flags: 0,
        }]
    }
    fn actions(&self, state: &Self::State, acts: &mut Vec<Self::Action>) {
        for side in [false, true] {
            match get(state.slots, side) {
                Slot::Absent(inc) | Slot::Cancelled(_, inc) => {
                    if inc < 2 {
                        acts.extend([TAct::Sched(side, 0), TAct::Sched(side, 1)]);
                    }
                    if matches!(get(state.slots, side), Slot::Cancelled(..)) {
                        acts.push(TAct::Cancel(side));
                    }
                }
                Slot::Pending(_, inc, _) => {
                    if inc < 2 {
                        acts.push(TAct::Sched(side, 2));
                    }
                    acts.push(TAct::Cancel(side));
                }
                Slot::Fired(_) => {}
            }
        }
        if state.floor > 0 {
            acts.push(TAct::Clock(state.floor.saturating_sub(1)));
        }
        if state.floor < 4 {
            acts.push(TAct::Clock(state.floor.saturating_add(1)));
        }
        if (state.flags & T_OVF) == 0 {
            acts.push(TAct::Ovf);
        }
        acts.push(TAct::Fire);
    }
    fn next_state(&self, last: &Self::State, act: Self::Action) -> Option<Self::State> {
        let mut st = last.clone();
        match act {
            TAct::Sched(side, delay) => {
                let due = deadline(st.floor, st.floor, delay);
                if due != st.floor.checked_add(delay) {
                    st.flags |= T_ORD;
                    return Some(st);
                }
                let due = due.filter(|&d| d <= 4)?;
                let (inc, resched) = match get(st.slots, side) {
                    Slot::Absent(n) | Slot::Cancelled(_, n) | Slot::Fired(n) => (n, false),
                    Slot::Pending(_, n, _) => (n, true),
                };
                *slot(&mut st.slots, side) = Slot::Pending(due, inc.saturating_add(1), resched);
            }
            TAct::Cancel(side) => match get(st.slots, side) {
                Slot::Pending(due, inc, _) => {
                    *slot(&mut st.slots, side) = Slot::Cancelled(due, inc);
                }
                Slot::Cancelled(..) => {}
                Slot::Absent(_) | Slot::Fired(_) => return None,
            },
            TAct::Clock(sample) => {
                let now = effective_now(sample, st.floor);
                if now != sample.max(st.floor) {
                    st.flags |= T_MONO;
                }
                if sample < st.floor {
                    st.flags |= T_CLAMP;
                }
                st.floor = now;
                for side in [false, true] {
                    if let Slot::Cancelled(due, _) = get(st.slots, side)
                        && due <= st.floor
                    {
                        st.flags |= T_COK;
                    }
                }
            }
            TAct::Ovf => {
                let fl = st.floor.max(1);
                let refused = deadline(fl, fl, u64::MAX).is_none();
                st.flags |= if refused { T_OVF } else { T_ORD };
            }
            TAct::Fire => self.fire(&mut st)?,
        }
        Some(st)
    }
    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::<Self>::always("monotonic-clock-and-firing", |_, s| (s.flags & T_MONO) == 0),
            Property::<Self>::always("cancelled-timers-never-fire", |_, s| s.flags & T_CFIRE == 0),
            Property::<Self>::always("no-duplicate-fire", |_, s| (s.flags & T_DUP) == 0),
            Property::<Self>::always("order-and-overflow-safe", |_, s| (s.flags & T_ORD) == 0),
            Property::<Self>::sometimes("reschedule-then-fire", |_, s| (s.flags & T_RES) != 0),
            Property::<Self>::sometimes("cancel-suppresses-fire", |_, s| (s.flags & T_COK) != 0),
            Property::<Self>::sometimes("tie-break-order", |_, s| (s.flags & T_TIE) != 0),
            Property::<Self>::sometimes("backwards-clock-clamp", |_, s| (s.flags & T_CLAMP) != 0),
            Property::<Self>::sometimes("overflow-refusal", |_, s| (s.flags & T_OVF) != 0),
        ]
    }
}
#[test]
fn stateright_timer_schedule_bfs_and_host_parity() {
    for count in [0, 1, 63, 64, 65, usize::MAX] {
        let (take, more) = dispatch_window(count, 64);
        assert_eq!((take, more), (count.min(64), count > 64));
        for pending in [None, Some(1), Some(u64::MAX)] {
            for scrub in [None, Some(3)] {
                let first = pending.into_iter().chain(scrub).min();
                let expected = if more { Some(2) } else { first };
                assert_eq!(wake_after_turn(2, more, pending, scrub), expected);
            }
        }
    }
    assert_eq!(retry_attempt(1, None), 1);
    for count in [0, 1, u32::MAX - 1, u32::MAX] {
        let prior = Some((1, count));
        assert_eq!(retry_attempt(1, prior), count.saturating_add(1));
        assert_eq!(retry_attempt(2, prior), 1);
    }
    for due in [0, 1, u64::MAX] {
        assert_eq!(retry_deadline(due, 1, None), due);
        for at in [0, 2, u64::MAX] {
            assert_eq!(retry_deadline(due, 1, Some((1, at))), due.max(at));
            assert_eq!(retry_deadline(due, 2, Some((1, at))), due);
        }
    }
    let clean = TModel(false).checker().threads(1).spawn_bfs().join();
    clean.assert_properties();
    assert!(clean.is_done(), "BFS frontier was not exhausted");
    assert_eq!(clean.unique_state_count(), 26_926, "TModel frontier");
    let search = TModel(true).checker().threads(1).finish_when(AnyFailures);
    let mutant = search.spawn_bfs().join();
    assert!(mutant.discovery("cancelled-timers-never-fire").is_some());
    let mut cell = MemoryCell::<LawEvent, LawCommand, LawInput>::sim_new();
    let floor = 10;
    assert_eq!(deadline(floor, floor, 5), Some(15));
    assert_eq!(deadline(floor, floor, 2), Some(12));
    assert_eq!(effective_now(5, floor), floor);
    cell.advance_to(LogicalTime::from_millis(floor));
    let sched = |id: &str, due: u64, payload: u8| {
        Effect::Schedule(Timer {
            id: TimerId(id.to_owned()),
            due: LogicalTime::from_millis(due),
            payload: LawInput::Timer(payload),
        })
    };
    for effects in [
        vec![sched("b", 15, 1), sched("a", 15, 2), sched("c", 12, 3)],
        vec![Effect::CancelTimer(TimerId("c".into())), sched("b", 20, 4)],
    ] {
        let mut commit = CellCommit::empty();
        commit.effects = effects;
        assert!(cell.commit(commit).is_ok());
    }
    let timer_at = |id, due| TimerDeadline { id, due };
    let mut pending = vec![timer_at("b", 20), timer_at("a", 15)];
    let floor = effective_now(12, floor);
    assert_eq!(next_due(&pending, 12, floor), None);
    cell.advance_to(LogicalTime::from_millis(floor));
    assert_eq!(cell.clock(), Ok(None));
    let floor = effective_now(20, floor);
    cell.advance_to(LogicalTime::from_millis(floor));
    for expected in [("a", 15), ("b", 20)] {
        let selected = next_due(&pending, 20, floor).map(|t| (t.id, t.due));
        assert_eq!(selected, Some(expected));
        pending.retain(|t| t.id != expected.0);
        let Ok(Some(due)) = cell.clock() else {
            unreachable!("missing due timer")
        };
        let timer = &due.timer;
        assert_eq!((timer.id.0.as_str(), timer.due.as_millis()), expected);
        let commit = CellCommit::empty().consuming(due.consumed());
        assert!(cell.commit(commit.clone()).is_ok());
        let replay = cell.commit(commit);
        assert!(matches!(replay, Err(CommitError::NotPending { .. })));
    }
    assert_eq!(next_due(&pending, 20, floor), None);
    assert_eq!(cell.clock(), Ok(None));
}
const O_RYOW: u16 = 1;
const O_ISO: u16 = 2;
const O_DET: u16 = 4;
const O_LINK: u16 = 8;
const O_DEL: u16 = 16;
const O_CONF: u16 = 32;
const O_ABRT: u16 = 64;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Row {
    Absent,
    Live(u8, u8),
    Del(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Link {
    Absent,
    Live(u8),
    Del(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StRow {
    Put(u8, bool),
    Del(bool),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum StLink {
    Add(bool),
    Rem(bool),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Ov {
    rows: (Option<StRow>, Option<StRow>),
    link: Option<StLink>,
    read: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct OvState {
    rows: (Row, Row),
    link: Link,
    ov: Option<Ov>,
    flags: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OvAct {
    Begin,
    Put(bool, u8, bool),
    Del(bool, bool),
    Link(bool, bool),
    Read,
    Abort,
    Commit,
}
struct OvModel(bool);
const fn rver(row: Row) -> u8 {
    match row {
        Row::Absent => 0,
        Row::Live(_, ver) | Row::Del(ver) => ver,
    }
}
const fn lver(link: Link) -> u8 {
    match link {
        Link::Absent => 0,
        Link::Live(ver) | Link::Del(ver) => ver,
    }
}
/// Resolve a staged read using the kernel slot selector.
fn selected_row(base: Row, staged: Option<StRow>) -> Row {
    let ver = rver(base).saturating_add(1);
    let version = u64::from(ver);
    let puts = match staged {
        Some(StRow::Put(val, _)) => [val],
        _ => [0],
    };
    let change = staged.map(|op| match op {
        StRow::Put(..) => RowChange::Put { slot: 0, version },
        StRow::Del(_) => RowChange::Delete { version },
    });
    match resolve(&puts, change) {
        Some(RowSource::Before) => base,
        Some(RowSource::Put { row, version: v }) if v == version => Row::Live(*row, ver),
        Some(RowSource::Deleted { tombstone }) if tombstone == version => Row::Del(ver),
        _ => unreachable!("invalid slot or version"),
    }
}

fn selectors_agree(rows: (Row, Row), link: Link, ov: Ov, post: (Row, Row), edge: Link) -> bool {
    let live = matches!(link, Link::Live(_));
    let present = ov.link.is_none_or(|op| {
        let add = matches!(op, StLink::Add(_));
        let delta = edge_delta(EdgePresence::from_live(live), EdgeMutation::from_add(add));
        matches!(edge, Link::Live(_))
            == match delta {
                EdgeDelta::Insert => true,
                EdgeDelta::Remove => false,
                EdgeDelta::Keep => live,
            }
    });
    present
        && [false, true]
            .into_iter()
            .all(|side| get(post, side) == selected_row(get(rows, side), get(ov.rows, side)))
}
fn apply_ov(rows: (Row, Row), link: Link, ov: Ov) -> Result<((Row, Row), Link), ()> {
    let mut post = rows;
    for side in [false, true] {
        if let Some(staged) = get(ov.rows, side) {
            let cur = get(rows, side);
            match staged {
                StRow::Put(val, false) if !matches!(cur, Row::Del(_)) => {
                    *slot(&mut post, side) = Row::Live(val, rver(cur).saturating_add(1));
                }
                StRow::Del(false) => *slot(&mut post, side) = Row::Del(rver(cur).saturating_add(1)),
                StRow::Put(..) | StRow::Del(true) => return Err(()),
            }
        }
    }
    let post_link = match ov.link {
        Some(StLink::Add(true) | StLink::Rem(true)) => return Err(()),
        Some(StLink::Add(false)) => Link::Live(lver(link).saturating_add(1)),
        Some(StLink::Rem(false)) => Link::Del(lver(link).saturating_add(1)),
        None => link,
    };
    if matches!(post_link, Link::Live(_))
        && (!matches!(post.0, Row::Live(..)) || !matches!(post.1, Row::Live(..)))
    {
        return Err(());
    }
    Ok((post, post_link))
}
impl Model for OvModel {
    type State = OvState;
    type Action = OvAct;
    fn init_states(&self) -> Vec<Self::State> {
        vec![OvState {
            rows: (Row::Absent, Row::Absent),
            link: Link::Absent,
            ov: None,
            flags: 0,
        }]
    }
    fn actions(&self, state: &Self::State, acts: &mut Vec<Self::Action>) {
        let Some(ov) = state.ov else {
            acts.push(OvAct::Begin);
            return;
        };
        for side in [false, true] {
            let cur = get(state.rows, side);
            if get(ov.rows, side).is_none() && rver(cur) < 3 {
                acts.push(OvAct::Put(side, 1, false));
                if (state.flags & O_CONF) == 0 {
                    acts.push(OvAct::Put(side, 2, true));
                }
                if matches!(cur, Row::Live(..)) {
                    acts.push(OvAct::Del(side, false));
                }
            }
        }
        if ov.link.is_none() && lver(state.link) < 3 {
            acts.push(OvAct::Link(true, false));
            if matches!(state.link, Link::Live(_)) {
                acts.push(OvAct::Link(false, false));
            }
        }
        if ov.rows.0.is_some() || ov.rows.1.is_some() || ov.link.is_some() {
            if !ov.read {
                acts.push(OvAct::Read);
            }
            acts.extend([OvAct::Abort, OvAct::Commit]);
        }
    }
    fn next_state(&self, last: &Self::State, act: Self::Action) -> Option<Self::State> {
        let mut st = last.clone();
        match act {
            OvAct::Begin => {
                if st.ov.is_some() {
                    return None;
                }
                st.ov = Some(Ov::default());
            }
            OvAct::Put(side, val, stale) => {
                let ov = st.ov.as_mut()?;
                *slot(&mut ov.rows, side) = Some(StRow::Put(val, stale));
                ov.read = false;
            }
            OvAct::Del(side, stale) => {
                let ov = st.ov.as_mut()?;
                *slot(&mut ov.rows, side) = Some(StRow::Del(stale));
                ov.read = false;
            }
            OvAct::Link(add, stale) => {
                let ov = st.ov.as_mut()?;
                ov.link = Some(if add {
                    StLink::Add(stale)
                } else {
                    StLink::Rem(stale)
                });
                ov.read = false;
            }
            OvAct::Read => {
                let ov = st.ov.as_mut()?;
                for side in [false, true] {
                    let cur = get(st.rows, side);
                    let staged = get(ov.rows, side);
                    let ver = rver(cur).saturating_add(1);
                    let expected = match staged {
                        Some(StRow::Put(val, _)) => Row::Live(val, ver),
                        Some(StRow::Del(_)) => {
                            st.flags |= O_DEL;
                            Row::Del(ver)
                        }
                        None => cur,
                    };
                    if selected_row(cur, staged) != expected {
                        st.flags |= O_RYOW;
                    }
                }
                ov.read = true;
            }
            OvAct::Abort => {
                let ov = st.ov.take()?;
                let pre = (st.rows, st.link);
                if self.0
                    && let Some(StRow::Put(val, _)) = ov.rows.0
                {
                    st.rows.0 = Row::Live(val, 1);
                }
                st.flags |= if (st.rows, st.link) == pre {
                    O_ABRT
                } else {
                    O_ISO
                };
            }
            OvAct::Commit => {
                let ov = st.ov.take()?;
                match apply_ov(st.rows, st.link, ov) {
                    Ok((pr, pl)) => {
                        if !selectors_agree(st.rows, st.link, ov, pr, pl) {
                            st.flags |= O_DET;
                        }
                        if matches!(pl, Link::Live(_)) {
                            st.flags |= O_LINK;
                        }
                        (st.rows, st.link) = (pr, pl);
                    }
                    Err(()) => st.flags |= O_CONF,
                }
            }
        }
        Some(st)
    }
    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::<Self>::always("overlay-read-your-own-writes", |_, s| {
                (s.flags & O_RYOW) == 0
            }),
            Property::<Self>::always("base-isolation-on-abort", |_, s| (s.flags & O_ISO) == 0),
            Property::<Self>::always("merge-agrees-with-kernel-selectors", |_, s| {
                (s.flags & O_DET) == 0
            }),
            Property::<Self>::sometimes("put-link-commit", |_, s| (s.flags & O_LINK) != 0),
            Property::<Self>::sometimes("delete-excludes-before", |_, s| (s.flags & O_DEL) != 0),
            Property::<Self>::sometimes("conflict-refusal-preserves-base", |_, s| {
                (s.flags & O_CONF) != 0
            }),
            Property::<Self>::sometimes("abort-preserves-base", |_, s| (s.flags & O_ABRT) != 0),
        ]
    }
}
#[test]
fn stateright_commit_overlay_bfs_and_host_parity() {
    let clean = OvModel(false).checker().threads(1).spawn_bfs().join();
    clean.assert_properties();
    assert!(clean.is_done(), "BFS frontier was not exhausted");
    assert_eq!(clean.unique_state_count(), 16_908, "OvModel frontier");
    let search = OvModel(true).checker().threads(1).finish_when(AnyFailures);
    let mutant = search.spawn_bfs().join();
    assert!(mutant.discovery("base-isolation-on-abort").is_some());
    let new_cell = MemoryCell::<LawEvent, LawCommand, LawInput>::sim_new;
    let (mut cell_a, mut cell_b) = (new_cell(), new_cell());
    let (mut rows, mut link) = ((Row::Absent, Row::Absent), Link::Absent);
    let lkey = LinkKey::new(law_key(0), LAW_LINK, law_key(1));
    let mk = |r0, r1, link| Ov {
        rows: (r0, r1),
        link,
        read: true,
    };
    let put = |v| Some(StRow::Put(v, false));
    let steps = [
        mk(put(1), put(2), Some(StLink::Add(false))),
        mk(Some(StRow::Put(9, true)), None, None),
        mk(Some(StRow::Del(false)), None, None),
        mk(Some(StRow::Del(false)), None, Some(StLink::Rem(false))),
        mk(put(3), None, None),
    ];
    for ov in steps {
        let writes = [false, true]
            .into_iter()
            .filter_map(|side| {
                let (cur, key) = (rver(get(rows, side)), law_key(u8::from(side)));
                let ver =
                    |stale| FactVersion(u64::from(if stale { cur.saturating_add(1) } else { cur }));
                Some(match get(ov.rows, side)? {
                    StRow::Put(val, stale) => put_fact(key, ver(stale), law_values(val)),
                    StRow::Del(stale) => delete_fact(key, ver(stale)),
                })
            })
            .collect();
        let links = ov
            .link
            .into_iter()
            .map(|sl| {
                let cur = lver(link);
                let ver =
                    |stale| FactVersion(u64::from(if stale { cur.saturating_add(1) } else { cur }));
                match sl {
                    StLink::Add(stale) => add_link(lkey.clone(), ver(stale), JsonObject::new()),
                    StLink::Rem(stale) => remove_link(lkey.clone(), ver(stale)),
                }
            })
            .collect();
        let commit = commit_writes_and_links(writes, links);
        let (mr, ra, rb) = (
            apply_ov(rows, link, ov),
            cell_a.commit(commit.clone()),
            cell_b.commit(commit),
        );
        assert_eq!((mr.is_ok(), ra.is_ok()), (rb.is_ok(), rb.is_ok()));
        if let Ok((pr, pl)) = mr {
            (rows, link) = (pr, pl);
        }
        for side in [false, true] {
            let key = law_key(u8::from(side));
            let (sa, sb) = (cell_a.load(&key).ok(), cell_b.load(&key).ok());
            assert_eq!(sa, sb);
            let row = get(rows, side);
            let expected = match row {
                Row::Live(val, _) => Some(law_values(val)),
                Row::Absent | Row::Del(_) => None,
            };
            assert_eq!(sa.as_ref().and_then(|st| st.values.clone()), expected);
            assert_eq!(sa.map(|st| st.version.0), Some(u64::from(rver(row))));
        }
        let loaded = cell_a.load_link(&lkey).ok();
        let actual = loaded.map(|st| (st.version.0, st.exists()));
        let expected = (u64::from(lver(link)), matches!(link, Link::Live(_)));
        assert_eq!(actual, Some(expected));
    }
}
