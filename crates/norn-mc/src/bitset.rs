#![doc = " Compact deterministic bitset with zero-allocation inline storage up to 64 bits."]

#[doc = " Compact bitset backed by an inline `u64` up to bit 63, promoting to `Vec<u64>`"]
#[doc = " only when a higher bit index is inserted."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BitSet {
    Inline(u64),
    Heap(Vec<u64>),
}

impl Default for BitSet {
    fn default() -> Self {
        Self::Inline(0)
    }
}

fn bit_pos(bit: usize) -> Option<(usize, u64)> {
    let word = bit.checked_div(64)?;
    let shift = u32::try_from(bit.checked_rem(64)?).ok()?;
    let mask = 1_u64.checked_shl(shift)?;
    Some((word, mask))
}

impl BitSet {
    pub(crate) const fn empty() -> Self {
        Self::Inline(0)
    }

    fn as_slice(&self) -> &[u64] {
        match self {
            Self::Inline(word) => std::slice::from_ref(word),
            Self::Heap(words) => words.as_slice(),
        }
    }

    pub(crate) fn insert(&mut self, bit: usize) {
        let Some((word, mask)) = bit_pos(bit) else {
            return;
        };
        match self {
            Self::Inline(inline) if word == 0 => {
                *inline |= mask;
            }
            Self::Inline(inline) => {
                let mut words = vec![0_u64; word.saturating_add(1)];
                if let Some(first) = words.first_mut() {
                    *first = *inline;
                }
                if let Some(slot) = words.get_mut(word) {
                    *slot |= mask;
                }
                *self = Self::Heap(words);
            }
            Self::Heap(words) => {
                if word >= words.len() {
                    words.resize(word.saturating_add(1), 0);
                }
                if let Some(slot) = words.get_mut(word) {
                    *slot |= mask;
                }
            }
        }
    }

    pub(crate) fn has(&self, bit: usize) -> bool {
        let Some((word, mask)) = bit_pos(bit) else {
            return false;
        };
        self.as_slice()
            .get(word)
            .is_some_and(|bits| (bits & mask) != 0)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.as_slice().iter().all(|&word| word == 0)
    }

    pub(crate) fn intersects(&self, other: &Self) -> bool {
        self.as_slice()
            .iter()
            .zip(other.as_slice())
            .any(|(&left, &right)| (left & right) != 0)
    }

    pub(crate) fn is_subset_of(&self, other: &Self) -> bool {
        let right = other.as_slice();
        self.as_slice()
            .iter()
            .enumerate()
            .all(|(idx, &bits)| (bits & !right.get(idx).copied().unwrap_or(0)) == 0)
    }

    pub(crate) fn union_with(&mut self, other: &Self) {
        match (self, other) {
            (Self::Inline(left), Self::Inline(right)) => {
                *left |= *right;
            }
            (this, other) => {
                let rhs = other.as_slice();
                let mut words = match this {
                    Self::Inline(inline) => vec![*inline],
                    Self::Heap(existing) => std::mem::take(existing),
                };
                if rhs.len() > words.len() {
                    words.resize(rhs.len(), 0);
                }
                for (slot, &bits) in words.iter_mut().zip(rhs) {
                    *slot |= bits;
                }
                *this = Self::Heap(words);
            }
        }
    }

    pub(crate) fn intersect_with(&mut self, other: &Self) {
        match self {
            Self::Inline(left) => {
                *left &= other.as_slice().first().copied().unwrap_or(0);
            }
            Self::Heap(words) => {
                let rhs = other.as_slice();
                for (idx, slot) in words.iter_mut().enumerate() {
                    *slot &= rhs.get(idx).copied().unwrap_or(0);
                }
            }
        }
    }

    pub(crate) fn difference(&self, other: &Self) -> Self {
        match self {
            Self::Inline(left) => {
                Self::Inline(*left & !other.as_slice().first().copied().unwrap_or(0))
            }
            Self::Heap(words) => {
                let rhs = other.as_slice();
                let diff = words
                    .iter()
                    .enumerate()
                    .map(|(idx, &bits)| bits & !rhs.get(idx).copied().unwrap_or(0))
                    .collect();
                Self::Heap(diff)
            }
        }
    }
}
