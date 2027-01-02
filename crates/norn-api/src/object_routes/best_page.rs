use std::collections::BTreeMap;

#[derive(Debug)]
pub(super) struct BestPage<K, R> {
    after: Option<K>,
    room: usize,
    rows: BTreeMap<K, R>,
    matched: usize,
}

impl<K: Ord, R> BestPage<K, R> {
    pub(super) const fn new(after: Option<K>, room: usize) -> Self {
        Self {
            after,
            room,
            rows: BTreeMap::new(),
            matched: 0,
        }
    }

    pub(super) const fn matched(&self) -> usize {
        self.matched
    }

    pub(super) fn offer(&mut self, key: K, row: R) {
        self.matched = self.matched.saturating_add(1);
        if self.after.as_ref().is_some_and(|after| key <= *after) {
            return;
        }
        let full = self.rows.len() >= self.room;
        if full
            && self
                .rows
                .last_key_value()
                .is_none_or(|(worst, _)| *worst < key)
        {
            return;
        }
        self.rows.insert(key, row);
        if self.rows.len() > self.room {
            self.rows.pop_last();
        }
    }

    pub(super) fn into_rows(self) -> Vec<R> {
        self.rows.into_values().collect()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod laws {
    use norn_testkit::hegel::generators as gs;

    use super::BestPage;

    #[hegel::test(crate::hegel_cases(300))]
    fn the_best_page_is_the_full_order_after_the_cursor(tc: hegel::TestCase) {
        let values = gs::vecs(gs::integers::<u8>().max_value(5)).max_size(40);
        let rows: Vec<(u8, usize)> = tc
            .draw(values)
            .into_iter()
            .enumerate()
            .map(|(id, value)| (value, id.wrapping_mul(7) % 41))
            .collect();
        let after = tc
            .draw(gs::booleans())
            .then(|| rows.get(tc.draw(gs::integers::<usize>().max_value(39))))
            .flatten()
            .copied();
        let room = tc.draw(gs::integers::<usize>().max_value(12));
        let mut best = BestPage::new(after, room);
        for row in &rows {
            best.offer(*row, *row);
        }
        assert_eq!(best.matched(), rows.len());
        let mut ordered = rows;
        ordered.sort_unstable();
        let expected: Vec<(u8, usize)> = ordered
            .into_iter()
            .filter(|row| after.is_none_or(|after| *row > after))
            .take(room)
            .collect();
        assert_eq!(best.into_rows(), expected);
    }
}
