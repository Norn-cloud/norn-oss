mod correspondence;
mod partition;

use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::Value;

type Label = Rc<str>;
type Edges = BTreeMap<usize, Vec<String>>;

#[derive(Default, PartialEq, Eq)]
pub(super) struct Graph {
    labels: Vec<Label>,
    fields: usize,
    edges: BTreeMap<usize, Edges>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Pattern {
    label: Label,
    neighbors: Vec<(String, Label)>,
}

pub(super) struct Shape {
    graph: Graph,
    classes: BTreeMap<Pattern, Vec<usize>>,
    fields: BTreeMap<Label, usize>,
}

fn label_text(value: &Value) -> Label {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    sorted.to_string().into()
}

impl Graph {
    pub(super) fn with_fields(fields: usize) -> Self {
        Self {
            labels: vec![Label::from("null"); fields],
            fields,
            ..Self::default()
        }
    }

    pub(super) fn node(&mut self, label: &Value) -> usize {
        let id = self.labels.len();
        self.labels.push(label_text(label));
        id
    }

    pub(super) fn replace(&mut self, node: usize, label: &Value) -> Result<(), String> {
        *self.labels.get_mut(node).ok_or("missing structural node")? = label_text(label);
        Ok(())
    }

    pub(super) fn edge(
        &mut self,
        from: usize,
        to: usize,
        role: impl Into<String>,
    ) -> Result<(), String> {
        if from >= self.labels.len() || to >= self.labels.len() {
            return Err("unresolved structural edge".to_owned());
        }
        let role = role.into();
        self.edges
            .entry(from)
            .or_default()
            .entry(to)
            .or_default()
            .push(format!(">{role}"));
        self.edges
            .entry(to)
            .or_default()
            .entry(from)
            .or_default()
            .push(format!("<{role}"));
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Shape, String> {
        let mut classes = BTreeMap::<Pattern, Vec<usize>>::new();
        for (id, label) in self.labels.iter().enumerate() {
            let mut neighbors = Vec::new();
            if let Some(edges) = self.edges.get_mut(&id) {
                for (other, roles) in edges {
                    roles.sort_unstable();
                    let value = self
                        .labels
                        .get(*other)
                        .ok_or("missing structural neighbor")?;
                    neighbors.extend(roles.iter().map(|role| (role.clone(), Rc::clone(value))));
                }
                neighbors.sort_unstable();
            }
            classes
                .entry(Pattern {
                    label: Rc::clone(label),
                    neighbors,
                })
                .or_default()
                .push(id);
        }
        let mut fields = BTreeMap::<Label, usize>::new();
        for label in self.labels.iter().take(self.fields) {
            let count = fields.entry(Rc::clone(label)).or_default();
            *count = count.saturating_add(1);
        }
        Ok(Shape {
            fields,
            graph: self,
            classes,
        })
    }

    fn consistent(
        &self,
        other: &Self,
        mapped: &BTreeMap<usize, usize>,
        src: usize,
        dest: usize,
    ) -> bool {
        let Some(edges) = self.edges.get(&src) else {
            return true;
        };
        let Some(targets) = other.edges.get(&dest) else {
            return false;
        };
        edges.iter().all(|(node, roles)| {
            let target = if *node == src {
                Some(&dest)
            } else {
                mapped.get(node)
            };
            target.is_none_or(|key| targets.get(key) == Some(roles))
        })
    }
}

fn overlap(left: usize, right: usize, common: usize) -> usize {
    let total = left.saturating_add(right).saturating_sub(common);
    common
        .saturating_mul(super::EXACT_BPS)
        .checked_div(total)
        .unwrap_or(super::EXACT_BPS)
}

impl Shape {
    pub(super) const fn width(&self) -> usize {
        self.graph.fields
    }

    pub(super) fn may_match(&self, other: &Self) -> bool {
        let left = self.graph.labels.len();
        let right = other.graph.labels.len();
        overlap(left, right, left.min(right)) >= super::NEAR_BPS
            && self.field_overlap(other, 0) >= super::NEAR_BPS
    }

    pub(super) fn remove_untyped(&mut self, field: usize) -> Result<(), String> {
        let label = self
            .graph
            .labels
            .get(field)
            .ok_or("structural member missing")?;
        let count = self
            .fields
            .get_mut(label)
            .ok_or("structural field count missing")?;
        *count = count.checked_sub(1).ok_or("missing field counted twice")?;
        Ok(())
    }

    pub(super) fn field_overlap(&self, other: &Self, unknown: usize) -> usize {
        let known = self.fields.iter().fold(0_usize, |sum, (key, count)| {
            sum.saturating_add((*count).min(other.fields.get(key).copied().unwrap_or_default()))
        });
        let common = known
            .saturating_add(unknown)
            .min(self.graph.fields)
            .min(other.graph.fields);
        overlap(self.graph.fields, other.graph.fields, common)
    }

    pub(super) fn similarity(&self, other: &Self) -> usize {
        let common = self
            .classes
            .iter()
            .fold(0_usize, |count, (pattern, items)| {
                let matches = other.classes.get(pattern).map_or(0, Vec::len);
                count.saturating_add(items.len().min(matches))
            });
        overlap(self.graph.labels.len(), other.graph.labels.len(), common)
            .min(self.field_overlap(other, 0))
    }

    pub(super) fn comparison(&self, other: &Self) -> Result<(usize, bool), String> {
        let local = self.similarity(other);
        if local != super::EXACT_BPS {
            return Ok((local, false));
        }
        if self.graph == other.graph {
            return Ok((super::EXACT_BPS, true));
        }
        let classes = partition::refine(self, other)?;
        let mut common = 0_usize;
        let mut certain = 0_usize;
        for (a, b) in &classes {
            let count = a.len().min(b.len());
            common = common.saturating_add(count);
            if (a.len() == 1 && b.len() == 1)
                || a.iter().all(|node| !self.graph.edges.contains_key(node))
            {
                certain = certain.saturating_add(count);
            }
        }
        let score = |count| {
            local.min(overlap(
                self.graph.labels.len(),
                other.graph.labels.len(),
                count,
            ))
        };
        if common != self.graph.labels.len() || common != other.graph.labels.len() {
            return Ok((score(common), false));
        }
        if correspondence::matches(&self.graph, &other.graph, &classes)? {
            Ok((super::EXACT_BPS, true))
        } else {
            Ok((score(certain), false))
        }
    }
}
