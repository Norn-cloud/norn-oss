use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::{ArtifactEnvelope, ArtifactKind, JsonValue, ObjectTypeName, RuntimeValue};
use serde::Deserialize;

use super::V2_EXTENSION;
use super::rules::{ActionExt, V2Policy};
use super::values::decode;
use crate::action_commit::types::{ActionCallAttribution, ActionCallRecord, ActionDerivedValue};
use crate::cell_host::{FactKey, JsonObject};

const STATUS: &str = "status";
const OWNED_ROWS: &str = "ownedRows";
const SOURCE_MAPPING: &str = "norn_source_mapping";
const PLAIN_CLAUSES: &[&str] = &["action", "refusals", "unique", "noOverlap", "makerChecker"];
const PLAIN_ACTION: &[&str] = &[
    "contract",
    "inputSchema",
    "slice",
    "writes",
    "preconditions",
    "refusals",
    "access",
    "scope",
    "timezone",
    "systemParams",
    "distinctFrom",
    "confidentialOutcome",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedSources {
    pub rows: BTreeSet<FactKey>,
    pub fields: BTreeSet<(ObjectTypeName, String)>,
    pub types: BTreeSet<ObjectTypeName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedProtection {
    Public,
    Inherited(SavedSources),
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedInputFlow {
    bindings: BTreeMap<String, ObjectTypeName>,
    inputs: BTreeSet<String>,
    filled: BTreeSet<(ObjectTypeName, String)>,
    touched: BTreeSet<ObjectTypeName>,
    traced: bool,
    traced_beside_mapping: bool,
    confidential: Option<BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilledFields {
    pub sources: SavedSources,
    pub confidential: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedInputPolicy {
    policy: V2Policy,
    actions: BTreeMap<String, SavedInputFlow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionWire {
    action_id: String,
    #[serde(default)]
    extensions: BTreeMap<String, JsonValue>,
}

impl SavedInputPolicy {
    pub fn from_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let policy = V2Policy::from_artifacts(artifacts)?;
        let mut names: BTreeMap<&str, BTreeSet<&ObjectTypeName>> = BTreeMap::new();
        for name in policy.objects.keys() {
            names.entry(name.as_str()).or_default().insert(name);
        }
        for ((_, link), target) in &policy.links {
            names.entry(link.as_str()).or_default().insert(target);
        }
        let mut actions = BTreeMap::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Action {
                continue;
            }
            let payload = artifact.payload.to_json_value();
            let mut touched = BTreeSet::new();
            mentioned(&payload, &names, &mut touched);
            let action: ActionWire =
                decode(payload).map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
            let flow = action
                .extensions
                .get(V2_EXTENSION)
                .and_then(traced_flow)
                .unwrap_or_default();
            let flow = SavedInputFlow { touched, ..flow };
            if actions.insert(action.action_id, flow).is_some() {
                return Err(format!("{}: duplicate action", artifact.artifact_id));
            }
        }
        Ok(Self { policy, actions })
    }

    #[must_use]
    pub fn flow(&self, action_id: &str) -> Option<&SavedInputFlow> {
        self.actions.get(action_id)
    }

    #[must_use]
    pub fn has_markings(&self) -> bool {
        self.policy
            .objects
            .values()
            .chain(self.policy.properties.values())
            .any(|ids| !ids.is_empty())
    }

    #[must_use]
    pub fn object_markings(&self, object_type: &str) -> BTreeSet<String> {
        self.policy
            .objects
            .get(&ObjectTypeName(object_type.to_owned()))
            .into_iter()
            .flatten()
            .map(|id| id.as_str().to_owned())
            .collect()
    }

    #[must_use]
    pub fn property_markings(&self, object_type: &str) -> BTreeMap<String, BTreeSet<String>> {
        self.policy
            .properties
            .iter()
            .filter(|((ty, _), _)| ty.as_str() == object_type)
            .map(|((_, property), ids)| {
                let ids = ids.iter().map(|id| id.as_str().to_owned()).collect();
                (property.clone(), ids)
            })
            .collect()
    }
}

fn mentioned<'a>(
    value: &JsonValue,
    names: &BTreeMap<&str, BTreeSet<&'a ObjectTypeName>>,
    out: &mut BTreeSet<ObjectTypeName>,
) {
    match value {
        JsonValue::String(text) => {
            out.extend(
                names
                    .get(text.as_str())
                    .into_iter()
                    .flatten()
                    .map(|&name| name.clone()),
            );
        }
        JsonValue::Array(items) => {
            for item in items {
                mentioned(item, names, out);
            }
        }
        JsonValue::Object(fields) => {
            for field in fields.values() {
                mentioned(field, names, out);
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => {}
    }
}

fn names_input(value: &JsonValue, name: &str) -> bool {
    match value {
        JsonValue::String(text) => text == name,
        JsonValue::Array(items) => items.iter().any(|item| names_input(item, name)),
        JsonValue::Object(fields) => fields
            .iter()
            .any(|(key, field)| key == name || names_input(field, name)),
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => false,
    }
}

fn traced_flow(raw: &JsonValue) -> Option<SavedInputFlow> {
    let clauses = raw.as_object()?;
    let action = clauses.get("action")?.as_object()?;
    let ext: ActionExt = decode(raw.clone()).ok()?;
    let decl = &ext.action;
    let bindings: BTreeMap<_, _> = decl
        .contract
        .bindings
        .iter()
        .map(|binding| (binding.name.clone(), binding.object_type.clone()))
        .collect();
    let inputs: BTreeSet<_> = decl.input_schema.keys().cloned().collect();
    let mut placed = BTreeSet::new();
    let mut filled = BTreeSet::new();
    for write in &decl.writes {
        let copied = copied_inputs(&write.rule.program);
        if copied.is_empty() {
            continue;
        }
        let target = bindings.get(&write.binding)?;
        filled.insert((target.clone(), write.property.as_str().to_owned()));
        placed.extend(copied);
    }
    let plain = clauses
        .keys()
        .all(|key| PLAIN_CLAUSES.contains(&key.as_str()))
        && action
            .keys()
            .all(|key| PLAIN_ACTION.contains(&key.as_str()));
    let traced = if inputs.is_empty() {
        !action.contains_key(OWNED_ROWS)
    } else {
        plain && inputs.is_subset(&placed)
    };
    let mapping_is_unused = !clauses
        .iter()
        .filter(|(clause, _)| clause.as_str() != "action")
        .chain(
            action
                .iter()
                .filter(|(member, _)| member.as_str() != "inputSchema"),
        )
        .any(|(_, value)| names_input(value, SOURCE_MAPPING));
    let traced_beside_mapping = traced
        || (plain
            && mapping_is_unused
            && inputs
                .iter()
                .all(|name| name == SOURCE_MAPPING || placed.contains(name)));
    let confidential = decl
        .confidential_outcome
        .iter()
        .flatten()
        .map(|id| id.as_str().to_owned())
        .collect();
    Some(SavedInputFlow {
        bindings,
        inputs,
        filled,
        touched: BTreeSet::new(),
        traced,
        traced_beside_mapping,
        confidential: Some(confidential),
    })
}

fn copied_inputs(program: &CoreProgram) -> BTreeSet<String> {
    let ops: BTreeMap<ValueId, &Op> = program
        .body
        .lets
        .iter()
        .map(|binding| (binding.id, &binding.op))
        .collect();
    let mut names = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut pending = vec![program.body.result];
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(&op) = ops.get(&id) else {
            continue;
        };
        if let Op::Param { param } = op {
            names.extend(program.params.get(*param).map(|input| input.name.clone()));
        } else if let Op::Unwrap { value }
        | Op::Declassify { value, .. }
        | Op::Endorse { value, .. }
        | Op::Un {
            fun: UnOp::Trim,
            arg: value,
        } = op
        {
            pending.push(*value);
        } else if let Op::Record { fields } = op {
            pending.extend(fields.values().copied());
        } else if let Op::List { items } = op {
            pending.extend(items.iter().copied());
        }
    }
    names
}

impl SavedInputFlow {
    #[must_use]
    pub fn filled_fields(&self, call: &ActionCallRecord) -> Option<FilledFields> {
        let confidential = self.confidential.clone()?;
        let input = call.input.get("input")?.as_object()?;
        let mut sources = SavedSources {
            fields: self.filled.clone(),
            ..SavedSources::default()
        };
        if !self.traced_beside_mapping || !input.keys().all(|name| self.inputs.contains(name)) {
            if self.touched.is_empty() {
                return None;
            }
            sources.types.clone_from(&self.touched);
        }
        Some(FilledFields {
            sources,
            confidential,
        })
    }

    fn input(&self, object: &FactKey, input: &JsonObject) -> SavedProtection {
        let mut fields = input.clone();
        let Some(mut sources) = self.identities(object, fields.remove("ids").as_ref()) else {
            return SavedProtection::Unknown;
        };
        if fields.len() == 1
            && let Some(RuntimeValue::Object(nested)) = fields.get("input")
        {
            fields = nested.clone();
        }
        if fields.is_empty() {
            return SavedProtection::Inherited(sources);
        }
        sources.fields.clone_from(&self.filled);
        if !self.traced || !fields.keys().all(|name| self.inputs.contains(name)) {
            if self.touched.is_empty() {
                return SavedProtection::Unknown;
            }
            sources.types.clone_from(&self.touched);
        }
        SavedProtection::Inherited(sources)
    }

    fn identities(&self, object: &FactKey, ids: Option<&RuntimeValue>) -> Option<SavedSources> {
        let mut rows = BTreeSet::from([object.clone()]);
        if let Some(ids) = ids {
            for (name, id) in ids.as_object()? {
                rows.insert(FactKey::new(
                    self.bindings.get(name)?.as_str(),
                    id.as_str()?,
                ));
            }
        }
        Some(SavedSources {
            rows,
            ..SavedSources::default()
        })
    }

    fn derived(&self, object: &FactKey, values: &[ActionDerivedValue]) -> SavedProtection {
        let fields = values
            .iter()
            .map(|derived| {
                let (binding, property) = derived.field.trim_start_matches('/').split_once('/')?;
                Some((self.bindings.get(binding)?.clone(), property.to_owned()))
            })
            .collect::<Option<BTreeSet<_>>>();
        fields.map_or(SavedProtection::Unknown, |fields| {
            SavedProtection::Inherited(SavedSources {
                rows: BTreeSet::from([object.clone()]),
                fields,
                types: BTreeSet::new(),
            })
        })
    }
}

pub(super) const fn public<T: ?Sized>(_: &T) -> SavedProtection {
    SavedProtection::Public
}

fn unless_empty(empty: bool, protection: impl FnOnce() -> SavedProtection) -> SavedProtection {
    if empty {
        SavedProtection::Public
    } else {
        protection()
    }
}

#[must_use]
pub fn saved_call_protections(
    record: &ActionCallRecord,
    flow: Option<&SavedInputFlow>,
) -> BTreeMap<&'static str, SavedProtection> {
    let ActionCallRecord {
        action_id,
        attribution:
            ActionCallAttribution {
                artifact,
                effect_kind,
                rule_binding,
            },
        object,
        input,
        effective_input,
        derived_values,
        precondition_outcomes,
        parameter_pins,
        actor,
        turn,
        transition,
        from,
        to,
        row_operations,
        trace,
        principal_inputs,
        claim_binding,
    } = record;
    let known = |protection: &dyn Fn(&SavedInputFlow) -> SavedProtection| {
        flow.map_or(SavedProtection::Unknown, protection)
    };
    let saved = |input: &JsonObject| known(&|flow| flow.input(object, input));
    let status = || {
        known(&|_flow| {
            SavedProtection::Inherited(SavedSources {
                rows: BTreeSet::from([object.clone()]),
                fields: BTreeSet::from([(object.object_type.clone(), STATUS.to_owned())]),
                types: BTreeSet::new(),
            })
        })
    };
    let identity = known(&|_flow| {
        SavedProtection::Inherited(SavedSources {
            rows: BTreeSet::from([object.clone()]),
            ..SavedSources::default()
        })
    });
    let untraced = || SavedProtection::Unknown;
    BTreeMap::from([
        ("actionId", public(action_id)),
        ("actionArtifactId", public(artifact)),
        ("actionVersion", public(artifact)),
        ("effectKind", public(effect_kind)),
        ("ruleBinding", public(rule_binding)),
        ("object", identity),
        ("input", saved(input)),
        (
            "effectiveInput",
            effective_input
                .as_ref()
                .map_or(SavedProtection::Public, saved),
        ),
        (
            "derivedValues",
            unless_empty(derived_values.is_empty(), || {
                known(&|flow| flow.derived(object, derived_values))
            }),
        ),
        (
            "preconditionOutcomes",
            unless_empty(precondition_outcomes.is_empty(), untraced),
        ),
        (
            "parameterPins",
            unless_empty(parameter_pins.is_empty(), untraced),
        ),
        ("actor", public(actor)),
        ("turn", public(turn)),
        ("transition", public(transition)),
        ("from", unless_empty(from.is_empty(), status)),
        ("to", unless_empty(to.is_empty(), status)),
        (
            "rowOperations",
            unless_empty(row_operations.is_empty(), untraced),
        ),
        ("trace", public(trace)),
        (
            "principalInputs",
            unless_empty(principal_inputs.is_none(), untraced),
        ),
        (
            "claimDeltaDigest",
            unless_empty(claim_binding.digest().is_none(), || saved(input)),
        ),
    ])
}
