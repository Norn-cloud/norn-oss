mod partition;

use std::cmp::Reverse;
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
    pub(super) fn similarity(&self, other: &Self) -> usize {
        let common = self
            .classes
            .iter()
            .fold(0_usize, |count, (pattern, items)| {
                let matches = other.classes.get(pattern).map_or(0, Vec::len);
                count.saturating_add(items.len().min(matches))
            });
        let matching_fields = self.fields.iter().fold(0_usize, |sum, (key, count)| {
            sum.saturating_add((*count).min(other.fields.get(key).copied().unwrap_or_default()))
        });
        overlap(self.graph.labels.len(), other.graph.labels.len(), common).min(overlap(
            self.graph.fields,
            other.graph.fields,
            matching_fields,
        ))
    }

    pub(super) fn equivalent(&self, other: &Self) -> Result<bool, String> {
        if self.graph == other.graph {
            return Ok(true);
        }
        if self.graph.labels.len() != other.graph.labels.len()
            || self.graph.fields != other.graph.fields
            || self.classes.len() != other.classes.len()
            || self.classes.iter().any(|(class, group)| {
                other
                    .classes
                    .get(class)
                    .is_none_or(|peers| peers.len() != group.len())
            })
        {
            return Ok(false);
        }
        let left = partition::refine(self)?;
        let right = partition::refine(other)?;
        if left.len() != right.len() {
            return Ok(false);
        }
        let mut choices = Vec::new();
        for (color, group) in left {
            let Some(destinations) = right.get(&color).filter(|peers| peers.len() == group.len())
            else {
                return Ok(false);
            };
            for src in group {
                if let Some(edges) = self.graph.edges.get(&src) {
                    choices.push((src, destinations, edges.len()));
                }
            }
        }
        choices.sort_by_key(|(_, alternatives, degree)| (alternatives.len(), Reverse(*degree)));
        let mut mapped = BTreeMap::new();
        let mut inverse = BTreeMap::new();
        let mut trail = Vec::new();
        let mut start = 0;
        let mut retries = 4_096_usize;
        while let Some(&(src, options, _)) = choices.get(mapped.len()) {
            let target = options
                .iter()
                .copied()
                .enumerate()
                .skip(start)
                .find(|&(_, dest)| {
                    !inverse.contains_key(&dest)
                        && self.graph.labels.get(src) == other.graph.labels.get(dest)
                        && self.graph.consistent(&other.graph, &mapped, src, dest)
                        && other.graph.consistent(&self.graph, &inverse, dest, src)
                });
            if let Some((index, dest)) = target {
                mapped.insert(src, dest);
                inverse.insert(dest, src);
                trail.push((src, dest, index));
                start = 0;
            } else if let Some((previous, dest, index)) = trail.pop() {
                retries = retries
                    .checked_sub(1)
                    .ok_or("structural correspondence unresolved")?;
                mapped.remove(&previous);
                inverse.remove(&dest);
                start = index.saturating_add(1);
            } else {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
