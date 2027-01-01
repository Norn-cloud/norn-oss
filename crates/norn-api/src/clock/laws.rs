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
                drop(held.pop());
                kept.pop();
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
