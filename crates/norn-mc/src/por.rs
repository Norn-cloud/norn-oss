#![doc = " Partial-order reduction from ground frame independence."]
#![doc = ""]
#![doc = " Two steps are dependent when either writes a location the other reads or"]
#![doc = " writes, either changes the claim (and so the existence) of an object the"]
#![doc = " other touches, or both touch the locations of one law. The connected"]
#![doc = " components of that relation over every ground step, enabled or not, are"]
#![doc = " independent subsystems: a step outside a component can neither enable,"]
#![doc = " disable nor commute badly with one inside it, so the enabled steps of one"]
#![doc = " component form a persistent set. Each law's locations lie inside a single"]
#![doc = " component, so a law is checked in every local state its component reaches."]
#![doc = ""]
#![doc = " A state explores only one component's enabled steps (its ample set) when"]
#![doc = " no other choice is required:"]
#![doc = ""]
#![doc = " - C0: the set is non-empty exactly when some step is enabled;"]
#![doc = " - C1: the set is persistent (component closure);"]
#![doc = " - C2: no step in it changes a linear claim, the only proposition the"]
#![doc = "   obligation checks observe;"]
#![doc = " - C3: every successor it reaches is new to the search, so every cycle of"]
#![doc = "   the reduced graph passes through a fully expanded state (the last state"]
#![doc = "   of a cycle that breadth-first search expands has an already-visited"]
#![doc = "   successor on the cycle)."]
#![doc = ""]
#![doc = " Object ids are never permuted: no symmetry reduction is applied."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::ReadPath;

use crate::bitset::BitSet;
use crate::explore::Step;
use crate::model::{ActionModel, LawSpec, McError, McModel, binding};

#[doc = " What part of an object a location is."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slot {
    Claim,
    Clock,
    Field(PropertyId),
}

#[doc = " One ground location."]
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

#[doc = " A step's frame over ground locations and the claims it changes."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct GroundFrame {
    reads: BTreeSet<Loc>,
    writes: BTreeSet<Loc>,
    pub(crate) claims: BTreeSet<ClaimRef>,
}

#[doc = " Compact bitset encoding of a [`GroundFrame`] for allocation-free conflict tests."]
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

#[doc = " The ground locations a law reads, including each object's existence."]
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

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while let Some(&p) = self.parent.get(x) {
            if p == x {
                break;
            }
            if let Some(&gp) = self.parent.get(p)
                && let Some(slot) = self.parent.get_mut(x)
            {
                *slot = gp;
            }
            x = p;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb
            && let Some(slot) = self.parent.get_mut(rb)
        {
            *slot = ra;
        }
    }
}

#[doc = " The dependence component of every step and the total number of components,"]
#[doc = " computed via inverted location/object/law lists + Union-Find in near-linear time."]
#[allow(
    clippy::too_many_lines,
    reason = "single-pass inverted index + union-find dependence component construction"
)]
pub(crate) fn components(frames: &[GroundFrame], laws: &[BTreeSet<Loc>]) -> (Vec<usize>, usize) {
    let step_count = frames.len();
    if step_count == 0 {
        return (Vec::new(), 0);
    }
    let mut loc_ids: BTreeMap<&Loc, usize> = BTreeMap::new();
    let mut obj_ids: BTreeMap<&ClaimRef, usize> = BTreeMap::new();
    let mut law_locs_ids: Vec<(Vec<usize>, Vec<usize>)> = Vec::with_capacity(laws.len());
    for law in laws {
        let mut locs = Vec::with_capacity(law.len());
        let mut objs = Vec::with_capacity(law.len());
        for loc in law {
            locs.push(intern(&mut loc_ids, loc));
            objs.push(intern(&mut obj_ids, &loc.object));
        }
        law_locs_ids.push((locs, objs));
    }

    let mut loc_writers: Vec<Vec<usize>> = Vec::new();
    let mut loc_touchers: Vec<Vec<usize>> = Vec::new();
    let mut obj_claimers: Vec<Vec<usize>> = Vec::new();
    let mut obj_touchers: Vec<Vec<usize>> = Vec::new();
    let mut step_locs: Vec<Vec<usize>> = Vec::with_capacity(step_count);
    let mut step_claims: Vec<Vec<usize>> = Vec::with_capacity(step_count);

    for (step, frame) in frames.iter().enumerate() {
        let mut touched_locs = Vec::new();
        let mut touched_objs = Vec::new();
        for loc in &frame.reads {
            let lid = intern(&mut loc_ids, loc);
            let oid = intern(&mut obj_ids, &loc.object);
            touched_locs.push(lid);
            touched_objs.push(oid);
        }
        for loc in &frame.writes {
            let lid = intern(&mut loc_ids, loc);
            let oid = intern(&mut obj_ids, &loc.object);
            if lid >= loc_writers.len() {
                loc_writers.resize_with(lid.saturating_add(1), Vec::new);
            }
            if let Some(list) = loc_writers.get_mut(lid) {
                list.push(step);
            }
            touched_locs.push(lid);
            touched_objs.push(oid);
        }
        let mut claimed_objs = Vec::with_capacity(frame.claims.len());
        for claim in &frame.claims {
            let oid = intern(&mut obj_ids, claim);
            if oid >= obj_claimers.len() {
                obj_claimers.resize_with(oid.saturating_add(1), Vec::new);
            }
            if let Some(list) = obj_claimers.get_mut(oid) {
                list.push(step);
            }
            claimed_objs.push(oid);
            touched_objs.push(oid);
        }
        touched_locs.sort_unstable();
        touched_locs.dedup();
        touched_objs.sort_unstable();
        touched_objs.dedup();
        for &lid in &touched_locs {
            if lid >= loc_touchers.len() {
                loc_touchers.resize_with(lid.saturating_add(1), Vec::new);
            }
            if let Some(list) = loc_touchers.get_mut(lid) {
                list.push(step);
            }
        }
        for &oid in &touched_objs {
            if oid >= obj_touchers.len() {
                obj_touchers.resize_with(oid.saturating_add(1), Vec::new);
            }
            if let Some(list) = obj_touchers.get_mut(oid) {
                list.push(step);
            }
        }
        step_locs.push(touched_locs);
        step_claims.push(claimed_objs);
    }

    let mut uf = UnionFind::new(step_count);
    for (lid, writers) in loc_writers.iter().enumerate() {
        let Some(&first_writer) = writers.first() else {
            continue;
        };
        for &toucher in loc_touchers.get(lid).into_iter().flatten() {
            uf.union(first_writer, toucher);
        }
    }
    for (oid, claimers) in obj_claimers.iter().enumerate() {
        let Some(&first_claimer) = claimers.first() else {
            continue;
        };
        for &toucher in obj_touchers.get(oid).into_iter().flatten() {
            uf.union(first_claimer, toucher);
        }
    }
    let mut loc_to_laws: Vec<Vec<usize>> = vec![Vec::new(); loc_ids.len()];
    let mut obj_to_laws: Vec<Vec<usize>> = vec![Vec::new(); obj_ids.len()];
    for (law_idx, (locs, objs)) in law_locs_ids.iter().enumerate() {
        for &lid in locs {
            if let Some(list) = loc_to_laws.get_mut(lid) {
                list.push(law_idx);
            }
        }
        for &oid in objs {
            if let Some(list) = obj_to_laws.get_mut(oid) {
                list.push(law_idx);
            }
        }
    }
    let mut law_first_step: Vec<Option<usize>> = vec![None; laws.len()];
    for step in 0..step_count {
        for &lid in step_locs.get(step).into_iter().flatten() {
            for &law_idx in loc_to_laws.get(lid).into_iter().flatten() {
                if let Some(slot) = law_first_step.get_mut(law_idx) {
                    if let Some(first) = *slot {
                        uf.union(first, step);
                    } else {
                        *slot = Some(step);
                    }
                }
            }
        }
        for &oid in step_claims.get(step).into_iter().flatten() {
            for &law_idx in obj_to_laws.get(oid).into_iter().flatten() {
                if let Some(slot) = law_first_step.get_mut(law_idx) {
                    if let Some(first) = *slot {
                        uf.union(first, step);
                    } else {
                        *slot = Some(step);
                    }
                }
            }
        }
    }

    let mut root_to_id: Vec<Option<usize>> = vec![None; step_count];
    let mut map = Vec::with_capacity(step_count);
    let mut next_id = 0_usize;
    for step in 0..step_count {
        let root = uf.find(step);
        let id = if let Some(existing) = root_to_id.get(root).copied().flatten() {
            existing
        } else {
            let assigned = next_id;
            next_id = next_id.saturating_add(1);
            if let Some(slot) = root_to_id.get_mut(root) {
                *slot = Some(assigned);
            }
            assigned
        };
        map.push(id);
    }
    (map, next_id)
}

#[doc = " For each ground step, the indices of laws whose read frame intersects the"]
#[doc = " step's write or claim frame (the only laws that step can newly violate)."]
pub(crate) fn laws_by_step(frames: &[GroundFrame], laws: &[BTreeSet<Loc>]) -> Vec<Vec<usize>> {
    let mut loc_ids: BTreeMap<&Loc, usize> = BTreeMap::new();
    let mut obj_ids: BTreeMap<&ClaimRef, usize> = BTreeMap::new();
    let mut loc_to_laws: Vec<Vec<usize>> = Vec::new();
    let mut obj_to_laws: Vec<Vec<usize>> = Vec::new();

    for (law_idx, law) in laws.iter().enumerate() {
        for loc in law {
            let lid = intern(&mut loc_ids, loc);
            if lid >= loc_to_laws.len() {
                loc_to_laws.resize_with(lid.saturating_add(1), Vec::new);
            }
            if let Some(list) = loc_to_laws.get_mut(lid) {
                list.push(law_idx);
            }
            let oid = intern(&mut obj_ids, &loc.object);
            if oid >= obj_to_laws.len() {
                obj_to_laws.resize_with(oid.saturating_add(1), Vec::new);
            }
            if let Some(list) = obj_to_laws.get_mut(oid)
                && list.last().copied() != Some(law_idx)
            {
                list.push(law_idx);
            }
        }
    }

    let mut result = Vec::with_capacity(frames.len());
    for frame in frames {
        let mut affected = Vec::new();
        for loc in &frame.writes {
            if let Some(&lid) = loc_ids.get(loc)
                && let Some(list) = loc_to_laws.get(lid)
            {
                affected.extend_from_slice(list);
            }
        }
        for claim in &frame.claims {
            if let Some(&oid) = obj_ids.get(claim)
                && let Some(list) = obj_to_laws.get(oid)
            {
                affected.extend_from_slice(list);
            }
        }
        affected.sort_unstable();
        affected.dedup();
        result.push(affected);
    }
    result
}

#[doc = " Whether two actions of `model` are independent."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`McError`] when either action is unknown or malformed."]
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
