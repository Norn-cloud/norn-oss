use crate::support::{add_link, commit_writes_and_links, delete_fact, put_fact, remove_link};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::timer_schedule::{TimerDeadline, next_due};
use norn_kernel::{
    CellCommit, CellHost, CommitError, Effect, FactVersion, LinkKey, LogicalTime, Timer, TimerId,
};
use norn_testkit::cell_host::{
    LAW_LINK, LawCommand, LawEvent, LawInput, MemoryCell, SimulatedCell, law_key, law_values,
};

#[test]
fn timer_selection_matches_host_after_cancellation_and_reschedule() {
    norn_testkit::finite::check_property(13..=16, |a| {
        for b in 13..=16 {
            let mut cell = MemoryCell::<LawEvent, LawCommand, LawInput>::sim_new();
            cell.advance_to(LogicalTime::from_millis(10));
            let sched = |id: &str, due: u64, payload: u8| {
                Effect::Schedule(Timer {
                    id: TimerId(id.into()),
                    due: LogicalTime::from_millis(due),
                    payload: LawInput::Timer(payload),
                })
            };
            for effects in [
                vec![sched("b", 11, 1), sched("a", a, 2), sched("c", 12, 3)],
                vec![Effect::CancelTimer(TimerId("c".into())), sched("b", b, 4)],
            ] {
                let mut commit = CellCommit::empty();
                commit.effects = effects;
                assert!(cell.commit(commit).is_ok());
            }
            let mut pending = vec![
                TimerDeadline { id: "b", due: b },
                TimerDeadline { id: "a", due: a },
            ];
            for now in 12..=16 {
                cell.advance_to(LogicalTime::from_millis(now));
                loop {
                    let expected = pending
                        .iter()
                        .filter(|t| t.due <= now)
                        .map(|t| (t.due, t.id))
                        .min();
                    assert_eq!(next_due(&pending, now, 10).map(|t| (t.due, t.id)), expected);
                    let delivery = cell.clock().unwrap();
                    assert_eq!(
                        delivery
                            .as_ref()
                            .map(|d| (d.timer.due.as_millis(), d.timer.id.0.as_str())),
                        expected
                    );
                    let Some(due) = delivery else { break };
                    pending.retain(|t| t.id != due.timer.id.0);
                    let commit = CellCommit::empty().consuming(due.consumed());
                    assert!(cell.commit(commit.clone()).is_ok());
                    assert!(matches!(
                        cell.commit(commit),
                        Err(CommitError::NotPending { .. })
                    ));
                }
            }
            assert_eq!(pending, Vec::new());
        }
    });
}
const fn get<T: Copy>(pair: (T, T), side: bool) -> T {
    if side { pair.1 } else { pair.0 }
}
const fn slot<T>(pair: &mut (T, T), side: bool) -> &mut T {
    if side { &mut pair.1 } else { &mut pair.0 }
}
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
}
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
#[test]
fn overlay_commits_match_the_row_and_edge_model() {
    norn_testkit::finite::check_property(1..=16, |value| {
        let new_cell = MemoryCell::<LawEvent, LawCommand, LawInput>::sim_new;
        let (mut cell_a, mut cell_b) = (new_cell(), new_cell());
        let (mut rows, mut link) = ((Row::Absent, Row::Absent), Link::Absent);
        let lkey = LinkKey::new(law_key(0), LAW_LINK, law_key(1));
        let mk = |r0, r1, link| Ov {
            rows: (r0, r1),
            link,
        };
        let put = |v| Some(StRow::Put(v, false));
        let steps = [
            mk(put(value), put(2), Some(StLink::Add(false))),
            mk(Some(StRow::Put(value, true)), None, None),
            mk(Some(StRow::Del(false)), None, None),
            mk(Some(StRow::Del(false)), None, Some(StLink::Rem(false))),
            mk(put(3), None, None),
        ];
        for ov in steps {
            let writes = [false, true]
                .into_iter()
                .filter_map(|side| {
                    let (cur, key) = (rver(get(rows, side)), law_key(u8::from(side)));
                    let ver = |stale| {
                        FactVersion(u64::from(if stale { cur.saturating_add(1) } else { cur }))
                    };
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
                    let ver = |stale| {
                        FactVersion(u64::from(if stale { cur.saturating_add(1) } else { cur }))
                    };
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
    });
}
