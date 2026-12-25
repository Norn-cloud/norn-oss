use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::validate::refusal;
use crate::{Code, Diagnostic, ExecBudget};

fn charge(total: &mut usize, amount: usize, limit: usize) -> Result<(), Diagnostic> {
    match total.checked_add(amount) {
        Some(sum) if sum <= limit => {
            *total = sum;
            Ok(())
        }
        Some(_) | None => Err(refusal(Code::BudgetExhausted, None, None)),
    }
}

fn check_nfc(text: &str, predicate: &str) -> Result<(), Diagnostic> {
    if !text.is_ascii() && norn_canonical::nfc(text) != text {
        return Err(refusal(Code::NoncanonicalConstant, None, Some(predicate)));
    }
    Ok(())
}

fn intern<'a>(
    ids: &mut BTreeMap<&'a str, u32>,
    names: &mut Vec<&'a str>,
    text: &'a str,
) -> Result<u32, Diagnostic> {
    if let Some(&id) = ids.get(text) {
        return Ok(id);
    }
    let id =
        u32::try_from(names.len()).map_err(|_ovf| refusal(Code::BudgetExhausted, None, None))?;
    names.push(text);
    ids.insert(text, id);
    Ok(id)
}

struct FlowGraph<'a> {
    node_names: Vec<&'a str>,
    label_names: Vec<&'a str>,
    seeds_by_label: Vec<Vec<u32>>,
    outgoing: Vec<Vec<u32>>,
    work: usize,
}

fn load_graph<'a>(
    seeds: impl IntoIterator<Item = (&'a str, &'a str)>,
    edges: impl IntoIterator<Item = (&'a str, &'a str)>,
    budget: ExecBudget,
) -> Result<FlowGraph<'a>, Diagnostic> {
    let mut input_facts = 0_usize;
    let mut text_bytes = 0_usize;
    let mut work = 0_usize;
    let mut node_ids: BTreeMap<&'a str, u32> = BTreeMap::new();
    let mut node_names: Vec<&'a str> = Vec::new();
    let mut label_ids: BTreeMap<&'a str, u32> = BTreeMap::new();
    let mut label_names: Vec<&'a str> = Vec::new();
    let mut seeds_by_label: Vec<Vec<u32>> = Vec::new();

    for (node, label) in seeds {
        charge(&mut input_facts, 1, budget.max_input_facts)?;
        charge(
            &mut text_bytes,
            node.len().saturating_add(label.len()),
            budget.max_text_bytes,
        )?;
        check_nfc(node, "seed")?;
        check_nfc(label, "seed")?;
        charge(&mut work, 2, budget.max_work)?;
        let node_id = intern(&mut node_ids, &mut node_names, node)?;
        let label_id = intern(&mut label_ids, &mut label_names, label)?;
        let slot = usize::try_from(label_id)
            .map_err(|_ovf| refusal(Code::ExecutorInvariant, None, None))?;
        if seeds_by_label.len() <= slot {
            seeds_by_label.resize_with(slot.saturating_add(1), Vec::new);
        }
        seeds_by_label
            .get_mut(slot)
            .ok_or_else(|| refusal(Code::ExecutorInvariant, None, None))?
            .push(node_id);
    }

    let mut outgoing: Vec<Vec<u32>> = vec![Vec::new(); node_names.len()];
    for (from, to) in edges {
        charge(&mut input_facts, 1, budget.max_input_facts)?;
        charge(
            &mut text_bytes,
            from.len().saturating_add(to.len()),
            budget.max_text_bytes,
        )?;
        check_nfc(from, "edge")?;
        check_nfc(to, "edge")?;
        charge(&mut work, 2, budget.max_work)?;
        let from_id = intern(&mut node_ids, &mut node_names, from)?;
        let to_id = intern(&mut node_ids, &mut node_names, to)?;
        if outgoing.len() < node_names.len() {
            outgoing.resize_with(node_names.len(), Vec::new);
        }
        let from_idx = usize::try_from(from_id)
            .map_err(|_ovf| refusal(Code::ExecutorInvariant, None, None))?;
        outgoing
            .get_mut(from_idx)
            .ok_or_else(|| refusal(Code::ExecutorInvariant, None, None))?
            .push(to_id);
    }
    for adj in &mut outgoing {
        sort_dedup_u32(adj);
    }
    Ok(FlowGraph {
        node_names,
        label_names,
        seeds_by_label,
        outgoing,
        work,
    })
}

fn sort_dedup_u32(adj: &mut Vec<u32>) {
    if adj.len() > 1 {
        adj.sort_unstable();
        adj.dedup();
    }
}

pub fn propagate<'a>(
    seeds: impl IntoIterator<Item = (&'a str, &'a str)>,
    edges: impl IntoIterator<Item = (&'a str, &'a str)>,
    budget: ExecBudget,
) -> Result<BTreeMap<String, BTreeSet<String>>, Diagnostic> {
    let graph = load_graph(seeds, edges, budget)?;
    let mut meter = FlowMeter {
        budget,
        work: graph.work,
        facts: 0,
        bytes: 0,
        values: 0,
    };
    if graph.label_names.len() <= crate::table::as_usize(u64::BITS) {
        propagate_masks(&graph, &mut meter)
    } else {
        propagate_sparse(&graph, &mut meter)
    }
}

struct FlowMeter {
    budget: ExecBudget,
    work: usize,
    facts: usize,
    bytes: usize,
    values: usize,
}

impl FlowMeter {
    fn visit(&mut self, node: &str, label: &str, degree: usize) -> Result<(), Diagnostic> {
        charge(&mut self.facts, 1, self.budget.max_derived_facts)?;
        charge(&mut self.values, 2, self.budget.max_derived_values)?;
        let bytes = node.len().saturating_add(label.len()).saturating_add(4);
        charge(&mut self.bytes, bytes, self.budget.max_result_bytes)?;
        charge(
            &mut self.work,
            degree.saturating_add(1),
            self.budget.max_work,
        )
    }
}

fn invariant() -> Diagnostic {
    refusal(Code::ExecutorInvariant, None, None)
}

fn propagate_masks(
    graph: &FlowGraph<'_>,
    meter: &mut FlowMeter,
) -> Result<BTreeMap<String, BTreeSet<String>>, Diagnostic> {
    let mut masks = vec![0_u64; graph.node_names.len()];
    let mut queued = vec![false; masks.len()];
    let mut queue = VecDeque::new();
    for (pos, seeds) in graph.seeds_by_label.iter().enumerate() {
        let bit = 1_u64
            .checked_shl(u32::try_from(pos).map_err(|_err| invariant())?)
            .ok_or_else(invariant)?;
        for &seed in seeds {
            let idx = crate::table::as_usize(seed);
            let mask = masks.get_mut(idx).ok_or_else(invariant)?;
            if *mask == 0 {
                queue.push_back(idx);
                *queued.get_mut(idx).ok_or_else(invariant)? = true;
            }
            *mask |= bit;
        }
    }
    let mut result = BTreeMap::<String, BTreeSet<String>>::new();
    let mut record = |idx: usize, mut bits: u64| -> Result<(), Diagnostic> {
        let name = *graph.node_names.get(idx).ok_or_else(invariant)?;
        let degree = graph.outgoing.get(idx).ok_or_else(invariant)?.len();
        let labels = result.entry(name.to_owned()).or_default();
        while bits != 0 {
            let pos = crate::table::as_usize(bits.trailing_zeros());
            bits &= bits.saturating_sub(1);
            let label = *graph.label_names.get(pos).ok_or_else(invariant)?;
            meter.visit(name, label, degree)?;
            labels.insert(label.to_owned());
        }
        Ok(())
    };
    for &idx in &queue {
        record(idx, *masks.get(idx).ok_or_else(invariant)?)?;
    }
    while let Some(idx) = queue.pop_front() {
        *queued.get_mut(idx).ok_or_else(invariant)? = false;
        let mask = *masks.get(idx).ok_or_else(invariant)?;
        let edges = graph.outgoing.get(idx).ok_or_else(invariant)?;
        for &target in edges {
            let next = crate::table::as_usize(target);
            let dest = masks.get_mut(next).ok_or_else(invariant)?;
            let fresh = mask & !*dest;
            if fresh != 0 {
                record(next, fresh)?;
                *dest |= mask;
                let pending = queued.get_mut(next).ok_or_else(invariant)?;
                if !*pending {
                    *pending = true;
                    queue.push_back(next);
                }
            }
        }
    }
    Ok(result)
}

fn propagate_sparse(
    graph: &FlowGraph<'_>,
    meter: &mut FlowMeter,
) -> Result<BTreeMap<String, BTreeSet<String>>, Diagnostic> {
    let mut seen = vec![0_u32; graph.node_names.len()];
    let mut stamp = 0_u32;
    let mut queue = VecDeque::new();
    let mut labels = BTreeMap::<String, BTreeSet<String>>::new();

    for (pos, seed_nodes) in graph.seeds_by_label.iter().enumerate() {
        let Some(&label_name) = graph.label_names.get(pos) else {
            continue;
        };
        stamp = stamp.saturating_add(1);
        queue.clear();
        for &node_id in seed_nodes {
            let idx = usize::try_from(node_id)
                .map_err(|_ovf| refusal(Code::ExecutorInvariant, None, None))?;
            let slot = seen
                .get_mut(idx)
                .ok_or_else(|| refusal(Code::ExecutorInvariant, None, None))?;
            if *slot != stamp {
                *slot = stamp;
                queue.push_back(node_id);
            }
        }
        while let Some(node_id) = queue.pop_front() {
            let idx = usize::try_from(node_id)
                .map_err(|_ovf| refusal(Code::ExecutorInvariant, None, None))?;
            let node_name = *graph
                .node_names
                .get(idx)
                .ok_or_else(|| refusal(Code::ExecutorInvariant, None, None))?;
            let adj = graph.outgoing.get(idx).ok_or_else(invariant)?;
            meter.visit(node_name, label_name, adj.len())?;
            labels
                .entry(node_name.to_owned())
                .or_default()
                .insert(label_name.to_owned());
            for &next in adj {
                let next_idx = usize::try_from(next)
                    .map_err(|_ovf| refusal(Code::ExecutorInvariant, None, None))?;
                let slot = seen
                    .get_mut(next_idx)
                    .ok_or_else(|| refusal(Code::ExecutorInvariant, None, None))?;
                if *slot != stamp {
                    *slot = stamp;
                    queue.push_back(next);
                }
            }
        }
    }

    Ok(labels)
}
