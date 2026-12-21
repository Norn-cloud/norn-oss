use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use norn_core::{Abs, TurnFuel};
use norn_ir::ValueLimits;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use serde_json::{Map, Value, json};

use super::program::{Analysis, Program, Result, Row, Shape, enumerable, rows};
use super::{Subject, repair};

#[cfg(test)]
mod ancestry_tests;
mod annotations;
mod blind;
mod condition;
mod context;
mod coupled;
mod dependency;
mod induction;
mod lifecycle;
mod lineage;
mod linked;
mod named;
mod pool;
pub(super) mod preservation;
pub(super) use pool::assess;
mod projection;
mod reach;
use crate::entity_instance::EffectiveObjectType;
use crate::v2_ext::{EXT, array, at, trigger};

const MAX_CASES: usize = 4096;
const MAX_RULES: usize = 32;

pub(super) struct Step {
    pub action: String,
    pub before: Option<usize>,
    pub input: Row,
    pub after: usize,
    pub consumes: bool,
}

pub(super) struct Model {
    pub shape: Shape,
    pub states: Vec<Row>,
    pub permitted: BTreeSet<usize>,
    pub violations: BTreeMap<usize, Vec<String>>,
    pub steps: Vec<Step>,
    pub writers: BTreeMap<String, Inputs>,
    pub cases: usize,
}

pub(super) struct Inputs {
    pub alias: String,
    pub shape: Shape,
    pub writes: BTreeSet<String>,
}

fn limited(value: &Value, keys: &[&str]) -> Result<()> {
    let object = value.as_object().ok_or("missing a typed definition")?;
    if let Some(key) = object.keys().find(|k| !keys.contains(&k.as_str())) {
        return Err(format!("the row model does not cover {key}"));
    }
    Ok(())
}

fn matches_constraints(
    constraints: Option<&Value>,
    mut expected: Map<String, Value>,
    nullable: bool,
) -> bool {
    if nullable {
        expected.insert("nullable".to_owned(), Value::Bool(true));
    }
    if expected.is_empty() {
        constraints.is_none()
    } else {
        constraints == Some(&Value::Object(expected))
    }
}

fn matches_enum_type<'a>(
    stored_type: &Value,
    values: impl ExactSizeIterator<Item = &'a str>,
) -> bool {
    let Some(object) = stored_type.as_object() else {
        return false;
    };
    if object.len() != 2 || object.get("kind").and_then(Value::as_str) != Some("enum") {
        return false;
    }
    let Some(items) = object.get("values").and_then(Value::as_array) else {
        return false;
    };
    if items.is_empty() || items.len() != values.len() {
        return false;
    }
    let mut options = BTreeSet::new();
    for item in items {
        let Some(entry) = item.as_object() else {
            return false;
        };
        if entry.len() != 1 {
            return false;
        }
        let Some(label) = entry.get("value").and_then(Value::as_str) else {
            return false;
        };
        if !options.insert(label) {
            return false;
        }
    }
    values.eq(options)
}

fn plain_text_within_stored_ceiling(max_bytes: u32) -> bool {
    let limits = ValueLimits::DEFAULT;
    let ceiling = limits
        .default_string_max_bytes
        .min(u64::from(limits.default_string_max_chars))
        .min(limits.hard_string_max_bytes);
    u64::from(max_bytes) <= ceiling
}

fn matches_stored(field: &Value, ty: &CoreType, project: bool) -> bool {
    let Some(stored_type) = field.get("type") else {
        return false;
    };
    let constraints = field.get("constraints");
    let (inner, nullable) = if let CoreType::Option { inner } = ty {
        (inner.as_ref(), true)
    } else {
        (ty, false)
    };
    match inner {
        CoreType::Bool => {
            *stored_type == json!({"kind": "boolean"})
                && matches_constraints(constraints, Map::new(), nullable)
        }
        CoreType::Int(range) => {
            range.lo <= range.hi
                && *stored_type == json!({"kind": "integer"})
                && matches_constraints(
                    constraints,
                    Map::from_iter([
                        ("min".to_owned(), json!(range.lo.to_string())),
                        ("max".to_owned(), json!(range.hi.to_string())),
                    ]),
                    nullable,
                )
        }
        CoreType::Decimal(_) | CoreType::Quantity(_) => {
            let Some((range, unit)) = inner.decimal_parts() else {
                return false;
            };
            if Abs::of(inner).is_err() {
                return false;
            }
            let mut expected_type = Map::from_iter([
                ("kind".to_owned(), json!("decimal")),
                ("scale".to_owned(), json!(range.scale)),
            ]);
            if let Some(unit) = unit {
                expected_type.insert("unit".to_owned(), json!(unit));
            }
            if let Some(rounding) = &range.rounding {
                expected_type.insert("rounding".to_owned(), json!(rounding));
            }
            if project {
                for name in ["additivity", "currencySource"] {
                    if let Some(annotation) = stored_type.get(name) {
                        expected_type.insert(name.to_owned(), annotation.clone());
                    }
                }
            }
            *stored_type == Value::Object(expected_type)
                && matches_constraints(
                    constraints,
                    Map::from_iter([
                        ("min".to_owned(), json!(range.lo)),
                        ("max".to_owned(), json!(range.hi)),
                    ]),
                    nullable,
                )
        }
        CoreType::Enum { values } => {
            matches_enum_type(stored_type, values.iter().map(String::as_str))
                && matches_constraints(constraints, Map::new(), nullable)
        }
        CoreType::Currency => {
            matches_enum_type(stored_type, norn_ir::ISO_4217.iter().copied())
                && matches_constraints(constraints, Map::new(), nullable)
        }
        CoreType::Text { max_bytes } => {
            plain_text_within_stored_ceiling(*max_bytes)
                && *stored_type == json!({"kind": "text"})
                && matches_constraints(constraints, Map::new(), nullable)
        }
        CoreType::Date => {
            *stored_type == json!({"kind": "date"})
                && matches_constraints(constraints, Map::new(), nullable)
        }
        CoreType::Option { .. }
        | CoreType::Instant
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

fn properties(subject: &Subject<'_>, effective: Option<&EffectiveObjectType>) -> Result<Shape> {
    let ext = at(subject.payload, EXT);
    limited(ext, &["object", "views", "laws", "intents"])?;
    let object = at(ext, "/object");
    limited(
        object,
        &[
            "properties",
            "name",
            "version",
            "scope",
            "timezone",
            "implements",
            "extends",
            "links",
            "unique",
            "lifecycle",
            "consumption",
            "presentation",
        ],
    )?;
    let object_type = subject
        .payload
        .get("objectType")
        .ok_or("missing a typed definition")?;
    limited(
        object_type,
        &[
            "name",
            "properties",
            "implements",
            "extends",
            "invariants",
            "identity",
            "links",
            "lifecycles",
            "consumption",
        ],
    )?;
    match (object.get("consumption"), object_type.get("consumption")) {
        (None, None) => {}
        (Some(mode), Some(stored))
            if mode.as_str() == Some(norn_ir::ConsumptionMode::Affine.as_str())
                && mode == stored
                && subject.ancestors.is_empty()
                && object.get("lifecycle").is_none() => {}
        _ => return Err("need a matching standalone affine claim".to_owned()),
    }
    let shape = declared_fields(subject, object, object_type, false, effective)?;
    lineage::check_metadata(subject, &shape)?;
    Ok(shape)
}

fn legacy_refinement(field: &Value, ty: &CoreType) -> bool {
    match ty.non_optional() {
        CoreType::Text { max_bytes } => {
            u64::from(*max_bytes) < ValueLimits::DEFAULT.effective_string_max_bytes(None)
                && matches_stored(field, ty, true)
        }
        CoreType::Int(bounds) => {
            [bounds.lo, bounds.hi]
                .into_iter()
                .all(|n| n.unsigned_abs() <= 9_007_199_254_740_991)
                && field.get("type") == Some(&json!({"kind":"integer"}))
                && matches_constraints(
                    field.get("constraints"),
                    Map::new(),
                    matches!(ty, CoreType::Option { .. }),
                )
        }
        CoreType::Bool
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

fn stored_fields(object_type: &Value) -> Result<&[Value]> {
    match object_type
        .as_object()
        .ok_or("missing object type")?
        .get("properties")
    {
        None => Ok(&[]),
        Some(Value::Array(fields)) => Ok(fields),
        Some(_) => Err("invalid stored fields".to_owned()),
    }
}

fn restates_numeric_bounds(ty: &CoreType) -> bool {
    matches!(
        ty.non_optional(),
        CoreType::Int(_) | CoreType::Decimal(_) | CoreType::Quantity(_)
    )
}

fn supported_default(ty: &CoreType, value: &Value, legacy: bool) -> bool {
    match ty {
        CoreType::Bool => value.is_boolean(),
        CoreType::Enum { values } if legacy => value.as_str().is_some_and(|s| values.contains(s)),
        _ => false,
    }
}

fn retain_supported_fields(
    subject: &Subject<'_>,
    shape: &mut Shape,
    local: &BTreeSet<&str>,
    named: &BTreeSet<&str>,
    project: bool,
) -> Result<()> {
    let mut inherited = BTreeSet::new();
    let mut needs_storage = BTreeSet::new();
    for parent in subject.ancestors.iter().rev() {
        let object = at(at(parent, EXT), "/object");
        let fields = stored_fields(at(parent, "/objectType"))?;
        for field in fields {
            let key = at(field, "/id").as_str().ok_or("unnamed parent field")?;
            if !project && field.get("computed").is_some() {
                return Err(format!("unsupported computed parent field {key}"));
            }
            let Some(ty) = shape.get(key) else {
                if named.contains(key) && inherited.insert(key) {
                    limited(field, &["id", "type", "constraints"])?;
                    continue;
                }
                if project {
                    continue;
                }
                return Err(format!("missing inherited field {key}"));
            };
            let refinement = object.is_null()
                && (legacy_refinement(field, ty)
                    || (local.contains(key)
                        && parent.get("extensions").is_none()
                        && matches!(ty, CoreType::Enum { .. })
                        && matches_stored(field, ty, false)));
            let supplied = !object.is_null()
                && at(object, "/properties").get(key).is_some()
                && needs_storage.remove(key);
            let restated = !object.is_null()
                && restates_numeric_bounds(ty)
                && matches_stored(field, ty, false);
            if !(inherited.insert(key) || supplied || restated)
                || (local.contains(key) && !refinement && !restated)
                || limited(field, &["id", "type", "constraints", "default"]).is_err()
                || field
                    .get("default")
                    .is_some_and(|v| !supported_default(ty, v, object.is_null()))
                || !(refinement || matches_stored(field, ty, project))
            {
                shape.remove(key);
            } else if refinement {
                needs_storage.insert(key);
            }
        }
        if !object.is_null() {
            let declared = at(object, "/properties")
                .as_object()
                .ok_or("missing typed parent fields")?;
            if !project
                && (declared.len() != inherited.len()
                    || declared.keys().any(|key| !inherited.contains(key.as_str())))
            {
                return Err("typed ancestor fields do not match their storage".to_owned());
            }
            for (key, prop) in declared {
                if shape.get(key).is_some_and(|ty| {
                    (local.contains(key.as_str()) && !restates_numeric_bounds(ty))
                        || !inherited.contains(key.as_str())
                        || needs_storage.contains(key.as_str())
                        || limited(prop, &["type"]).is_err()
                        || serde_json::from_value::<CoreType>(at(prop, "/type").clone())
                            .as_ref()
                            .ok()
                            != Some(ty)
                }) {
                    shape.remove(key);
                }
            }
        }
    }
    shape.retain(|key, _| {
        local.contains(key.as_str())
            || (inherited.contains(key.as_str()) && !needs_storage.contains(key.as_str()))
    });
    Ok(())
}

fn declared_fields(
    subject: &Subject<'_>,
    object: &Value,
    object_type: &Value,
    project: bool,
    effective: Option<&EffectiveObjectType>,
) -> Result<Shape> {
    let fields = object
        .get("properties")
        .and_then(Value::as_object)
        .ok_or("missing row properties")?;
    let mut shape = Shape::new();
    let mut named = BTreeSet::new();
    let mut marked = BTreeSet::new();
    for (name, prop) in fields {
        if !project && prop.get("named").is_some() {
            limited(prop, &["type", "named"])?;
            named.insert(name.as_str());
            continue;
        }
        if project && prop.get("markings").is_some() {
            marked.insert(name.as_str());
        }
        if let Err(reason) = limited(prop, &["type", "markings"]) {
            if project {
                continue;
            }
            return Err(reason);
        }
        let raw_type = prop.get("type").ok_or("missing property type")?;
        let ty = serde_json::from_value(raw_type.clone()).map_err(|why| why.to_string())?;
        shape.insert(name.clone(), ty);
    }
    let stored = stored_fields(object_type)?;
    if fields.is_empty()
        || (stored.len() != fields.len() && subject.ancestors.is_empty())
        || object.get("name").and_then(Value::as_str) != Some(subject.name)
        || object_type.get("name").and_then(Value::as_str) != Some(subject.name)
    {
        return Err("missing or inconsistent row fields".to_owned());
    }
    let mut seen = BTreeSet::new();
    let mut annotated = Vec::new();
    for field in stored {
        let key = field
            .get("id")
            .and_then(Value::as_str)
            .ok_or("missing property id")?;
        if !seen.insert(key) {
            return Err(format!("duplicate stored property {key}"));
        }
        if !fields.contains_key(key) {
            return Err(format!("unknown stored property {key}"));
        }
        if project && field.get("markings").is_some() {
            marked.insert(key);
        }
        let allowed: &[&str] = if named.contains(key) {
            &["id", "type", "constraints"]
        } else {
            &["id", "type", "constraints", "markings"]
        };
        let plain = limited(field, allowed);
        if named.contains(key) {
            plain?;
            continue;
        }
        if plain.is_err()
            || !shape
                .get(key)
                .is_some_and(|ty| matches_stored(field, ty, project && !marked.contains(key)))
        {
            if project {
                shape.remove(key);
                continue;
            }
            plain?;
            annotated.push((key, field));
        }
    }
    if project || !subject.ancestors.is_empty() {
        retain_supported_fields(subject, &mut shape, &seen, &named, project)?;
    }
    if let Some(effective) = effective {
        named::enrich(subject, effective, &mut shape);
    }
    if project {
        blind::Columns::retain_amounts(subject, &mut shape, effective, &mut marked);
    }
    for (key, field) in annotated {
        if !shape.get(key).is_some_and(|ty| {
            blind::money_matches(field, fields.get(key).unwrap_or(&Value::Null), ty, &shape)
        }) {
            return Err(format!("{key} needs a matching plain Core and stored type"));
        }
    }
    if !project && shape.len() != fields.len() {
        return Err("row proofs need matching storage for every field".to_owned());
    }
    Ok(shape)
}

fn check_writers(subject: &Subject<'_>) -> Result<()> {
    if let Some(reason) = subject.boundaries.first() {
        return Err(reason.clone());
    }
    if subject.writers.is_empty() {
        return Err("no action creates this object".to_owned());
    }
    let law_count = subject.laws.len().saturating_add(subject.inherited.len());
    if law_count == 0 || law_count > MAX_RULES || subject.writers.len() > MAX_RULES {
        return Err(format!("need 1 to {MAX_RULES} laws and writers per object"));
    }
    Ok(())
}

fn law_program(
    subject: &Subject<'_>,
    law: &str,
    raw: &Value,
    shape: &Shape,
    target: Option<Vec<(&str, &Shape)>>,
) -> Result<Program> {
    let alias = trigger(raw);
    if alias.is_empty() || raw.get("onUnknown").is_some() {
        return Err("expected one closed trigger row".into());
    }
    if subject.inherited.contains_key(law) {
        Program::for_inherited(raw, &alias, subject.name, shape)
    } else if let Some(links) = target
        && array(at(at(subject.payload, EXT), "/laws")).contains(raw)
    {
        Program::for_link_law(raw, &alias, subject.name, shape, &links)
    } else {
        Program::for_row(
            raw,
            &alias,
            subject.name,
            &Shape::new(),
            shape,
            &CoreType::Bool,
        )
    }
}

struct Declaration {
    fields: Shape,
    columns: blind::Columns,
}

struct Prepared {
    shape: Shape,
    columns: blind::Columns,
    laws: BTreeMap<String, Program>,
    actions: BTreeMap<String, Action>,
}

impl Prepared {
    fn shape_for(
        subject: &Subject<'_>,
        effective: Option<&EffectiveObjectType>,
    ) -> Analysis<Declaration> {
        check_writers(subject)?;
        let fields = properties(subject, effective)?;
        let columns = blind::Columns::load(subject, &fields, effective)?;
        Ok(Declaration { fields, columns })
    }

    fn load(
        subject: &Subject<'_>,
        declaration: Declaration,
        scope: dependency::Scope<'_>,
    ) -> Analysis<Self> {
        let Declaration {
            fields: shape,
            columns,
        } = declaration;
        let lifecycle = lifecycle::Lifecycle::load(
            at(at(subject.payload, EXT), "/object"),
            at(subject.payload, "/objectType"),
            &shape,
        )?
        .map(Rc::new);
        let mut laws = BTreeMap::new();
        for (law, raw) in subject.effective_laws() {
            let program = law_program(subject, law, raw, &shape, scope.law_target(subject.name))?;
            laws.insert(law.clone(), program);
        }
        let affine = at(subject.payload, "/objectType")
            .get("consumption")
            .is_some();
        if affine && !matches!(scope, dependency::Scope::Direct) {
            return Err("affine rows cannot be linked dependencies".into());
        }
        let mut actions = BTreeMap::new();
        for (id, writer) in &subject.writers {
            let action = Action::load(
                subject.name,
                &shape,
                writer.extension,
                lifecycle.clone(),
                scope,
            )
            .map_err(|why| format!("{id}: {why}"))?;
            if action.binding.mode == BindingMode::Consume && !affine {
                return Err(format!("{id}: consume requires an affine record").into());
            }
            if action.binding.mode == BindingMode::Produce && action.writes.keys().ne(shape.keys())
            {
                return Err(format!(
                    "{id}: constructor needs a write for every field of {}",
                    subject.name
                )
                .into());
            }
            actions.insert((*id).to_owned(), action);
        }
        columns.check(scope, &laws, &actions)?;
        Ok(Self {
            shape,
            columns,
            laws,
            actions,
        })
    }
}

fn analyze(
    subject: &Subject<'_>,
    types: &super::ResolvedTypes<'_, '_>,
    peer: Option<&dependency::Dependency<'_>>,
    retain: bool,
    fuel: &mut TurnFuel,
) -> Analysis<pool::Outcome> {
    if fuel.remaining() == 0 {
        return Err(super::program::FUEL_ERROR.into());
    }
    let effective = types.get(subject.name).copied();
    let shape = Prepared::shape_for(subject, effective)?;
    let scope = peer.map_or(dependency::Scope::Direct, |p| {
        dependency::Scope::Pinned(p.pinned)
    });
    let prepared = Prepared::load(subject, shape, scope)?;
    let retain = retain
        && at(subject.payload, "/objectType")
            .get("consumption")
            .is_none();
    let terminal_writers: Vec<_> = prepared
        .actions
        .iter()
        .filter(|(_, action)| action.binding.mode == BindingMode::Consume)
        .map(|(id, _)| id.clone())
        .collect();
    if prepared.columns.active()
        || effective.is_some()
        || peer.is_some()
        || !enumerable(&prepared.shape)
        || prepared.actions.values().any(|a| !enumerable(&a.inputs))
    {
        let proven = induction::analyze(subject, &prepared, effective, peer, retain, fuel)
            .map_err(|why| {
                if prepared.columns.active() {
                    why.reason.into()
                } else {
                    why
                }
            })?;
        let target = retain.then(|| {
            prepared.columns.public_target(
                prepared.shape,
                proven.samples,
                proven.binding,
                &prepared.actions,
            )
        });
        return pool::Outcome::for_row(proven.assessment, target, &terminal_writers);
    }
    let Prepared {
        shape,
        laws,
        actions,
        ..
    } = prepared;
    let immutable = dependency::Immutable::from_writers(&shape, &actions);
    let states = rows(&shape)?;
    let mut permitted: BTreeSet<_> = (0..states.len()).collect();
    let empty = Row::new();
    let mut violations = BTreeMap::<usize, Vec<String>>::new();
    for (law, program) in laws {
        for (index, row) in states.iter().enumerate() {
            if !program.test(row, &empty, fuel)? {
                permitted.remove(&index);
                violations.entry(index).or_default().push(law.clone());
            }
        }
    }
    if permitted.is_empty() {
        return Err("no joint state satisfies the row laws".into());
    }
    let mut model = Model {
        shape,
        states,
        permitted,
        violations,
        steps: Vec::new(),
        writers: BTreeMap::new(),
        cases: 0,
    };
    for (id, action) in actions {
        model
            .add(&id, action, fuel)
            .map_err(|why| why.writer(&id))?;
    }
    let mut samples = Vec::new();
    let assessment = repair::assess(
        &model,
        &mut samples,
        if retain { reach::MAX_ROWS } else { 0 },
    )?;
    let target = if samples.is_empty() {
        None
    } else {
        Some(dependency::Target {
            immutable,
            shape: model.shape,
            samples: vec![samples],
            binding: induction::binding(subject)?,
        })
    };
    pool::Outcome::for_row(assessment, target, &terminal_writers)
}

struct Action {
    binding: ResourceBinding,
    needs_peer: bool,
    lifecycle: Option<Rc<lifecycle::Lifecycle>>,
    sampled_day: Option<norn_core::Date>,
    inputs: Shape,
    refusals: Vec<Program>,
    writes: BTreeMap<String, Program>,
}

fn input_shape(action: &Value) -> Result<Shape> {
    let inputs: Shape = action
        .get("inputSchema")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|why| why.to_string())?
        .unwrap_or_default();
    if let Some(key) = inputs
        .keys()
        .find(|k| k.starts_with(norn_ir::v2::ingress::SYSTEM_PREFIX))
    {
        return Err(format!("reserved system input {key}"));
    }
    Ok(inputs)
}

impl Action {
    fn load(
        name: &str,
        shape: &Shape,
        extension: &Value,
        lifecycle: Option<Rc<lifecycle::Lifecycle>>,
        scope: dependency::Scope<'_>,
    ) -> Result<Self> {
        limited(extension, &["action", "refusals"])?;
        let action = at(extension, "/action");
        limited(
            action,
            &[
                "contract",
                "inputSchema",
                "systemParams",
                "slice",
                "writes",
                "linkWrites",
                "preconditions",
                "refusals",
                "access",
                "scope",
                "timezone",
            ],
        )?;
        let bindings: Vec<ResourceBinding> =
            serde_json::from_value(at(action, "/contract/bindings").clone())
                .map_err(|why| why.to_string())?;
        let site = dependency::Site::select(name, action, &bindings, scope)?;
        let binding = site.primary;
        let mut inputs = input_shape(action)?;
        let sampled_day = context::bind(action, &mut inputs)?;
        let refusals = array(at(action, "/preconditions"))
            .iter()
            .map(|guard| {
                limited(guard, &["refusal", "rule"])?;
                site.program(at(guard, "/rule"), &inputs, shape, &CoreType::Bool)
            })
            .collect::<Result<_>>()?;
        let mut writes = BTreeMap::new();
        for write in array(at(action, "/writes")) {
            limited(write, &["binding", "objectType", "property", "rule"])?;
            if site.writes_sibling(write) {
                continue;
            }
            let field = at(write, "/property")
                .as_str()
                .ok_or("unnamed assignment")?;
            if at(write, "/objectType").as_str() != Some(name)
                || at(write, "/binding").as_str() != Some(binding.name.as_str())
                || writes.contains_key(field)
            {
                return Err("unbound or repeated assignment".to_owned());
            }
            let target = shape
                .get(field)
                .ok_or_else(|| format!("unknown assignment target {field}"))?;
            let program = site.program(at(write, "/rule"), &inputs, shape, target)?;
            writes.insert(field.to_owned(), program);
        }
        Ok(Self {
            binding: binding.clone(),
            needs_peer: site.needs_peer(),
            lifecycle,
            sampled_day,
            inputs,
            refusals,
            writes,
        })
    }

    fn result(&self, before: &Row, input: &Row, fuel: &mut TurnFuel) -> Analysis<Option<Row>> {
        for guard in &self.refusals {
            if guard.test(before, input, fuel)? {
                return Ok(None);
            }
        }
        let mut after = before.clone();
        for (name, program) in &self.writes {
            after.insert(name.clone(), program.eval(before, input, fuel)?);
        }
        if self
            .lifecycle
            .as_ref()
            .is_some_and(|lc| !lc.allows(before, &after))
        {
            return Ok(None);
        }
        Ok(Some(after))
    }
}

impl Model {
    fn add(&mut self, id: &str, action: Action, fuel: &mut TurnFuel) -> Analysis<()> {
        let inputs = rows(&action.inputs)?;
        let origins: Vec<Option<usize>> = if action.binding.mode == BindingMode::Produce {
            vec![None]
        } else {
            self.permitted.iter().copied().map(Some).collect()
        };
        self.cases = self
            .cases
            .saturating_add(inputs.len().saturating_mul(origins.len()));
        if self.cases > MAX_CASES {
            return Err(format!("more than {MAX_CASES} joint state/input cases").into());
        }
        let empty = Row::new();
        for origin in origins {
            let before = origin
                .and_then(|index| self.states.get(index))
                .unwrap_or(&empty);
            for input in &inputs {
                if let Some(row) = action.result(before, input, fuel)? {
                    let after = self
                        .states
                        .iter()
                        .position(|candidate| *candidate == row)
                        .ok_or("the proposed write leaves the declared row domain")?;
                    self.steps.push(Step {
                        action: id.to_owned(),
                        before: origin,
                        input: input.clone(),
                        after,
                        consumes: action.binding.mode == BindingMode::Consume,
                    });
                }
            }
        }
        self.writers.insert(
            id.to_owned(),
            Inputs {
                alias: action.binding.name,
                shape: action.inputs,
                writes: action.writes.into_keys().collect(),
            },
        );
        Ok(())
    }
}
