use super::agreement::{
    admit_agreement, canonical as decimal, core_read_matches_scale, evaluate_core_bool,
    literal_scale,
};
use super::explicit::expr::{self, Node, Type};
use super::explicit::linear::{self, Affine};
use super::lifecycle::derived::DerivedFinding;
use crate::grades::Grade;
use crate::{EffectiveCatalog, EffectiveKind, EffectiveObjectType, EffectiveProperty};
use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LawIR, LawModality, LawResponse, PropertyType, RuntimeValue,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const NEVER_TRUE: &str = "domain.value.never_true";
pub const ALWAYS_TRUE: &str = "domain.value.always_true";
pub const CONFLICTING_LAWS: &str = "domain.value.conflicting_laws";
pub const LINEAR_INTEGER: &str = "linear-integer";
pub const VALUE_WORK: u64 = 8_000_000;
pub const EXHAUSTED: &str = "value-check work budget exhausted";

const MAX_WITNESS_POINTS: usize = 4_096;
const ENGINE_LIMIT: i128 = 79_228_162_514_264_337_593_543_950_335;
const ENGINE_FLOOR: i128 = -79_228_162_514_264_337_593_543_950_335;

#[derive(Debug, Clone, PartialEq)]
pub struct ValueCheck {
    pub kind: &'static str,
    pub subject: String,
    pub member: String,
    pub grade: Grade,
    pub fragment: Option<&'static str>,
    pub reason: String,
    pub findings: Vec<DerivedFinding>,
}

impl ValueCheck {
    fn unknown(kind: &'static str, subject: &str, member: &str, reason: String) -> Self {
        Self {
            kind,
            subject: subject.to_owned(),
            member: member.to_owned(),
            grade: Grade::Unknown,
            fragment: None,
            reason,
            findings: Vec::new(),
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "subject": self.subject,
            "member": self.member,
            "grade": self.grade.as_str(),
            "fragment": self.fragment,
            "reason": self.reason,
            "findings": self.findings.iter().map(|finding| json!({
                "code": finding.code,
                "message": finding.message,
                "witness": finding.witness,
            })).collect::<Vec<_>>(),
        })
    }

    fn size(&self) -> usize {
        self.subject
            .len()
            .saturating_add(self.member.len())
            .saturating_add(self.reason.len())
            .saturating_add(
                self.findings
                    .iter()
                    .map(|finding| finding.message.len().saturating_add(64))
                    .sum::<usize>(),
            )
            .saturating_add(128)
    }
}

#[derive(Debug)]
pub struct ValueWork {
    left: u64,
}

impl ValueWork {
    #[must_use]
    pub const fn new(units: u64) -> Self {
        Self { left: units }
    }
}

struct Exhausted;

fn budget(reason: String) -> Result<String, Exhausted> {
    if reason == linear::BUDGET {
        Err(Exhausted)
    } else {
        Ok(reason)
    }
}

struct Values {
    work: ValueWork,
    out: Vec<ValueCheck>,
}

impl Values {
    fn charge(&mut self, units: usize) -> Result<(), Exhausted> {
        linear::spend(&mut self.work.left, units).map_err(|_exhausted| Exhausted)
    }

    fn push(&mut self, check: ValueCheck) -> Result<(), Exhausted> {
        self.charge(check.size())?;
        self.out.push(check);
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct Field<'a> {
    slot: usize,
    scale: u32,
    integral: bool,
    min: Option<i128>,
    max: Option<i128>,
    property: Option<&'a EffectiveProperty>,
}

type Table<'a> = BTreeMap<String, Field<'a>>;

fn read_fits(ty: &CoreType, field: &Field<'_>) -> bool {
    core_read_matches_scale(ty, field.scale) && (field.integral || !matches!(ty, CoreType::Int(_)))
}

fn scale_of(kind: &PropertyType) -> Option<u32> {
    match kind {
        PropertyType::Decimal { scale, .. } => {
            u32::try_from(scale.0).ok().filter(|scale| *scale <= 18)
        }
        PropertyType::Integer { .. } => Some(0),
        PropertyType::Text { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Enum { .. }
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => None,
    }
}

fn bound(text: &str, scale: u32, up: bool) -> Option<i128> {
    let (negative, digits) = text
        .strip_prefix('-')
        .map_or((false, text), |rest| (true, rest));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let width = usize::try_from(scale).ok()?;
    let numeric = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if whole.is_empty()
        || whole.len() > 24
        || fraction.len() > 40
        || !numeric(whole)
        || !numeric(fraction)
    {
        return None;
    }
    let cut = width.min(fraction.len());
    let (kept, rest) = (fraction.get(..cut)?, fraction.get(cut..)?);
    let magnitude: i128 = format!("{whole}{kept:0<width$}").parse().ok()?;
    let truncated = if negative {
        magnitude.checked_neg()?
    } else {
        magnitude
    };
    if rest.bytes().all(|byte| byte == b'0') {
        return Some(truncated);
    }
    match (up, negative) {
        (true, false) => truncated.checked_add(1),
        (false, true) => truncated.checked_sub(1),
        (true, true) | (false, false) => Some(truncated),
    }
}

pub(crate) fn storage_bounds(
    property: &EffectiveProperty,
    scale: u32,
) -> (Option<i128>, Option<i128>) {
    let mut min: Option<i128> = None;
    let mut max: Option<i128> = None;
    for constraints in &property.constraints {
        if let Some(value) = constraints
            .min
            .as_ref()
            .and_then(|text| bound(&text.0, scale, true))
        {
            min = Some(min.map_or(value, |seen| seen.max(value)));
        }
        if let Some(value) = constraints
            .max
            .as_ref()
            .and_then(|text| bound(&text.0, scale, false))
        {
            max = Some(max.map_or(value, |seen| seen.min(value)));
        }
    }
    (min, max)
}

fn table<'a>(
    fields: impl Iterator<Item = (&'a str, &'a PropertyType, Option<&'a EffectiveProperty>)>,
) -> Table<'a> {
    let mut found = BTreeMap::new();
    for (name, kind, property) in fields {
        if let Some(scale) = scale_of(kind) {
            let (min, max) =
                property.map_or((None, None), |property| storage_bounds(property, scale));
            let integral = matches!(kind, PropertyType::Integer { .. });
            let (min, max) = if integral {
                let (lo, hi) = (i128::from(i64::MIN), i128::from(i64::MAX));
                (min.max(Some(lo)), Some(max.map_or(hi, |max| max.min(hi))))
            } else {
                (min, max)
            };
            let slot = found.len();
            found.insert(
                name.to_owned(),
                Field {
                    slot,
                    scale,
                    integral,
                    min,
                    max,
                    property,
                },
            );
        }
    }
    found
}

struct Normal {
    node: Node,
    scale: u32,
    reads: BTreeSet<String>,
    replay: Replay,
    negated: bool,
}

enum Replay {
    Guard(Box<norn_core::AdmittedCore>),
    Core {
        core: Box<norn_core::AdmittedCore>,
        root: &'static str,
    },
    Unconditional,
}

fn normalize(
    program: &CoreProgram,
    root: &'static str,
    fields: &Table<'_>,
) -> Result<Normal, String> {
    let core = admit_agreement(program, root)?;
    if core.range() != &norn_core::Abs::Bool {
        return Err("predicate program must return a Boolean".to_owned());
    }
    let mut reads = BTreeSet::new();
    let mut scale = None;
    let mut symbols = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let name = path.property.as_str();
        let field = fields
            .get(name)
            .ok_or_else(|| format!("`{name}` is not a non-nullable number"))?;
        if !read_fits(ty, field) {
            return Err(format!("`{name}` does not match its numeric contract"));
        }
        if scale.is_some_and(|seen| seen != field.scale) {
            return Err("the expression mixes decimal scales".into());
        }
        scale = Some(field.scale);
        reads.insert(name.to_owned());
        symbols.insert(name.to_owned(), format!("s{}", field.slot));
    }
    let scale = match scale {
        Some(scale) => scale,
        None => literal_scale(program)?,
    };
    let text = super::finite::expression(program, &symbols, scale, root)?;
    let slots: BTreeMap<String, usize> = fields
        .values()
        .map(|field| (format!("s{}", field.slot), field.slot))
        .collect();
    let node = expr::compile(&text, &slots, Type::Bool)?;
    Ok(Normal {
        node,
        scale,
        reads,
        replay: Replay::Core {
            core: Box::new(core),
            root,
        },
        negated: false,
    })
}

enum Decision {
    Never,
    Always,
    Contingent(Vec<i128>, Vec<i128>),
}

fn identity(slots: usize) -> BTreeMap<usize, Affine> {
    (0..slots)
        .map(|slot| {
            (
                slot,
                Affine {
                    constant: 0,
                    terms: BTreeMap::from([(slot, 1)]),
                },
            )
        })
        .collect()
}

fn constants(node: &Node, out: &mut BTreeSet<i128>) {
    match node {
        Node::Int(value) => {
            out.insert(*value);
        }
        Node::Bool(_) | Node::Slot(_) => {}
        Node::Neg(inner) | Node::Not(inner) => constants(inner, out),
        Node::Sum(left, right, _) | Node::Compare(_, left, right) => {
            constants(left, out);
            constants(right, out);
        }
        Node::Logic(_, items) => {
            for item in items {
                constants(item, out);
            }
        }
    }
}

fn bounds_of(fields: &Table<'_>, used: &BTreeSet<usize>) -> Vec<Affine> {
    let mut constraints = Vec::new();
    for field in fields.values().filter(|field| used.contains(&field.slot)) {
        if let Some(min) = field.min {
            constraints.push(Affine {
                constant: min,
                terms: BTreeMap::from([(field.slot, -1)]),
            });
        }
        if let Some(max) = field.max {
            constraints.push(Affine {
                constant: max.saturating_neg(),
                terms: BTreeMap::from([(field.slot, 1)]),
            });
        }
    }
    constraints
}

fn refuted(
    node: &Node,
    negate: bool,
    fields: &Table<'_>,
    used: &BTreeSet<usize>,
    work: &mut u64,
) -> Result<bool, String> {
    linear::spend(
        work,
        linear::dnf_cost(node, negate).saturating_mul(fields.len().saturating_add(1)),
    )?;
    let mut formula = linear::dnf(node, negate, &identity(fields.len()))?;
    let limits = bounds_of(fields, used);
    linear::spend(
        work,
        formula
            .iter()
            .map(|disjunct| disjunct.len().saturating_add(limits.len()))
            .sum(),
    )?;
    for disjunct in &mut formula {
        disjunct.extend(limits.iter().cloned());
    }
    linear::unsatisfiable(&formula, work)
}

fn witness_points(node: &Node, fields: &Table<'_>, slot: usize) -> Vec<i128> {
    let mut points = BTreeSet::from([-1_i128, 0, 1]);
    let mut found = BTreeSet::new();
    constants(node, &mut found);
    for value in found {
        for candidate in [value.saturating_sub(1), value, value.saturating_add(1)] {
            points.insert(candidate);
            points.insert(candidate.saturating_neg());
        }
    }
    let field = fields.values().find(|field| field.slot == slot);
    let (min, max) = field.map_or((None, None), |field| (field.min, field.max));
    points.extend(min);
    points.extend(max);
    points
        .into_iter()
        .filter(|point| min.is_none_or(|min| *point >= min) && max.is_none_or(|max| *point <= max))
        .collect()
}

type Sides = (Option<Vec<i128>>, Option<Vec<i128>>);

fn search(
    node: &Node,
    fields: &Table<'_>,
    used: &BTreeSet<usize>,
    work: &mut u64,
) -> Result<Sides, String> {
    let used: Vec<usize> = used.iter().copied().collect();
    let points: Vec<Vec<i128>> = used
        .iter()
        .map(|slot| witness_points(node, fields, *slot))
        .collect();
    let (mut yes, mut no) = (None, None);
    if points.iter().any(Vec::is_empty) {
        return Ok((yes, no));
    }
    let mut env = vec![0_i128; fields.len()];
    let mut odometer = vec![0_usize; used.len()];
    for _ in 0..MAX_WITNESS_POINTS {
        linear::spend(work, used.len().saturating_add(1))?;
        for ((slot, index), domain) in used.iter().zip(&odometer).zip(&points) {
            if let (Some(value), Some(cell)) = (domain.get(*index), env.get_mut(*slot)) {
                *cell = *value;
            }
        }
        match expr::truth(node, &env) {
            Ok(true) => yes = yes.or_else(|| Some(env.clone())),
            Ok(false) => no = no.or_else(|| Some(env.clone())),
            Err(_) => {}
        }
        if yes.is_some() && no.is_some() {
            break;
        }
        let mut advanced = false;
        for (index, domain) in odometer.iter_mut().zip(&points).rev() {
            if index.saturating_add(1) < domain.len() {
                *index = index.saturating_add(1);
                advanced = true;
                break;
            }
            *index = 0;
        }
        if !advanced {
            break;
        }
    }
    Ok((yes, no))
}

fn range(node: &Node, fields: &Table<'_>) -> Option<(i128, i128)> {
    let exact = |low: i128, high: i128| {
        (low >= ENGINE_FLOOR && high <= ENGINE_LIMIT).then_some((low, high))
    };
    match node {
        Node::Int(value) => exact(*value, *value),
        Node::Slot(slot) => {
            let field = fields.values().find(|field| field.slot == *slot)?;
            let reach = 10_i128
                .checked_pow(field.scale)
                .and_then(|unit| ENGINE_LIMIT.checked_mul(unit))
                .unwrap_or(i128::MAX);
            Some((
                field.min.unwrap_or_else(|| reach.saturating_neg()),
                field.max.unwrap_or(reach),
            ))
        }
        Node::Neg(inner) => {
            let (low, high) = range(inner, fields)?;
            Some((high.checked_neg()?, low.checked_neg()?))
        }
        Node::Sum(left, right, subtract) => {
            let (left, right) = (range(left, fields)?, range(right, fields)?);
            if *subtract {
                exact(left.0.checked_sub(right.1)?, left.1.checked_sub(right.0)?)
            } else {
                exact(left.0.checked_add(right.0)?, left.1.checked_add(right.1)?)
            }
        }
        Node::Bool(_) | Node::Not(_) | Node::Compare(..) | Node::Logic(..) => None,
    }
}

fn native_range(node: &Node, fields: &Table<'_>) -> bool {
    match node {
        Node::Bool(_) => true,
        Node::Not(inner) => native_range(inner, fields),
        Node::Logic(_, items) => items.iter().all(|item| native_range(item, fields)),
        Node::Compare(_, left, right) => {
            let side = |side: &Node| range(side, fields).is_some() || native_range(side, fields);
            side(left.as_ref()) && side(right.as_ref())
        }
        Node::Int(_) | Node::Slot(_) | Node::Neg(_) | Node::Sum(..) => {
            range(node, fields).is_some()
        }
    }
}

fn decide(
    node: &Node,
    fields: &Table<'_>,
    used: &BTreeSet<usize>,
    work: &mut u64,
) -> Result<Decision, String> {
    let discharged = native_range(node, fields);
    if refuted(node, false, fields, used, work)? {
        return if discharged {
            Ok(Decision::Never)
        } else {
            Err("never true over the integers, but an intermediate can leave the native decimal range".into())
        };
    }
    if refuted(node, true, fields, used, work)? {
        return if discharged {
            Ok(Decision::Always)
        } else {
            Err("always true over the integers, but an intermediate can leave the native decimal range".into())
        };
    }
    match search(node, fields, used, work)? {
        (Some(yes), Some(no)) => Ok(Decision::Contingent(yes, no)),
        (_, _) => {
            Err("not refuted either way, and no integer witness was found for both sides".into())
        }
    }
}

fn valuation(env: &[i128], normal: &Normal, fields: &Table<'_>) -> BTreeMap<String, String> {
    normal
        .reads
        .iter()
        .filter_map(|name| {
            let field = fields.get(name)?;
            let value = env.get(field.slot).copied().unwrap_or(0);
            Some((name.clone(), decimal(value, normal.scale)))
        })
        .collect()
}

fn revalidates(
    values: &BTreeMap<String, String>,
    normal: &Normal,
    fields: &Table<'_>,
    expected: bool,
    work: &mut u64,
) -> Result<bool, String> {
    let mut runtime_record = BTreeMap::new();
    for (name, text) in values {
        let Ok(stored) = RuntimeValue::from_json_text(text) else {
            return Ok(false);
        };
        let admitted = fields
            .get(name)
            .and_then(|field| field.property)
            .is_none_or(|property| property.check_runtime_value(&stored).is_ok());
        if !admitted {
            return Ok(false);
        }
        runtime_record.insert(name.clone(), stored);
    }
    match &normal.replay {
        Replay::Guard(core) => {
            let answer =
                crate::lifecycle_guard::evaluate_admitted_runtime_row(core, &runtime_record, work)?;
            Ok((answer != normal.negated) == expected)
        }
        Replay::Core { core, root } => {
            let Some(answer) =
                evaluate_core_bool(core, root, &runtime_record, work, linear::BUDGET)?
            else {
                return Ok(false);
            };
            Ok((answer != normal.negated) == expected)
        }
        Replay::Unconditional => Ok(expected != normal.negated),
    }
}

struct Meaning<'a> {
    excepted: bool,
    kind: &'static str,
    subject: &'a str,
    member: &'a str,
    never: &'a str,
    always: &'a str,
}

impl Values {
    fn charge_program(
        &mut self,
        program: &CoreProgram,
        fields: &Table<'_>,
    ) -> Result<(), Exhausted> {
        self.charge(
            program
                .body
                .lets
                .len()
                .saturating_mul(128)
                .saturating_add(fields.len())
                .saturating_add(16),
        )
    }

    fn normalize(
        &mut self,
        program: &CoreProgram,
        root: &'static str,
        fields: &Table<'_>,
    ) -> Result<Result<Normal, String>, Exhausted> {
        self.charge_program(program, fields)?;
        Ok(normalize(program, root, fields))
    }

    fn normalize_typed(
        &mut self,
        program: &CoreProgram,
        fields: &Table<'_>,
    ) -> Result<Result<Normal, String>, Exhausted> {
        self.charge_program(program, fields)?;
        Ok(typed_guard_normal(program, fields))
    }

    fn normalize_typed(
        &mut self,
        program: &norn_ir::v2::core::CoreProgram,
        fields: &Table<'_>,
    ) -> Result<Result<Normal, String>, Exhausted> {
        self.charge(
            program
                .body
                .lets
                .len()
                .saturating_mul(128)
                .saturating_add(fields.len())
                .saturating_add(16),
        )?;
        Ok(typed_guard_normal(program, fields))
    }

    fn law(&mut self, law: &LawIR, fields: &Table<'_>) -> Result<LawParts, Exhausted> {
        let condition_size = law
            .condition
            .as_ref()
            .map_or(0, |prog| prog.body.lets.len().saturating_mul(16));
        let response_size = match &law.response {
            LawResponse::Predicate { expression } => expression.body.lets.len().saturating_mul(16),
            LawResponse::Invariant { .. }
            | LawResponse::TranslationPreserves { .. }
            | LawResponse::Action { .. }
            | LawResponse::Transition { .. } => 0,
        };
        self.charge(
            condition_size
                .saturating_add(response_size)
                .saturating_mul(8)
                .saturating_add(fields.len())
                .saturating_add(32),
        )?;
        Ok((condition(law, fields), required(law, fields)))
    }
}

fn check_expression(
    values: &mut Values,
    meaning: &Meaning<'_>,
    normal: Result<Normal, String>,
    fields: &Table<'_>,
) -> Result<(), Exhausted> {
    let Meaning {
        kind,
        subject,
        member,
        never,
        always,
        ..
    } = *meaning;
    let normal = match normal {
        Ok(normal) => normal,
        Err(reason) => {
            return values.push(ValueCheck::unknown(
                kind,
                subject,
                member,
                format!("outside the linear fragment: {reason}"),
            ));
        }
    };
    let used: BTreeSet<usize> = normal
        .reads
        .iter()
        .filter_map(|name| fields.get(name).map(|field| field.slot))
        .collect();
    let decision = decide(&normal.node, fields, &used, &mut values.work.left);
    let mut check = ValueCheck::unknown(kind, subject, member, String::new());
    match decision {
        Ok(Decision::Never) => {
            check.findings.push(DerivedFinding {
                code: NEVER_TRUE,
                message: format!("{subject} {member}: {never}"),
                witness: json!({"proof": "no integer valuation inside the storage bounds satisfies it"}),
            });
            check.reason = "decided: never true".into();
        }
        Ok(Decision::Always) => {
            check.findings.push(DerivedFinding {
                code: ALWAYS_TRUE,
                message: format!("{subject} {member}: {always}"),
                witness: json!({"proof": "no integer valuation inside the storage bounds refutes it"}),
            });
            check.reason = "decided: always true".into();
        }
        Ok(Decision::Contingent(yes, no)) => {
            let (yes, no) = (
                valuation(&yes, &normal, fields),
                valuation(&no, &normal, fields),
            );
            let replayed = revalidates(&yes, &normal, fields, true, &mut values.work.left)
                .and_then(|yes| {
                    Ok(yes && revalidates(&no, &normal, fields, false, &mut values.work.left)?)
                });
            let replayed = match replayed {
                Ok(replayed) => replayed,
                Err(reason) => {
                    check.reason = budget(reason)?;
                    return values.push(check);
                }
            };
            if !replayed {
                check.reason =
                    "a contingency witness did not re-validate against storage and the evaluator"
                        .into();
                return values.push(check);
            }
            check.reason = format!(
                "decided: contingent (true at {}, false at {})",
                json!(yes),
                json!(no)
            );
        }
        Err(reason) => {
            check.reason = budget(reason)?;
            return values.push(check);
        }
    }
    if meaning.excepted {
        check.findings.clear();
        check.reason =
            "the law declares exceptions, so its applicability is not this expression alone".into();
        return values.push(check);
    }
    check.grade = Grade::Proved;
    check.fragment = Some(LINEAR_INTEGER);
    values.push(check)
}

fn object_table(object: &EffectiveObjectType) -> Table<'_> {
    table(
        object
            .properties
            .iter()
            .filter(|property| !property.nullable)
            .filter_map(|property| match &property.kind {
                EffectiveKind::Base(kind) => Some((property.id.as_str(), kind, Some(property))),
                EffectiveKind::Registry(_) | EffectiveKind::Unresolved => None,
            }),
    )
}

struct LawRow<'a> {
    artifact: &'a str,
    law: LawIR,
}

fn required(law: &LawIR, fields: &Table<'_>) -> Result<Normal, String> {
    let LawResponse::Predicate { expression } = &law.response else {
        return Err("the response is not a predicate".into());
    };
    let mut normal = typed_guard_normal(expression, fields)?;
    match law.modality {
        LawModality::Always {} => {}
        LawModality::Never {} => {
            normal.node = Node::Not(Box::new(normal.node));
            normal.negated = true;
        }
        LawModality::Eventually {} | LawModality::Until { .. } => {
            return Err("a temporal law".into());
        }
    }
    Ok(normal)
}

fn condition(law: &LawIR, fields: &Table<'_>) -> Result<Normal, String> {
    match &law.condition {
        Some(condition) => typed_guard_normal(condition, fields),
        None => Ok(Normal {
            node: Node::Bool(true),
            scale: 0,
            reads: BTreeSet::new(),
            replay: Replay::Unconditional,
            negated: false,
        }),
    }
}

fn decode_law(artifact: &ArtifactEnvelope) -> Option<LawIR> {
    serde_json::to_value(artifact.payload.to_json_value())
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
}

fn precondition_checks(values: &mut Values, artifact: &ArtifactEnvelope) -> Result<(), Exhausted> {
    let Ok(action) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return Ok(());
    };
    let preconditions = action
        .get("preconditions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let derived: BTreeSet<&str> = action
        .get("derive")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("field").and_then(Value::as_str))
        .collect();
    let kinds: Vec<(String, PropertyType)> = action
        .get("inputSchema")
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(name, _)| !derived.contains(name.as_str()))
        .filter_map(|(name, property)| {
            serde_json::from_value::<PropertyType>(property.get("nornType")?.clone())
                .ok()
                .map(|kind| (name.clone(), kind))
        })
        .collect();
    let fields = table(kinds.iter().map(|(name, kind)| (name.as_str(), kind, None)));
    for (index, precondition) in preconditions.iter().enumerate() {
        let normal = match serde_json::from_value::<CoreProgram>(precondition.clone()) {
            Ok(program) => values.normalize(&program, "input", &fields)?,
            Err(_) => Err("not a typed Core expression".to_owned()),
        };
        let member = format!("precondition {index}");
        let meaning = Meaning {
            excepted: false,
            kind: "precondition",
            subject: &artifact.artifact_id,
            member: &member,
            never: "the precondition never holds, so the action always refuses",
            always: "the precondition always holds, so it checks nothing",
        };
        check_expression(values, &meaning, normal, &fields)?;
    }
    Ok(())
}

#[path = "values_core.rs"]
mod values_core;
use values_core::typed_guard_normal;

fn guard_checks(
    values: &mut Values,
    name: &str,
    object: &EffectiveObjectType,
) -> Result<(), Exhausted> {
    let fields = object_table(object);
    for machine in &object.lifecycles {
        for transition in &machine.lifecycle.transitions {
            for (index, guard) in transition.guards.iter().enumerate() {
                let member = format!(
                    "{}.{} guard {index}",
                    machine.lifecycle.property.as_str(),
                    transition.id.as_str()
                );
                let meaning = Meaning {
                    excepted: false,
                    kind: "guard",
                    subject: name,
                    member: &member,
                    never: "the guard never holds, so the transition never fires",
                    always: "the guard always holds, so it guards nothing",
                };
                let bytes = norn_canonical::serialize_json_verbatim(guard)
                    .map_or(usize::MAX, |bytes| bytes.len());
                values.charge(
                    bytes
                        .saturating_mul(8)
                        .saturating_add(fields.len())
                        .saturating_add(16),
                )?;
                let normal = typed_guard_normal(guard, &fields);
                check_expression(values, &meaning, normal, &fields)?;
            }
        }
    }
    Ok(())
}

fn run_checks(
    values: &mut Values,
    objects: &BTreeMap<&str, &EffectiveObjectType>,
    artifacts: &[&ArtifactEnvelope],
) -> Result<(), Exhausted> {
    for (name, object) in objects {
        guard_checks(values, name, object)?;
    }
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Action)
    {
        precondition_checks(values, artifact)?;
    }
    let mut by_subject: BTreeMap<String, Vec<LawRow<'_>>> = BTreeMap::new();
    for artifact in artifacts.iter().filter(|a| a.kind() == ArtifactKind::Law) {
        values.charge(1)?;
        if let Some(law) = decode_law(artifact)
            && matches!(law.response, LawResponse::Predicate { .. })
        {
            by_subject
                .entry(law.subject.clone())
                .or_default()
                .push(LawRow {
                    artifact: &artifact.artifact_id,
                    law,
                });
        }
    }
    for (subject, laws) in &by_subject {
        if let Some(object) = objects.get(subject.as_str()) {
            laws::law_checks(values, subject, laws, &object_table(object))?;
        }
    }
    Ok(())
}

#[must_use]
pub fn check_values(
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
) -> Vec<ValueCheck> {
    check_values_within(pool, registry, ValueWork::new(VALUE_WORK))
}

#[must_use]
pub fn check_values_within(
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
    work: ValueWork,
) -> Vec<ValueCheck> {
    let catalog = EffectiveCatalog::from_artifacts_with_registry(pool, registry);
    let objects: BTreeMap<&str, &EffectiveObjectType> = catalog
        .by_artifact
        .values()
        .filter_map(|object| object.as_ref().ok())
        .map(|object| (object.name.0.as_str(), object))
        .collect();
    let mut artifacts: Vec<&ArtifactEnvelope> = pool.iter().collect();
    artifacts.sort_by(|left, right| left.artifact_id.cmp(&right.artifact_id));
    let mut values = Values {
        work,
        out: Vec::new(),
    };
    let admission = catalog.by_artifact.iter().try_for_each(|(id, result)| {
        if let Err(finding) = result {
            values.push(ValueCheck::unknown(
                "admission",
                id,
                finding.code.as_str(),
                finding.message.clone(),
            ))?;
        }
        Ok(())
    });
    if admission
        .and_then(|()| run_checks(&mut values, &objects, &artifacts))
        .is_err()
    {
        values
            .out
            .push(ValueCheck::unknown("budget", "", "", EXHAUSTED.to_owned()));
    }
    values.out
}

#[cfg(test)]
fn holds(program: &CoreProgram, fields: &Table<'_>, env: &[i128]) -> Option<bool> {
    let normal = normalize(program, "self", fields).ok()?;
    expr::truth(&normal.node, env).ok()
}

type LawParts = (Result<Normal, String>, Result<Normal, String>);

mod laws;

#[cfg(test)]
#[path = "values_tests.rs"]
mod tests;
