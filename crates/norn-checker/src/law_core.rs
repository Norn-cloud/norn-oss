//! Shared typed Core admission, footprint extraction, evaluation and literal
//! inspection for governing `LawIR` predicates (`condition`, `modality` `until`,
//! `exceptions`, and `LawResponse::Predicate`).

mod traps;
pub(crate) use traps::precondition_calendar_sites;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{
    Abs, AdmittedCore, CoreEnv, EvalExit, Totality, ValidatedInputs, Value, admit_core, eval,
};
use norn_expr::{FieldSource, Type, ZenTypeEnv};
use norn_ir::v2::core::{Block, CoreProgram, Literal, MAX_TAKE_SCALARS, Op, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use norn_ir::{LawSettingBinding, PropertyId, RuntimeObject, SettingValueType};

use crate::lifecycle_guard::Predicate;

/// Maximum fuel budget for admitting a single law predicate program.
pub(crate) const LAW_CORE_BUDGET: u64 = 10_000;

fn to_one_target(ty: &Type) -> Option<&str> {
    let inner = if let Type::Optional(inner) = ty {
        inner.as_ref()
    } else {
        ty
    };
    if let Type::Record(name) = inner {
        Some(name.as_str())
    } else {
        None
    }
}

fn to_many_element(ty: &Type) -> Option<&str> {
    if let Type::List(inner) = ty
        && let Type::Record(name) = inner.as_ref()
    {
        Some(name.as_str())
    } else {
        None
    }
}

fn setting_type_matches(actual: &CoreType, declared: SettingValueType) -> bool {
    let inner = if let CoreType::Option { inner } = actual {
        inner.as_ref()
    } else {
        actual
    };
    match declared {
        SettingValueType::Boolean => matches!(inner, CoreType::Bool),
        SettingValueType::Text => matches!(inner, CoreType::Text { .. }),
        SettingValueType::Number => matches!(
            inner,
            CoreType::Int(_) | CoreType::Decimal(_) | CoreType::Quantity(_)
        ),
        SettingValueType::Json => matches!(inner, CoreType::JsonExt),
    }
}

pub(crate) fn core_type_matches_zen(
    actual: &CoreType,
    declared: &Type,
    env: &ZenTypeEnv,
    inherited: bool,
) -> bool {
    match (actual, declared) {
        (CoreType::Option { inner }, Type::Optional(field)) => {
            core_type_matches_zen(inner, field, env, inherited)
        }
        (CoreType::Option { inner }, field) if inherited => {
            core_type_matches_zen(inner, field, env, inherited)
        }
        (CoreType::Bool, Type::Bool)
        | (CoreType::Date, Type::Date)
        | (CoreType::Duration, Type::Duration)
        | (CoreType::Instant, Type::Timestamp { .. })
        | (CoreType::Text { .. } | CoreType::Currency, Type::Text { .. })
        | (CoreType::Int(_), Type::Integer)
        | (CoreType::Int(_) | CoreType::Decimal(_), Type::Number)
        | (CoreType::Decimal(_) | CoreType::Quantity(_), Type::DecimalBinding { .. }) => true,
        (
            CoreType::Decimal(dec),
            Type::Decimal {
                scale, unit: None, ..
            },
        ) => u64::from(dec.scale) == *scale,
        (
            CoreType::Quantity(qty),
            Type::Decimal {
                scale,
                unit: Some(unit),
                ..
            },
        ) => u64::from(qty.amount.scale) == *scale && qty.unit == *unit,
        (CoreType::Enum { values }, Type::Enum { values: actual }) => {
            actual.iter().all(|item| values.contains(item))
        }
        (CoreType::Record { members }, Type::Record(name)) => {
            let Some(record) = env.record(name.as_str()) else {
                return false;
            };
            members.iter().all(|(key, ty)| {
                record.fields.get(key).is_some_and(|field| {
                    matches!(field.source, FieldSource::Property { .. })
                        && core_type_matches_zen(ty, &field.ty, env, inherited)
                })
            })
        }
        (CoreType::List { elem, .. }, Type::List(inner)) => {
            core_type_matches_zen(elem, inner, env, inherited)
        }
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LawProgramMode {
    Standard,
    StrictUntil,
}

/// Admit a law Core program against the subject record environment and declared
/// `Norn.setting` bindings (`(a)` bare to-one link `Exists`, `(b)` `ReadSetting`
/// bound to `binding.alias` with `as_of: None`, `(c)` to-many collection `Read`
/// projected to element own properties).
pub(crate) fn admit_law_program(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    subject_name: &str,
    settings: &[LawSettingBinding],
    inherited: bool,
) -> Result<AdmittedCore, String> {
    admit_program_with_mode(
        program,
        env,
        subject_name,
        settings,
        inherited,
        LawProgramMode::Standard,
    )
}

/// Admit an `Until` stop Core program against the subject record environment.
/// Unlike governing law predicates, `Until` stops must be strictly total within
/// the fuel bound, return a Boolean, read only `self` (no settings), and use no
/// trap relaxations.
pub(crate) fn admit_until_program(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    subject_name: &str,
    inherited: bool,
) -> Result<AdmittedCore, String> {
    admit_program_with_mode(
        program,
        env,
        subject_name,
        &[],
        inherited,
        LawProgramMode::StrictUntil,
    )
}

fn admit_program_with_mode(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    subject_name: &str,
    settings: &[LawSettingBinding],
    inherited: bool,
    mode: LawProgramMode,
) -> Result<AdmittedCore, String> {
    if !program.params.is_empty() {
        return Err("law program cannot have parameters".to_owned());
    }
    let core_env = CoreEnv {
        aliases: [("self".to_owned(), ReadSource::Snapshot)].into(),
        budget: LAW_CORE_BUDGET,
    };
    let core = admit_core(program.clone(), &core_env).map_err(|error| error.to_string())?;
    if core.range() != &Abs::Bool {
        return Err("law program must return a Boolean".to_owned());
    }
    let setting_by_alias: BTreeMap<&str, &LawSettingBinding> = settings
        .iter()
        .map(|binding| (binding.alias.as_str(), binding))
        .collect();
    if let Totality::Fallible { kinds, over_budget } = core.totality() {
        let admissible = mode == LawProgramMode::Standard
            && !over_budget
            && !core.report().traps.is_empty()
            && traps::traps_admissible_for_law(program, &core.report().traps, &setting_by_alias);
        if !admissible {
            let label = match mode {
                LawProgramMode::Standard => "law program must be total",
                LawProgramMode::StrictUntil => "until stop program must be strictly total",
            };
            return Err(format!(
                "{label} within its declared fuel bound (worst-case fuel {}, budget {}, possible traps {kinds:?})",
                core.report().cost_bound,
                core.budget()
            ));
        }
    }
    let Some(record) = env.record(subject_name) else {
        return Err(format!("unknown law subject record {subject_name:?}"));
    };
    check_law_ops(program, record, &setting_by_alias, mode)?;
    check_law_settings(&core, &setting_by_alias, mode)?;
    for (path, ty) in core.read_types() {
        if path.alias != "self" {
            return Err(format!(
                "law program read alias {:?} is unsupported; only `self` is bound",
                path.alias
            ));
        }
        if path.hops.is_empty() {
            check_direct_read(path, ty, record, subject_name, env, inherited)?;
        } else if let [link] = path.hops.as_slice() {
            check_single_hop_read(link, &path.property, ty, record, env, inherited)?;
        } else {
            return Err(format!(
                "LAW-LINK-1: multi-hop read `{}` is forbidden; a law reads at most one to-one link",
                path_segments(path).join(".")
            ));
        }
    }
    Ok(core)
}

fn check_law_ops(
    program: &CoreProgram,
    record: &norn_expr::RecordType,
    setting_by_alias: &BTreeMap<&str, &LawSettingBinding>,
    mode: LawProgramMode,
) -> Result<(), String> {
    let mut op_error: Option<String> = None;
    crate::v2_ext::each_op(program, &mut |op| {
        if op_error.is_some() {
            return;
        }
        match op {
            Op::Param { .. } | Op::Declassify { .. } | Op::Endorse { .. } => {
                op_error = Some("law program contains an unsupported operation".to_owned());
            }
            Op::ReadSetting { key, as_of } => {
                if mode == LawProgramMode::StrictUntil {
                    op_error = Some(format!(
                        "until stop program cannot read setting {key:?}; only `self` reads are allowed"
                    ));
                } else if as_of.is_some() {
                    op_error = Some(format!(
                        "setting read {key:?} must omit as_of; host resolves effective_at from binding"
                    ));
                } else if !setting_by_alias.contains_key(key.as_str()) {
                    op_error = Some(format!(
                        "setting read {key:?} does not match any declared law setting binding alias"
                    ));
                }
            }
            Op::Exists { path } => {
                if path.alias != "self" || !path.hops.is_empty() {
                    op_error = Some(format!(
                        "Exists path {path:?} must name a direct `self` member without hops"
                    ));
                    return;
                }
                let Some(field) = record.fields.get(path.property.as_str()) else {
                    op_error = Some(format!(
                        "Exists references unknown member `self.{}`",
                        path.property.as_str()
                    ));
                    return;
                };
                let valid_target = (matches!(field.source, FieldSource::Link { .. })
                    && to_one_target(&field.ty).is_some())
                    || matches!(field.source, FieldSource::Property { .. });
                if !valid_target {
                    op_error = Some(format!(
                        "Exists on `self.{}` requires a declared direct to-one link or property",
                        path.property.as_str()
                    ));
                }
            }
            Op::Take { count, .. } if *count > MAX_TAKE_SCALARS => {
                op_error = Some(format!(
                    "Take count {count} exceeds static cap {MAX_TAKE_SCALARS}"
                ));
            }
            Op::Const { .. }
            | Op::Read { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Tally { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. } => {}
        }
    });
    op_error.map_or(Ok(()), Err)
}

fn check_law_settings(
    core: &AdmittedCore,
    setting_by_alias: &BTreeMap<&str, &LawSettingBinding>,
    mode: LawProgramMode,
) -> Result<(), String> {
    for (key, ty) in core.settings() {
        if mode == LawProgramMode::StrictUntil {
            return Err(format!(
                "until stop program cannot read setting {key:?}; only `self` reads are allowed"
            ));
        }
        let Some(binding) = setting_by_alias.get(key.as_str()) else {
            return Err(format!(
                "setting read {key:?} does not match any declared law setting binding alias"
            ));
        };
        if !setting_type_matches(ty, binding.value_type) {
            return Err(format!(
                "setting read {key:?} has Core type {ty:?}, incompatible with {:?}",
                binding.value_type
            ));
        }
    }
    Ok(())
}

fn check_direct_read(
    path: &ReadPath,
    ty: &CoreType,
    record: &norn_expr::RecordType,
    subject_name: &str,
    env: &ZenTypeEnv,
    inherited: bool,
) -> Result<(), String> {
    let name = path.property.as_str();
    let Some(field) = record.fields.get(name) else {
        return Err(format!(
            "law program reads unknown member `self.{name}` on {subject_name:?}"
        ));
    };
    match &field.source {
        FieldSource::Property { .. } | FieldSource::Builtin => {
            if !core_type_matches_zen(ty, &field.ty, env, inherited) {
                return Err(format!(
                    "law read `self.{name}` has Core type {ty:?} incompatible with declared field type"
                ));
            }
        }
        FieldSource::Link { .. } | FieldSource::Inverse { .. } => {
            let Some(elem_name) = to_many_element(&field.ty) else {
                return Err(format!(
                    "bare to-one link `self.{name}` must use Exists, not Read"
                ));
            };
            let CoreType::List { elem, .. } = ty else {
                return Err(format!(
                    "to-many collection `self.{name}` must be read as a bounded List<Record>"
                ));
            };
            let CoreType::Record { members } = elem.as_ref() else {
                return Err(format!(
                    "to-many collection `self.{name}` elements must be projected Record types"
                ));
            };
            let Some(elem_record) = env.record(elem_name) else {
                return Err(format!("unknown element record {elem_name:?}"));
            };
            for (member_name, member_ty) in members {
                let Some(elem_field) = elem_record.fields.get(member_name) else {
                    return Err(format!(
                        "LAW-LINK-MANY-1: `self.{name}` element has no field `{member_name}`"
                    ));
                };
                if !matches!(elem_field.source, FieldSource::Property { .. }) {
                    return Err(format!(
                        "LAW-LINK-MANY-1: `self.{name}` elements' `{member_name}` is a second hop; a law reads only the collection elements' own properties"
                    ));
                }
                if !core_type_matches_zen(member_ty, &elem_field.ty, env, inherited) {
                    return Err(format!(
                        "LAW-LINK-MANY-1: `self.{name}` element field `{member_name}` type mismatch"
                    ));
                }
            }
        }
        _ => return Err(format!("unsupported field source for `self.{name}`")),
    }
    Ok(())
}

fn check_single_hop_read(
    link: &norn_ir::LinkId,
    property: &PropertyId,
    ty: &CoreType,
    record: &norn_expr::RecordType,
    env: &ZenTypeEnv,
    inherited: bool,
) -> Result<(), String> {
    let link_name = link.as_str();
    let prop_name = property.as_str();
    let Some(link_field) = record.fields.get(link_name) else {
        return Err(format!(
            "law program reads unknown link `self.{link_name}.{prop_name}`"
        ));
    };
    if !matches!(link_field.source, FieldSource::Link { .. }) {
        return Err(format!(
            "LAW-LINK-1: `self.{link_name}.{prop_name}` must traverse a forward to-one link"
        ));
    }
    let Some(target_name) = to_one_target(&link_field.ty) else {
        return Err(format!(
            "LAW-LINK-1: `self.{link_name}.{prop_name}` target is not a to-one link"
        ));
    };
    let Some(target_field) = env
        .record(target_name)
        .and_then(|target| target.fields.get(prop_name))
    else {
        return Err(format!(
            "LAW-LINK-1: `self.{link_name}.{prop_name}` is unknown on {target_name:?}"
        ));
    };
    if !matches!(target_field.source, FieldSource::Property { .. }) {
        return Err(format!(
            "LAW-LINK-1: `self.{link_name}.{prop_name}` is a second hop; a law reads one to-one link and only its target's properties"
        ));
    }
    if !core_type_matches_zen(ty, &target_field.ty, env, inherited) {
        return Err(format!(
            "law read `self.{link_name}.{prop_name}` type mismatch"
        ));
    }
    Ok(())
}

/// Segments of a `self` read path (`[hop0, ..., property]`).
#[must_use]
pub(crate) fn path_segments(path: &ReadPath) -> Vec<String> {
    let mut segments: Vec<String> = path.hops.iter().map(|hop| hop.0.clone()).collect();
    segments.push(path.property.0.clone());
    segments
}

/// Every `self` read path (including `Exists` and single-hop link paths) and
/// every projected element field read from a `List<Record>` collection read.
pub(crate) fn program_self_paths(
    program: &CoreProgram,
) -> (Vec<Vec<String>>, Vec<(String, String)>) {
    fn visit(
        block: &Block,
        paths: &mut BTreeSet<Vec<String>>,
        elements: &mut BTreeSet<(String, String)>,
    ) {
        for binding in &block.lets {
            match &binding.op {
                Op::Read { path } => {
                    if path.alias == "self" {
                        paths.insert(path_segments(path));
                        if path.hops.is_empty()
                            && let CoreType::List { elem, .. } = &binding.ty
                            && let CoreType::Record { members } = elem.as_ref()
                        {
                            for member in members.keys() {
                                elements.insert((path.property.0.clone(), member.clone()));
                            }
                        }
                    }
                }
                Op::Exists { path } => {
                    if path.alias == "self" {
                        paths.insert(path_segments(path));
                    }
                }
                Op::If {
                    then, otherwise, ..
                } => {
                    visit(then, paths, elements);
                    visit(otherwise, paths, elements);
                }
                Op::Fold { step, .. } => visit(step, paths, elements),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
                | Op::DateAddMonths { .. }
                | Op::IntervalsOverlap { .. }
                | Op::StartsWith { .. }
                | Op::Take { .. }
                | Op::Tokens { .. }
                | Op::DaysBetween { .. }
                | Op::SecondsBetween { .. }
                | Op::AddDays { .. }
                | Op::AddSeconds { .. }
                | Op::ResolveLocalTimestamp { .. }
                | Op::ListConcat { .. }
                | Op::ScaledBinary { .. }
                | Op::Tally { .. }
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }

    let mut paths = BTreeSet::new();
    let mut elements = BTreeSet::new();
    visit(&program.body, &mut paths, &mut elements);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit(guard, &mut paths, &mut elements);
            }
            visit(&arm.body, &mut paths, &mut elements);
        }
    }
    (paths.into_iter().collect(), elements.into_iter().collect())
}

/// Direct `self` property/link names read by a law program.
#[must_use]
pub(crate) fn direct_self_fields(program: &CoreProgram) -> BTreeSet<String> {
    program
        .read_paths()
        .into_iter()
        .filter(|path| path.alias == "self")
        .map(|path| {
            path.hops
                .first()
                .map_or_else(|| path.property.0, |hop| hop.0.clone())
        })
        .collect()
}

/// Whether `program` reads only direct snapshot fields and has no settings,
/// link hops, or `Exists` probes.
#[must_use]
pub(crate) fn is_row_lowerable_core(program: &CoreProgram) -> bool {
    crate::lifecycle_guard::admit(program).is_ok()
        && crate::lifecycle_guard::predicate(program).is_some()
}

/// Evaluate a law `CoreProgram` against a single `RuntimeObject` bound as `self`
/// (supporting direct reads and `Exists` checks over `self` keys; refuses
/// settings or unresolved hop reads).
pub(crate) fn evaluate_runtime_predicate(
    program: &CoreProgram,
    row: &RuntimeObject,
    work: &mut u64,
) -> Result<bool, String> {
    let core_env = CoreEnv {
        aliases: [("self".to_owned(), ReadSource::Snapshot)].into(),
        budget: LAW_CORE_BUDGET,
    };
    let core = admit_core(program.clone(), &core_env).map_err(|error| error.to_string())?;
    evaluate_admitted_law_runtime(&core, row, work)
}

/// Evaluate an already-admitted law `AdmittedCore` against a `RuntimeObject`.
pub(crate) fn evaluate_admitted_law_runtime(
    core: &AdmittedCore,
    row: &RuntimeObject,
    work: &mut u64,
) -> Result<bool, String> {
    evaluate_snapshot(core, work, |path| {
        if path.alias != "self" || !path.hops.is_empty() {
            return Err("law program read is not a direct self path".to_owned());
        }
        Ok(row.get(path.property.as_str()))
    })
}

pub(crate) fn evaluate_snapshot<'a>(
    core: &AdmittedCore,
    work: &mut u64,
    lookup: impl Fn(&ReadPath) -> Result<Option<&'a norn_ir::RuntimeValue>, String>,
) -> Result<bool, String> {
    if !core.program().params.is_empty() {
        return Err("law program cannot have parameters".to_owned());
    }
    if !core.settings().is_empty() {
        return Err("setting-bound law cannot be evaluated without resolved settings".to_owned());
    }
    if core.range() != &Abs::Bool {
        return Err("law program must return a Boolean".to_owned());
    }
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        if let Some(raw) = lookup(path)? {
            let value = norn_core::persisted::core(ty, raw).ok_or_else(|| {
                format!(
                    "state property `{}` is outside the law's Core type",
                    path.property.as_str()
                )
            })?;
            if let Some(snapshot_val) = value.into_snapshot_read() {
                reads.insert(path.clone(), snapshot_val);
            }
        }
    }
    for path in core.program().read_paths() {
        if core.read_types().contains_key(&path) {
            continue;
        }
        if let Some(raw) = lookup(&path)?
            && !matches!(raw, norn_ir::RuntimeValue::Null)
        {
            reads.insert(path, Value::Bool(true));
        }
    }
    let inputs =
        ValidatedInputs::new(core, Vec::new(), reads).map_err(|error| error.to_string())?;
    let cost = core.report().cost_bound;
    *work = work
        .checked_sub(cost)
        .ok_or("law analysis budget exhausted")?;
    match eval(core, &inputs).map_err(|error| error.to_string())?.exit {
        EvalExit::Value(Value::Bool(flag)) => Ok(flag),
        EvalExit::Value(_) => Err("law program returned a non-Boolean value".to_owned()),
        EvalExit::Trap(trap) => Err(format!("law program trapped: {trap:?}")),
        EvalExit::OutOfFuel => Err("law program exhausted its Core budget".to_owned()),
    }
}

/// Extract non-trivial numeric constants (excluding 0, ±1 and 100) embedded directly in a
/// law `CoreProgram` (for `NORN-GAP-004` magic-constant lint).
#[must_use]
pub(crate) fn extract_magic_numeric_literals(program: &CoreProgram) -> Vec<String> {
    let mut literals = Vec::new();
    crate::v2_ext::each_op(program, &mut |op| {
        if let Op::Const { value } = op {
            match value {
                Literal::Int(n) if !matches!(*n, -1 | 0 | 1 | 100) => {
                    literals.push(n.to_string());
                }
                Literal::Decimal(text) => {
                    let trimmed = text.0.trim();
                    let normalized = trimmed.trim_start_matches('-');
                    let is_trivial = trimmed == "100"
                        || trimmed
                            .strip_prefix("100.")
                            .is_some_and(|frac| frac.bytes().all(|b| b == b'0'))
                        || matches!(normalized, "0" | "1")
                        || normalized
                            .strip_prefix("0.")
                            .is_some_and(|frac| frac.bytes().all(|b| b == b'0'))
                        || normalized
                            .strip_prefix("1.")
                            .is_some_and(|frac| frac.bytes().all(|b| b == b'0'));
                    if !is_trivial {
                        literals.push(trimmed.to_owned());
                    }
                }
                Literal::Bool(_)
                | Literal::Int(_)
                | Literal::Text(_)
                | Literal::Enum(_)
                | Literal::Date(_)
                | Literal::None => {}
            }
        }
    });
    literals
}

/// Extract numeric and text/enum literals embedded in a `CoreProgram` (for
/// finite lifecycle domain seeding).
#[must_use]
pub(crate) fn extract_literals(program: &CoreProgram) -> (Vec<String>, Vec<String>) {
    let mut numbers = Vec::new();
    let mut texts = Vec::new();
    crate::v2_ext::each_op(program, &mut |op| {
        if let Op::Const { value } = op {
            match value {
                Literal::Int(n) => numbers.push(n.to_string()),
                Literal::Decimal(text) => numbers.push(text.0.clone()),
                Literal::Text(text) | Literal::Enum(text) => texts.push(text.clone()),
                Literal::Bool(_) | Literal::Date(_) | Literal::None => {}
            }
        }
    });
    (numbers, texts)
}

/// Recognize a direct conservation equation `self.<input> == self.<out1> + self.<out2> + ...`
/// (in either orientation) over a typed `CoreProgram`.
#[must_use]
pub(crate) fn conservation_terms_core(
    program: &CoreProgram,
) -> Option<(PropertyId, Vec<PropertyId>)> {
    fn sum_terms(pred: &Predicate, out: &mut Vec<PropertyId>) -> bool {
        match pred {
            Predicate::Read(path) if path.alias == "self" && path.hops.is_empty() => {
                out.push(path.property.clone());
                true
            }
            Predicate::Add(lhs, rhs) => sum_terms(lhs, out) && sum_terms(rhs, out),
            Predicate::Bool(_)
            | Predicate::Read(_)
            | Predicate::Sub(..)
            | Predicate::Not(_)
            | Predicate::And(..)
            | Predicate::Or(..)
            | Predicate::Eq(..)
            | Predicate::Ne(..)
            | Predicate::Lt(..)
            | Predicate::Le(..)
            | Predicate::Gt(..)
            | Predicate::Ge(..)
            | Predicate::Int(_)
            | Predicate::Decimal(_)
            | Predicate::Text(_)
            | Predicate::Enum(_)
            | Predicate::None => false,
        }
    }

    let Predicate::Eq(lhs, rhs) = crate::lifecycle_guard::predicate(program)? else {
        return None;
    };
    let mut left = Vec::new();
    let mut right = Vec::new();
    if !sum_terms(&lhs, &mut left) || !sum_terms(&rhs, &mut right) {
        return None;
    }
    let (input, outputs) = match (left.as_slice(), right.as_slice()) {
        ([single], many) if many.len() >= 2 => (single.clone(), right),
        (many, [single]) if many.len() >= 2 => (single.clone(), left),
        _ => return None,
    };
    let mut seen = BTreeSet::from([input.0.as_str()]);
    if outputs.iter().any(|item| !seen.insert(item.0.as_str())) {
        return None;
    }
    Some((input, outputs))
}
