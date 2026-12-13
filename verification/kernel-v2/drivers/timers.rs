use super::*;
use norn_kernel::TimerId;
use norn_kernel::timer_schedule::{deadline, effective_now};
#[path = "stream.rs"]
mod stream;

#[test]
fn trace_timers() -> stream::Result {
    let mut host = LawSqlite::<false>::sim_new();
    let empty = json!({"status":"Empty","due":0,"incarnation":0,"moved":false});
    let mut state = json!({"a":empty,"b":empty,"floor":0,"last":-1,"clamped":false,"overflow":false,"tied":false});
    stream::record(|action, a| {
        let now = host.cell.now().as_millis();
        let id = if a[0] == true { "b" } else { "a" };
        match action {
            "init" => (),
            "clock" => {
                let sample = a[0].as_u64().ok_or("sample")?;
                host.sim_advance_to(LogicalTime::from_millis(sample));
                let floor = host.cell.now().as_millis();
                assert_eq!(floor, effective_now(sample, now));
                state["floor"] = json!(floor);
                state["clamped"] = json!(sample != floor);
            }
            "overflow_probe" => state["overflow"] = json!(deadline(now, now, u64::MAX).is_none()),
            "schedule" => {
                let delay = a[1].as_u64().ok_or("delay")?;
                let due = deadline(now, now, delay).ok_or("deadline")?;
                let old = host.sim_timers().into_iter().find(|t| t.timer.id.0 == id);
                let incarnation = state[id]["incarnation"]
                    .as_u64()
                    .ok_or("incarnation")?
                    .saturating_add(1);
                let timer = Timer {
                    id: TimerId(id.into()),
                    due: LogicalTime::from_millis(due),
                    payload: LawInput::Timer(u8::try_from(incarnation)?),
                };
                host.commit(CellCommit {
                    effects: vec![Effect::Schedule(timer)],
                    ..CellCommit::empty()
                })
                .expect("schedule");
                let pending = host
                    .sim_timers()
                    .into_iter()
                    .find(|t| t.timer.id.0 == id)
                    .ok_or("timer")?;
                assert!(
                    old.as_ref()
                        .is_none_or(|t| t.incarnation != pending.incarnation)
                );
                let LawInput::Timer(n) = pending.timer.payload else {
                    return Err("payload".into());
                };
                state[id] = json!({"status":"Pending","due":pending.timer.due.as_millis(),"incarnation":n,"moved":old.is_some()});
            }
            "cancel" => {
                host.commit(CellCommit {
                    effects: vec![Effect::CancelTimer(TimerId(id.into()))],
                    ..CellCommit::empty()
                })
                .expect("cancel");
                assert!(host.sim_timers().iter().all(|t| t.timer.id.0 != id));
                assert!(host.clock()?.is_none_or(|t| t.timer.id.0 != id));
                state[id]["status"] = json!("Cancelled");
            }
            "fire" => {
                let due = host.clock()?.ok_or("no due timer")?;
                let ties = host
                    .sim_timers()
                    .iter()
                    .filter(|t| t.timer.due == due.timer.due)
                    .count();
                let consume = CellCommit::empty().consuming(due.consumed());
                host.commit(consume.clone()).expect("consume");
                assert!(matches!(
                    host.commit(consume),
                    Err(CommitError::NotPending { .. })
                ));
                state[&due.timer.id.0]["status"] = json!("Fired");
                state["last"] = json!(now);
                state["tied"] = json!(ties > 1);
            }
            _ => return Err(action.to_owned().into()),
        }
        Ok(state.clone())
    })
}
