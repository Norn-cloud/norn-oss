use crate::bitset::BitSet;
use crate::compact::CompactLayout;
use crate::compact_core::{Domain, Span, read_bits};
use crate::explore::Step;
use crate::memo::{MemoPool, MemoState, MemoTarget, encode_domain_value};
use crate::model::{LifecycleModel, McModel};
use crate::state::{
    CompiledAction, CompiledLaw, CompiledTick, CompiledTimer, CompiledUpdate, StoreBindingKind,
};
use crate::trace::{ClaimFault, Property, ViolationKind};
use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;

const CLAIM_ABSENT: u64 = 0;
const CLAIM_LIVE: u64 = 1;
const CLAIM_PINNED: u64 = 2;
const CLAIM_CONSUMED: u64 = 3;

#[inline]
pub(crate) fn write_bits_in_place(words: &mut [u64], span: Span, code: u64) {
    if span.width == 0 {
        return;
    }
    let word_idx = span.offset >> 6;
    let bit_off = u32::try_from(span.offset & 63).unwrap_or(0);
    let mask = if span.width == 64 {
        u64::MAX
    } else {
        1_u64.wrapping_shl(span.width).wrapping_sub(1)
    };
    let masked = code & mask;
    let low_mask = mask.wrapping_shl(bit_off);
    if let Some(word) = words.get_mut(word_idx) {
        *word = (*word & !low_mask) | masked.wrapping_shl(bit_off);
    }
    let end_bit = bit_off.saturating_add(span.width);
    if end_bit > 64 {
        let shift = 64_u32.saturating_sub(bit_off);
        let high_mask = mask.wrapping_shr(shift);
        if let Some(next_word) = words.get_mut(word_idx.saturating_add(1)) {
            *next_word = (*next_word & !high_mask) | masked.wrapping_shr(shift);
        }
    }
}

#[derive(Debug)]
struct PackedStoreBinding<'m> {
    kind: StoreBindingKind,
    claim_span: Option<Span>,
    object: &'m ClaimRef,
}

#[derive(Debug)]
struct PackedTransition<'m> {
    object: &'m ClaimRef,
    claim_span: Option<Span>,
    clock_span: Option<Span>,
    field_span: Option<Span>,
    from_codes: BitSet,
    to_code: Option<u64>,
}

#[derive(Debug)]
struct PackedTemplate<'m> {
    claim: &'m ClaimRef,
    claim_span: Option<Span>,
    clock_span: Option<Span>,
    fields: Vec<(Span, u64)>,
}

#[derive(Debug)]
enum PackedUpdate<'m> {
    ConstCode(Option<u64>),
    Add {
        delta: i64,
        lo: i64,
        hi: i64,
        is_int: bool,
        action_name: &'m str,
    },
    Core(usize),
}

#[derive(Debug)]
struct PackedWrite<'m> {
    object: &'m ClaimRef,
    property: &'m PropertyId,
    claim_span: Option<Span>,
    field_span: Option<Span>,
    update: PackedUpdate<'m>,
}

#[derive(Debug)]
pub(crate) struct PackedAction<'m> {
    store_bindings: Option<Vec<PackedStoreBinding<'m>>>,
    transition: Option<PackedTransition<'m>>,
    guard: Option<usize>,
    refusals: Vec<usize>,
    produce: Vec<PackedTemplate<'m>>,
    consume: Vec<(Option<Span>, &'m ClaimRef)>,
    pin: Vec<(Option<Span>, &'m ClaimRef)>,
    release: Vec<(Option<Span>, &'m ClaimRef)>,
    writes: Vec<PackedWrite<'m>>,
}

#[derive(Debug)]
pub(crate) struct PackedTick {
    claim_span: Option<Span>,
    clock_span: Option<Span>,
    field_span: Option<Span>,
    max_timer_by_code: Vec<u32>,
}

#[derive(Debug)]
pub(crate) struct PackedTimer {
    claim_span: Option<Span>,
    clock_span: Option<Span>,
    field_span: Option<Span>,
    ticks: u32,
    from_codes: BitSet,
    to_code: Option<u64>,
}

#[derive(Debug)]
pub(crate) enum PackedStep<'m> {
    Action(PackedAction<'m>),
    Tick(PackedTick),
    Timer(PackedTimer),
}

#[derive(Debug)]
struct ConservationTerm {
    claim_span: Option<Span>,
    field_span: Option<Span>,
    lo: Option<i64>,
}

#[derive(Debug)]
enum PackedLaw<'m> {
    Invariant {
        name: &'m str,
        prog: usize,
    },
    WhilePresent {
        name: &'m str,
        required: Vec<Option<Span>>,
        prog: usize,
    },
    Conservation {
        name: &'m str,
        terms: Vec<ConservationTerm>,
        total: i128,
    },
}

#[derive(Debug)]
struct PackedLifecycleCheck {
    claim_span: Span,
    field_span: Option<Span>,
    rest_codes: BitSet,
}

#[derive(Debug)]
pub(crate) struct PackedModel<'m> {
    pub(crate) pool: MemoPool<'m>,
    steps: Vec<PackedStep<'m>>,
    laws: Vec<PackedLaw<'m>>,
    linear_claims: Vec<(Option<Span>, ClaimRef)>,
    lifecycle_checks: Vec<PackedLifecycleCheck>,
}

fn enum_bitset(domain: &Domain, predicate: impl Fn(&str) -> bool) -> BitSet {
    let mut bits = BitSet::empty();
    if let Domain::Enum { values } = domain {
        for (idx, value) in values.iter().enumerate() {
            if predicate(value) {
                bits.insert(idx);
            }
        }
    }
    bits
}

fn enum_code(domain: &Domain, target: &str) -> Option<u64> {
    let Domain::Enum { values } = domain else {
        return None;
    };
    values
        .iter()
        .position(|v| v == target)
        .and_then(|idx| u64::try_from(idx).ok())
}

fn claim_fault(fault: ClaimFault, claim: &ClaimRef) -> Property {
    Property::Claim {
        fault,
        claim: claim.clone(),
    }
}

fn read_claim(words: &[u64], span: Option<Span>) -> u64 {
    span.map_or(CLAIM_ABSENT, |s| read_bits(words, s))
}

fn compile_produce<'m>(
    action: &CompiledAction<'m>,
    layout: &CompactLayout,
) -> Result<Vec<PackedTemplate<'m>>, crate::model::McError> {
    action
        .produce()
        .iter()
        .map(|(claim, instance)| {
            let frame = layout.frame_for(claim).map(|(_, f)| f);
            let mut fields = Vec::new();
            if let Some(obj_id) = layout.object_id(claim)
                && let (Some(obj), Some(fr)) = (layout.objects().get(obj_id), layout.frame(obj_id))
            {
                for (prop, slot) in obj.properties.iter().zip(&fr.slots) {
                    if let Some(val) = instance.fields.get(prop) {
                        let code = encode_domain_value(&slot.domain, val).ok_or_else(|| {
                            crate::model::McError::Invalid(format!(
                                "produce template for {} has value outside domain of {}",
                                claim.object_id, prop.0
                            ))
                        })?;
                        fields.push((slot.span, code));
                    }
                }
            }
            Ok(PackedTemplate {
                claim,
                claim_span: frame.map(|f| f.claim),
                clock_span: frame.map(|f| f.clock),
                fields,
            })
        })
        .collect()
}

fn compile_writes<'m>(
    action: &CompiledAction<'m>,
    layout: &CompactLayout,
    pool: &mut MemoPool<'m>,
) -> Vec<PackedWrite<'m>> {
    action
        .writes()
        .iter()
        .map(|w| {
            let slot = layout.slot(w.object(), w.property());
            let (claim_span, field_span, domain) = match slot {
                Some((c, s)) => (Some(c), Some(s.span), Some(s.domain.clone())),
                None => (
                    layout.frame_for(w.object()).map(|(_, f)| f.claim),
                    None,
                    None,
                ),
            };
            let update = match w.update() {
                CompiledUpdate::Set(value) => {
                    let code = domain.as_ref().and_then(|d| encode_domain_value(d, value));
                    PackedUpdate::ConstCode(code)
                }
                CompiledUpdate::Add(delta) => match &domain {
                    Some(Domain::Int { lo, hi }) => PackedUpdate::Add {
                        delta: *delta,
                        lo: *lo,
                        hi: *hi,
                        is_int: true,
                        action_name: action.action.name.as_str(),
                    },
                    _ => PackedUpdate::Add {
                        delta: *delta,
                        lo: 0,
                        hi: 0,
                        is_int: false,
                        action_name: action.action.name.as_str(),
                    },
                },
                CompiledUpdate::Core(prog) => {
                    let dom = domain.unwrap_or(Domain::Bool);
                    let id = pool.add(
                        layout,
                        prog.core(),
                        prog.reads(),
                        MemoTarget::Write {
                            object: w.object().clone(),
                            property: w.property().clone(),
                            domain: dom,
                        },
                    );
                    PackedUpdate::Core(id)
                }
            };
            PackedWrite {
                object: w.object(),
                property: w.property(),
                claim_span,
                field_span,
                update,
            }
        })
        .collect()
}

fn compile_action<'m>(
    action: &CompiledAction<'m>,
    layout: &CompactLayout,
    pool: &mut MemoPool<'m>,
) -> Result<PackedAction<'m>, crate::model::McError> {
    let store_bindings = action.store_bindings().map(|bindings| {
        bindings
            .iter()
            .map(|b| PackedStoreBinding {
                kind: b.kind(),
                claim_span: layout.frame_for(b.object()).map(|(_, f)| f.claim),
                object: b.object(),
            })
            .collect()
    });
    let transition = action.transition().map(|tr| {
        let frame = layout.frame_for(tr.object()).map(|(_, f)| f);
        let slot = layout.slot(tr.object(), &tr.lifecycle().property);
        let (field_span, from_codes, to_code) = match slot {
            Some((_, s)) => (
                Some(s.span),
                enum_bitset(&s.domain, |v| tr.transition().from.contains(v)),
                enum_code(&s.domain, &tr.transition().to),
            ),
            None => (None, BitSet::empty(), None),
        };
        PackedTransition {
            object: tr.object(),
            claim_span: frame.map(|f| f.claim),
            clock_span: frame.map(|f| f.clock),
            field_span,
            from_codes,
            to_code,
        }
    });
    let guard = action.guard().map(|prog| {
        pool.add(
            layout,
            prog.core(),
            prog.reads(),
            MemoTarget::Guard {
                action_name: action.action.name.clone(),
            },
        )
    });
    let refusals = action
        .refusals()
        .iter()
        .map(|prog| {
            pool.add(
                layout,
                prog.core(),
                prog.reads(),
                MemoTarget::Guard {
                    action_name: action.action.name.clone(),
                },
            )
        })
        .collect();
    let map_claims = |list: &[&'m ClaimRef]| {
        list.iter()
            .map(|&claim| (layout.frame_for(claim).map(|(_, f)| f.claim), claim))
            .collect()
    };
    Ok(PackedAction {
        store_bindings,
        transition,
        guard,
        refusals,
        produce: compile_produce(action, layout)?,
        consume: map_claims(action.consume()),
        pin: map_claims(action.pin()),
        release: map_claims(action.release()),
        writes: compile_writes(action, layout, pool),
    })
}

fn compile_tick(tick: &CompiledTick<'_>, layout: &CompactLayout) -> PackedTick {
    let frame = layout.frame_for(&tick.object).map(|(_, f)| f);
    let slot = layout.slot(&tick.object, &tick.lifecycle().property);
    let (field_span, max_timer_by_code) = match slot {
        Some((_, s)) => {
            let mut limits = Vec::new();
            if let Domain::Enum { values } = &s.domain {
                limits.reserve(values.len());
                for v in values {
                    limits.push(tick.max_timer(v.as_str()));
                }
            }
            (Some(s.span), limits)
        }
        None => (None, Vec::new()),
    };
    PackedTick {
        claim_span: frame.map(|f| f.claim),
        clock_span: frame.map(|f| f.clock),
        field_span,
        max_timer_by_code,
    }
}

fn compile_timer(timer: &CompiledTimer<'_>, layout: &CompactLayout) -> PackedTimer {
    let frame = layout.frame_for(&timer.object).map(|(_, f)| f);
    let slot = layout.slot(&timer.object, &timer.lifecycle().property);
    let (field_span, from_codes, to_code) = match slot {
        Some((_, s)) => (
            Some(s.span),
            enum_bitset(&s.domain, |v| timer.transition.from.contains(v)),
            enum_code(&s.domain, &timer.transition.to),
        ),
        None => (None, BitSet::empty(), None),
    };
    PackedTimer {
        claim_span: frame.map(|f| f.claim),
        clock_span: frame.map(|f| f.clock),
        field_span,
        ticks: timer.ticks(),
        from_codes,
        to_code,
    }
}

fn compile_law<'m>(
    law: &CompiledLaw<'m>,
    layout: &CompactLayout,
    pool: &mut MemoPool<'m>,
) -> PackedLaw<'m> {
    match law {
        CompiledLaw::Invariant { name, program } => {
            let prog = pool.add(layout, program.core(), program.reads(), MemoTarget::Law);
            PackedLaw::Invariant { name, prog }
        }
        CompiledLaw::WhilePresent {
            name,
            required,
            program,
        } => {
            let prog = pool.add(layout, program.core(), program.reads(), MemoTarget::Law);
            let req = required
                .iter()
                .map(|c| layout.frame_for(c).map(|(_, f)| f.claim))
                .collect();
            PackedLaw::WhilePresent {
                name,
                required: req,
                prog,
            }
        }
        CompiledLaw::Conservation { name, terms, total } => {
            let compiled_terms = terms
                .iter()
                .map(|(claim, prop)| match layout.slot(claim, prop) {
                    Some((claim_span, slot)) => {
                        let lo = match slot.domain {
                            Domain::Int { lo, .. } => Some(lo),
                            Domain::Bool | Domain::Enum { .. } => None,
                        };
                        ConservationTerm {
                            claim_span: Some(claim_span),
                            field_span: Some(slot.span),
                            lo,
                        }
                    }
                    None => ConservationTerm {
                        claim_span: layout.frame_for(claim).map(|(_, f)| f.claim),
                        field_span: None,
                        lo: None,
                    },
                })
                .collect();
            PackedLaw::Conservation {
                name,
                terms: compiled_terms,
                total: *total,
            }
        }
    }
}

impl<'m> PackedModel<'m> {
    pub(crate) fn new(
        model: &'m McModel,
        layout: &CompactLayout,
        steps: &[Step<'m>],
        laws: &[CompiledLaw<'m>],
        linear: impl IntoIterator<Item = ClaimRef>,
    ) -> Result<Self, crate::model::McError> {
        let mut pool = MemoPool::default();
        let packed_steps = steps
            .iter()
            .map(|step| match step {
                Step::Action(act) => {
                    Ok(PackedStep::Action(compile_action(act, layout, &mut pool)?))
                }
                Step::Tick(tick) => Ok(PackedStep::Tick(compile_tick(tick, layout))),
                Step::Timer(timer) => Ok(PackedStep::Timer(compile_timer(timer, layout))),
            })
            .collect::<Result<Vec<_>, crate::model::McError>>()?;
        let packed_laws = laws
            .iter()
            .map(|law| compile_law(law, layout, &mut pool))
            .collect();
        let linear_claims = linear
            .into_iter()
            .map(|claim| {
                let span = layout.frame_for(&claim).map(|(_, f)| f.claim);
                (span, claim)
            })
            .collect();
        let mut lifecycle_checks = Vec::new();
        for (obj_id, obj) in layout.objects().iter().enumerate() {
            let Some(lifecycle): Option<&LifecycleModel> = model
                .types
                .get(&obj.claim.object_type)
                .and_then(|ty| ty.lifecycle.as_ref())
            else {
                continue;
            };
            if let Some(frame) = layout.frame(obj_id) {
                let (field_span, rest_codes) = obj
                    .properties
                    .iter()
                    .position(|p| p == &lifecycle.property)
                    .and_then(|prop_idx| frame.slots.get(prop_idx))
                    .map_or_else(
                        || (None, BitSet::empty()),
                        |slot| {
                            (
                                Some(slot.span),
                                enum_bitset(&slot.domain, |v| lifecycle.allows_rest(v)),
                            )
                        },
                    );
                lifecycle_checks.push(PackedLifecycleCheck {
                    claim_span: frame.claim,
                    field_span,
                    rest_codes,
                });
            }
        }
        Ok(Self {
            pool,
            steps: packed_steps,
            laws: packed_laws,
            linear_claims,
            lifecycle_checks,
        })
    }

    pub(crate) fn enabled(
        &self,
        step_idx: usize,
        words: &[u64],
        memo: &mut MemoState,
    ) -> Result<bool, Property> {
        let Some(step) = self.steps.get(step_idx) else {
            return Ok(false);
        };
        match step {
            PackedStep::Action(act) => action_enabled(act, words, &self.pool, memo),
            PackedStep::Tick(tick) => Ok(tick_enabled(tick, words)),
            PackedStep::Timer(timer) => Ok(timer_enabled(timer, words)),
        }
    }

    pub(crate) fn fire(
        &self,
        step_idx: usize,
        before: &[u64],
        next: &mut [u64],
        write_codes: &mut Vec<Option<u64>>,
        memo: &mut MemoState,
    ) -> Result<(), Property> {
        let Some(step) = self.steps.get(step_idx) else {
            next.copy_from_slice(before);
            return Ok(());
        };
        match step {
            PackedStep::Action(act) => {
                fire_action(act, before, next, write_codes, &self.pool, memo)
            }
            PackedStep::Tick(tick) => {
                next.copy_from_slice(before);
                if read_claim(next, tick.claim_span) != CLAIM_ABSENT
                    && let Some(clock_span) = tick.clock_span
                {
                    let cur = u32::try_from(read_bits(next, clock_span)).unwrap_or(u32::MAX);
                    write_bits_in_place(next, clock_span, u64::from(cur.saturating_add(1)));
                }
                Ok(())
            }
            PackedStep::Timer(timer) => {
                next.copy_from_slice(before);
                if read_claim(next, timer.claim_span) != CLAIM_ABSENT {
                    if let (Some(field_span), Some(to_code)) = (timer.field_span, timer.to_code) {
                        write_bits_in_place(next, field_span, to_code);
                    }
                    if let Some(clock_span) = timer.clock_span {
                        write_bits_in_place(next, clock_span, 0);
                    }
                }
                Ok(())
            }
        }
    }

    pub(crate) fn law_violation_subset(
        &self,
        indices: impl IntoIterator<Item = usize>,
        words: &[u64],
        memo: &mut MemoState,
    ) -> Option<Property> {
        for idx in indices {
            if let Some(law) = self.laws.get(idx)
                && let Some(violation) = check_one_law(law, words, &self.pool, memo)
            {
                return Some(violation);
            }
        }
        None
    }

    pub(crate) fn stuck(&self, words: &[u64]) -> Option<(ViolationKind, Property)> {
        for (span, claim) in &self.linear_claims {
            let tag = read_claim(words, *span);
            if tag == CLAIM_LIVE || tag == CLAIM_PINNED {
                return Some((
                    ViolationKind::Liveness,
                    Property::Discharge {
                        claim: claim.clone(),
                    },
                ));
            }
        }
        for check in &self.lifecycle_checks {
            let tag = read_bits(words, check.claim_span);
            if tag == CLAIM_ABSENT || tag == CLAIM_CONSUMED {
                continue;
            }
            let Some(field_span) = check.field_span else {
                return Some((ViolationKind::Deadlock, Property::DeadlockFreedom));
            };
            let code = usize::try_from(read_bits(words, field_span)).unwrap_or(usize::MAX);
            if !check.rest_codes.has(code) {
                return Some((ViolationKind::Deadlock, Property::DeadlockFreedom));
            }
        }
        None
    }
}

fn action_enabled(
    act: &PackedAction<'_>,
    words: &[u64],
    pool: &MemoPool<'_>,
    memo: &mut MemoState,
) -> Result<bool, Property> {
    let mut spent = None;
    if let Some(bindings) = &act.store_bindings {
        for entry in bindings {
            let tag = read_claim(words, entry.claim_span);
            match (entry.kind, tag) {
                (StoreBindingKind::Produce, CLAIM_ABSENT)
                | (
                    StoreBindingKind::RequireNoLifecycle
                    | StoreBindingKind::RequireLifecycleConsume
                    | StoreBindingKind::RequireLifecycleUse,
                    CLAIM_LIVE | CLAIM_PINNED,
                ) => {}
                (
                    StoreBindingKind::RequireLifecycleConsume
                    | StoreBindingKind::RequireLifecycleUse,
                    CLAIM_CONSUMED,
                ) => {
                    spent.get_or_insert((entry.kind, entry.object));
                }
                _ => return Ok(false),
            }
        }
    }
    if let Some(tr) = &act.transition {
        if read_claim(words, tr.claim_span) == CLAIM_ABSENT {
            return Ok(false);
        }
        let Some(field_span) = tr.field_span else {
            return Ok(false);
        };
        let code = usize::try_from(read_bits(words, field_span)).unwrap_or(usize::MAX);
        if !tr.from_codes.has(code) {
            return Ok(false);
        }
    }
    if let Some(guard_id) = act.guard
        && pool.eval(guard_id, words, memo)? == 0
    {
        return Ok(false);
    }
    for &refusal_id in &act.refusals {
        if pool.eval(refusal_id, words, memo)? != 0 {
            return Ok(false);
        }
    }
    match spent {
        Some((StoreBindingKind::RequireLifecycleConsume, claim)) => {
            Err(claim_fault(ClaimFault::DoubleConsume, claim))
        }
        Some((_, claim)) => Err(claim_fault(ClaimFault::UseAfterConsume, claim)),
        None => Ok(true),
    }
}

fn check_claims(act: &PackedAction<'_>, before: &[u64]) -> Result<(), Property> {
    for tmpl in &act.produce {
        match read_claim(before, tmpl.claim_span) {
            CLAIM_ABSENT => {}
            CLAIM_CONSUMED => return Err(claim_fault(ClaimFault::Resurrection, tmpl.claim)),
            _ => return Err(claim_fault(ClaimFault::AlreadyProduced, tmpl.claim)),
        }
    }
    let rows = [
        (
            act.consume.as_slice(),
            (CLAIM_LIVE, CLAIM_LIVE),
            ClaimFault::DoubleConsume,
        ),
        (
            act.pin.as_slice(),
            (CLAIM_LIVE, CLAIM_PINNED),
            ClaimFault::UseAfterConsume,
        ),
        (
            act.release.as_slice(),
            (CLAIM_PINNED, CLAIM_PINNED),
            ClaimFault::UseAfterConsume,
        ),
    ];
    for (claims, allowed, after_consume) in rows {
        for &(span, claim) in claims {
            let tag = read_claim(before, span);
            if tag == allowed.0 || tag == allowed.1 {
                continue;
            }
            let fault = match tag {
                CLAIM_ABSENT => ClaimFault::Missing,
                CLAIM_CONSUMED => after_consume,
                CLAIM_PINNED => ClaimFault::ConsumePinned,
                _ => ClaimFault::ReleaseUnpinned,
            };
            return Err(claim_fault(fault, claim));
        }
    }
    Ok(())
}

fn writable(
    before: &[u64],
    next: &[u64],
    span: Option<Span>,
    object: &ClaimRef,
) -> Result<(), Property> {
    if read_claim(next, span) == CLAIM_ABSENT {
        return Err(claim_fault(ClaimFault::Missing, object));
    }
    if read_claim(before, span) == CLAIM_CONSUMED {
        return Err(claim_fault(ClaimFault::UseAfterConsume, object));
    }
    Ok(())
}

fn eval_packed_add(
    write: &PackedWrite<'_>,
    next: &[u64],
    delta: i64,
    lo: i64,
    hi: i64,
    is_int: bool,
    action_name: &str,
) -> Result<Option<u64>, Property> {
    if !is_int {
        return Err(Property::Eval {
            detail: format!("{action_name} adds to a missing integer"),
        });
    }
    let Some(field_span) = write.field_span else {
        return Err(Property::Eval {
            detail: format!("{action_name} adds to a missing integer"),
        });
    };
    let raw = read_bits(next, field_span);
    let current_wide =
        i128::from(lo)
            .checked_add(i128::from(raw))
            .ok_or_else(|| Property::Domain {
                object: write.object.clone(),
                property: write.property.clone(),
            })?;
    let current = i64::try_from(current_wide).map_err(|_ovf| Property::Domain {
        object: write.object.clone(),
        property: write.property.clone(),
    })?;
    let updated = current.checked_add(delta).ok_or_else(|| Property::Domain {
        object: write.object.clone(),
        property: write.property.clone(),
    })?;
    if updated >= lo && updated <= hi {
        Ok(i128::from(updated)
            .checked_sub(i128::from(lo))
            .and_then(|d| u64::try_from(d).ok()))
    } else {
        Ok(None)
    }
}

fn fire_action(
    act: &PackedAction<'_>,
    before: &[u64],
    next: &mut [u64],
    write_codes: &mut Vec<Option<u64>>,
    pool: &MemoPool<'_>,
    memo: &mut MemoState,
) -> Result<(), Property> {
    check_claims(act, before)?;
    next.copy_from_slice(before);
    for tmpl in &act.produce {
        if let Some(claim_span) = tmpl.claim_span {
            write_bits_in_place(next, claim_span, CLAIM_LIVE);
        }
        if let Some(clock_span) = tmpl.clock_span {
            write_bits_in_place(next, clock_span, 0);
        }
        for &(field_span, code) in &tmpl.fields {
            write_bits_in_place(next, field_span, code);
        }
    }
    write_codes.clear();
    for write in &act.writes {
        writable(before, next, write.claim_span, write.object)?;
        let computed = match write.update {
            PackedUpdate::ConstCode(code) => code,
            PackedUpdate::Add {
                delta,
                lo,
                hi,
                is_int,
                action_name,
            } => eval_packed_add(write, next, delta, lo, hi, is_int, action_name)?,
            PackedUpdate::Core(prog_id) => match pool.eval(prog_id, next, memo) {
                Ok(code) => Some(code),
                Err(Property::Domain { .. }) => None,
                Err(other) => return Err(other),
            },
        };
        write_codes.push(computed);
    }
    if let Some(tr) = &act.transition {
        writable(before, next, tr.claim_span, tr.object)?;
        if let (Some(field_span), Some(to_code)) = (tr.field_span, tr.to_code) {
            write_bits_in_place(next, field_span, to_code);
        }
        if let Some(clock_span) = tr.clock_span {
            write_bits_in_place(next, clock_span, 0);
        }
    }
    for (write, code) in act.writes.iter().zip(write_codes.drain(..)) {
        match (write.field_span, code) {
            (Some(field_span), Some(val)) if read_claim(next, write.claim_span) != CLAIM_ABSENT => {
                write_bits_in_place(next, field_span, val);
            }
            _ => {
                return Err(Property::Domain {
                    object: write.object.clone(),
                    property: write.property.clone(),
                });
            }
        }
    }
    let ends = [
        (act.consume.as_slice(), CLAIM_CONSUMED),
        (act.pin.as_slice(), CLAIM_PINNED),
        (act.release.as_slice(), CLAIM_LIVE),
    ];
    for (claims, to) in ends {
        for &(span, _) in claims {
            if let Some(claim_span) = span
                && read_bits(next, claim_span) != CLAIM_ABSENT
            {
                write_bits_in_place(next, claim_span, to);
            }
        }
    }
    Ok(())
}

fn tick_enabled(tick: &PackedTick, words: &[u64]) -> bool {
    let tag = read_claim(words, tick.claim_span);
    if tag == CLAIM_ABSENT || tag == CLAIM_CONSUMED {
        return false;
    }
    let (Some(clock_span), Some(field_span)) = (tick.clock_span, tick.field_span) else {
        return false;
    };
    let state_code = usize::try_from(read_bits(words, field_span)).unwrap_or(usize::MAX);
    let clock = u32::try_from(read_bits(words, clock_span)).unwrap_or(u32::MAX);
    tick.max_timer_by_code
        .get(state_code)
        .is_some_and(|&limit| clock < limit)
}

fn timer_enabled(timer: &PackedTimer, words: &[u64]) -> bool {
    let tag = read_claim(words, timer.claim_span);
    if tag == CLAIM_ABSENT || tag == CLAIM_CONSUMED {
        return false;
    }
    let (Some(clock_span), Some(field_span)) = (timer.clock_span, timer.field_span) else {
        return false;
    };
    let clock = u32::try_from(read_bits(words, clock_span)).unwrap_or(0);
    let state_code = usize::try_from(read_bits(words, field_span)).unwrap_or(usize::MAX);
    clock >= timer.ticks && timer.from_codes.has(state_code)
}

fn check_one_law(
    law: &PackedLaw<'_>,
    words: &[u64],
    pool: &MemoPool<'_>,
    memo: &mut MemoState,
) -> Option<Property> {
    match law {
        PackedLaw::WhilePresent { required, .. }
            if required
                .iter()
                .any(|&span| read_claim(words, span) == CLAIM_ABSENT) =>
        {
            None
        }
        PackedLaw::Invariant { name, prog } | PackedLaw::WhilePresent { name, prog, .. } => {
            match pool.eval(*prog, words, memo) {
                Ok(1) => None,
                Ok(_) => Some(Property::Law {
                    name: (*name).to_owned(),
                }),
                Err(fault) => Some(fault),
            }
        }
        PackedLaw::Conservation { name, terms, total } => {
            let mut sum = 0_i128;
            for term in terms {
                if read_claim(words, term.claim_span) == CLAIM_ABSENT {
                    continue;
                }
                let (Some(field_span), Some(lo)) = (term.field_span, term.lo) else {
                    return Some(Property::Law {
                        name: (*name).to_owned(),
                    });
                };
                let raw = read_bits(words, field_span);
                let Some(val) = i128::from(lo)
                    .checked_add(i128::from(raw))
                    .and_then(|wide| i64::try_from(wide).ok())
                else {
                    return Some(Property::Law {
                        name: (*name).to_owned(),
                    });
                };
                let Some(next_sum) = sum.checked_add(i128::from(val)) else {
                    return Some(Property::Law {
                        name: (*name).to_owned(),
                    });
                };
                sum = next_sum;
            }
            if sum == *total {
                None
            } else {
                Some(Property::Law {
                    name: (*name).to_owned(),
                })
            }
        }
    }
}
