//! Exhaustive Stateright BFS protocol models and differential host checks for
//! `norn_kernel::timer_schedule` and `commit/overlay_core`.
use crate::support::{add_link, commit_writes_and_links, delete_fact, put_fact, remove_link};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::timer_schedule::{TimerDeadline, deadline, effective_now, next_due};
use norn_kernel::{
    CellCommit, CellHost, Consumed, Effect, FactVersion, LinkKey, LogicalTime, Timer, TimerId,
};
use norn_testkit::cell_host::{
    LAW_LINK, LawCommand, LawEvent, LawInput, MemoryCell, SimulatedCell, law_key, law_values,
};
use stateright::{Checker, Model, Property};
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
    Retry(bool),
}
struct TModel(bool);
const fn tid(side: bool) -> &'static str {
    if side { "b" } else { "a" }
}
const fn tget(slots: (Slot, Slot), side: bool) -> Slot {
    if side { slots.1 } else { slots.0 }
}
const fn tmut(slots: &mut (Slot, Slot), side: bool) -> &mut Slot {
    if side { &mut slots.1 } else { &mut slots.0 }
}
impl TModel {
    fn fire(&self, st: &mut TState) -> Option<()> {
        let mut fwd = Vec::new();
        for side in [false, true] {
            match tget(st.slots, side) {
                Slot::Pending(due, ..) => fwd.push(TimerDeadline { due, id: tid(side) }),
                Slot::Cancelled(due, _) if self.0 => {
                    fwd.push(TimerDeadline { due, id: tid(side) });
                }
                Slot::Absent(_) | Slot::Cancelled(..) | Slot::Fired(_) => {}
            }
        }
        let mut rev = fwd.clone();
        rev.reverse();
        let chosen = next_due(&fwd, st.floor, st.floor).copied();
        if chosen != next_due(&rev, st.floor, st.floor).copied() {
            st.flags |= T_ORD;
        }
        let chosen = chosen?;
        let side = chosen.id != "a";
        if chosen.due > st.floor || st.last.is_some_and(|prev| st.floor < prev) {
            st.flags |= T_MONO;
        }
        if let Slot::Pending(other_due, ..) = tget(st.slots, !side)
            && other_due == chosen.due
            && !side
        {
            st.flags |= T_TIE;
        }
        match tget(st.slots, side) {
            Slot::Pending(_, inc, resched) => {
                if resched {
                    st.flags |= T_RES;
                }
                *tmut(&mut st.slots, side) = Slot::Fired(inc);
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
            match tget(state.slots, side) {
                Slot::Absent(inc) | Slot::Cancelled(_, inc) => {
                    if inc < 2 {
                        acts.extend([TAct::Sched(side, 0), TAct::Sched(side, 1)]);
                    }
                    if matches!(tget(state.slots, side), Slot::Cancelled(..)) {
                        acts.push(TAct::Cancel(side));
                    }
                }
                Slot::Pending(_, inc, _) => {
                    if inc < 2 {
                        acts.push(TAct::Sched(side, 2));
                    }
                    acts.push(TAct::Cancel(side));
                }
                Slot::Fired(_) => acts.push(TAct::Retry(side)),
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
                let due = deadline(st.floor, st.floor, delay).filter(|&d| d <= 4)?;
                let (inc, resched) = match tget(st.slots, side) {
                    Slot::Absent(n) | Slot::Cancelled(_, n) | Slot::Fired(n) => (n, false),
                    Slot::Pending(_, n, _) => (n, true),
                };
                *tmut(&mut st.slots, side) = Slot::Pending(due, inc.saturating_add(1), resched);
            }
            TAct::Cancel(side) => match tget(st.slots, side) {
                Slot::Pending(due, inc, _) => {
                    *tmut(&mut st.slots, side) = Slot::Cancelled(due, inc);
                }
                Slot::Cancelled(..) => {}
                Slot::Absent(_) | Slot::Fired(_) => return None,
            },
            TAct::Clock(sample) => {
                let now = effective_now(sample, st.floor);
                if now < st.floor || (sample < st.floor && now != st.floor) {
                    st.flags |= T_MONO;
                }
                if sample < st.floor {
                    st.flags |= T_CLAMP;
                }
                st.floor = now;
                for side in [false, true] {
                    if let Slot::Cancelled(due, _) = tget(st.slots, side)
                        && due <= st.floor
                    {
                        st.flags |= T_COK;
                    }
                }
            }
            TAct::Ovf => {
                let fl = st.floor.max(1);
                st.flags |= if deadline(fl, fl, u64::MAX).is_some() {
                    T_ORD
                } else {
                    T_OVF
                };
            }
            TAct::Fire => self.fire(&mut st)?,
            TAct::Retry(side) => {
                let Slot::Fired(_) = tget(st.slots, side) else {
                    return None;
                };
                let pending: Vec<_> = [false, true]
                    .into_iter()
                    .filter_map(|pos| match tget(st.slots, pos) {
                        Slot::Pending(due, ..) => Some(TimerDeadline { due, id: tid(pos) }),
                        Slot::Absent(_) | Slot::Cancelled(..) | Slot::Fired(_) => None,
                    })
                    .collect();
                if next_due(&pending, st.floor, st.floor).is_some_and(|d| d.id == tid(side)) {
                    st.flags |= T_DUP;
                }
            }
        }
        Some(st)
    }
    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::<Self>::always("monotonic-clock-and-firing", |_, s| (s.flags & T_MONO) == 0),
            Property::<Self>::always("cancelled-timers-never-fire", |_, s| {
                (s.flags & T_CFIRE) == 0
            }),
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
    let run = |bug| {
        TModel(bug)
            .checker()
            .threads(1)
            .target_state_count(4_000)
            .spawn_bfs()
            .join()
    };
    let clean = run(false);
    assert!(clean.unique_state_count() >= 100);
    clean.assert_properties();
    assert!(run(true).discovery("cancelled-timers-never-fire").is_some());
    let mut cell = MemoryCell::<LawEvent, LawCommand, LawInput>::sim_new();
    let mut floor = 10_u64;
    cell.advance_to(LogicalTime::from_millis(floor));
    let sched = |id: &str, due: u64, payload: u8| {
        Effect::Schedule(Timer {
            id: TimerId(id.to_owned()),
            due: LogicalTime::from_millis(due),
            payload: LawInput::Timer(payload),
        })
    };
    assert_eq!(
        (deadline(floor, floor, 5), deadline(floor, floor, 2)),
        (Some(15), Some(12))
    );
    for effects in [
        vec![sched("b", 15, 1), sched("a", 15, 2), sched("c", 12, 3)],
        vec![
            Effect::CancelTimer(TimerId("c".to_owned())),
            sched("b", 20, 4),
        ],
    ] {
        assert!(
            cell.commit(CellCommit {
                effects,
                ..CellCommit::empty()
            })
            .is_ok()
        );
    }
    assert_eq!(effective_now(5, floor), 10);
    floor = effective_now(12, floor);
    cell.advance_to(LogicalTime::from_millis(floor));
    let mut pending = vec![
        TimerDeadline { due: 20, id: "b" },
        TimerDeadline { due: 15, id: "a" },
    ];
    assert_eq!(
        (next_due(&pending, 12, floor), cell.clock()),
        (None, Ok(None))
    );
    floor = effective_now(20, floor);
    cell.advance_to(LogicalTime::from_millis(floor));
    let mut fired = Vec::new();
    while let Some(exp) = next_due(&pending, 20, floor).copied() {
        let Ok(Some(due)) = cell.clock() else { break };
        assert_eq!(
            (due.timer.id.0.as_str(), due.timer.due.as_millis()),
            (exp.id, exp.due)
        );
        let consumes = Some(Consumed::Timer {
            id: due.timer.id,
            incarnation: due.incarnation,
        });
        assert!(
            cell.commit(CellCommit {
                consumes,
                ..CellCommit::empty()
            })
            .is_ok()
        );
        pending.retain(|t| t.id != exp.id);
        fired.push((exp.id, exp.due));
    }
    assert_eq!(
        (fired, cell.clock()),
        (vec![("a", 15), ("b", 20)], Ok(None))
    );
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
const fn rget(rows: (Row, Row), side: bool) -> Row {
    if side { rows.1 } else { rows.0 }
}
const fn rmut(rows: &mut (Row, Row), side: bool) -> &mut Row {
    if side { &mut rows.1 } else { &mut rows.0 }
}
const fn sget(rows: (Option<StRow>, Option<StRow>), side: bool) -> Option<StRow> {
    if side { rows.1 } else { rows.0 }
}
const fn smut(rows: &mut (Option<StRow>, Option<StRow>), side: bool) -> &mut Option<StRow> {
    if side { &mut rows.1 } else { &mut rows.0 }
}
fn apply_ov(rows: (Row, Row), link: Link, ov: Ov) -> Result<((Row, Row), Link), ()> {
    let mut post = rows;
    for side in [false, true] {
        if let Some(staged) = sget(ov.rows, side) {
            let cur = rget(rows, side);
            match staged {
                StRow::Put(val, false) if !matches!(cur, Row::Del(_)) => {
                    *rmut(&mut post, side) = Row::Live(val, rver(cur).saturating_add(1));
                }
                StRow::Del(false) => *rmut(&mut post, side) = Row::Del(rver(cur).saturating_add(1)),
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
            let cur = rget(state.rows, side);
            if sget(ov.rows, side).is_none() && rver(cur) < 3 {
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
                *smut(&mut ov.rows, side) = Some(StRow::Put(val, stale));
                ov.read = false;
            }
            OvAct::Del(side, stale) => {
                let ov = st.ov.as_mut()?;
                *smut(&mut ov.rows, side) = Some(StRow::Del(stale));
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
                    let cur = rget(st.rows, side);
                    let base_val = match cur {
                        Row::Live(val, _) => Some(val),
                        Row::Absent | Row::Del(_) => None,
                    };
                    let staged = sget(ov.rows, side);
                    let res = match staged {
                        Some(StRow::Put(val, _)) => Some(val),
                        Some(StRow::Del(_)) => None,
                        None => base_val,
                    };
                    match staged {
                        Some(StRow::Put(val, _)) if res != Some(val) => st.flags |= O_RYOW,
                        Some(StRow::Del(_)) => {
                            if res.is_some() {
                                st.flags |= O_RYOW;
                            }
                            if matches!(cur, Row::Live(..)) {
                                st.flags |= O_DEL;
                            }
                        }
                        None if res != base_val => st.flags |= O_RYOW,
                        Some(StRow::Put(..)) | None => {}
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
                let (r1, r2) = (
                    apply_ov(st.rows, st.link, ov),
                    apply_ov(st.rows, st.link, ov),
                );
                if r1 != r2 {
                    st.flags |= O_DET;
                }
                match r1 {
                    Ok((pr, pl)) => {
                        if matches!(
                            (pl, pr.0, pr.1),
                            (Link::Live(_), Row::Live(..), Row::Live(..))
                        ) {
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
            Property::<Self>::always("merge-determinism", |_, s| (s.flags & O_DET) == 0),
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
    let run = |bug| {
        OvModel(bug)
            .checker()
            .threads(1)
            .target_state_count(1_500)
            .spawn_bfs()
            .join()
    };
    let clean = run(false);
    assert!(clean.unique_state_count() >= 100);
    clean.assert_properties();
    assert!(run(true).discovery("base-isolation-on-abort").is_some());
    let (mut cell_a, mut cell_b) = (
        MemoryCell::<LawEvent, LawCommand, LawInput>::sim_new(),
        MemoryCell::<LawEvent, LawCommand, LawInput>::sim_new(),
    );
    let (mut rows, mut link) = ((Row::Absent, Row::Absent), Link::Absent);
    let lkey = LinkKey::new(law_key(0), LAW_LINK, law_key(1));
    let mk = |r0, r1, link| Ov {
        rows: (r0, r1),
        link,
        read: true,
    };
    let steps = [
        mk(
            Some(StRow::Put(1, false)),
            Some(StRow::Put(2, false)),
            Some(StLink::Add(false)),
        ),
        mk(Some(StRow::Put(9, true)), None, None),
        mk(Some(StRow::Del(false)), None, None),
        mk(Some(StRow::Del(false)), None, Some(StLink::Rem(false))),
        mk(Some(StRow::Put(3, false)), None, None),
    ];
    for ov in steps {
        let writes = [false, true]
            .into_iter()
            .filter_map(|side| {
                let (cur, key) = (rver(rget(rows, side)), law_key(u8::from(side)));
                let ver =
                    |stale| FactVersion(u64::from(if stale { cur.saturating_add(1) } else { cur }));
                Some(match sget(ov.rows, side)? {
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
            assert_eq!(
                sa.map(|st| st.version.0),
                Some(u64::from(rver(rget(rows, side))))
            );
        }
        assert_eq!(
            cell_a
                .load_link(&lkey)
                .ok()
                .map(|st| (st.version.0, st.exists())),
            Some((u64::from(lver(link)), matches!(link, Link::Live(_))))
        );
    }
}
