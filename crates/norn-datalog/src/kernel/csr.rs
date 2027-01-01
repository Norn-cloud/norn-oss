use std::collections::VecDeque;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsrGraph {
    nodes: usize,
    offsets: Vec<u32>,
    targets: Vec<u32>,
}

impl CsrGraph {
    #[must_use]
    pub fn from_edges(nodes: usize, edges: &[(u32, u32)]) -> Option<Self> {
        let node_u32 = u32::try_from(nodes).ok()?;
        let mut counts = vec![0_u32; nodes];
        for &(src, dst) in edges {
            if src >= node_u32 || dst >= node_u32 {
                return None;
            }
            let idx = usize::try_from(src).ok()?;
            let slot = counts.get_mut(idx)?;
            *slot = slot.checked_add(1)?;
        }
        let mut offsets = Vec::with_capacity(nodes.checked_add(1)?);
        let mut running = 0_u32;
        offsets.push(0);
        for count in &counts {
            running = running.checked_add(*count)?;
            offsets.push(running);
        }
        let total = usize::try_from(running).ok()?;
        let mut raw_targets = vec![0_u32; total];
        let mut cursor = offsets.clone();
        for &(src, dst) in edges {
            let idx = usize::try_from(src).ok()?;
            let pos_ref = cursor.get_mut(idx)?;
            let pos = usize::try_from(*pos_ref).ok()?;
            *raw_targets.get_mut(pos)? = dst;
            *pos_ref = pos_ref.checked_add(1)?;
        }
        let mut clean_offsets = Vec::with_capacity(nodes.checked_add(1)?);
        let mut clean_targets = Vec::with_capacity(total);
        clean_offsets.push(0);
        for u in 0..nodes {
            let start = usize::try_from(*offsets.get(u)?).ok()?;
            let end = usize::try_from(*offsets.get(u.checked_add(1)?)?).ok()?;
            if let Some(slice) = raw_targets.get_mut(start..end) {
                slice.sort_unstable();
                let mut prev = None;
                for &v in slice.iter() {
                    if prev != Some(v) {
                        clean_targets.push(v);
                        prev = Some(v);
                    }
                }
            }
            clean_offsets.push(u32::try_from(clean_targets.len()).ok()?);
        }
        Some(Self {
            nodes,
            offsets: clean_offsets,
            targets: clean_targets,
        })
    }

    #[must_use]
    pub const fn nodes(&self) -> usize {
        self.nodes
    }

    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.targets.len()
    }

    #[must_use]
    pub fn neighbors(&self, u: usize) -> &[u32] {
        let Some(&start) = self.offsets.get(u) else {
            return &[];
        };
        let Some(&end) = self.offsets.get(u.saturating_add(1)) else {
            return &[];
        };
        let (Ok(s), Ok(e)) = (usize::try_from(start), usize::try_from(end)) else {
            return &[];
        };
        self.targets.get(s..e).unwrap_or(&[])
    }

    #[must_use]
    pub fn degree(&self, u: usize) -> usize {
        self.neighbors(u).len()
    }

    #[must_use]
    pub fn reverse(&self) -> Option<Self> {
        let mut rev_edges = Vec::with_capacity(self.targets.len());
        for u in 0..self.nodes {
            let u32_id = u32::try_from(u).ok()?;
            for &v in self.neighbors(u) {
                rev_edges.push((v, u32_id));
            }
        }
        Self::from_edges(self.nodes, &rev_edges)
    }

    #[must_use]
    pub fn reachable_from(&self, seeds: &[u32], max_visits: usize) -> Option<Vec<u32>> {
        let words = self.nodes.saturating_add(63) >> 6;
        let mut visited = vec![0_u64; words];
        let mut queue = VecDeque::new();
        let mut reached = Vec::new();
        for &seed in seeds {
            let Ok(idx) = usize::try_from(seed) else {
                continue;
            };
            if idx >= self.nodes {
                continue;
            }
            if mark_bit(&mut visited, idx) {
                if reached.len() >= max_visits {
                    return None;
                }
                reached.push(seed);
                queue.push_back(idx);
            }
        }
        while let Some(u) = queue.pop_front() {
            for &v in self.neighbors(u) {
                let Ok(v_idx) = usize::try_from(v) else {
                    continue;
                };
                if mark_bit(&mut visited, v_idx) {
                    if reached.len() >= max_visits {
                        return None;
                    }
                    reached.push(v);
                    queue.push_back(v_idx);
                }
            }
        }
        reached.sort_unstable();
        Some(reached)
    }

    #[must_use]
    pub fn symmetrized(&self) -> Option<Self> {
        let mut sym = Vec::with_capacity(self.targets.len().saturating_mul(2));
        for u in 0..self.nodes {
            let u32_id = u32::try_from(u).ok()?;
            for &v in self.neighbors(u) {
                if u32_id != v {
                    sym.push((u32_id, v));
                    sym.push((v, u32_id));
                }
            }
        }
        Self::from_edges(self.nodes, &sym)
    }

    #[must_use]
    pub fn degree_oriented(&self) -> Option<Self> {
        let undirected = self.symmetrized()?;
        let mut oriented = Vec::with_capacity(undirected.targets.len() / 2);
        for u in 0..undirected.nodes {
            let u32_id = u32::try_from(u).ok()?;
            let du = undirected.degree(u);
            for &v in undirected.neighbors(u) {
                let Ok(v_idx) = usize::try_from(v) else {
                    continue;
                };
                let dv = undirected.degree(v_idx);
                if du < dv || (du == dv && u32_id < v) {
                    oriented.push((u32_id, v));
                }
            }
        }
        Self::from_edges(undirected.nodes, &oriented)
    }
}

fn mark_bit(bits: &mut [u64], idx: usize) -> bool {
    let w = idx >> 6;
    let mask = 1_u64.wrapping_shl(u32::try_from(idx & 63).unwrap_or(0));
    if let Some(word) = bits.get_mut(w) {
        let fresh = (*word & mask) == 0;
        *word |= mask;
        return fresh;
    }
    false
}
