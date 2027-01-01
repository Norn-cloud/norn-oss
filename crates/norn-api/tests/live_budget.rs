#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "the model check stops at the first difference"
)]

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use norn_api::live::{HeldBudget, LiveReads, Outgoing};
use serde_json::json;

use crate::live_updates::{Cell, PEOPLE, Row, Screen, World};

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
        rows: (0..4 + id % 12).map(row).collect(),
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
            shops.swap_remove(pick % many);
        } else if let Some(shop) = shops.get_mut(pick % many) {
            match action {
                2..=5 => {
                    let screen = shop.open(pick % PEOPLE.len(), pick);
                    if action < 4 {
                        shop.screens.push(screen);
                    }
                }
                6 | 7 if !shop.screens.is_empty() => {
                    let place = pick % shop.screens.len();
                    shop.screens.swap_remove(place);
                }
                _ => {
                    let mut world = shop.cell.0.borrow_mut();
                    let row = pick % world.rows.len();
                    world.rows[row].edits += 1;
                    world.seq += 1;
                    drop(world);
                    shop.reads.committed(&shop.cell, None);
                    for screen in &mut shop.screens {
                        let out = screen.session.pulse(&shop.reads, &shop.cell);
                        pack(&out);
                        screen.settle(&shop.cell, out);
                    }
                }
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
