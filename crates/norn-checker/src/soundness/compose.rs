use std::collections::{BTreeMap, BTreeSet};

use super::{Ending, Modality, Net, NetEdge};

pub mod codes {
    pub const SYNC_CONFLICT: &str = "lifecycle.soundness.sync_conflict";
    pub const PRODUCT_LIMIT: &str = "lifecycle.soundness.product_limit";
    pub const INVALID_MODULE_NAME: &str = "lifecycle.soundness.invalid_module_name";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeError {
    SyncConflict(usize),
    ProductLimit,
    InvalidModuleName,
}

impl ComposeError {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::SyncConflict(_) => codes::SYNC_CONFLICT,
            Self::ProductLimit => codes::PRODUCT_LIMIT,
            Self::InvalidModuleName => codes::INVALID_MODULE_NAME,
        }
    }
}

#[must_use]
pub const fn product_ending(ui: Option<Ending>, backend: Option<Ending>) -> Option<Ending> {
    match (ui, backend) {
        (None, _) | (_, None) => None,
        (Some(Ending::BreachedVisible), _) | (_, Some(Ending::BreachedVisible)) => {
            Some(Ending::BreachedVisible)
        }
        (Some(Ending::Cancelled), _) | (_, Some(Ending::Cancelled)) => Some(Ending::Cancelled),
        (Some(Ending::Compensated), _) | (_, Some(Ending::Compensated)) => {
            Some(Ending::Compensated)
        }
        (Some(Ending::Good), Some(Ending::Good | Ending::Resting)) => Some(Ending::Good),
        (Some(Ending::Resting), Some(Ending::Good | Ending::Resting)) => Some(Ending::Resting),
    }
}

pub const MAX_PRODUCT_STATES: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sync {
    Together { ui: usize, backend: usize },
    Alone { ui: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub ui: Option<usize>,
    pub backend: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Product {
    net: Net,
    pub pairs: Vec<(usize, usize)>,
    pub origins: Vec<Origin>,
    index: BTreeMap<(usize, usize), usize>,
}

impl Product {
    #[must_use]
    pub const fn net(&self) -> &Net {
        &self.net
    }

    pub fn narrow_endings(&mut self, keep: impl Fn(usize, (usize, usize), Ending) -> bool) {
        for (state, slot) in self.net.endings.iter_mut().enumerate() {
            if let (Some(ending), Some(pair)) = (*slot, self.pairs.get(state))
                && !keep(state, *pair, ending)
            {
                *slot = None;
            }
        }
    }

    #[must_use]
    pub fn state(&self, ui: usize, backend: usize) -> Option<usize> {
        self.index.get(&(ui, backend)).copied()
    }

    #[must_use]
    pub fn backend_labels(&self, backend: &Net) -> BTreeSet<usize> {
        self.origins
            .iter()
            .filter_map(|origin| origin.backend)
            .filter_map(|edge| backend.edges.get(edge))
            .map(|edge| edge.label)
            .collect()
    }

    #[must_use]
    pub fn assumption_violations(
        &self,
        assumes: impl Fn(usize, usize) -> bool,
    ) -> Vec<(usize, Vec<usize>)> {
        let violating: Vec<usize> = self
            .pairs
            .iter()
            .enumerate()
            .filter(|(_, (ui, backend))| !assumes(*ui, *backend))
            .map(|(state, _)| state)
            .collect();
        if violating.is_empty() {
            return Vec::new();
        }
        let parents = super::witness_parents(&self.net);
        violating
            .into_iter()
            .filter_map(|state| {
                super::reconstruct_witness(&self.net, &parents, state).map(|run| (state, run))
            })
            .collect()
    }
}

fn combine(first: Modality, second: Modality) -> Modality {
    if first == Modality::Must && second == Modality::Must {
        Modality::Must
    } else {
        Modality::May
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one breadth-first product construction"
)]
pub fn compose(ui: &Net, backend: &Net, sync: &[Sync]) -> Result<Product, ComposeError> {
    let mut together: BTreeMap<usize, usize> = BTreeMap::new();
    let mut alone: BTreeSet<usize> = BTreeSet::new();
    for entry in sync {
        let fresh = match *entry {
            Sync::Together { ui, backend } => {
                !alone.contains(&ui) && together.insert(ui, backend).is_none()
            }
            Sync::Alone { ui } => !together.contains_key(&ui) && alone.insert(ui),
        };
        if !fresh {
            let (Sync::Together { ui, .. } | Sync::Alone { ui }) = *entry;
            return Err(ComposeError::SyncConflict(ui));
        }
    }
    let synced: BTreeSet<usize> = together.values().copied().collect();
    let mut ui_out: Vec<Vec<usize>> = vec![Vec::new(); ui.states];
    for (index, edge) in ui.edges.iter().enumerate() {
        if let Some(list) = ui_out.get_mut(edge.from) {
            list.push(index);
        }
    }
    let mut backend_synced: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    let mut backend_unsynced: Vec<Vec<usize>> = vec![Vec::new(); backend.states];
    for (other, step) in backend.edges.iter().enumerate() {
        if synced.contains(&step.label) {
            backend_synced
                .entry((step.from, step.label))
                .or_default()
                .push(other);
        } else if let Some(list) = backend_unsynced.get_mut(step.from) {
            list.push(other);
        }
    }

    let mut product = Product {
        net: Net::default(),
        pairs: Vec::new(),
        origins: Vec::new(),
        index: BTreeMap::new(),
    };
    let intern = |product: &mut Product, pair: (usize, usize)| -> Result<usize, ComposeError> {
        if let Some(state) = product.index.get(&pair) {
            return Ok(*state);
        }
        if product.pairs.len() >= MAX_PRODUCT_STATES {
            return Err(ComposeError::ProductLimit);
        }
        let state = product.pairs.len();
        product.pairs.push(pair);
        product.net.endings.push(product_ending(
            ui.endings.get(pair.0).copied().flatten(),
            backend.endings.get(pair.1).copied().flatten(),
        ));
        product.index.insert(pair, state);
        Ok(state)
    };
    for &u in &ui.initial {
        for &b in &backend.initial {
            let state = intern(&mut product, (u, b))?;
            product.net.initial.push(state);
        }
    }
    let mut next = 0;
    while next < product.pairs.len() {
        let state = next;
        next = next.saturating_add(1);
        let Some(&(u, b)) = product.pairs.get(state) else {
            break;
        };
        for &index in ui_out.get(u).into_iter().flatten() {
            let Some(edge) = ui.edges.get(index) else {
                continue;
            };
            if let Some(&label) = together.get(&edge.label) {
                for &other in backend_synced.get(&(b, label)).into_iter().flatten() {
                    let Some(step) = backend.edges.get(other) else {
                        continue;
                    };
                    let to = intern(&mut product, (edge.to, step.to))?;
                    let edge_label = product.origins.len();
                    product.origins.push(Origin {
                        ui: Some(index),
                        backend: Some(other),
                    });
                    product.net.edges.push(NetEdge {
                        from: state,
                        to,
                        label: edge_label,
                        input: edge.input || step.input,
                        modality: combine(edge.modality(), step.modality()),
                    });
                }
            } else {
                let to = intern(&mut product, (edge.to, b))?;
                let edge_label = product.origins.len();
                product.origins.push(Origin {
                    ui: Some(index),
                    backend: None,
                });
                product.net.edges.push(NetEdge {
                    from: state,
                    to,
                    label: edge_label,
                    input: edge.input,
                    modality: edge.modality(),
                });
            }
        }
        for &other in backend_unsynced.get(b).into_iter().flatten() {
            let Some(step) = backend.edges.get(other) else {
                continue;
            };
            let to = intern(&mut product, (u, step.to))?;
            let edge_label = product.origins.len();
            product.origins.push(Origin {
                ui: None,
                backend: Some(other),
            });
            product.net.edges.push(NetEdge {
                from: state,
                to,
                label: edge_label,
                input: step.input,
                modality: step.modality(),
            });
        }
    }
    product.net.states = product.pairs.len();
    Ok(product)
}
