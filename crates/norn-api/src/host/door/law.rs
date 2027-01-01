use std::sync::Arc;

use hegel::TestCase;
use hegel::generators as gs;
use norn_cell::CellError;
use norn_cell::engine::NativeEngine;
use norn_ir::RuntimeObject;
use norn_kernel::LogicalTime;

use crate::action_cell::admitted_store_on;
use crate::clock::{Clock as _, ManualClock};
use crate::host::DevHost;
use crate::ints;
use crate::scope::demo_scope;

#[derive(Debug, Clone, Copy)]
enum Moves {
    Clock,
    Workspace,
    Observed,
}

#[hegel::test(crate::hegel_cases(60))]
fn the_clock_follows_the_workspace_and_a_read_follows_only_what_is_saved(tc: TestCase) {
    let engine = NativeEngine::open_in_memory().expect("open");
    let store = admitted_store_on(engine, &[], |model| Ok::<_, CellError>(model.clone()));
    let mut time = tc.draw(ints(1, 40_u64));
    let clock = Arc::new(ManualClock::at(time));
    let host = DevHost::from_store(store, demo_scope(), |_| RuntimeObject::new())
        .map(|host| host.with_clock(Arc::clone(&clock)));
    let host = host.map_err(|refusal| refusal.explanation).expect("host");
    let mut own = 0;
    let mut held = None;
    for _ in 0..tc.draw(ints(1, 12_usize)) {
        if tc.draw(gs::booleans()) {
            held = if held.is_some() {
                None
            } else {
                Some((clock.hold(), time))
            };
        }
        let moves = gs::sampled_from(vec![Moves::Clock, Moves::Workspace, Moves::Observed]);
        let (moves, to) = (tc.draw(moves), tc.draw(ints(0, 90_u64)));
        let at = LogicalTime::from_millis(to);
        time = time.max(to);
        if !matches!(moves, Moves::Clock) {
            own = own.max(to);
        }
        let wanted = held.as_ref().map_or(time, |(_held, began)| own.max(*began));
        match moves {
            Moves::Clock => clock.advance_to(to),
            Moves::Workspace => {
                let moved = host.cell().map(|mut cell| {
                    cell.advance_to(at);
                    host.door.now(&cell)
                });
                assert_eq!(moved.ok(), Some(wanted), "{to}");
            }
            Moves::Observed => assert!(host.observing_raw(|cell| cell.advance_to(at)).is_ok()),
        }
        assert_eq!(clock.present().as_millis(), time, "{moves:?} {to}");
        let today = host.cell().map(|cell| host.door.now(&cell));
        assert_eq!(today.ok(), Some(wanted), "{moves:?} {to}");
        assert_eq!(clock.now().as_millis(), wanted, "{moves:?} {to}");
    }
}
