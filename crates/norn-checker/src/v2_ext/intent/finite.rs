use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::program::{Analysis, Program, Result, Row, Shape, enumerable, rows};
use super::{Assessment, Subject, repair};

mod condition;
mod induction;
mod reach;
use crate::v2_ext::{EXT, array, at, trigger};

const MAX_CASES: usize = 4096;
const MAX_RULES: usize = 32;

pub(super) struct Step {
    pub action: String,
    pub before: Option<usize>,
    pub input: Row,
    pub after: usize,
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

fn matches_stored(field: &Value, ty: &CoreType) -> bool {
    let kind = at(field, "/type/kind").as_str();
    let bounds = at(field, "/constraints");
    if *ty == CoreType::Bool {
        return kind == Some("boolean") && bounds.is_null();
    }
    if let CoreType::Int(range) = ty {
        return kind == Some("integer")
            && *bounds == json!({"min":range.lo.to_string(),"max":range.hi.to_string()});
    }
    if let Some((range, unit)) = ty.decimal_parts() {
        return kind == Some("decimal")
            && at(field, "/type/unit") == &json!(unit)
            && at(field, "/type/perUnit").is_null()
            && at(field, "/type/unitSource").is_null()
            && at(field, "/type/currencySource").is_null()
            && at(field, "/type/scale").as_u64() == Some(u64::from(range.scale))
            && *bounds == json!({"min":range.lo,"max":range.hi})
            && at(field, "/type/rounding") == &json!(range.rounding);
    }
    if let CoreType::Enum { values } = ty {
        let options: BTreeSet<_> = array(at(field, "/type/values"))
            .iter()
            .filter_map(|v| at(v, "/value").as_str())
            .collect();
        return kind == Some("enum")
            && bounds.is_null()
            && values.iter().map(String::as_str).eq(options);
    }
    false
}

fn properties(subject: &Subject<'_>) -> Result<Shape> {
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
        ],
    )?;
    limited(
        at(subject.payload, "/objectType"),
        &["name", "properties", "implements", "invariants"],
    )?;
    let fields = at(object, "/properties")
        .as_object()
        .ok_or("missing row properties")?;
    let mut shape = Shape::new();
    for (name, prop) in fields {
        limited(prop, &["type"])?;
        let ty =
            serde_json::from_value(at(prop, "/type").clone()).map_err(|why| why.to_string())?;
        shape.insert(name.clone(), ty);
    }
    let stored = array(at(subject.payload, "/objectType/properties"));
    if shape.is_empty()
        || stored.len() != shape.len()
        || at(object, "/name").as_str() != Some(subject.name)
    {
        return Err("missing or inconsistent row fields".to_owned());
    }
    for field in stored {
        limited(field, &["id", "type", "constraints"])?;
        let key = at(field, "/id").as_str().ok_or("missing property id")?;
        if !shape.get(key).is_some_and(|ty| matches_stored(field, ty)) {
            return Err(format!(
                "{key} needs a matching plain finite Core and stored type"
            ));
        }
    }
    Ok(shape)
}

fn checked_shape(subject: &Subject<'_>) -> Result<Shape> {
    if let Some(reason) = subject.boundaries.first() {
        return Err(reason.clone());
    }
    if subject.writers.is_empty() {
        return Err("no action creates this object".to_owned());
    }
    if subject.laws.is_empty()
        || subject.laws.len() > MAX_RULES
        || subject.writers.len() > MAX_RULES
    {
        return Err(format!("need 1 to {MAX_RULES} laws and writers per object"));
    }
    properties(subject)
}

pub(super) fn analyze(subject: &Subject<'_>, fuel: &mut TurnFuel) -> Analysis<Assessment> {
    if fuel.remaining() == 0 {
        return Err("the project exhausted its finite analysis budget".into());
    }
    let shape = checked_shape(subject)?;
    let mut laws = BTreeMap::new();
    for (law, raw) in &subject.laws {
        let alias = trigger(raw);
        if alias.is_empty() || raw.get("onUnknown").is_some() {
            return Err("expected one closed trigger row".into());
        }
        let program = Program::for_row(
            raw,
            &alias,
            subject.name,
            &Shape::new(),
            &shape,
            &CoreType::Bool,
        )?;
        laws.insert(law.clone(), program);
    }
    let mut actions = BTreeMap::new();
    for (id, writer) in &subject.writers {
        let action = Action::load(subject.name, &shape, writer.extension)
            .map_err(|why| format!("{id}: {why}"))?;
        if action.binding.mode == BindingMode::Produce && action.writes.keys().ne(shape.keys()) {
            return Err(format!(
                "{id}: constructor needs a write for every field of {}",
                subject.name
            )
            .into());
        }
        actions.insert((*id).to_owned(), action);
    }
    if !enumerable(&shape) || actions.values().any(|a| !enumerable(&a.inputs)) {
        return induction::analyze(subject, &shape, &laws, &actions, fuel);
    }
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
    repair::assess(&model).map_err(Into::into)
}

struct Action {
    binding: ResourceBinding,
    inputs: Shape,
    refusals: Vec<Program>,
    writes: BTreeMap<String, Program>,
}

impl Action {
    fn load(name: &str, shape: &Shape, extension: &Value) -> Result<Self> {
        limited(extension, &["action", "refusals"])?;
        let action = at(extension, "/action");
        limited(
            action,
            &[
                "contract",
                "inputSchema",
                "slice",
                "writes",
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
        let [binding] = bindings.as_slice() else {
            return Err("multiple or absent row bindings".to_owned());
        };
        if binding.object_type.0 != name
            || binding.mode == BindingMode::Consume
            || array(at(action, "/slice")).iter().any(|item| {
                at(item, "/key").as_str() != Some("triggerObject")
                    || at(item, "/name").as_str() != Some(binding.name.as_str())
                    || at(item, "/objectType").as_str() != Some(name)
            })
        {
            return Err("need a single direct constructor or update".to_owned());
        }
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
        let load = |entry, expected: &CoreType| {
            Program::for_row(
                at(entry, "/rule"),
                &binding.name,
                name,
                &inputs,
                shape,
                expected,
            )
        };
        let refusals = array(at(action, "/preconditions"))
            .iter()
            .map(|guard| {
                limited(guard, &["refusal", "rule"])?;
                load(guard, &CoreType::Bool)
            })
            .collect::<Result<_>>()?;
        let mut writes = BTreeMap::new();
        for write in array(at(action, "/writes")) {
            limited(write, &["binding", "objectType", "property", "rule"])?;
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
            writes.insert(field.to_owned(), load(write, target)?);
        }
        Ok(Self {
            binding: binding.clone(),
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
