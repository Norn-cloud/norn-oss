#![doc = " A UI machine composed with a backend lifecycle (UI-MACHINE-1 × LIFE-SOUND)."]
#![doc = ""]
#![doc = " [`compose`] builds the reachable product of two [`Net`]s. A UI edge either fires together"]
#![doc = " with a backend transition (the UI's `accepted` edge from a state awaiting action A fires"]
#![doc = " with A's transition) or alone while the backend stays put (refused, timeout, network failure,"]
#![doc = " cancelled, plain user edges). Backend transitions that no UI edge is synchronised with (other"]
#![doc = " actors, timers) interleave freely. A product edge is may when either side's edge is may, so"]
#![doc = " the product never proves more than its parts. The product is an ordinary [`Net`]: `analyse`,"]
#![doc = " `witness` and `input_free_cycles` apply unchanged, and witnesses are edge-index paths that"]
#![doc = " [`Product::origins`] maps back to each side."]

use std::collections::{BTreeMap, BTreeSet};

use super::{Ending, Modality, Net, NetEdge};

#[doc = " Stable codes of composition refusals (registered, en and ar)."]
pub mod codes {
    #[doc = " A sync table names one UI edge label twice."]
    pub const SYNC_CONFLICT: &str = "lifecycle.soundness.sync_conflict";
    #[doc = " The composed machine exceeds [`super::MAX_PRODUCT_STATES`]."]
    pub const PRODUCT_LIMIT: &str = "lifecycle.soundness.product_limit";
    #[doc = " A generated model module name is not a plain identifier."]
    pub const INVALID_MODULE_NAME: &str = "lifecycle.soundness.invalid_module_name";
}

#[doc = " Why a composition or its model export is refused."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeError {
    #[doc = " [`codes::SYNC_CONFLICT`]: the UI edge label named twice."]
    SyncConflict(usize),
    #[doc = " [`codes::PRODUCT_LIMIT`]."]
    ProductLimit,
    #[doc = " [`codes::INVALID_MODULE_NAME`]."]
    InvalidModuleName,
}

impl ComposeError {
    #[doc = " The registered diagnostic code."]
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::SyncConflict(_) => codes::SYNC_CONFLICT,
            Self::ProductLimit => codes::PRODUCT_LIMIT,
            Self::InvalidModuleName => codes::INVALID_MODULE_NAME,
        }
    }
}

#[doc = " The ending of a product state. Both sides must have ended or"]
#[doc = " be resting; otherwise the pair has no ending, so \"the UI shows Done while the backend is still"]
#[doc = " pending or stuck\" is never Good. A breached, cancelled or compensated side makes the pair that"]
#[doc = " outcome, worst first; the pair is Good only when the UI is Good, and Resting when the UI rests."]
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

#[doc = " Largest product the composition builds; UI machines are tens of states, lifecycles under 20."]
pub const MAX_PRODUCT_STATES: usize = 65_536;

#[doc = " How one UI edge label moves the backend. A UI label that no entry names fires alone."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sync {
    #[doc = " UI edges labelled `ui` fire only together with a backend edge labelled `backend`"]
    #[doc = " enabled in the current backend state. A backend label named here never fires alone."]
    Together {
        #[doc = " The UI edge label."]
        ui: usize,
        #[doc = " The backend edge label (a lifecycle transition)."]
        backend: usize,
    },
    #[doc = " UI edges labelled `ui` fire while the backend stays in its state."]
    Alone {
        #[doc = " The UI edge label."]
        ui: usize,
    },
}

#[doc = " Which side's edges one product edge took: indices into `ui.edges` and `backend.edges`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    #[doc = " The UI edge, unless the backend moved alone."]
    pub ui: Option<usize>,
    #[doc = " The backend edge, unless the UI moved alone."]
    pub backend: Option<usize>,
}

#[doc = " The reachable product of a UI net and a backend net."]
#[derive(Debug, Clone)]
pub struct Product {
    #[doc = " The product as a net, read through [`Product::net`]. Each edge's `label` is its own index"]
    #[doc = " into [`Product::origins`]. Endings follow [`product_ending`]; a caller can only remove one"]
    #[doc = " ([`Product::narrow_endings`]), never add or upgrade one."]
    net: Net,
    #[doc = " The (UI state, backend state) pair of each product state."]
    pub pairs: Vec<(usize, usize)>,
    #[doc = " The side edges of each product edge."]
    pub origins: Vec<Origin>,
    index: BTreeMap<(usize, usize), usize>,
}

impl Product {
    #[doc = " The product as a net, for `analyse`, `witness` and `input_free_cycles`."]
    #[must_use]
    pub const fn net(&self) -> &Net {
        &self.net
    }

    #[doc = " Remove the ending of every product state for which `keep(state, (ui, backend), ending)`"]
    #[doc = " is false. Endings can only narrow: no state gains or changes an ending."]
    pub fn narrow_endings(&mut self, keep: impl Fn(usize, (usize, usize), Ending) -> bool) {
        for (state, slot) in self.net.endings.iter_mut().enumerate() {
            if let (Some(ending), Some(pair)) = (*slot, self.pairs.get(state))
                && !keep(state, *pair, ending)
            {
                *slot = None;
            }
        }
    }

    #[doc = " The product state of a pair, when that pair is reachable."]
    #[must_use]
    pub fn state(&self, ui: usize, backend: usize) -> Option<usize> {
        self.index.get(&(ui, backend)).copied()
    }

    #[doc = " LIFE-SOUND coverage for 's `uncovered_transition`: the labels of the backend edges"]
    #[doc = " some reachable product state takes."]
    #[must_use]
    pub fn backend_labels(&self, backend: &Net) -> BTreeSet<usize> {
        self.origins
            .iter()
            .filter_map(|origin| origin.backend)
            .filter_map(|edge| backend.edges.get(edge))
            .map(|edge| edge.label)
            .collect()
    }

    #[doc = " Every reachable product state whose pair breaks the UI's backend assumption"]
    #[doc = " (`assumes(ui_state, backend_state)` is false), with a shortest witness run (product"]
    #[doc = " edge indices from an initial state)."]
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

#[doc = " The reachable product of `ui` and `backend` under `sync`, from every pair of initial states."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " The product exceeds [`MAX_PRODUCT_STATES`], or a sync entry names one UI label twice."]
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
