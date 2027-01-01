use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use hegel::generators as gs;
use norn_api::live::{HeldBudget, LiveReads, Outgoing};
use serde_json::json;

use crate::live_updates::{Cell, PEOPLE, Row, Screen, World, one_of};

const LAST_PERSON: usize = PEOPLE.len() - 1;

struct Shop {
    cell: Cell,
    reads: LiveReads,
    screens: Vec<Screen>,
}

fn shop(budget: &Arc<HeldBudget>, id: u8) -> Shop {
    let everyone: BTreeSet<_> = (0..PEOPLE.len()).collect();
    let row = |place: u8| Row {
        id: id.wrapping_mul(16).wrapping_add(place),
        edits: 1,
        readers: everyone.clone(),
    };
    let world = World {
        rows: (0..(id % 12).saturating_add(4)).map(row).collect(),
        ..World::default()
    };
    Shop {
        cell: Cell(RefCell::new(world), RefCell::default()),
        reads: LiveReads::within(Arc::clone(budget)),
        screens: Vec::new(),
    }
}

fn pack(out: &[Outgoing]) {
    for outgoing in out {
        if let Outgoing::Message(text) = outgoing {
            let _frame = text.clone().pack(true);
        }
    }
}

impl Shop {
    fn open(&mut self, who: usize, page: usize) -> Screen {
        let mut screen = Screen::open(who, &self.cell);
        let path = format!("/v1/objects/demo.Row?limit={page}");
        let ask = json!({ "type": "subscribe", "id": "s", "path": path }).to_string();
        let out = screen.session.receive(&self.reads, &self.cell, &ask);
        pack(&out);
        screen.settle(&self.cell, out);
        screen
    }

    fn save(&mut self, pick: usize) {
        let mut world = self.cell.0.borrow_mut();
        let row = pick.checked_rem(world.rows.len()).unwrap_or_default();
        world.edit(row);
        world.saved();
        drop(world);
        self.reads.committed(&self.cell, None);
        for screen in &mut self.screens {
            let out = screen.session.pulse(&self.reads, &self.cell);
            pack(&out);
            screen.settle(&self.cell, out);
        }
    }
}

#[hegel::test(crate::hegel_cases(150))]
fn cells_share_one_budget_without_sharing_an_answer(tc: hegel::TestCase) {
    let limit = tc.draw(crate::ints(2_000_usize, 40_000));
    let budget = Arc::new(HeldBudget::new(limit));
    let mut next = 0_u8;
    let mut shops = Vec::new();
    for _ in 0..tc.draw(crate::ints(1_usize, 40)) {
        let pick = tc.draw(crate::ints(0_usize, 255));
        let action = tc.draw(crate::ints(0_u8, 9));
        let many = shops.len();
        if action == 0 || many == 0 {
            shops.push(shop(&budget, next));
            next = next.wrapping_add(1);
        } else if action == 1 {
            shops.swap_remove(pick.checked_rem(many).unwrap());
        } else if let Some(shop) = shops.get_mut(pick.checked_rem(many).unwrap()) {
            match action {
                2..=5 => {
                    let screen = shop.open(one_of(pick), pick);
                    if action < 4 {
                        shop.screens.push(screen);
                    }
                }
                6 | 7 if !shop.screens.is_empty() => {
                    let place = pick.checked_rem(shop.screens.len()).unwrap();
                    shop.screens.swap_remove(place);
                }
                _ => shop.save(pick),
            }
        }
        let held = shops.iter().map(|shop: &Shop| shop.reads.held_bytes());
        assert_eq!(budget.bytes_used(), held.sum::<usize>());
    }
    for shop in &mut shops {
        shop.screens.clear();
    }
    assert!(budget.bytes_used() <= limit, "{}", budget.bytes_used());
    let mut last = shop(&budget, next);
    for page in 0..300 {
        let _left = last.open(0, page);
    }
    assert!(
        budget.bytes_used() <= limit.saturating_mul(2),
        "{}",
        budget.bytes_used()
    );
    drop((shops, last));
    assert_eq!(budget.bytes_used(), 0);
}

#[hegel::test(crate::hegel_cases(200))]
fn readers_may_leave_in_any_order(tc: hegel::TestCase) {
    let budget = Arc::new(HeldBudget::new(tc.draw(crate::ints(1_000_usize, 12_000))));
    let mut shops: Vec<_> = (0..tc.draw(crate::ints(1_u8, 3)))
        .map(|id| shop(&budget, id))
        .collect();
    for _ in 0..tc.draw(crate::ints(1_usize, 12)) {
        let place = tc.draw(crate::ints(0_usize, shops.len().saturating_sub(1)));
        let (who, page) = (
            tc.draw(crate::ints(0_usize, LAST_PERSON)),
            tc.draw(crate::ints(1_usize, 4)).saturating_mul(4),
        );
        let screen = shops[place].open(who, page);
        shops[place].screens.push(screen);
        if tc.draw(gs::booleans()) {
            shops[place].save(page);
        }
    }
    while shops.iter().any(|shop| !shop.screens.is_empty()) {
        let place = tc.draw(crate::ints(0_usize, shops.len().saturating_sub(1)));
        let many = shops[place].screens.len();
        if many > 0 {
            let leaves = tc.draw(crate::ints(0_usize, many.saturating_sub(1)));
            shops[place].screens.swap_remove(leaves);
        }
    }
    let used = budget.in_use();
    assert!(used.bytes_used <= used.byte_limit, "{used:?}");
}

#[hegel::test(crate::hegel_cases(60))]
fn readers_in_many_threads_leave_nothing_over_the_limit(tc: hegel::TestCase) {
    let limit = tc.draw(crate::ints(1_000_usize, 12_000));
    let budget = Arc::new(HeldBudget::new(limit));
    let plans: Vec<Vec<(usize, usize)>> = (0..4)
        .map(|_| {
            (0..tc.draw(crate::ints(1_usize, 40)))
                .map(|_| {
                    (
                        tc.draw(crate::ints(0_usize, 7)),
                        tc.draw(crate::ints(0_usize, 255)),
                    )
                })
                .collect()
        })
        .collect();
    let mut shops: Vec<_> = (0..4).map(|id| shop(&budget, id)).collect();
    std::thread::scope(|scope| {
        for (shop, plan) in shops.iter_mut().zip(&plans) {
            scope.spawn(move || {
                for (action, pick) in plan {
                    match action {
                        0..=3 => {
                            let screen = shop.open(
                                one_of(*pick),
                                (pick % 4).saturating_add(1).saturating_mul(4),
                            );
                            shop.screens.push(screen);
                        }
                        4 => shop.save(*pick),
                        _ if shop.screens.is_empty() => {}
                        _ => {
                            let leaves = pick.checked_rem(shop.screens.len()).unwrap();
                            shop.screens.swap_remove(leaves);
                        }
                    }
                }
                shop.screens.clear();
            });
        }
    });
    let held = shops.iter().map(|shop| shop.reads.held_bytes());
    assert_eq!(budget.bytes_used(), held.sum::<usize>());
    assert!(budget.bytes_used() <= limit, "{:?}", budget.in_use());
}

#[hegel::test(crate::hegel_cases(3))]
fn lines_that_come_and_go_leave_nothing_behind(tc: hegel::TestCase) {
    let budget = Arc::new(HeldBudget::new(64 * 1_024 * 1_024));
    let mut shop = shop(&budget, 0);
    for page in 0..tc.draw(crate::ints(3_000_usize, 5_000)) {
        let _left = shop.open(0, page);
    }
    assert_eq!(budget.bytes_used(), shop.reads.held_bytes());
    assert!(budget.in_use().entries < 2_200, "{:?}", budget.in_use());
}
