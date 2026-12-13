//! A UI machine composed with a backend lifecycle (UI-MACHINE-1 × LIFE-SOUND).
//!
//! [`compose`] builds the reachable product of two [`Net`]s. A UI edge either fires together
//! with a backend transition (the UI's `accepted` edge from a state awaiting action A fires
//! with A's transition) or alone while the backend stays put (refused, timeout, network failure,
//! cancelled, plain user edges). Backend transitions that no UI edge is synchronised with (other
//! actors, timers) interleave freely. A product edge is may when either side's edge is may, so
//! the product never proves more than its parts. The product is an ordinary [`Net`]: `analyse`,
//! `witness` and `input_free_cycles` apply unchanged, and witnesses are edge-index paths that
//! [`Product::origins`] maps back to each side.

use std::collections::{BTreeMap, BTreeSet};

use super::{Ending, Modality, Net, NetEdge};

/// Stable codes of composition refusals (registered, en and ar).
pub mod codes {
    /// A sync table names one UI edge label twice.
    pub const SYNC_CONFLICT: &str = "lifecycle.soundness.sync_conflict";
    /// The composed machine exceeds [`super::MAX_PRODUCT_STATES`].
    pub const PRODUCT_LIMIT: &str = "lifecycle.soundness.product_limit";
    /// A Quint module name is not a plain identifier.
    pub const INVALID_MODULE_NAME: &str = "lifecycle.soundness.invalid_module_name";
}

/// Why a composition or its Quint export is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeError {
    /// [`codes::SYNC_CONFLICT`]: the UI edge label named twice.
    SyncConflict(usize),
    /// [`codes::PRODUCT_LIMIT`].
    ProductLimit,
    /// [`codes::INVALID_MODULE_NAME`].
    InvalidModuleName,
}

impl ComposeError {
    /// The registered diagnostic code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::SyncConflict(_) => codes::SYNC_CONFLICT,
            Self::ProductLimit => codes::PRODUCT_LIMIT,
            Self::InvalidModuleName => codes::INVALID_MODULE_NAME,
        }
    }
}

/// The ending of a product state. Both sides must have ended or
/// be resting; otherwise the pair has no ending, so "the UI shows Done while the backend is still
/// pending or stuck" is never Good. A breached, cancelled or compensated side makes the pair that
/// outcome, worst first; the pair is Good only when the UI is Good, and Resting when the UI rests.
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

/// Largest product the composition builds; UI machines are tens of states, lifecycles under 20.
pub const MAX_PRODUCT_STATES: usize = 65_536;

/// How one UI edge label moves the backend. A UI label that no entry names fires alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sync {
    /// UI edges labelled `ui` fire only together with a backend edge labelled `backend`
    /// enabled in the current backend state. A backend label named here never fires alone.
    Together {
        /// The UI edge label.
        ui: usize,
        /// The backend edge label (a lifecycle transition).
        backend: usize,
    },
    /// UI edges labelled `ui` fire while the backend stays in its state.
    Alone {
        /// The UI edge label.
        ui: usize,
    },
}

/// Which side's edges one product edge took: indices into `ui.edges` and `backend.edges`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    /// The UI edge, unless the backend moved alone.
    pub ui: Option<usize>,
    /// The backend edge, unless the UI moved alone.
    pub backend: Option<usize>,
}

/// The reachable product of a UI net and a backend net.
#[derive(Debug, Clone)]
pub struct Product {
    /// The product as a net, read through [`Product::net`]. Each edge's `label` is its own index
    /// into [`Product::origins`]. Endings follow [`product_ending`]; a caller can only remove one
    /// ([`Product::narrow_endings`]), never add or upgrade one.
    net: Net,
    /// The (UI state, backend state) pair of each product state.
    pub pairs: Vec<(usize, usize)>,
    /// The side edges of each product edge.
    pub origins: Vec<Origin>,
    index: BTreeMap<(usize, usize), usize>,
}

impl Product {
    /// The product as a net, for `analyse`, `witness` and `input_free_cycles`.
    #[must_use]
    pub const fn net(&self) -> &Net {
        &self.net
    }

    /// Remove the ending of every product state for which `keep(state, (ui, backend), ending)`
    /// is false. Endings can only narrow: no state gains or changes an ending.
    pub fn narrow_endings(&mut self, keep: impl Fn(usize, (usize, usize), Ending) -> bool) {
        for (state, slot) in self.net.endings.iter_mut().enumerate() {
            if let (Some(ending), Some(pair)) = (*slot, self.pairs.get(state))
                && !keep(state, *pair, ending)
            {
                *slot = None;
            }
        }
    }

    /// The product state of a pair, when that pair is reachable.
    #[must_use]
    pub fn state(&self, ui: usize, backend: usize) -> Option<usize> {
        self.index.get(&(ui, backend)).copied()
    }

    /// LIFE-SOUND coverage for 's `uncovered_transition`: the labels of the backend edges
    /// some reachable product state takes.
    #[must_use]
    pub fn backend_labels(&self, backend: &Net) -> BTreeSet<usize> {
        self.origins
            .iter()
            .filter_map(|origin| origin.backend)
            .filter_map(|edge| backend.edges.get(edge))
            .map(|edge| edge.label)
            .collect()
    }

    /// Every reachable product state whose pair breaks the UI's backend assumption
    /// (`assumes(ui_state, backend_state)` is false), with a shortest witness run (product
    /// edge indices from an initial state).
    #[must_use]
    pub fn assumption_violations(
        &self,
        assumes: impl Fn(usize, usize) -> bool,
    ) -> Vec<(usize, Vec<usize>)> {
        self.pairs
            .iter()
            .enumerate()
            .filter(|(_, (ui, backend))| !assumes(*ui, *backend))
            .filter_map(|(state, _)| super::witness(&self.net, state).map(|run| (state, run)))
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

/// The reachable product of `ui` and `backend` under `sync`, from every pair of initial states.
///
/// # Errors
/// The product exceeds [`MAX_PRODUCT_STATES`], or a sync entry names one UI label twice.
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
        let mut moves: Vec<((usize, usize), Origin, Modality, bool)> = Vec::new();
        for (index, edge) in ui.edges.iter().enumerate().filter(|(_, e)| e.from == u) {
            if let Some(label) = together.get(&edge.label) {
                for (other, step) in backend.edges.iter().enumerate() {
                    if step.from == b && step.label == *label {
                        moves.push((
                            (edge.to, step.to),
                            Origin {
                                ui: Some(index),
                                backend: Some(other),
                            },
                            combine(edge.modality(), step.modality()),
                            edge.input || step.input,
                        ));
                    }
                }
            } else {
                moves.push((
                    (edge.to, b),
                    Origin {
                        ui: Some(index),
                        backend: None,
                    },
                    edge.modality(),
                    edge.input,
                ));
            }
        }
        for (other, step) in backend.edges.iter().enumerate() {
            if step.from == b && !synced.contains(&step.label) {
                moves.push((
                    (u, step.to),
                    Origin {
                        ui: None,
                        backend: Some(other),
                    },
                    step.modality(),
                    step.input,
                ));
            }
        }
        for (pair, origin, modality, input) in moves {
            let to = intern(&mut product, pair)?;
            let label = product.origins.len();
            product.origins.push(origin);
            product.net.edges.push(NetEdge {
                from: state,
                to,
                label,
                input,
                modality,
            });
        }
    }
    product.net.states = product.pairs.len();
    Ok(product)
}

/// The net as a Quint module for the obligations path (PROOF-QUINT-1 style syntax emission):
/// `s` is the state index, `step` is any declared edge (may and must alike, so it
/// over-approximates), and `ending` names the ending states. Liveness and fairness questions
/// (leads-to under fairness) are asked of this module; option to complete stays [`super::analyse`].
///
/// # Errors
/// `module` is not a plain identifier.
pub fn quint(net: &Net, module: &str) -> Result<String, ComposeError> {
    let mut chars = module.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(ComposeError::InvalidModuleName);
    }
    let set = |states: Vec<usize>| -> String {
        let items: Vec<String> = states.iter().map(ToString::to_string).collect();
        format!("Set({})", items.join(", "))
    };
    let initial = set(net.initial.clone());
    let endings = set(net
        .endings
        .iter()
        .enumerate()
        .filter(|(_, ending)| ending.is_some())
        .map(|(state, _)| state)
        .collect());
    let steps: Vec<String> = net
        .edges
        .iter()
        .map(|edge| format!("    all {{ s == {}, s' = {} }},", edge.from, edge.to))
        .collect();
    let step = if steps.is_empty() {
        "  action step = s' = s".to_owned()
    } else {
        format!("  action step = any {{\n{}\n  }}", steps.join("\n"))
    };
    Ok(format!(
        "module {module} {{\n  var s: int\n  action init = {{\n    nondet i = {initial}.oneOf()\n    s' = i\n  }}\n{step}\n  val ending = {endings}.contains(s)\n  val inRange = s >= 0 and s < {}\n}}\n",
        net.states
    ))
}
