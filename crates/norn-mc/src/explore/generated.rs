use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Write as _;

use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx as _, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{ConsumptionMode, ObjectTypeName, PropertyId, TransitionId};
use norn_testkit::hegel::{self, generators as gs};

use super::{Compiled, Hop, McOutcome, McReport, McStats, Step, check, replay_compiled, stuck};
use crate::state::{McState, law_violation, undischarged};
use crate::trace::{CounterexampleTrace, Property, ViolationKind};
use crate::{
    ActionModel, ClaimFrame, FairnessMode, FieldDomain, FieldSpec, FieldValue, LawSpec,
    LifecycleModel, McConfig, McError, McModel, McProgram, ObjectTypeModel, TransitionModel,
    Update, Write,
};

const STATES: &[&str] = &["s0", "s1", "s2", "s3"];
const GEN_CASES: u64 = 2_000;
const MAX_DEPTH: usize = 6;
const MAX_STATES: usize = 64;

const REQUIRED_COVERAGE: &[&str] = &[
    "verified_4plus",
    "violation_law_2plus",
    "violation_claim_or_domain_2plus",
    "violation_deadlock_2plus",
    "violation_starvation_2plus",
    "por_reduced",
    "tick_taken",
    "timer_taken",
    "law_invariant_kept",
    "law_invariant_broken",
    "law_while_present_kept",
    "law_while_present_broken",
    "law_conservation_kept",
    "law_conservation_broken",
    "law_broken_by_claim_only",
    "starvation_with_visible_discharge",
];

#[derive(Clone)]
struct FieldInfo {
    name: String,
    domain: FieldDomain,
    initial: FieldValue,
    is_lifecycle: bool,
}

#[derive(Clone)]
struct ObjectInfo {
    claim: ClaimRef,
    consumption: ConsumptionMode,
    present_initially: bool,
    fields: Vec<FieldInfo>,
    manual_transitions: Vec<String>,
}

#[derive(Default)]
struct StepCounts {
    ticks_fired: u64,
    timers_fired: u64,
}

#[derive(Default)]
struct CoverageCounts {
    counts: BTreeMap<&'static str, u64>,
}

impl CoverageCounts {
    fn hit(&mut self, tc: &hegel::TestCase, label: &'static str) {
        tc.event(label);
        let slot = self.counts.entry(label).or_default();
        *slot = slot.saturating_add(1);
    }

    fn report(&self, required: &[&'static str], cases: u64, min_hits: u64) {
        let mut err = std::io::stderr().lock();
        assert!(write!(err, "mc_generated_coverage cases={cases} min={min_hits}").is_ok());
        for &label in required {
            let count = self.counts.get(label).copied().unwrap_or(0);
            assert!(write!(err, " {label}={count}").is_ok());
        }
        assert!(writeln!(err).is_ok());
    }

    fn assert_min(&self, required: &[&'static str], min_hits: u64) {
        let missing: Vec<(&'static str, u64)> = required
            .iter()
            .copied()
            .map(|label| (label, self.counts.get(label).copied().unwrap_or(0)))
            .filter(|&(_, count)| count < min_hits)
            .collect();
        assert_eq!(
            missing,
            Vec::new(),
            "coverage gap (min={min_hits}): {missing:?}; all={:?}",
            self.counts
        );
    }
}

fn draw_usize(tc: &hegel::TestCase, lo: usize, hi: usize) -> usize {
    tc.draw(gs::integers::<usize>().min_value(lo).max_value(hi))
}

fn draw_u8(tc: &hegel::TestCase, lo: u8, hi: u8) -> u8 {
    tc.draw(gs::integers::<u8>().min_value(lo).max_value(hi))
}

fn read_path(alias: &str, property: &str) -> ReadPath {
    ReadPath {
        alias: alias.to_owned(),
        hops: Vec::new(),
        property: PropertyId(property.to_owned()),
    }
}

fn claim_ref(idx: usize) -> ClaimRef {
    ClaimRef {
        object_type: ObjectTypeName(format!("gen.Obj{idx}")),
        object_id: format!("id{idx}"),
    }
}

fn admit_lets(lets: Vec<(CoreType, Op)>, aliases: &[&str]) -> Result<McProgram, McError> {
    let last = u32::try_from(lets.len())
        .map_err(|_err| McError::Invalid("too many lets".into()))?
        .checked_sub(1)
        .ok_or_else(|| McError::Invalid("empty program".into()))?;
    let mut nodes = Vec::with_capacity(lets.len());
    for (index, (ty, op)) in lets.into_iter().enumerate() {
        let raw =
            u32::try_from(index).map_err(|_err| McError::Invalid("let index overflow".into()))?;
        nodes.push(Let {
            id: ValueId::from_raw(raw),
            ty,
            op,
        });
    }
    let program = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: nodes,
            result: ValueId::from_raw(last),
        },
    };
    McProgram::admit(program, aliases)
}

fn bool_read(alias: &str, property: &str, negate: bool) -> Result<McProgram, McError> {
    let mut lets = vec![(
        CoreType::Bool,
        Op::Read {
            path: read_path(alias, property),
        },
    )];
    if negate {
        lets.push((
            CoreType::Bool,
            Op::Un {
                fun: UnOp::Not,
                arg: ValueId::from_raw(0),
            },
        ));
    }
    admit_lets(lets, &[alias])
}

fn int_cmp(
    alias: &str,
    property: &str,
    domain: &FieldDomain,
    fun: BinOp,
    rhs: i64,
    aliases: &[&str],
) -> Result<McProgram, McError> {
    let lets = vec![
        (
            core_type_for(domain),
            Op::Read {
                path: read_path(alias, property),
            },
        ),
        (
            CoreType::Int(IntRange { lo: rhs, hi: rhs }),
            Op::Const {
                value: Literal::Int(rhs),
            },
        ),
        (
            CoreType::Bool,
            Op::Bin {
                fun,
                lhs: ValueId::from_raw(0),
                rhs: ValueId::from_raw(1),
            },
        ),
    ];
    admit_lets(lets, aliases)
}

const fn core_type_for(domain: &FieldDomain) -> CoreType {
    match domain {
        FieldDomain::Bool => CoreType::Bool,
        FieldDomain::Int { lo, hi } => CoreType::Int(IntRange { lo: *lo, hi: *hi }),
        FieldDomain::Enum(_) => CoreType::Text { max_bytes: 64 },
    }
}

fn draw_int_domain(tc: &hegel::TestCase) -> (FieldDomain, FieldValue) {
    match draw_u8(tc, 0, 4) {
        0 => {
            let init = tc.draw(gs::integers::<i64>().min_value(0).max_value(2));
            (FieldDomain::Int { lo: 0, hi: 2 }, FieldValue::Int(init))
        }
        1 => {
            let init = tc.draw(gs::integers::<i64>().min_value(-1).max_value(1));
            (FieldDomain::Int { lo: -1, hi: 1 }, FieldValue::Int(init))
        }
        2 => {
            let lo = i64::MIN;
            let hi = i64::MIN.saturating_add(2);
            let init = tc.draw(gs::integers::<i64>().min_value(lo).max_value(hi));
            (FieldDomain::Int { lo, hi }, FieldValue::Int(init))
        }
        3 => {
            let lo = i64::MAX.saturating_sub(2);
            let hi = i64::MAX;
            let init = tc.draw(gs::integers::<i64>().min_value(lo).max_value(hi));
            (FieldDomain::Int { lo, hi }, FieldValue::Int(init))
        }
        _ => {
            let choices = [i64::MIN, -1, 0, 1, i64::MAX];
            let idx = draw_usize(tc, 0, choices.len().saturating_sub(1));
            let init = choices.get(idx).copied().unwrap_or(0);
            (
                FieldDomain::Int {
                    lo: i64::MIN,
                    hi: i64::MAX,
                },
                FieldValue::Int(init),
            )
        }
    }
}

fn draw_field_domain(tc: &hegel::TestCase) -> (FieldDomain, FieldValue) {
    match draw_u8(tc, 0, 2) {
        0 => (FieldDomain::Bool, FieldValue::Bool(tc.draw(gs::booleans()))),
        1 => draw_int_domain(tc),
        _ => {
            let count = draw_usize(tc, 2, STATES.len());
            let mut values = BTreeSet::new();
            for state in STATES.iter().take(count) {
                values.insert((*state).to_owned());
            }
            let init_idx = draw_usize(tc, 0, count.saturating_sub(1));
            let init = STATES.get(init_idx).copied().unwrap_or("s0").to_owned();
            (FieldDomain::Enum(values), FieldValue::Enum(init))
        }
    }
}

fn draw_lifecycle(tc: &hegel::TestCase, field: &FieldInfo) -> (LifecycleModel, Vec<String>) {
    let states: Vec<String> = match &field.domain {
        FieldDomain::Enum(values) => values.iter().cloned().collect(),
        FieldDomain::Bool | FieldDomain::Int { .. } => Vec::new(),
    };
    let mut initial = BTreeSet::new();
    if let FieldValue::Enum(start) = &field.initial {
        initial.insert(start.clone());
    }
    let mut terminal = BTreeSet::new();
    let mut resting = BTreeSet::new();
    for state in &states {
        match draw_u8(tc, 0, 3) {
            0 => {
                terminal.insert(state.clone());
            }
            1 => {
                resting.insert(state.clone());
            }
            _ => {}
        }
    }
    let edge_count = draw_usize(tc, 1, 3);
    let mut transitions = Vec::with_capacity(edge_count);
    let mut manual = Vec::new();
    for idx in 0..edge_count {
        let from_idx = draw_usize(tc, 0, states.len().saturating_sub(1));
        let to_idx = draw_usize(tc, 0, states.len().saturating_sub(1));
        let from = states.get(from_idx).cloned().unwrap_or_default();
        let to = states.get(to_idx).cloned().unwrap_or_default();
        let timer_ticks = if tc.draw(gs::booleans()) {
            Some(u32::from(draw_u8(tc, 1, 2)))
        } else {
            None
        };
        let id = format!("tr{idx}");
        if timer_ticks.is_none() {
            manual.push(id.clone());
        }
        transitions.push(TransitionModel {
            id: TransitionId(id),
            from: BTreeSet::from([from]),
            to,
            timer_ticks,
        });
    }
    let lifecycle = LifecycleModel {
        property: PropertyId(field.name.clone()),
        initial,
        terminal,
        resting,
        transitions,
    };
    (lifecycle, manual)
}

fn draw_objects(tc: &hegel::TestCase, model: &mut McModel) -> Vec<ObjectInfo> {
    let count = draw_usize(tc, 1, 3);
    let mut infos = Vec::with_capacity(count);
    for idx in 0..count {
        let claim = claim_ref(idx);
        let consumption = match draw_u8(tc, 0, 2) {
            0 => ConsumptionMode::Unrestricted,
            1 => ConsumptionMode::Affine,
            _ => ConsumptionMode::Linear,
        };
        let present_initially = tc.draw(gs::booleans()) || idx == 0;
        let field_count = draw_usize(tc, 0, 3);
        let mut fields = Vec::with_capacity(field_count);
        for f_idx in 0..field_count {
            let (domain, initial) = draw_field_domain(tc);
            fields.push(FieldInfo {
                name: format!("f{f_idx}"),
                domain,
                initial,
                is_lifecycle: false,
            });
        }
        let mut lifecycle = None;
        let mut manual_transitions = Vec::new();
        if let Some(enum_idx) = fields
            .iter()
            .position(|field| matches!(field.domain, FieldDomain::Enum(_)))
            && tc.draw(gs::booleans())
            && let Some(field) = fields.get_mut(enum_idx)
        {
            field.is_lifecycle = true;
            let (lc, manual) = draw_lifecycle(tc, field);
            lifecycle = Some(lc);
            manual_transitions = manual;
        }
        let field_map: BTreeMap<PropertyId, FieldSpec> = fields
            .iter()
            .map(|field| {
                (
                    PropertyId(field.name.clone()),
                    FieldSpec {
                        domain: field.domain.clone(),
                        initial: field.initial.clone(),
                    },
                )
            })
            .collect();
        model.types.insert(
            claim.object_type.clone(),
            ObjectTypeModel {
                consumption,
                lifecycle,
                fields: field_map,
            },
        );
        if present_initially {
            model.initial.insert(claim.clone(), BTreeMap::new());
        }
        infos.push(ObjectInfo {
            claim,
            consumption,
            present_initially,
            fields,
            manual_transitions,
        });
    }
    infos
}

fn draw_enum_predicate(
    tc: &hegel::TestCase,
    path: ReadPath,
    values: &BTreeSet<String>,
    aliases: &[&str],
) -> Result<McProgram, McError> {
    let list: Vec<&String> = values.iter().collect();
    let pick = draw_usize(tc, 0, list.len().saturating_sub(1));
    let text = list.get(pick).copied().cloned().unwrap_or_default();
    let fun = if tc.draw(gs::booleans()) {
        BinOp::Eq
    } else {
        BinOp::Ne
    };
    let lets = vec![
        (CoreType::Text { max_bytes: 64 }, Op::Read { path }),
        (
            CoreType::Text { max_bytes: 64 },
            Op::Const {
                value: Literal::Text(text),
            },
        ),
        (
            CoreType::Bool,
            Op::Bin {
                fun,
                lhs: ValueId::from_raw(0),
                rhs: ValueId::from_raw(1),
            },
        ),
    ];
    admit_lets(lets, aliases)
}

fn draw_bool_program(
    tc: &hegel::TestCase,
    bound: &[(&str, &ObjectInfo)],
) -> Result<Option<McProgram>, McError> {
    let mut candidates: Vec<(&str, &FieldInfo)> = Vec::new();
    for &(alias, info) in bound {
        for field in &info.fields {
            candidates.push((alias, field));
        }
    }
    let Some(&(alias, field)) = candidates
        .len()
        .checked_sub(1)
        .and_then(|max| candidates.get(draw_usize(tc, 0, max)))
    else {
        return Ok(None);
    };
    let aliases: Vec<&str> = bound.iter().map(|&(a, _)| a).collect();
    let path = read_path(alias, &field.name);
    if draw_u8(tc, 0, 5) == 0 {
        let mut lets = vec![(CoreType::Bool, Op::Exists { path })];
        if tc.draw(gs::booleans()) {
            lets.push((
                CoreType::Bool,
                Op::Un {
                    fun: UnOp::Not,
                    arg: ValueId::from_raw(0),
                },
            ));
        }
        return admit_lets(lets, &aliases).map(Some);
    }
    match &field.domain {
        FieldDomain::Bool => {
            let mut lets = vec![(CoreType::Bool, Op::Read { path })];
            if tc.draw(gs::booleans()) {
                lets.push((
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::Not,
                        arg: ValueId::from_raw(0),
                    },
                ));
            }
            admit_lets(lets, &aliases).map(Some)
        }
        FieldDomain::Int { lo, hi } => {
            let rhs = match draw_u8(tc, 0, 3) {
                0 => *lo,
                1 => *hi,
                2 => match field.initial {
                    FieldValue::Int(v) => v,
                    FieldValue::Bool(_) | FieldValue::Enum(_) => *lo,
                },
                _ => lo.saturating_add(1).min(*hi),
            };
            let fun = match draw_u8(tc, 0, 5) {
                0 => BinOp::Eq,
                1 => BinOp::Ne,
                2 => BinOp::Lt,
                3 => BinOp::Le,
                4 => BinOp::Gt,
                _ => BinOp::Ge,
            };
            int_cmp(alias, &field.name, &field.domain, fun, rhs, &aliases).map(Some)
        }
        FieldDomain::Enum(values) => draw_enum_predicate(tc, path, values, &aliases).map(Some),
    }
}

fn draw_set_value(tc: &hegel::TestCase, domain: &FieldDomain) -> FieldValue {
    match domain {
        FieldDomain::Bool => FieldValue::Bool(tc.draw(gs::booleans())),
        FieldDomain::Int { lo, hi } => {
            if draw_u8(tc, 0, 7) == 0 {
                let bad = hi.checked_add(1).or_else(|| lo.checked_sub(1));
                if let Some(out) = bad {
                    return FieldValue::Int(out);
                }
            }
            let choices = [*lo, *hi, lo.saturating_add(1).min(*hi)];
            let pick = draw_usize(tc, 0, choices.len().saturating_sub(1));
            FieldValue::Int(choices.get(pick).copied().unwrap_or(*lo))
        }
        FieldDomain::Enum(values) => {
            if draw_u8(tc, 0, 7) == 0 {
                return FieldValue::Enum("unknown".into());
            }
            let list: Vec<&String> = values.iter().collect();
            let pick = draw_usize(tc, 0, list.len().saturating_sub(1));
            FieldValue::Enum(list.get(pick).copied().cloned().unwrap_or_default())
        }
    }
}

const fn same_domain_kind(a: &FieldDomain, b: &FieldDomain) -> bool {
    matches!(
        (a, b),
        (FieldDomain::Bool, FieldDomain::Bool)
            | (FieldDomain::Int { .. }, FieldDomain::Int { .. })
            | (FieldDomain::Enum(_), FieldDomain::Enum(_))
    )
}

fn draw_writes(tc: &hegel::TestCase, bound: &[(&str, &ObjectInfo)]) -> Result<Vec<Write>, McError> {
    let mut targets: Vec<(&str, &FieldInfo)> = Vec::new();
    let mut sources: Vec<(&str, &FieldInfo)> = Vec::new();
    for &(alias, info) in bound {
        for field in &info.fields {
            sources.push((alias, field));
            if !field.is_lifecycle {
                targets.push((alias, field));
            }
        }
    }
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let aliases: Vec<&str> = bound.iter().map(|&(a, _)| a).collect();
    let count = draw_usize(tc, 0, 3);
    let mut writes = Vec::with_capacity(count);
    for _ in 0..count {
        let pick = draw_usize(tc, 0, targets.len().saturating_sub(1));
        let Some(&(alias, field)) = targets.get(pick) else {
            continue;
        };
        let target = read_path(alias, &field.name);
        let update = match draw_u8(tc, 0, 2) {
            0 => Update::Set(draw_set_value(tc, &field.domain)),
            1 if matches!(field.domain, FieldDomain::Int { .. }) => {
                let deltas = [-2_i64, -1, 0, 1, 2];
                let d_idx = draw_usize(tc, 0, deltas.len().saturating_sub(1));
                Update::Add(deltas.get(d_idx).copied().unwrap_or(1))
            }
            _ => {
                let matching: Vec<(&str, &FieldInfo)> = sources
                    .iter()
                    .copied()
                    .filter(|(_, src)| same_domain_kind(&field.domain, &src.domain))
                    .collect();
                if let Some(max) = matching.len().checked_sub(1)
                    && let Some(&(src_alias, src_field)) = matching.get(draw_usize(tc, 0, max))
                {
                    let prog = McProgram::admit(
                        CoreProgram::direct_read(
                            src_alias,
                            &src_field.name,
                            core_type_for(&src_field.domain),
                        ),
                        &aliases,
                    )?;
                    Update::Core(Box::new(prog))
                } else {
                    Update::Set(draw_set_value(tc, &field.domain))
                }
            }
        };
        writes.push(Write { target, update });
    }
    Ok(writes)
}

fn draw_action(
    tc: &hegel::TestCase,
    index: usize,
    objects: &[ObjectInfo],
) -> Result<ActionModel, McError> {
    let first = draw_usize(tc, 0, objects.len().saturating_sub(1));
    let mut picked = vec![first];
    if objects.len() > 1 && tc.draw(gs::booleans()) {
        let second = draw_usize(tc, 0, objects.len().saturating_sub(1));
        if second != first {
            picked.push(second);
        }
    }
    let slot_names = ["a0", "a1"];
    let mut bindings = BTreeMap::new();
    let mut bound: Vec<(&str, &ObjectInfo)> = Vec::new();
    let mut claims = ClaimFrame::default();
    let mut transition = None;
    for (pos, &obj_idx) in picked.iter().enumerate() {
        let Some(&slot) = slot_names.get(pos) else {
            break;
        };
        let Some(info) = objects.get(obj_idx) else {
            continue;
        };
        bindings.insert(slot.to_owned(), info.claim.clone());
        bound.push((slot, info));
        let kind = if info.consumption.is_unrestricted() {
            u8::from(!info.present_initially && tc.draw(gs::booleans()))
        } else {
            draw_u8(tc, 0, 4)
        };
        match kind {
            1 => {
                claims.produce.insert(slot.to_owned());
            }
            2 => {
                claims.consume.insert(slot.to_owned());
            }
            3 => {
                claims.pin.insert(slot.to_owned());
            }
            4 => {
                claims.release.insert(slot.to_owned());
            }
            _ => {}
        }
        if transition.is_none() && !info.manual_transitions.is_empty() && tc.draw(gs::booleans()) {
            let t_idx = draw_usize(tc, 0, info.manual_transitions.len().saturating_sub(1));
            if let Some(tr_id) = info.manual_transitions.get(t_idx) {
                transition = Some((slot.to_owned(), TransitionId(tr_id.clone())));
            }
        }
    }
    let guard = if tc.draw(gs::booleans()) {
        draw_bool_program(tc, &bound)?
    } else {
        None
    };
    let refusal_count = draw_usize(tc, 0, 2);
    let mut refusals = Vec::with_capacity(refusal_count);
    for _ in 0..refusal_count {
        if let Some(prog) = draw_bool_program(tc, &bound)? {
            refusals.push(prog);
        }
    }
    let writes = draw_writes(tc, &bound)?;
    Ok(ActionModel {
        name: format!("act{index}"),
        bindings,
        transition,
        guard,
        refusals,
        writes,
        claims,
        store_gated: draw_u8(tc, 0, 3) != 0,
    })
}

struct IntTerm {
    claim: ClaimRef,
    property: PropertyId,
    initial: i64,
    stable: bool,
}

fn written_fields(
    objects: &[ObjectInfo],
    actions: &[ActionModel],
) -> BTreeSet<(ClaimRef, PropertyId)> {
    let mut written = BTreeSet::new();
    for info in objects {
        for field in &info.fields {
            if field.is_lifecycle {
                written.insert((info.claim.clone(), PropertyId(field.name.clone())));
            }
        }
    }
    for action in actions {
        for write in &action.writes {
            if let Some(claim) = action.bindings.get(&write.target.alias) {
                written.insert((claim.clone(), write.target.property.clone()));
            }
        }
    }
    written
}

fn draw_kept_law_program(
    tc: &hegel::TestCase,
    info: &ObjectInfo,
) -> Result<Option<McProgram>, McError> {
    let Some(max) = info.fields.len().checked_sub(1) else {
        return Ok(None);
    };
    let Some(field) = info.fields.get(draw_usize(tc, 0, max)) else {
        return Ok(None);
    };
    let path = read_path("r", &field.name);
    match &field.domain {
        FieldDomain::Bool => {
            admit_lets(vec![(CoreType::Bool, Op::Exists { path })], &["r"]).map(Some)
        }
        FieldDomain::Int { lo, hi } => {
            let (fun, rhs) = if tc.draw(gs::booleans()) {
                (BinOp::Ge, *lo)
            } else {
                (BinOp::Le, *hi)
            };
            int_cmp("r", &field.name, &field.domain, fun, rhs, &["r"]).map(Some)
        }
        FieldDomain::Enum(_) => {
            let lets = vec![
                (CoreType::Text { max_bytes: 64 }, Op::Read { path }),
                (
                    CoreType::Text { max_bytes: 64 },
                    Op::Const {
                        value: Literal::Text("__never__".into()),
                    },
                ),
                (
                    CoreType::Bool,
                    Op::Bin {
                        fun: BinOp::Ne,
                        lhs: ValueId::from_raw(0),
                        rhs: ValueId::from_raw(1),
                    },
                ),
            ];
            admit_lets(lets, &["r"]).map(Some)
        }
    }
}

fn draw_conservation_law(
    tc: &hegel::TestCase,
    idx: usize,
    should_hold: bool,
    int_terms: &[IntTerm],
) -> Option<LawSpec> {
    let pool: Vec<&IntTerm> = if should_hold {
        int_terms.iter().filter(|term| term.stable).collect()
    } else {
        int_terms.iter().collect()
    };
    let max_idx = pool.len().checked_sub(1)?;
    let term_count = draw_usize(tc, 1, pool.len().min(2));
    let mut terms = Vec::with_capacity(term_count);
    let mut sum: i128 = 0;
    let mut first_init: i64 = 0;
    let mut any_written = false;
    for pos in 0..term_count {
        if let Some(term) = pool.get(draw_usize(tc, 0, max_idx)) {
            if pos == 0 {
                first_init = term.initial;
            }
            terms.push((term.claim.clone(), term.property.clone()));
            sum = sum.saturating_add(i128::from(term.initial));
            any_written |= !term.stable;
        }
    }
    let total = if should_hold {
        if let Ok(exact) = i64::try_from(sum) {
            exact
        } else {
            terms.truncate(1);
            first_init
        }
    } else {
        let offset = if any_written && tc.draw(gs::booleans()) {
            0_i128
        } else if tc.draw(gs::booleans()) {
            1_i128
        } else {
            -1_i128
        };
        i64::try_from(sum.saturating_add(offset)).unwrap_or_else(|_err| {
            if sum.is_negative() {
                i64::MIN.saturating_add(1)
            } else {
                i64::MAX.saturating_sub(1)
            }
        })
    };
    Some(LawSpec::Conservation {
        name: format!("law{idx}"),
        terms,
        total,
    })
}

fn draw_laws(
    tc: &hegel::TestCase,
    objects: &[ObjectInfo],
    actions: &[ActionModel],
) -> Result<Vec<LawSpec>, McError> {
    let count = draw_usize(tc, 0, 3);
    let mut laws = Vec::with_capacity(count);
    let written = written_fields(objects, actions);
    let mut int_terms = Vec::new();
    for info in objects {
        for field in &info.fields {
            if let FieldValue::Int(initial) = field.initial {
                let property = PropertyId(field.name.clone());
                let stable = info.present_initially
                    && !written.contains(&(info.claim.clone(), property.clone()));
                int_terms.push(IntTerm {
                    claim: info.claim.clone(),
                    property,
                    initial,
                    stable,
                });
            }
        }
    }
    let present_with_fields: Vec<&ObjectInfo> = objects
        .iter()
        .filter(|info| info.present_initially && !info.fields.is_empty())
        .collect();
    let any_with_fields: Vec<&ObjectInfo> = objects
        .iter()
        .filter(|info| !info.fields.is_empty())
        .collect();
    for idx in 0..count {
        let kind = draw_u8(tc, 0, 2);
        let should_hold = tc.draw(gs::booleans());
        if kind == 2
            && let Some(law) = draw_conservation_law(tc, idx, should_hold, &int_terms)
        {
            laws.push(law);
            continue;
        }
        let info = if should_hold && kind == 0 {
            present_with_fields
                .len()
                .checked_sub(1)
                .and_then(|max| present_with_fields.get(draw_usize(tc, 0, max)).copied())
        } else if should_hold {
            any_with_fields
                .len()
                .checked_sub(1)
                .and_then(|max| any_with_fields.get(draw_usize(tc, 0, max)).copied())
        } else {
            objects
                .len()
                .checked_sub(1)
                .and_then(|max| objects.get(draw_usize(tc, 0, max)))
        };
        let Some(info) = info else {
            continue;
        };
        let program = if should_hold {
            draw_kept_law_program(tc, info)?
        } else {
            draw_bool_program(tc, &[("r", info)])?
        };
        let Some(program) = program else {
            continue;
        };
        let aliases = BTreeMap::from([("r".to_owned(), info.claim.clone())]);
        let law = if kind == 0 {
            LawSpec::Invariant {
                name: format!("law{idx}"),
                aliases,
                program: Box::new(program),
            }
        } else {
            LawSpec::WhilePresent {
                name: format!("law{idx}"),
                aliases,
                program: Box::new(program),
            }
        };
        laws.push(law);
    }
    Ok(laws)
}

fn add_bool_toggle(
    model: &mut McModel,
    claim: &ClaimRef,
    prefix: &str,
    cycle: bool,
) -> Result<(), McError> {
    model.actions.push(ActionModel {
        name: format!("{prefix}_on"),
        bindings: BTreeMap::from([("a0".to_owned(), claim.clone())]),
        guard: Some(bool_read("a0", "f0", true)?),
        writes: vec![Write {
            target: read_path("a0", "f0"),
            update: Update::Set(FieldValue::Bool(true)),
        }],
        store_gated: true,
        ..ActionModel::default()
    });
    if cycle {
        model.actions.push(ActionModel {
            name: format!("{prefix}_off"),
            bindings: BTreeMap::from([("a0".to_owned(), claim.clone())]),
            guard: Some(bool_read("a0", "f0", false)?),
            writes: vec![Write {
                target: read_path("a0", "f0"),
                update: Update::Set(FieldValue::Bool(false)),
            }],
            store_gated: true,
            ..ActionModel::default()
        });
    }
    Ok(())
}

fn insert_simple_object(
    model: &mut McModel,
    claim: &ClaimRef,
    consumption: ConsumptionMode,
    fields: BTreeMap<PropertyId, FieldSpec>,
    lifecycle: Option<LifecycleModel>,
    present: bool,
) {
    model.types.insert(
        claim.object_type.clone(),
        ObjectTypeModel {
            consumption,
            lifecycle,
            fields,
        },
    );
    if present {
        model.initial.insert(claim.clone(), BTreeMap::new());
    }
}

fn draw_por_independent_model(tc: &hegel::TestCase) -> Result<McModel, McError> {
    let mut model = McModel::default();
    let o0 = claim_ref(0);
    let o1 = claim_ref(1);
    let cycle_o0 = tc.draw(gs::booleans());
    let fault_o1 = tc.draw(gs::booleans());
    insert_simple_object(
        &mut model,
        &o0,
        ConsumptionMode::Unrestricted,
        BTreeMap::from([(
            PropertyId("f0".into()),
            FieldSpec {
                domain: FieldDomain::Bool,
                initial: FieldValue::Bool(false),
            },
        )]),
        None,
        true,
    );
    let (dom1, init1) = draw_int_domain(tc);
    insert_simple_object(
        &mut model,
        &o1,
        ConsumptionMode::Unrestricted,
        BTreeMap::from([
            (
                PropertyId("f0".into()),
                FieldSpec {
                    domain: FieldDomain::Bool,
                    initial: FieldValue::Bool(false),
                },
            ),
            (
                PropertyId("f1".into()),
                FieldSpec {
                    domain: dom1.clone(),
                    initial: init1,
                },
            ),
        ]),
        None,
        true,
    );
    add_bool_toggle(&mut model, &o0, "c0", cycle_o0)?;
    add_bool_toggle(&mut model, &o1, "c1", false)?;
    if fault_o1 {
        let bad = match dom1 {
            FieldDomain::Int { lo, hi } => hi.checked_add(1).or_else(|| lo.checked_sub(1)),
            FieldDomain::Bool | FieldDomain::Enum(_) => None,
        };
        let update = match bad {
            Some(out) => Update::Set(FieldValue::Int(out)),
            None => Update::Set(FieldValue::Bool(true)),
        };
        model.actions.push(ActionModel {
            name: "c1_step2".into(),
            bindings: BTreeMap::from([("a0".to_owned(), o1)]),
            guard: Some(bool_read("a0", "f0", false)?),
            writes: vec![Write {
                target: read_path("a0", "f1"),
                update,
            }],
            store_gated: true,
            ..ActionModel::default()
        });
    } else {
        let mut o2_fields = BTreeMap::new();
        o2_fields.insert(
            PropertyId("f0".into()),
            FieldSpec {
                domain: FieldDomain::Bool,
                initial: FieldValue::Bool(false),
            },
        );
        let o2 = claim_ref(2);
        insert_simple_object(
            &mut model,
            &o2,
            ConsumptionMode::Unrestricted,
            o2_fields,
            None,
            true,
        );
        add_bool_toggle(&mut model, &o2, "c2", false)?;
    }
    Ok(model)
}

fn draw_claim_law_model(tc: &hegel::TestCase) -> Result<McModel, McError> {
    let mut model = McModel::default();
    let o0 = claim_ref(0);
    let o1 = claim_ref(1);
    let law_kind = draw_u8(tc, 0, 2);
    let should_break = tc.draw(gs::booleans());
    let domain = FieldDomain::Int { lo: 0, hi: 2 };
    let init_val = i64::from(law_kind != 2 || should_break);
    insert_simple_object(
        &mut model,
        &o0,
        ConsumptionMode::Unrestricted,
        BTreeMap::from([(
            PropertyId("f0".into()),
            FieldSpec {
                domain: FieldDomain::Bool,
                initial: FieldValue::Bool(false),
            },
        )]),
        None,
        true,
    );
    insert_simple_object(
        &mut model,
        &o1,
        ConsumptionMode::Affine,
        BTreeMap::from([(
            PropertyId("f0".into()),
            FieldSpec {
                domain: domain.clone(),
                initial: FieldValue::Int(init_val),
            },
        )]),
        None,
        false,
    );
    add_bool_toggle(&mut model, &o0, "arm", false)?;
    let mut spawn = ActionModel {
        name: "spawn".into(),
        bindings: BTreeMap::from([("a0".to_owned(), o0), ("a1".to_owned(), o1.clone())]),
        guard: Some(bool_read("a0", "f0", false)?),
        store_gated: true,
        ..ActionModel::default()
    };
    spawn.claims.produce.insert("a1".into());
    model.actions.push(spawn);
    let law = match law_kind {
        0 => {
            let path = read_path("r", "f0");
            let program = if should_break {
                admit_lets(
                    vec![
                        (CoreType::Bool, Op::Exists { path }),
                        (
                            CoreType::Bool,
                            Op::Un {
                                fun: UnOp::Not,
                                arg: ValueId::from_raw(0),
                            },
                        ),
                    ],
                    &["r"],
                )?
            } else {
                admit_lets(
                    vec![
                        (CoreType::Bool, Op::Exists { path }),
                        (
                            CoreType::Bool,
                            Op::Bin {
                                fun: BinOp::Eq,
                                lhs: ValueId::from_raw(0),
                                rhs: ValueId::from_raw(0),
                            },
                        ),
                    ],
                    &["r"],
                )?
            };
            LawSpec::Invariant {
                name: "inv0".into(),
                aliases: BTreeMap::from([("r".to_owned(), o1)]),
                program: Box::new(program),
            }
        }
        1 => {
            let program = if should_break {
                int_cmp("r", "f0", &domain, BinOp::Eq, 0, &["r"])?
            } else {
                int_cmp("r", "f0", &domain, BinOp::Ge, 0, &["r"])?
            };
            LawSpec::WhilePresent {
                name: "wp0".into(),
                aliases: BTreeMap::from([("r".to_owned(), o1)]),
                program: Box::new(program),
            }
        }
        _ => LawSpec::Conservation {
            name: "cons0".into(),
            terms: vec![(o1, PropertyId("f0".into()))],
            total: 0,
        },
    };
    model.laws.push(law);
    Ok(model)
}

fn draw_law_model(tc: &hegel::TestCase) -> Result<McModel, McError> {
    if tc.draw(gs::booleans()) {
        return draw_claim_law_model(tc);
    }
    let mut model = McModel::default();
    let o0 = claim_ref(0);
    let o1 = claim_ref(1);
    let law_kind = draw_u8(tc, 0, 2);
    let should_break = tc.draw(gs::booleans());
    let domain = FieldDomain::Int { lo: 0, hi: 2 };
    insert_simple_object(
        &mut model,
        &o0,
        ConsumptionMode::Affine,
        BTreeMap::from([
            (
                PropertyId("f0".into()),
                FieldSpec {
                    domain: FieldDomain::Bool,
                    initial: FieldValue::Bool(false),
                },
            ),
            (
                PropertyId("f1".into()),
                FieldSpec {
                    domain: domain.clone(),
                    initial: FieldValue::Int(1),
                },
            ),
        ]),
        None,
        true,
    );
    insert_simple_object(
        &mut model,
        &o1,
        ConsumptionMode::Unrestricted,
        BTreeMap::from([(
            PropertyId("f0".into()),
            FieldSpec {
                domain: domain.clone(),
                initial: FieldValue::Int(1),
            },
        )]),
        None,
        true,
    );
    add_bool_toggle(&mut model, &o0, "arm", false)?;
    let mut writes = vec![Write {
        target: read_path("a0", "f1"),
        update: if should_break || law_kind == 2 {
            Update::Add(1)
        } else {
            Update::Set(FieldValue::Int(1))
        },
    }];
    let mut bindings = BTreeMap::from([("a0".to_owned(), o0.clone())]);
    if law_kind == 2 && !should_break {
        bindings.insert("a1".to_owned(), o1.clone());
        writes.push(Write {
            target: read_path("a1", "f0"),
            update: Update::Add(-1),
        });
    }
    model.actions.push(ActionModel {
        name: "mutate".into(),
        bindings,
        guard: Some(int_cmp("a0", "f1", &domain, BinOp::Lt, 2, &["a0"])?),
        refusals: vec![bool_read("a0", "f0", true)?],
        writes,
        store_gated: true,
        ..ActionModel::default()
    });
    let law = match law_kind {
        0 => LawSpec::Invariant {
            name: "inv0".into(),
            aliases: BTreeMap::from([("r".to_owned(), o0)]),
            program: Box::new(int_cmp("r", "f1", &domain, BinOp::Le, 1, &["r"])?),
        },
        1 => LawSpec::WhilePresent {
            name: "wp0".into(),
            aliases: BTreeMap::from([("r".to_owned(), o0)]),
            program: Box::new(int_cmp("r", "f1", &domain, BinOp::Le, 1, &["r"])?),
        },
        _ => LawSpec::Conservation {
            name: "cons0".into(),
            terms: vec![(o0, PropertyId("f1".into())), (o1, PropertyId("f0".into()))],
            total: 2,
        },
    };
    model.laws.push(law);
    Ok(model)
}

fn draw_claim_or_domain_model(tc: &hegel::TestCase) -> Result<McModel, McError> {
    let mut model = McModel::default();
    let o0 = claim_ref(0);
    let use_lifecycle = tc.draw(gs::booleans());
    let states = BTreeSet::from(["s0".to_owned(), "s1".to_owned()]);
    let lifecycle = use_lifecycle.then(|| LifecycleModel {
        property: PropertyId("phase".into()),
        initial: BTreeSet::from(["s0".to_owned()]),
        terminal: BTreeSet::from(["s1".to_owned()]),
        resting: BTreeSet::from(["s0".to_owned()]),
        transitions: vec![TransitionModel {
            id: TransitionId("move".into()),
            from: BTreeSet::from(["s0".to_owned()]),
            to: "s1".to_owned(),
            timer_ticks: None,
        }],
    });
    let (int_dom, int_init) = draw_int_domain(tc);
    let mut fields = BTreeMap::from([
        (
            PropertyId("f0".into()),
            FieldSpec {
                domain: FieldDomain::Bool,
                initial: FieldValue::Bool(false),
            },
        ),
        (
            PropertyId("n".into()),
            FieldSpec {
                domain: int_dom,
                initial: int_init,
            },
        ),
    ]);
    if use_lifecycle {
        fields.insert(
            PropertyId("phase".into()),
            FieldSpec {
                domain: FieldDomain::Enum(states),
                initial: FieldValue::Enum("s0".into()),
            },
        );
    }
    insert_simple_object(
        &mut model,
        &o0,
        ConsumptionMode::Affine,
        fields,
        lifecycle,
        true,
    );
    add_bool_toggle(&mut model, &o0, "prep", false)?;
    let mut second = ActionModel {
        name: "spend".into(),
        bindings: BTreeMap::from([("a0".to_owned(), o0.clone())]),
        guard: Some(bool_read("a0", "f0", false)?),
        store_gated: true,
        ..ActionModel::default()
    };
    second.claims.consume.insert("a0".into());
    model.actions.push(second);
    let mut third = ActionModel {
        name: "after_spend".into(),
        bindings: BTreeMap::from([("a0".to_owned(), o0)]),
        guard: Some(bool_read("a0", "f0", false)?),
        store_gated: use_lifecycle,
        ..ActionModel::default()
    };
    if tc.draw(gs::booleans()) {
        third.claims.consume.insert("a0".into());
    } else {
        third.writes.push(Write {
            target: read_path("a0", "n"),
            update: Update::Add(1),
        });
    }
    model.actions.push(third);
    Ok(model)
}

fn draw_timer_deadlock_model(tc: &hegel::TestCase) -> McModel {
    let mut model = McModel::default();
    let o0 = claim_ref(0);
    let deadlock_end = tc.draw(gs::booleans());
    let states = BTreeSet::from(["s0".to_owned(), "s1".to_owned(), "s2".to_owned()]);
    let terminal = if deadlock_end {
        BTreeSet::new()
    } else {
        BTreeSet::from(["s2".to_owned()])
    };
    let lifecycle = LifecycleModel {
        property: PropertyId("phase".into()),
        initial: BTreeSet::from(["s0".to_owned()]),
        terminal,
        resting: BTreeSet::new(),
        transitions: vec![
            TransitionModel {
                id: TransitionId("manual_hop".into()),
                from: BTreeSet::from(["s0".to_owned()]),
                to: "s1".to_owned(),
                timer_ticks: None,
            },
            TransitionModel {
                id: TransitionId("timeout_s0".into()),
                from: BTreeSet::from(["s0".to_owned()]),
                to: "s2".to_owned(),
                timer_ticks: Some(2),
            },
            TransitionModel {
                id: TransitionId("timeout_s1".into()),
                from: BTreeSet::from(["s1".to_owned()]),
                to: "s2".to_owned(),
                timer_ticks: Some(1),
            },
        ],
    };
    insert_simple_object(
        &mut model,
        &o0,
        ConsumptionMode::Unrestricted,
        BTreeMap::from([(
            PropertyId("phase".into()),
            FieldSpec {
                domain: FieldDomain::Enum(states),
                initial: FieldValue::Enum("s0".into()),
            },
        )]),
        Some(lifecycle),
        true,
    );
    model.actions.push(ActionModel {
        name: "hop".into(),
        bindings: BTreeMap::from([("a0".to_owned(), o0)]),
        transition: Some(("a0".into(), TransitionId("manual_hop".into()))),
        store_gated: true,
        ..ActionModel::default()
    });
    model
}

fn draw_starvation_model(tc: &hegel::TestCase) -> Result<McModel, McError> {
    let mut model = McModel::default();
    let o0 = claim_ref(0);
    let o1 = claim_ref(1);
    let with_discharge = tc.draw(gs::booleans());
    let discharge_first = tc.draw(gs::booleans());
    insert_simple_object(
        &mut model,
        &o0,
        ConsumptionMode::Unrestricted,
        BTreeMap::from([(
            PropertyId("f0".into()),
            FieldSpec {
                domain: FieldDomain::Bool,
                initial: FieldValue::Bool(false),
            },
        )]),
        None,
        true,
    );
    insert_simple_object(
        &mut model,
        &o1,
        ConsumptionMode::Linear,
        BTreeMap::from([(
            PropertyId("f0".into()),
            FieldSpec {
                domain: FieldDomain::Bool,
                initial: FieldValue::Bool(false),
            },
        )]),
        None,
        true,
    );
    let mut discharge = ActionModel {
        name: "discharge".into(),
        bindings: BTreeMap::from([("a0".to_owned(), o1.clone())]),
        store_gated: true,
        ..ActionModel::default()
    };
    discharge.claims.consume.insert("a0".into());
    if with_discharge && discharge_first {
        model.actions.push(discharge);
        add_bool_toggle(&mut model, &o0, "spin", true)?;
    } else {
        add_bool_toggle(&mut model, &o0, "spin", true)?;
        if with_discharge {
            model.actions.push(discharge);
        } else if tc.draw(gs::booleans()) {
            add_bool_toggle(&mut model, &o1, "work", false)?;
        }
    }
    Ok(model)
}

fn draw_general_model(tc: &hegel::TestCase) -> Result<McModel, McError> {
    let mut model = McModel::default();
    let objects = draw_objects(tc, &mut model);
    let action_count = draw_usize(tc, 1, 5);
    for idx in 0..action_count {
        model.actions.push(draw_action(tc, idx, &objects)?);
    }
    model.laws = draw_laws(tc, &objects, &model.actions)?;
    Ok(model)
}

fn draw_model(tc: &hegel::TestCase) -> Result<McModel, McError> {
    match draw_u8(tc, 0, 11) {
        0 => draw_por_independent_model(tc),
        1 | 2 => draw_law_model(tc),
        3 => draw_claim_or_domain_model(tc),
        4 => Ok(draw_timer_deadlock_model(tc)),
        5 => draw_starvation_model(tc),
        _ => draw_general_model(tc),
    }
}

struct RefGraph {
    states: Vec<McState>,
    parent: Vec<Option<Hop>>,
    depth: Vec<usize>,
    edges: Vec<Vec<(usize, usize)>>,
    edge_count: usize,
    steps_fired: StepCounts,
}

struct TraceMeta {
    kind: ViolationKind,
    violated_property: Property,
    refused: Option<usize>,
    lasso_start: Option<usize>,
}

impl RefGraph {
    fn path_to(&self, mut node: usize) -> Vec<Hop> {
        let mut hops = Vec::new();
        while let Some(Some(hop)) = self.parent.get(node) {
            hops.push(*hop);
            node = hop.from;
        }
        hops.reverse();
        hops
    }

    fn build_trace(
        &self,
        compiled: &Compiled<'_>,
        hops: &[Hop],
        meta: TraceMeta,
    ) -> Result<CounterexampleTrace, McError> {
        let mut steps = Vec::with_capacity(
            hops.len()
                .saturating_add(usize::from(meta.refused.is_some())),
        );
        for hop in hops {
            let after = self
                .states
                .get(hop.to)
                .cloned()
                .ok_or_else(|| McError::Invalid("missing reference state".into()))?;
            steps.push(compiled.trace_step(hop.step, Some(after)));
        }
        if let Some(step) = meta.refused {
            steps.push(compiled.trace_step(step, None));
        }
        Ok(CounterexampleTrace {
            kind: meta.kind,
            violated_property: meta.violated_property,
            initial: compiled.initial.clone(),
            steps,
            lasso_start: meta.lasso_start,
        })
    }
}

fn tarjan_first_cyclic_scc(
    edges: &[Vec<(usize, usize)>],
    subset: &BTreeSet<usize>,
) -> Option<Vec<usize>> {
    let mut index_map: BTreeMap<usize, usize> = BTreeMap::new();
    let mut low_map: BTreeMap<usize, usize> = BTreeMap::new();
    let mut on_stack: BTreeSet<usize> = BTreeSet::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut work: Vec<(usize, usize)> = Vec::new();
    let mut next_id = 0_usize;
    let mut sccs: Vec<(usize, Vec<usize>)> = Vec::new();

    for &root in subset {
        if index_map.contains_key(&root) {
            continue;
        }
        index_map.insert(root, next_id);
        low_map.insert(root, next_id);
        next_id = next_id.saturating_add(1);
        on_stack.insert(root);
        stack.push(root);
        work.push((root, 0));
        while let Some(&(node, pos)) = work.last() {
            let adj = edges.get(node).map_or(&[][..], Vec::as_slice);
            if let Some(&(_, target)) = adj.get(pos) {
                if let Some(top) = work.last_mut() {
                    top.1 = pos.saturating_add(1);
                }
                if !subset.contains(&target) {
                    continue;
                }
                if let Some(&seen) = index_map.get(&target) {
                    if on_stack.contains(&target)
                        && let Some(slot) = low_map.get_mut(&node)
                    {
                        *slot = (*slot).min(seen);
                    }
                } else {
                    index_map.insert(target, next_id);
                    low_map.insert(target, next_id);
                    next_id = next_id.saturating_add(1);
                    on_stack.insert(target);
                    stack.push(target);
                    work.push((target, 0));
                }
            } else {
                work.pop();
                let low = low_map.get(&node).copied().unwrap_or(usize::MAX);
                if let Some(&(parent, _)) = work.last()
                    && let Some(slot) = low_map.get_mut(&parent)
                {
                    *slot = (*slot).min(low);
                }
                if index_map.get(&node).copied() == Some(low) {
                    let mut members = Vec::new();
                    let mut min_node = usize::MAX;
                    while let Some(top) = stack.pop() {
                        on_stack.remove(&top);
                        min_node = min_node.min(top);
                        members.push(top);
                        if top == node {
                            break;
                        }
                    }
                    sccs.push((min_node, members));
                }
            }
        }
    }
    sccs.sort_by_key(|(min_node, _)| *min_node);
    for (_, members) in sccs {
        let member_set: BTreeSet<usize> = members.iter().copied().collect();
        let cyclic = members.len() > 1
            || members.iter().any(|&u| {
                edges
                    .get(u)
                    .is_some_and(|adj| adj.iter().any(|&(_, to)| member_set.contains(&to)))
            });
        if cyclic {
            return Some(members);
        }
    }
    None
}

fn reference_cycle(
    edges: &[Vec<(usize, usize)>],
    members: &BTreeSet<usize>,
    entry: usize,
) -> Option<Vec<Hop>> {
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    let mut parent: BTreeMap<usize, Hop> = BTreeMap::new();
    let mut queue = VecDeque::from([entry]);
    while let Some(node) = queue.pop_front() {
        for &(step, target) in edges.get(node).map_or(&[][..], Vec::as_slice) {
            if !members.contains(&target) || !seen.insert(target) {
                continue;
            }
            parent.insert(
                target,
                Hop {
                    from: node,
                    step,
                    to: target,
                },
            );
            if target == entry {
                let mut hops = Vec::new();
                let mut at = entry;
                while let Some(&hop) = parent.get(&at) {
                    hops.push(hop);
                    at = hop.from;
                    if at == entry {
                        break;
                    }
                }
                hops.reverse();
                return Some(hops);
            }
            queue.push_back(target);
        }
    }
    None
}

fn reference_starvation(
    compiled: &Compiled<'_>,
    graph: &RefGraph,
) -> Result<Option<CounterexampleTrace>, McError> {
    for claim in &compiled.linear {
        let subset: BTreeSet<usize> = graph
            .states
            .iter()
            .enumerate()
            .filter(|(_, state)| undischarged(state, claim))
            .map(|(node, _)| node)
            .collect();
        let Some(members) = tarjan_first_cyclic_scc(&graph.edges, &subset) else {
            continue;
        };
        let entry = members
            .iter()
            .copied()
            .min_by_key(|&n| (graph.depth.get(n).copied().unwrap_or(usize::MAX), n))
            .ok_or_else(|| McError::Invalid("empty cyclic scc".into()))?;
        let member_set: BTreeSet<usize> = members.into_iter().collect();
        let cycle = reference_cycle(&graph.edges, &member_set, entry)
            .ok_or_else(|| McError::Invalid("missing reference cycle".into()))?;
        let mut hops = graph.path_to(entry);
        let start = hops.len();
        hops.extend(cycle);
        return graph
            .build_trace(
                compiled,
                &hops,
                TraceMeta {
                    kind: ViolationKind::Liveness,
                    violated_property: Property::Discharge {
                        claim: claim.clone(),
                    },
                    refused: None,
                    lasso_start: Some(start),
                },
            )
            .map(Some);
    }
    Ok(None)
}

fn reference_report(graph: &RefGraph, depth_truncated: bool, outcome: McOutcome) -> McReport {
    McReport {
        outcome,
        stats: McStats {
            states_explored: graph.states.len(),
            edges_explored: graph.edge_count,
            max_depth_reached: graph.depth.iter().copied().max().unwrap_or_default(),
            por_applied: false,
            depth_truncated,
        },
    }
}

enum RefStep {
    Continue { truncated: bool },
    Stop(McOutcome),
}

type RefSuccessor = (usize, McState, Option<Property>);
type RefSuccessors = Result<Vec<RefSuccessor>, (usize, Property)>;

fn collect_reference_successors(compiled: &Compiled<'_>, current: &McState) -> RefSuccessors {
    let mut successors = Vec::new();
    for step in 0..compiled.steps.len() {
        match compiled.enabled(current, step) {
            Err(fault) => return Err((step, fault)),
            Ok(false) => continue,
            Ok(true) => {}
        }
        let after = compiled
            .fire(current, step)
            .map_err(|fault| (step, fault))?;
        let violation = law_violation(&compiled.laws, &after);
        successors.push((step, after, violation));
    }
    Ok(successors)
}

fn expand_reference_node(
    compiled: &Compiled<'_>,
    config: &McConfig,
    graph: &mut RefGraph,
    seen: &mut BTreeMap<McState, usize>,
    node: usize,
) -> Result<RefStep, McError> {
    let Some(current) = graph.states.get(node).cloned() else {
        return Ok(RefStep::Continue { truncated: false });
    };
    let words = compiled.layout.encode(&current)?;
    assert_eq!(compiled.layout.decode(&words)?, current);
    let depth = graph.depth.get(node).copied().unwrap_or(0);
    let successors = match collect_reference_successors(compiled, &current) {
        Ok(list) => list,
        Err((step, fault)) => {
            let trace = graph.build_trace(
                compiled,
                &graph.path_to(node),
                TraceMeta {
                    kind: ViolationKind::Safety,
                    violated_property: fault,
                    refused: Some(step),
                    lasso_start: None,
                },
            )?;
            return Ok(RefStep::Stop(McOutcome::Violation(Box::new(trace))));
        }
    };
    if successors.is_empty()
        && let Some((kind, property)) = stuck(compiled, &current)
    {
        let trace = graph.build_trace(
            compiled,
            &graph.path_to(node),
            TraceMeta {
                kind,
                violated_property: property,
                refused: None,
                lasso_start: None,
            },
        )?;
        return Ok(RefStep::Stop(McOutcome::Violation(Box::new(trace))));
    }
    if depth >= config.max_depth {
        return Ok(RefStep::Continue {
            truncated: !successors.is_empty(),
        });
    }
    for (step, after, violation) in successors {
        match compiled.steps.get(step) {
            Some(Step::Tick(_)) => {
                graph.steps_fired.ticks_fired = graph.steps_fired.ticks_fired.saturating_add(1);
            }
            Some(Step::Timer(_)) => {
                graph.steps_fired.timers_fired = graph.steps_fired.timers_fired.saturating_add(1);
            }
            Some(Step::Action(_)) | None => {}
        }
        let target = if let Some(&existing) = seen.get(&after) {
            existing
        } else {
            if graph.states.len() >= config.max_states {
                return Ok(RefStep::Stop(McOutcome::BudgetExceeded {
                    states_explored: graph.states.len(),
                    max_states: config.max_states,
                }));
            }
            let slot = graph.states.len();
            seen.insert(after.clone(), slot);
            graph.states.push(after);
            graph.parent.push(Some(Hop {
                from: node,
                step,
                to: slot,
            }));
            graph.depth.push(depth.saturating_add(1));
            graph.edges.push(Vec::new());
            if let Some(property) = violation {
                let trace = graph.build_trace(
                    compiled,
                    &graph.path_to(slot),
                    TraceMeta {
                        kind: ViolationKind::Safety,
                        violated_property: property,
                        refused: None,
                        lasso_start: None,
                    },
                )?;
                return Ok(RefStep::Stop(McOutcome::Violation(Box::new(trace))));
            }
            slot
        };
        graph.edge_count = graph.edge_count.saturating_add(1);
        if let Some(adj) = graph.edges.get_mut(node) {
            adj.push((step, target));
        }
    }
    Ok(RefStep::Continue { truncated: false })
}

fn reference_check(
    compiled: &Compiled<'_>,
    config: &McConfig,
) -> Result<(McReport, StepCounts), McError> {
    let mut graph = RefGraph {
        states: Vec::new(),
        parent: Vec::new(),
        depth: Vec::new(),
        edges: Vec::new(),
        edge_count: 0,
        steps_fired: StepCounts::default(),
    };
    if config.max_states == 0 {
        return Ok((
            reference_report(
                &graph,
                false,
                McOutcome::BudgetExceeded {
                    states_explored: 0,
                    max_states: 0,
                },
            ),
            graph.steps_fired,
        ));
    }
    let mut seen: BTreeMap<McState, usize> = BTreeMap::new();
    seen.insert(compiled.initial.clone(), 0);
    graph.states.push(compiled.initial.clone());
    graph.parent.push(None);
    graph.depth.push(0);
    graph.edges.push(Vec::new());
    if let Some(property) = law_violation(&compiled.laws, &compiled.initial) {
        let trace = graph.build_trace(
            compiled,
            &[],
            TraceMeta {
                kind: ViolationKind::Safety,
                violated_property: property,
                refused: None,
                lasso_start: None,
            },
        )?;
        return Ok((
            reference_report(&graph, false, McOutcome::Violation(Box::new(trace))),
            graph.steps_fired,
        ));
    }
    let mut depth_truncated = false;
    let mut node = 0_usize;
    while node < graph.states.len() {
        match expand_reference_node(compiled, config, &mut graph, &mut seen, node)? {
            RefStep::Continue { truncated } => depth_truncated |= truncated,
            RefStep::Stop(outcome) => {
                return Ok((
                    reference_report(&graph, depth_truncated, outcome),
                    graph.steps_fired,
                ));
            }
        }
        node = node.saturating_add(1);
    }
    let outcome = match reference_starvation(compiled, &graph)? {
        Some(trace) => McOutcome::Violation(Box::new(trace)),
        None if !depth_truncated => McOutcome::VerifiedBounded {
            states_explored: graph.states.len(),
            max_depth: graph.depth.iter().copied().max().unwrap_or_default(),
        },
        None => McOutcome::BoundedExhausted {
            states_explored: graph.states.len(),
            max_depth: graph.depth.iter().copied().max().unwrap_or_default(),
        },
    };
    Ok((
        reference_report(&graph, depth_truncated, outcome),
        graph.steps_fired,
    ))
}

const fn hit_limit(outcome: &McOutcome) -> bool {
    matches!(
        outcome,
        McOutcome::BudgetExceeded { .. } | McOutcome::BoundedExhausted { .. }
    )
}

fn record_law_coverage(
    tc: &hegel::TestCase,
    cov: &mut CoverageCounts,
    model: &McModel,
    search_full: &McReport,
) {
    let broken_name = match &search_full.outcome {
        McOutcome::Violation(trace) => match &trace.violated_property {
            Property::Law { name } => Some(name.as_str()),
            Property::Claim { .. }
            | Property::Domain { .. }
            | Property::Eval { .. }
            | Property::DeadlockFreedom
            | Property::Discharge { .. } => None,
        },
        McOutcome::VerifiedBounded { .. }
        | McOutcome::BoundedExhausted { .. }
        | McOutcome::BudgetExceeded { .. } => None,
    };
    for law in &model.laws {
        let (kept_label, broken_label) = match law {
            LawSpec::Invariant { .. } => ("law_invariant_kept", "law_invariant_broken"),
            LawSpec::WhilePresent { .. } => ("law_while_present_kept", "law_while_present_broken"),
            LawSpec::Conservation { .. } => ("law_conservation_kept", "law_conservation_broken"),
        };
        if broken_name == Some(law.name()) {
            cov.hit(tc, broken_label);
        } else if !matches!(search_full.outcome, McOutcome::Violation(_))
            && search_full.stats.states_explored >= 2
        {
            cov.hit(tc, kept_label);
        }
    }
}

fn step_component(compiled: &Compiled<'_>, step: usize) -> Option<usize> {
    compiled
        .steps_by_component
        .iter()
        .position(|members| members.contains(&step))
}

fn is_claim_only_law_violation(compiled: &Compiled<'_>, trace: &CounterexampleTrace) -> bool {
    if !matches!(trace.violated_property, Property::Law { .. }) {
        return false;
    }
    let Some(last) = trace.steps.last() else {
        return false;
    };
    let Some(step_id) = compiled.step_id(&last.label) else {
        return false;
    };
    let Some(Step::Action(action)) = compiled.steps.get(step_id) else {
        return false;
    };
    action.action.writes.is_empty()
        && action.action.transition.is_none()
        && action.action.claims.slots().next().is_some()
}

fn has_visible_discharge_off_cycle(compiled: &Compiled<'_>, trace: &CounterexampleTrace) -> bool {
    let Property::Discharge { claim } = &trace.violated_property else {
        return false;
    };
    let Some(lasso_start) = trace.lasso_start else {
        return false;
    };
    let entry_state = if lasso_start == 0 {
        &trace.initial
    } else if let Some(prev) = trace
        .steps
        .get(lasso_start.saturating_sub(1))
        .and_then(|step| step.after.as_ref())
    {
        prev
    } else {
        return false;
    };
    let Some(cycle_steps) = trace.steps.get(lasso_start..) else {
        return false;
    };
    let mut cycle_comps = BTreeSet::new();
    for step in cycle_steps {
        if let Some(comp) = compiled
            .step_id(&step.label)
            .and_then(|id| step_component(compiled, id))
        {
            cycle_comps.insert(comp);
        }
    }
    for (step_id, step) in compiled.steps.iter().enumerate() {
        let Step::Action(action) = step else {
            continue;
        };
        if !compiled.visible.has(step_id) {
            continue;
        }
        let consumes_claim = action
            .action
            .claims
            .consume
            .iter()
            .any(|slot| action.action.bindings.get(slot) == Some(claim));
        if !consumes_claim {
            continue;
        }
        let Some(comp) = step_component(compiled, step_id) else {
            continue;
        };
        if !cycle_comps.contains(&comp) && compiled.enabled(entry_state, step_id) == Ok(true) {
            return true;
        }
    }
    false
}

struct CoverageInput<'a> {
    compiled: &'a Compiled<'a>,
    model: &'a McModel,
    steps_fired: &'a StepCounts,
    search_full: &'a McReport,
    search_por: &'a McReport,
}

fn record_coverage(tc: &hegel::TestCase, cov: &mut CoverageCounts, input: &CoverageInput<'_>) {
    if input.steps_fired.ticks_fired > 0 {
        cov.hit(tc, "tick_taken");
    }
    if input.steps_fired.timers_fired > 0 {
        cov.hit(tc, "timer_taken");
    }
    match &input.search_full.outcome {
        McOutcome::VerifiedBounded {
            states_explored, ..
        } if *states_explored >= 4 => cov.hit(tc, "verified_4plus"),
        McOutcome::Violation(trace) => {
            if trace.steps.len() >= 2 {
                match &trace.violated_property {
                    Property::Law { .. } => cov.hit(tc, "violation_law_2plus"),
                    Property::Claim { .. } | Property::Domain { .. } => {
                        cov.hit(tc, "violation_claim_or_domain_2plus");
                    }
                    Property::DeadlockFreedom => cov.hit(tc, "violation_deadlock_2plus"),
                    Property::Discharge { .. } if trace.lasso_start.is_some() => {
                        cov.hit(tc, "violation_starvation_2plus");
                    }
                    Property::Discharge { .. } | Property::Eval { .. } => {}
                }
            }
            if is_claim_only_law_violation(input.compiled, trace) {
                cov.hit(tc, "law_broken_by_claim_only");
            }
            if has_visible_discharge_off_cycle(input.compiled, trace) {
                cov.hit(tc, "starvation_with_visible_discharge");
            }
        }
        McOutcome::VerifiedBounded { .. }
        | McOutcome::BoundedExhausted { .. }
        | McOutcome::BudgetExceeded { .. } => {}
    }
    if !hit_limit(&input.search_full.outcome)
        && !hit_limit(&input.search_por.outcome)
        && input.search_por.stats.states_explored < input.search_full.stats.states_explored
    {
        cov.hit(tc, "por_reduced");
    }
    record_law_coverage(tc, cov, input.model, input.search_full);
}

fn check_generated_model(tc: &hegel::TestCase, cov: &mut CoverageCounts) -> Result<(), McError> {
    let model = draw_model(tc)?;
    let compiled = Compiled::new(&model)?;
    let full_cfg = McConfig {
        max_depth: MAX_DEPTH,
        max_states: MAX_STATES,
        enable_por: false,
        fairness: FairnessMode::None,
    };
    let por_cfg = McConfig {
        enable_por: true,
        ..full_cfg
    };
    let search_full = check(&model, &full_cfg)?;
    let (ref_full, steps_fired) = reference_check(&compiled, &full_cfg)?;
    assert_eq!(search_full, ref_full);
    if let McOutcome::Violation(ref trace) = search_full.outcome {
        replay_compiled(&compiled, trace, true)?;
    }
    let search_por = check(&model, &por_cfg)?;
    if let McOutcome::Violation(ref trace) = search_por.outcome {
        replay_compiled(&compiled, trace, true)?;
    }
    if !hit_limit(&search_full.outcome) && !hit_limit(&search_por.outcome) {
        assert_eq!(
            matches!(search_por.outcome, McOutcome::Violation(_)),
            matches!(search_full.outcome, McOutcome::Violation(_))
        );
    }
    record_coverage(
        tc,
        cov,
        &CoverageInput {
            compiled: &compiled,
            model: &model,
            steps_fired: &steps_fired,
            search_full: &search_full,
            search_por: &search_por,
        },
    );
    Ok(())
}

#[test]
fn generated_models_agree_across_search_reference_and_reduction() {
    let coverage = RefCell::new(CoverageCounts::default());
    hegel::Hegel::new(|tc| {
        let mut cov = coverage.borrow_mut();
        assert_eq!(check_generated_model(&tc, &mut cov), Ok(()));
    })
    .settings(norn_testkit::hegel_settings(GEN_CASES))
    .run();
    let cases = norn_testkit::effective_cases(GEN_CASES);
    let min_hits = if cases >= 64 { 2 } else { 1 };
    let counts = coverage.borrow();
    counts.assert_min(REQUIRED_COVERAGE, min_hits);
    counts.report(REQUIRED_COVERAGE, cases, min_hits);
}
