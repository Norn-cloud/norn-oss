use hegel::TestCase;
use hegel::generators as gs;
use norn_kernel::LogicalTime;

use super::{Clock as _, HELD, HeldTime, ManualClock};
use crate::ints;

#[derive(Debug, Clone, Copy)]
struct Kept {
    clock: usize,
    at: u64,
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Advance,
    AdvanceElsewhere,
    Hold,
    LetGo,
    NotBefore,
    Saved,
}

#[hegel::test(crate::hegel_cases(200))]
fn a_held_time_stays_for_its_own_thread_and_clock_until_it_is_let_go(tc: TestCase) {
    HELD.set(None);
    let clocks = [ManualClock::at(10), ManualClock::at(20)];
    let mut present = [10_u64, 20];
    let mut kept: Vec<Kept> = Vec::new();
    let mut held: Vec<HeldTime<'_>> = Vec::new();
    for _ in 0..tc.draw(ints(1, 24_usize)) {
        let which = tc.draw(ints(0, 1_usize));
        let time = tc.draw(ints(0, 60_u64));
        let clock = &clocks[which];
        let step = tc.draw(gs::sampled_from(vec![
            Step::Advance,
            Step::AdvanceElsewhere,
            Step::Hold,
            Step::LetGo,
            Step::NotBefore,
            Step::Saved,
        ]));
        let here = kept.last().copied().filter(|kept| kept.clock == which);
        match step {
            Step::Advance => {
                clock.advance_to(time);
                present[which] = present[which].max(time);
            }
            Step::AdvanceElsewhere => {
                std::thread::scope(|threads| {
                    threads.spawn(|| clock.advance_to(time));
                });
                present[which] = present[which].max(time);
            }
            Step::Hold => {
                held.push(clock.hold());
                kept.push(here.unwrap_or(Kept {
                    clock: which,
                    at: present[which],
                }));
            }
            Step::LetGo => {
                let before_top = kept.last().copied();
                drop(held.pop());
                if let Some(ended) = kept.pop()
                    && let Some(outer) = kept.last_mut()
                    && outer.clock == ended.clock
                {
                    outer.at = outer.at.max(ended.at);
                }
                if let Some(ended) = before_top
                    && kept.last().is_some_and(|outer| outer.clock == ended.clock)
                    && let Some(active) = clocks.get(ended.clock)
                {
                    assert!(
                        active.now().as_millis() >= ended.at,
                        "{step:?} {which} {time}"
                    );
                }
            }
            Step::Saved => {
                clock.raise_held(LogicalTime::from_millis(time));
                if let Some(last) = kept.last_mut().filter(|kept| kept.clock == which) {
                    last.at = last.at.max(time);
                }
            }
            Step::NotBefore => {
                let free = present[which].max(time);
                let wanted = here.map_or(free, |here| here.at);
                let told = clock.not_before(LogicalTime::from_millis(time));
                assert_eq!(told.as_millis(), wanted, "{step:?} {which} {time}");
            }
        }
        assert_eq!(
            clock.is_held(),
            kept.last().is_some_and(|last| last.clock == which)
        );
        let told = clocks.each_ref().map(|clock| clock.present().as_millis());
        assert_eq!(told, present, "{step:?} {which} {time}");
        let now = || clocks.each_ref().map(|clock| clock.now().as_millis());
        let mut here = present;
        if let Some(last) = kept.last() {
            here[last.clock] = last.at;
        }
        assert_eq!(now(), here, "{step:?} {which} {time}");
        let elsewhere = std::thread::scope(|threads| threads.spawn(now).join());
        assert_eq!(elsewhere.ok(), Some(present), "{step:?} {which} {time}");
    }
    while held.pop().is_some() {}
    assert!(HELD.get().is_none());
}

#[hegel::test(crate::hegel_cases(64))]
fn dropping_a_nested_hold_never_moves_held_time_backwards(tc: TestCase) {
    HELD.set(None);
    let t0 = tc.draw(ints(0, 50_u64));
    let other_t0 = tc.draw(ints(0, 50_u64));
    let clock = ManualClock::at(t0);
    let other = ManualClock::at(other_t0);
    let depth = tc.draw(ints(2, 5_usize));
    let outer = clock.hold();
    let mut nested = Vec::with_capacity(depth);
    for _ in 1..depth {
        nested.push(clock.hold());
    }
    let mut floor = t0;
    while let Some(inner) = nested.pop() {
        let raise = tc.draw(ints(0, 120_u64));
        clock.raise_held(LogicalTime::from_millis(raise));
        floor = floor.max(raise);
        assert_eq!(clock.now().as_millis(), floor);
        if tc.draw(gs::booleans()) {
            let foreign = other.hold();
            other.raise_held(LogicalTime::from_millis(tc.draw(ints(0, 200_u64))));
            drop(foreign);
            assert_eq!(clock.now().as_millis(), floor);
        }
        drop(inner);
        assert!(clock.is_held());
        assert_eq!(clock.now().as_millis(), floor);
    }
    drop(outer);
    assert!(!clock.is_held());
    assert!(HELD.get().is_none());
}
