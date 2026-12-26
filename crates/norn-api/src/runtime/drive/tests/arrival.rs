use std::cell::RefCell;
use std::collections::VecDeque;

use super::{Fixture, MAX_AGE_MS, NOW, Test, intent};
use crate::ints;
use crate::runtime::drive::Intent;
use crate::runtime::drive::operation::field;

const STEP: u64 = MAX_AGE_MS / 4;

thread_local! {
    static TIMES: RefCell<VecDeque<u64>> = const { RefCell::new(VecDeque::new()) };
}

fn next_time() -> Option<u64> {
    TIMES.with_borrow_mut(|times| {
        if times.len() > 1 {
            times.pop_front()
        } else {
            times.front().copied()
        }
    })
}

fn recorded_times(claim: u64, check: u64, arrival: u64) -> Test<Vec<u64>> {
    let fixture = Fixture::new()?;
    let mut host = fixture.pending_release("arrival.db")?;
    host.clock = next_time;
    TIMES.with_borrow_mut(|times| *times = [NOW].into());
    let session = host
        .session(&fixture.reviewer)
        .map_err(|error| error.explanation)?;
    let access = host
        .write_access(&session)
        .map_err(|error| error.explanation)?;
    let record = host
        .record(access.observation())
        .map_err(|error| error.explanation)?;
    let key = field(&record, "approval").map_err(|error| error.explanation)?;
    let requested: Intent = serde_json::from_value(intent())?;
    let before = host.cell.head_commit_seq().ok_or("missing head")?;
    TIMES.with_borrow_mut(|times| *times = [NOW, claim, check, arrival].into());
    let _delivered = host
        .deliver(&access, &requested, key)
        .map_err(|error| error.explanation)?;
    let cell = host.cell.host().cell().map_err(|error| error.explanation)?;
    let receipts = cell.owner().read().receipts_after(before, 8)?;
    Ok(receipts
        .iter()
        .map(|receipt| receipt.body.logical_time)
        .collect())
}

#[hegel::test(crate::hegel_cases(8))]
fn the_claim_and_the_result_carry_their_own_times(tc: hegel::TestCase) {
    let claim = NOW.saturating_add(tc.draw(ints(1, STEP)));
    let check = claim.saturating_add(tc.draw(ints(1, STEP)));
    let arrival = check.saturating_add(tc.draw(ints(1, STEP)));
    let recorded = recorded_times(claim, check, arrival);
    assert!(
        recorded
            .as_ref()
            .is_ok_and(|times| *times == [claim, arrival]),
        "recorded {recorded:?}, expected [{claim}, {arrival}] around the check at {check}"
    );
}
