pub const MAX_DENSE_NODES: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenseMatrix {
    nodes: usize,
    words_per_row: usize,
    bits: Vec<u64>,
}

impl DenseMatrix {
    #[must_use]
    pub fn new(nodes: usize) -> Option<Self> {
        if nodes > MAX_DENSE_NODES {
            return None;
        }
        let words_per_row = nodes.saturating_add(63) >> 6;
        let total_words = nodes.checked_mul(words_per_row)?;
        Some(Self {
            nodes,
            words_per_row,
            bits: vec![0_u64; total_words],
        })
    }

    #[must_use]
    pub const fn nodes(&self) -> usize {
        self.nodes
    }

    #[must_use]
    pub const fn words_per_row(&self) -> usize {
        self.words_per_row
    }

    #[must_use]
    pub fn row(&self, u: usize) -> &[u64] {
        let start = u.saturating_mul(self.words_per_row);
        self.bits
            .get(start..start.saturating_add(self.words_per_row))
            .unwrap_or(&[])
    }

    pub fn insert(&mut self, u: usize, v: usize) -> bool {
        if u >= self.nodes || v >= self.nodes {
            return false;
        }
        let word_idx = u.saturating_mul(self.words_per_row).saturating_add(v >> 6);
        let mask = 1_u64.wrapping_shl(u32::try_from(v & 63).unwrap_or(0));
        if let Some(word) = self.bits.get_mut(word_idx) {
            let fresh = (*word & mask) == 0;
            *word |= mask;
            return fresh;
        }
        false
    }

    #[must_use]
    pub fn contains(&self, u: usize, v: usize) -> bool {
        if u >= self.nodes || v >= self.nodes {
            return false;
        }
        let word_idx = u.saturating_mul(self.words_per_row).saturating_add(v >> 6);
        let mask = 1_u64.wrapping_shl(u32::try_from(v & 63).unwrap_or(0));
        self.bits
            .get(word_idx)
            .is_some_and(|&word| (word & mask) != 0)
    }

    pub fn transitive_closure(&mut self) {
        let n = self.nodes;
        let w = self.words_per_row;
        if n == 0 || w == 0 {
            return;
        }
        let mut pivot_row = vec![0_u64; w];
        for k in 0..n {
            let k_word = k >> 6;
            let k_mask = 1_u64.wrapping_shl(u32::try_from(k & 63).unwrap_or(0));
            let k_start = k.saturating_mul(w);
            let Some(src) = self.bits.get(k_start..k_start.saturating_add(w)) else {
                continue;
            };
            if src.iter().all(|&word| word == 0) {
                continue;
            }
            pivot_row.copy_from_slice(src);
            for i in 0..n {
                let i_start = i.saturating_mul(w);
                let has_edge = self
                    .bits
                    .get(i_start.saturating_add(k_word))
                    .is_some_and(|&word| (word & k_mask) != 0);
                if !has_edge {
                    continue;
                }
                if let Some(dst) = self.bits.get_mut(i_start..i_start.saturating_add(w)) {
                    for (d, &p) in dst.iter_mut().zip(&pivot_row) {
                        *d |= p;
                    }
                }
            }
        }
    }

    #[must_use]
    pub fn count_intersection(&self, u: usize, v: usize) -> usize {
        self.row(u)
            .iter()
            .zip(self.row(v))
            .map(|(&a, &b)| usize::try_from((a & b).count_ones()).unwrap_or(0))
            .sum()
    }

    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.bits
            .iter()
            .map(|&word| usize::try_from(word.count_ones()).unwrap_or(0))
            .sum()
    }
}
