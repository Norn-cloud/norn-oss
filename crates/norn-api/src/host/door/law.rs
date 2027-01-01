use std::sync::Arc;

use hegel::TestCase;
use hegel::generators as gs;
use norn_cell::CellError;
use norn_cell::engine::NativeEngine;
use norn_ir::RuntimeObject;
use norn_kernel::LogicalTime;

use super::{ActionCell, Door};
use crate::action_cell::admitted_store_on;
use crate::clock::ManualClock;
use crate::ints;

#[derive(Debug, Clone, Copy)]
enum Moves {
    Clock(u64),
    Workspace(u64),
}

impl Moves {
    fn happens(self, clock: &ManualClock, cell: &mut ActionCell<NativeEngine>) {
        match self {
            Self::Clock(to) => clock.advance_to(to),
            Self::Workspace(to) => cell.advance_to(LogicalTime::from_millis(to)),
        }
    }
}

#[hegel::test(crate::hegel_cases(60))]
fn a_read_keeps_its_time_when_the_clock_or_the_workspace_moves_on(tc: TestCase) {
    let engine = NativeEngine::open_in_memory().expect("open");
    let store = admitted_store_on(engine, &[], |model| Ok::<_, CellError>(model.clone()));
    let mut cell = ActionCell::new(store, "org_demo/dev", |_| RuntimeObject::new()).expect("cell");
    let clock = Arc::new(ManualClock::at(tc.draw(ints(1, 40_u64))));
    let door = Door::new(Arc::clone(&clock));
    for _ in 0..tc.draw(ints(1, 4_usize)) {
        let mut moves = Vec::new();
        for _ in 0..tc.draw(ints(1, 6_usize)) {
            let to = tc.draw(ints(0, 90_u64));
            moves.push(tc.draw(gs::sampled_from(vec![
                Moves::Clock(to),
                Moves::Workspace(to),
            ])));
        }
        let (before, during) = moves.split_at(tc.draw(ints(0, moves.len())));
        for step in before {
            step.happens(&clock, &mut cell);
        }
        let present = clock.present().max(cell.now()).as_millis();
        assert_eq!(door.now(&cell), present, "{before:?}");
        let held = clock.hold();
        assert_eq!(door.now(&cell), present, "{before:?}");
        for step in during {
            step.happens(&clock, &mut cell);
            assert_eq!(door.now(&cell), present, "{before:?} {during:?}");
        }
        drop(held);
        let present = clock.present().max(cell.now()).as_millis();
        assert_eq!(door.now(&cell), present, "{before:?} {during:?}");
    }
}
