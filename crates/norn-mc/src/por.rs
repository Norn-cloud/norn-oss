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

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::ReadPath;

use crate::bitset::BitSet;
use crate::explore::Step;
use crate::model::{ActionModel, LawSpec, McError, McModel, binding};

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

/// Compact bitset encoding of a [`GroundFrame`] for allocation-free conflict tests.
#[derive(Debug, Default)]
struct BitFrame {
    reads_or_writes: BitSet,
    writes: BitSet,
    objects: BitSet,
    claims: BitSet,
    laws: BitSet,
}

impl BitFrame {
    fn dependent(&self, other: &Self) -> bool {
        self.writes.intersects(&other.reads_or_writes)
            || other.writes.intersects(&self.reads_or_writes)
            || self.claims.intersects(&other.objects)
            || other.claims.intersects(&self.objects)
            || self.laws.intersects(&other.laws)
    }
}

/// Per-component aggregation bucket reused across ample-set checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompBucket {
    Empty,
    Reducible(usize),
    Blocked(usize),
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
        Step::Action(compiled) => ground_action(model, compiled.action),
        Step::Tick(tick) => ground_timer(model, &tick.object, false),
        Step::Timer(timer) => ground_timer(model, &timer.object, true),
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

fn intern<'a, T: Ord>(table: &mut BTreeMap<&'a T, usize>, key: &'a T) -> usize {
    let next = table.len();
    *table.entry(key).or_insert(next)
}

fn encode_frames(frames: &[GroundFrame], laws: &[BTreeSet<Loc>]) -> Vec<BitFrame> {
    let mut loc_ids: BTreeMap<&Loc, usize> = BTreeMap::new();
    let mut obj_ids: BTreeMap<&ClaimRef, usize> = BTreeMap::new();
    let mut law_bits: Vec<(BitSet, BitSet)> = Vec::with_capacity(laws.len());
    for law in laws {
        let mut locs = BitSet::empty();
        let mut objs = BitSet::empty();
        for loc in law {
            locs.insert(intern(&mut loc_ids, loc));
            objs.insert(intern(&mut obj_ids, &loc.object));
        }
        law_bits.push((locs, objs));
    }
    let mut encoded = Vec::with_capacity(frames.len());
    for frame in frames {
        let mut bits = BitFrame::default();
        for loc in &frame.reads {
            bits.reads_or_writes.insert(intern(&mut loc_ids, loc));
            bits.objects.insert(intern(&mut obj_ids, &loc.object));
        }
        for loc in &frame.writes {
            let loc_id = intern(&mut loc_ids, loc);
            bits.reads_or_writes.insert(loc_id);
            bits.writes.insert(loc_id);
            bits.objects.insert(intern(&mut obj_ids, &loc.object));
        }
        for claim in &frame.claims {
            let obj_id = intern(&mut obj_ids, claim);
            bits.claims.insert(obj_id);
            bits.objects.insert(obj_id);
        }
        for (law_idx, (locs, objs)) in law_bits.iter().enumerate() {
            if bits.reads_or_writes.intersects(locs) || bits.claims.intersects(objs) {
                bits.laws.insert(law_idx);
            }
        }
        encoded.push(bits);
    }
    encoded
}

/// The dependence component of every step and the total number of components.
pub(crate) fn components(frames: &[GroundFrame], laws: &[BTreeSet<Loc>]) -> (Vec<usize>, usize) {
    let encoded = encode_frames(frames, laws);
    let mut component: Vec<Option<usize>> = vec![None; encoded.len()];
    let mut next = 0_usize;
    let mut stack = Vec::new();
    for start in 0..encoded.len() {
        if component.get(start).copied().flatten().is_some() {
            continue;
        }
        if let Some(slot) = component.get_mut(start) {
            *slot = Some(next);
        }
        stack.push(start);
        while let Some(at) = stack.pop() {
            let Some(frame) = encoded.get(at) else {
                continue;
            };
            for (other, candidate) in encoded.iter().enumerate() {
                let open = component.get(other).copied().flatten().is_none();
                if open && frame.dependent(candidate) {
                    if let Some(slot) = component.get_mut(other) {
                        *slot = Some(next);
                    }
                    stack.push(other);
                }
            }
        }
        next = next.saturating_add(1);
    }
    let map = component
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect();
    (map, next)
}

/// The component to explore, or `None` to explore all enabled successors.
/// `candidates` pairs each enabled step with whether its successor is new.
pub(crate) fn ample_component(
    components: &[usize],
    visible: &BitSet,
    buckets: &mut [CompBucket],
    candidates: &[(usize, bool)],
) -> Option<usize> {
    buckets.fill(CompBucket::Empty);
    for &(step, fresh) in candidates {
        let group = *components.get(step)?;
        let slot = buckets.get_mut(group)?;
        let ok = fresh && !visible.has(step);
        *slot = match *slot {
            CompBucket::Empty => {
                if ok {
                    CompBucket::Reducible(1)
                } else {
                    CompBucket::Blocked(1)
                }
            }
            CompBucket::Reducible(count) => {
                let next = count.saturating_add(1);
                if ok {
                    CompBucket::Reducible(next)
                } else {
                    CompBucket::Blocked(next)
                }
            }
            CompBucket::Blocked(count) => CompBucket::Blocked(count.saturating_add(1)),
        };
    }
    for (group, bucket) in buckets.iter().enumerate() {
        match *bucket {
            CompBucket::Reducible(count) | CompBucket::Blocked(count)
                if count == candidates.len() =>
            {
                return None;
            }
            CompBucket::Reducible(_) => return Some(group),
            CompBucket::Empty | CompBucket::Blocked(_) => {}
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
    let encoded = encode_frames(&[left, right], &laws);
    match (encoded.first(), encoded.get(1)) {
        (Some(first), Some(second)) => Ok(!first.dependent(second)),
        _ => Ok(true),
    }
}
