//! Partial-order reduction from ground frame independence.
//!
//! Two steps are dependent when either writes a location the other reads or
//! writes, either changes the claim (and so the existence) of an object the
//! other touches, or both touch the locations of one law. The connected
//! components of that relation over every ground step, enabled or not, are
//! independent subsystems: a step outside a component can neither enable,
//! disable nor commute badly with one inside it, so the enabled steps of one
//! component form a persistent set. Each law's locations lie inside a single
//! component, so a law is checked in every local state its component reaches.
//!
//! A state explores only one component's enabled steps (its ample set) when
//! no other choice is required:
//!
//! - C0: the set is non-empty exactly when some step is enabled;
//! - C1: the set is persistent (component closure);
//! - C2: no step in it changes a linear claim, the only proposition the
//!   obligation checks observe;
//! - C3: every successor it reaches is new to the search, so every cycle of
//!   the reduced graph passes through a fully expanded state (the last state
//!   of a cycle that breadth-first search expands has an already-visited
//!   successor on the cycle).
//!
//! Object ids are never permuted: no symmetry reduction is applied.

use std::collections::BTreeSet;

use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::ReadPath;

use crate::explore::Step;
use crate::model::{ActionModel, LawSpec, McError, McModel, binding, holds};

/// What part of an object a location is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slot {
    Claim,
    Clock,
    Field(PropertyId),
}

/// One ground location.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Loc {
    object: ClaimRef,
    slot: Slot,
}

impl Loc {
    fn new(object: &ClaimRef, slot: Slot) -> Self {
        Self {
            object: object.clone(),
            slot,
        }
    }
}

/// A step's frame over ground locations and the claims it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct GroundFrame {
    reads: BTreeSet<Loc>,
    writes: BTreeSet<Loc>,
    pub(crate) claims: BTreeSet<ClaimRef>,
}

impl GroundFrame {
    fn objects(&self) -> BTreeSet<&ClaimRef> {
        self.reads
            .iter()
            .chain(&self.writes)
            .map(|loc| &loc.object)
            .chain(&self.claims)
            .collect()
    }

    fn touches(&self, law: &BTreeSet<Loc>) -> bool {
        self.reads
            .iter()
            .chain(&self.writes)
            .any(|loc| law.contains(loc))
            || law.iter().any(|loc| self.claims.contains(&loc.object))
    }
}

fn ground_action(model: &McModel, action: &ActionModel) -> Result<GroundFrame, McError> {
    let frame = model.frame(action)?;
    let field = |path: &ReadPath| -> Result<Loc, McError> {
        Ok(Loc::new(
            binding(action, &path.alias)?,
            Slot::Field(path.property.clone()),
        ))
    };
    let mut ground = GroundFrame::default();
    for path in &frame.read_frame {
        ground.reads.insert(field(path)?);
    }
    for path in &frame.write_frame {
        ground.writes.insert(field(path)?);
    }
    for object in action.bindings.values() {
        ground.reads.insert(Loc::new(object, Slot::Claim));
    }
    if let Some((slot, _)) = &action.transition {
        let clock = Loc::new(binding(action, slot)?, Slot::Clock);
        ground.reads.insert(clock.clone());
        ground.writes.insert(clock);
    }
    for slot in action.claims.slots() {
        ground.claims.insert(binding(action, slot)?.clone());
    }
    Ok(ground)
}

fn ground_timer(model: &McModel, object: &ClaimRef, fires: bool) -> Result<GroundFrame, McError> {
    let lifecycle = model
        .lifecycle_of(object)
        .ok_or_else(|| McError::Invalid(format!("{} has no lifecycle", object.object_id)))?;
    let state = Loc::new(object, Slot::Field(lifecycle.property.clone()));
    let clock = Loc::new(object, Slot::Clock);
    let mut ground = GroundFrame::default();
    ground
        .reads
        .extend([state.clone(), clock.clone(), Loc::new(object, Slot::Claim)]);
    ground.writes.insert(clock);
    if fires {
        ground.writes.insert(state);
    }
    Ok(ground)
}

pub(crate) fn ground(model: &McModel, step: &Step<'_>) -> Result<GroundFrame, McError> {
    match step {
        Step::Action(action) => ground_action(model, action),
        Step::Tick(object) => ground_timer(model, object, false),
        Step::Timer(object, _) => ground_timer(model, object, true),
    }
}

/// The ground locations a law reads, including each object's existence.
pub(crate) fn law_locs(law: &LawSpec) -> BTreeSet<Loc> {
    match law {
        LawSpec::Invariant {
            aliases, program, ..
        }
        | LawSpec::WhilePresent {
            aliases, program, ..
        } => program
            .reads
            .iter()
            .filter_map(|path| {
                aliases
                    .get(&path.alias)
                    .map(|object| Loc::new(object, Slot::Field(path.property.clone())))
            })
            .chain(aliases.values().map(|object| Loc::new(object, Slot::Claim)))
            .collect(),
        LawSpec::Conservation { terms, .. } => terms
            .iter()
            .flat_map(|(object, property)| {
                [
                    Loc::new(object, Slot::Field(property.clone())),
                    Loc::new(object, Slot::Claim),
                ]
            })
            .collect(),
    }
}

fn conflicts(a: &GroundFrame, b: &GroundFrame) -> bool {
    let objects = b.objects();
    a.writes
        .iter()
        .any(|loc| b.reads.contains(loc) || b.writes.contains(loc))
        || a.claims.iter().any(|claim| objects.contains(claim))
}

fn dependent(a: &GroundFrame, b: &GroundFrame, laws: &[BTreeSet<Loc>]) -> bool {
    conflicts(a, b) || conflicts(b, a) || laws.iter().any(|law| a.touches(law) && b.touches(law))
}

/// The dependence component of every step.
pub(crate) fn components(frames: &[GroundFrame], laws: &[BTreeSet<Loc>]) -> Vec<usize> {
    let mut component: Vec<Option<usize>> = vec![None; frames.len()];
    let mut next = 0_usize;
    for start in 0..frames.len() {
        if component.get(start).copied().flatten().is_some() {
            continue;
        }
        if let Some(slot) = component.get_mut(start) {
            *slot = Some(next);
        }
        let mut stack = vec![start];
        while let Some(at) = stack.pop() {
            let Some(frame) = frames.get(at) else {
                continue;
            };
            for (other, candidate) in frames.iter().enumerate() {
                let open = component.get(other).copied().flatten().is_none();
                if open && dependent(frame, candidate, laws) {
                    if let Some(slot) = component.get_mut(other) {
                        *slot = Some(next);
                    }
                    stack.push(other);
                }
            }
        }
        next = next.saturating_add(1);
    }
    component
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
}

/// The positions of the successors to explore, or `None` to explore all.
/// `successors` pairs each enabled step with whether its successor is new.
pub(crate) fn ample(
    components: &[usize],
    visible: &[bool],
    successors: &[(usize, bool)],
) -> Option<BTreeSet<usize>> {
    let component = |step: usize| components.get(step).copied();
    let groups: BTreeSet<Option<usize>> = successors
        .iter()
        .map(|(step, _)| component(*step))
        .collect();
    for group in groups.into_iter().flatten() {
        let picked: BTreeSet<usize> = successors
            .iter()
            .enumerate()
            .filter(|(_, (step, _))| component(*step) == Some(group))
            .map(|(position, _)| position)
            .collect();
        if picked.len() == successors.len() {
            return None;
        }
        let reducible = successors
            .iter()
            .enumerate()
            .filter(|(position, _)| holds(&picked, position))
            .all(|(_, (step, fresh))| *fresh && visible.get(*step) == Some(&false));
        if reducible {
            return Some(picked);
        }
    }
    None
}

/// Whether two actions of `model` are independent.
///
/// # Errors
///
/// [`McError`] when either action is unknown or malformed.
pub fn independent(model: &McModel, a: &str, b: &str) -> Result<bool, McError> {
    let laws: Vec<_> = model.laws.iter().map(law_locs).collect();
    let left = ground_action(model, model.action(a)?)?;
    let right = ground_action(model, model.action(b)?)?;
    Ok(!dependent(&left, &right, &laws))
}
