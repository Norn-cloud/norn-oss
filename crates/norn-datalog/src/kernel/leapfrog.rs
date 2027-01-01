use crate::kernel::csr::CsrGraph;

fn gallop_seek(slice: &[u32], start: usize, target: u32) -> usize {
    let len = slice.len();
    if start >= len {
        return len;
    }
    if slice.get(start).is_some_and(|&v| v >= target) {
        return start;
    }
    let mut step = 1_usize;
    let mut lo = start;
    let mut hi = start.saturating_add(step).min(len);
    while hi < len && slice.get(hi).is_some_and(|&v| v < target) {
        lo = hi;
        step = step.saturating_mul(2);
        hi = start.saturating_add(step).min(len);
    }
    let tail = slice.get(lo..hi).unwrap_or(&[]);
    lo.saturating_add(tail.partition_point(|&v| v < target))
}

pub fn leapfrog_intersect_two(left: &[u32], right: &[u32], out: &mut Vec<u32>) {
    out.clear();
    if left.is_empty() || right.is_empty() {
        return;
    }
    let (mut a, mut b) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    let mut ai = 0_usize;
    let mut bi = 0_usize;
    while let (Some(&av), Some(&bv)) = (a.get(ai), b.get(bi)) {
        match av.cmp(&bv) {
            std::cmp::Ordering::Equal => {
                out.push(av);
                ai = ai.saturating_add(1);
                bi = bi.saturating_add(1);
            }
            std::cmp::Ordering::Less => {
                ai = gallop_seek(a, ai, bv);
            }
            std::cmp::Ordering::Greater => {
                bi = gallop_seek(b, bi, av);
                if a.len().saturating_sub(ai) > b.len().saturating_sub(bi) {
                    std::mem::swap(&mut a, &mut b);
                    std::mem::swap(&mut ai, &mut bi);
                }
            }
        }
    }
}

pub fn leapfrog_intersect(lists: &[&[u32]], out: &mut Vec<u32>) {
    out.clear();
    if lists.is_empty() || lists.iter().any(|l| l.is_empty()) {
        return;
    }
    if let [only] = lists {
        out.extend_from_slice(only);
        return;
    }
    if let [left, right] = lists {
        leapfrog_intersect_two(left, right, out);
        return;
    }
    let mut order: Vec<(u32, usize)> = lists
        .iter()
        .enumerate()
        .map(|(i, l)| (l.first().copied().unwrap_or(u32::MAX), i))
        .collect();
    order.sort_unstable();
    let k = order.len();
    let mut pos = vec![0_usize; k];
    let mut idx = 0_usize;
    let Some(&(_, last_list_id)) = order.last() else {
        return;
    };
    let mut max_key = lists
        .get(last_list_id)
        .and_then(|l| l.first().copied())
        .unwrap_or(0);

    loop {
        let Some(&(_, list_id)) = order.get(idx) else {
            return;
        };
        let Some(&cur_pos) = pos.get(idx) else {
            return;
        };
        let Some(slice) = lists.get(list_id) else {
            return;
        };
        let Some(&cur_key) = slice.get(cur_pos) else {
            return;
        };
        if cur_key == max_key {
            out.push(cur_key);
            let next_pos = cur_pos.saturating_add(1);
            if let Some(slot) = pos.get_mut(idx) {
                *slot = next_pos;
            }
            let Some(&next_key) = slice.get(next_pos) else {
                return;
            };
            max_key = next_key;
        } else {
            let sought = gallop_seek(slice, cur_pos, max_key);
            if let Some(slot) = pos.get_mut(idx) {
                *slot = sought;
            }
            let Some(&next_key) = slice.get(sought) else {
                return;
            };
            max_key = next_key;
        }
        idx = idx.saturating_add(1);
        if idx == k {
            idx = 0;
        }
    }
}

#[must_use]
pub fn find_triangles_wcoj(graph: &CsrGraph, max_triangles: usize) -> Option<Vec<[u32; 3]>> {
    let oriented = graph.degree_oriented()?;
    let mut triangles = Vec::new();
    let mut common = Vec::new();
    for u in 0..oriented.nodes() {
        let u32_id = u32::try_from(u).ok()?;
        let u_adj = oriented.neighbors(u);
        if u_adj.len() < 2 {
            continue;
        }
        for &v in u_adj {
            let Ok(v_idx) = usize::try_from(v) else {
                continue;
            };
            let v_adj = oriented.neighbors(v_idx);
            if v_adj.is_empty() {
                continue;
            }
            leapfrog_intersect_two(u_adj, v_adj, &mut common);
            for &w in &common {
                if triangles.len() >= max_triangles {
                    return None;
                }
                let mut tri = [u32_id, v, w];
                tri.sort_unstable();
                triangles.push(tri);
            }
        }
    }
    triangles.sort_unstable();
    triangles.dedup();
    Some(triangles)
}

#[must_use]
pub fn find_directed_triangles(graph: &CsrGraph, max_triangles: usize) -> Option<Vec<[u32; 3]>> {
    let incoming = graph.reverse()?;
    let mut cycles = Vec::new();
    let mut common = Vec::new();
    for u in 0..graph.nodes() {
        let u32_id = u32::try_from(u).ok()?;
        let u_in = incoming.neighbors(u);
        if u_in.is_empty() {
            continue;
        }
        for &v in graph.neighbors(u) {
            if v <= u32_id {
                continue;
            }
            let Ok(v_idx) = usize::try_from(v) else {
                continue;
            };
            let v_out = graph.neighbors(v_idx);
            if v_out.is_empty() {
                continue;
            }
            leapfrog_intersect_two(v_out, u_in, &mut common);
            for &w in &common {
                if w <= u32_id || w == v {
                    continue;
                }
                if cycles.len() >= max_triangles {
                    return None;
                }
                cycles.push([u32_id, v, w]);
            }
        }
    }
    cycles.sort_unstable();
    cycles.dedup();
    Some(cycles)
}
