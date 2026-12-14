use hegel::TestCase;
use hegel::generators::{Collection, Integer, integers, weighted_booleans};

pub(crate) fn int<T: Integer>(tc: &TestCase, lo: T, hi: T) -> T {
    tc.draw_silent(integers::<T>().min_value(lo).max_value(hi))
}

pub(crate) fn any<T: Integer>(tc: &TestCase) -> T {
    tc.draw_silent(integers::<T>())
}

pub(crate) fn below(tc: &TestCase, end: usize) -> usize {
    int(tc, 0, end.saturating_sub(1))
}

pub(crate) fn flag(tc: &TestCase, probability: f64) -> bool {
    tc.draw_silent(weighted_booleans(probability))
}

pub(crate) fn maybe<T>(
    tc: &TestCase,
    probability: f64,
    value: impl FnOnce(&TestCase) -> T,
) -> Option<T> {
    flag(tc, probability).then(|| value(tc))
}

pub(crate) fn pick(tc: &TestCase, weights: &[u32]) -> usize {
    let total = weights
        .iter()
        .fold(0_u32, |sum, weight| sum.saturating_add(*weight));
    let mut roll = int(tc, 0, total.saturating_sub(1));
    for (ix, weight) in weights.iter().enumerate() {
        if roll < *weight {
            return ix;
        }
        roll = roll.saturating_sub(*weight);
    }
    weights.len().saturating_sub(1)
}

pub(crate) fn select<T: Clone>(tc: &TestCase, items: &[T]) -> T {
    match items.get(below(tc, items.len())) {
        Some(item) => item.clone(),
        None => tc.reject(),
    }
}

pub(crate) fn many<T>(
    tc: &TestCase,
    min: usize,
    max: usize,
    mut element: impl FnMut(&TestCase) -> T,
) -> Vec<T> {
    let mut collection = Collection::new(tc, min, Some(max));
    let mut items = Vec::new();
    while collection.more() {
        items.push(element(tc));
    }
    items
}
