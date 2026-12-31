#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) open spec fn selected(mask: u64, index: u64) -> bool {
        index < 64 && mask & (1u64 << index) != 0
    }

    pub(crate) open spec fn shadowed(mask: u64, rows: Seq<u64>, child: u64, limit: int) -> bool {
        exists |i: int| 0 <= i < limit && i < rows.len()
            && i != child as int && selected(mask, i as u64)
            && #[trigger] selected(rows[i], child)
    }

    pub(crate) open spec fn minimal(mask: u64, rows: Seq<u64>, result: u64, limit: int) -> bool {
        forall |child: u64| child < 64 ==> #[trigger] selected(result, child)
            == (selected(mask, child) && !shadowed(mask, rows, child, limit))
    }

    #[verifier::verify]
    proof fn next_parent(mask: u64, rows: Seq<u64>, remaining: u64, index: u64, row: u64)
        requires
            index < 64,
            minimal(mask, rows, remaining, index as int),
            row == (if (index as int) < rows.len() && selected(mask, index) {
                rows[index as int]
            } else { 0u64 }),
        ensures minimal(mask, rows, remaining & !(row & !(1u64 << index)), index as int + 1),
    {
        let next = remaining & !(row & !(1u64 << index));
        assert forall |child: u64| child < 64 implies #[trigger] selected(next, child)
            == (selected(mask, child) && !shadowed(mask, rows, child, index as int + 1)) by {
            assert(selected(remaining, child) == (selected(mask, child)
                && !shadowed(mask, rows, child, index as int)));
            assert((index < 64u64 && child < 64u64) ==>
                ((((remaining & !(row & !(1u64 << index))) & (1u64 << child)) != 0u64)
                    == (((remaining & (1u64 << child)) != 0u64)
                        && (index == child || (row & (1u64 << child)) == 0u64)))) by (bit_vector);
            assert((0u64 & (1u64 << child)) == 0u64) by (bit_vector);
            if shadowed(mask, rows, child, index as int + 1) {
                let i = choose |i: int| 0 <= i < index as int + 1 && i < rows.len()
                    && i != child as int && selected(mask, i as u64)
                    && #[trigger] selected(rows[i], child);
                if i < index as int {
                    assert(shadowed(mask, rows, child, index as int));
                } else {
                    assert(i == index as int);
                    assert(selected(row, child));
                }
            } else if shadowed(mask, rows, child, index as int) {
                let i = choose |i: int| 0 <= i < index as int && i < rows.len()
                    && i != child as int && selected(mask, i as u64)
                    && #[trigger] selected(rows[i], child);
                assert(i < index as int + 1);
                assert(shadowed(mask, rows, child, index as int + 1));
            } else if child != index && selected(row, child) {
                assert((index as int) < rows.len());
                assert(selected(rows[index as int], child));
                assert(shadowed(mask, rows, child, index as int + 1));
            }
        }
        assert(minimal(mask, rows, next, index as int + 1));
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    minimal(mask, rows@, result, 64),
))]
pub(crate) fn normalize_bits(mask: u64, rows: &[u64]) -> u64 {
    let mut remaining = mask;
    let mut index = 0_usize;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= 64,
            minimal(mask, rows@, remaining, index as int),
        decreases 64 - index,
    ))]
    while index < 64 {
        let parent = 1_u64 << index;
        let row = if mask & parent != 0 {
            match rows.get(index) {
                Some(value) => *value,
                None => 0,
            }
        } else {
            0
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            assert((index as u64) as int == index as int);
            assert(parent == 1u64 << (index as u64));
            next_parent(mask, rows@, remaining, index as u64, row);
        }
        remaining &= !(row & !parent);
        index = index.saturating_add(1);
    }
    remaining
}
