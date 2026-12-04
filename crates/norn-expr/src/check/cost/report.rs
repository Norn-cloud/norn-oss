use std::collections::{BTreeMap, HashMap};

use super::{Estimator, Lin, Path, SUBJECT_VARIABLE, Seg, heaviest_chain, loop_sum, varies};
use crate::check::{AstMetadata, Node, address, bounds};

#[derive(Clone, Copy)]
pub(in crate::check) struct Assessment {
    pub units: u64,
    pub hotspot: Option<((u32, u32), u64)>,
}

impl<'n> Estimator<'_, 'n> {
    pub(in crate::check) fn assess(
        mut self,
        root: &'n Node<'n>,
        metadata: &AstMetadata,
        budget: u64,
        authored_span: impl Fn((u32, u32)) -> (u32, u32),
    ) -> Assessment {
        let out = self.eval(root);
        let mut cost = out.cost;
        cost.add(&self.deep(&out.val, 1));
        let units = self.total(&cost);
        let mut hotspot = None;
        // Replay only refusals so admitted expressions never score intermediate values.
        if units > budget {
            self.next_marker = 0;
            self.measured = Some(Vec::new());
            self.eval(root);
            let mut spans = HashMap::new();
            let whole = authored_span(expression_span(root, metadata, &mut spans));
            hotspot = self
                .measured
                .take()
                .into_iter()
                .flatten()
                .filter_map(|(node, units)| {
                    let span = authored_span(*spans.get(&address(node))?);
                    (units > 1 && span.0 < span.1 && span != whole).then_some((span, units))
                })
                .max_by_key(|(span, units)| (*units, std::cmp::Reverse(*span)));
            hotspot = hotspot.or(Some((whole, units)));
        }
        Assessment { units, hotspot }
    }

    pub(super) fn repeated_cost(&self, cost: &Lin) -> u64 {
        if self.scopes.is_empty() {
            return self.total(cost);
        }
        let mut cost = cost.clone();
        for (index, scope) in self.scopes.iter().enumerate().rev() {
            let level = u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1);
            cost = loop_sum(&cost, level, scope.count);
        }
        self.total(&cost)
    }

    /// Resolves the atoms: `B x` the heaviest root-to-leaf chain of the path
    /// tree, per pool (the default context, a unary test's subject, and each
    /// independently bounded root). Overlapping alias roots are counted
    /// independently, which is conservative even when their values coincide.
    pub(super) fn total(&self, cost: &Lin) -> u64 {
        let mut constant = cost.c;
        let mut context: BTreeMap<&Path, u64> = BTreeMap::new();
        let mut subject: BTreeMap<&Path, u64> = BTreeMap::new();
        let mut roots: BTreeMap<&str, BTreeMap<&Path, u64>> = BTreeMap::new();
        for (path, term) in &cost.atoms {
            if varies(path) {
                // Not reachable: every closure sums its own level. Bound it by
                // its single-position cap all the same.
                constant = constant.saturating_add(term.coef.saturating_mul(term.cap));
                continue;
            }
            let pool = match path.first() {
                Some(Seg::Field(root)) if &**root == SUBJECT_VARIABLE => &mut subject,
                Some(Seg::Field(root)) if self.root_bound(path).is_some() => {
                    roots.entry(root.as_ref()).or_default()
                }
                _ => &mut context,
            };
            pool.insert(path, term.coef);
        }
        let default = [context, subject].iter().fold(constant, |total, pool| {
            total.saturating_add(heaviest_chain(pool).saturating_mul(self.default_bytes))
        });
        roots.iter().fold(default, |total, (root, pool)| {
            let bytes = self
                .root_bounds
                .and_then(|bounds| bounds.get(*root))
                .map_or(self.default_bytes, |bound| bound.max_canonical_bytes);
            total.saturating_add(heaviest_chain(pool).saturating_mul(bytes))
        })
    }
}

pub(super) fn is_computation(node: &Node<'_>) -> bool {
    matches!(
        node,
        Node::FunctionCall { .. }
            | Node::Unary { .. }
            | Node::Binary { .. }
            | Node::Conditional { .. }
            | Node::Array(_)
            | Node::Object(_)
            | Node::Interval { .. }
    )
}

fn expression_span(
    node: &Node<'_>,
    metadata: &AstMetadata,
    spans: &mut HashMap<usize, (u32, u32)>,
) -> (u32, u32) {
    let key = address(node);
    let mut span = metadata.get(&key).map_or((0, 0), |m| m.span);
    let mut children = Vec::new();
    bounds::children(node, &mut children);
    for child in children {
        let (start, end) = expression_span(child, metadata, spans);
        if start < end {
            span = if span.0 < span.1 {
                (span.0.min(start), span.1.max(end))
            } else {
                (start, end)
            };
        }
    }
    spans.insert(key, span);
    span
}
