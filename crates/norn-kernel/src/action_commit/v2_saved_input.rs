use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::v2::core::{Block, CoreProgram, Op, RulePayloadV3, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::{ArtifactEnvelope, ArtifactKind, JsonValue, ObjectTypeName, RuntimeValue, SliceKey};
use serde::Deserialize;

use super::V2_EXTENSION;
use super::rules::{ActionDecl, ActionExt, V2Policy};
use super::values::decode;
use crate::action_commit::types::{ActionCallAttribution, ActionCallRecord, ActionDerivedValue};
use crate::cell_host::{FactKey, JsonObject};

const STATUS: &str = "status";
const OWNED_ROWS: &str = "ownedRows";
const COMMANDS: &str = "commands";
const COMMAND_MEMBERS: &[&str] = &["connector", "operation", "doctype", "name", "fields"];
const QUANTITY_EFFECTS: &str = "quantityEffects";
const QUANTITY_MEMBERS: &[&str] = &["binding", "ledger", "property"];
const SOURCE_MAPPING: &str = "norn_source_mapping";
const PLAIN_CLAUSES: &[&str] = &[
    "action",
    "refusals",
    "unique",
    "noOverlap",
    "derivedAggregates",
    "reversal",
    "makerChecker",
    "proseEdit",
];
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
    "reverses",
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
    combined: Option<Combined>,
    confidential: Option<BTreeSet<String>>,
    closes_outcome: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Combined {
    fields: BTreeSet<(ObjectTypeName, String)>,
    bindings: BTreeSet<String>,
}

#[derive(Default)]
struct Mentions<'p> {
    inputs: BTreeSet<&'p str>,
    reads: BTreeSet<(&'p str, &'p str)>,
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
            let extension = action.extensions.get(V2_EXTENSION);
            let raw_outcome = extension.and_then(|extension| {
                let action = extension.as_object()?.get("action")?.as_object()?;
                action.get("confidentialOutcome")
            });
            let closes_outcome = !matches!(
                norn_ir::v2::label::ConfidentialOutcome::parse_json_value(raw_outcome),
                norn_ir::v2::label::ConfidentialOutcomeParse::Absent
            );
            let flow = extension.and_then(traced_flow).unwrap_or_default();
            let flow = SavedInputFlow {
                touched,
                closes_outcome,
                ..flow
            };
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
    pub fn closes_outcome(&self, action_id: &str) -> bool {
        self.actions
            .get(action_id)
            .is_none_or(|flow| flow.closes_outcome)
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

fn mentioned(
    value: &JsonValue,
    names: &BTreeMap<&str, BTreeSet<&ObjectTypeName>>,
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
    let combined = combined_fields(clauses, action, decl, &bindings, &placed);
    let confidential = decl
        .confidential_outcome
        .iter()
        .flat_map(norn_ir::v2::label::ConfidentialOutcome::markings)
        .map(|id| id.as_str().to_owned())
        .collect();
    Some(SavedInputFlow {
        bindings,
        inputs,
        filled,
        touched: BTreeSet::new(),
        traced,
        traced_beside_mapping,
        combined,
        confidential: Some(confidential),
        closes_outcome: false,
    })
}

fn only_members(value: &JsonValue, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|members| members.keys().all(|key| allowed.contains(&key.as_str())))
}

fn combined_fields(
    clauses: &BTreeMap<String, JsonValue>,
    action: &BTreeMap<String, JsonValue>,
    decl: &ActionDecl,
    bindings: &BTreeMap<String, ObjectTypeName>,
    placed: &BTreeSet<String>,
) -> Option<Combined> {
    let known = clauses
        .keys()
        .all(|key| key == QUANTITY_EFFECTS || PLAIN_CLAUSES.contains(&key.as_str()))
        && action
            .keys()
            .all(|key| key == COMMANDS || PLAIN_ACTION.contains(&key.as_str()));
    let commands = action
        .get(COMMANDS)
        .map_or(Some(&[][..]), JsonValue::as_array)?;
    let quantities = clauses
        .get(QUANTITY_EFFECTS)
        .map_or(Some(&[][..]), JsonValue::as_array)?;
    let written = |quantity: &JsonValue| {
        let text = |name: &str| quantity.as_object()?.get(name)?.as_str();
        decl.writes.iter().any(|write| {
            text("binding") == Some(write.binding.as_str())
                && text("property") == Some(write.property.as_str())
        })
    };
    if !known
        || !commands
            .iter()
            .all(|command| only_members(command, COMMAND_MEMBERS))
        || !quantities
            .iter()
            .all(|quantity| only_members(quantity, QUANTITY_MEMBERS) && written(quantity))
    {
        return None;
    }
    let mut found = Combined::default();
    let mut covered = placed.clone();
    let writes = decl
        .writes
        .iter()
        .map(|write| (&write.rule, Some((&write.binding, write.property.as_str()))));
    let guards = decl
        .preconditions
        .iter()
        .flat_map(|guard| std::iter::once(&guard.rule).chain(guard.payload.values()))
        .map(|rule| (rule, None));
    for (rule, target) in writes.chain(guards) {
        let mut mentions = Mentions::default();
        let simple = mentions.block(&rule.program, &rule.program.body);
        let used: BTreeSet<&str> = mentions
            .inputs
            .iter()
            .copied()
            .filter(|name| decl.input_schema.contains_key(*name))
            .collect();
        if !simple {
            return None;
        }
        if used.is_empty() {
            continue;
        }
        for &(alias, property) in &mentions.reads {
            let object_type = bindings.get(alias)?;
            if !reads_binding(rule, alias, object_type) {
                return None;
            }
            found.bindings.insert(alias.to_owned());
            found
                .fields
                .insert((object_type.clone(), property.to_owned()));
        }
        if let Some((binding, property)) = target {
            let object_type = bindings.get(binding)?.clone();
            found.fields.insert((object_type, property.to_owned()));
        }
        if target.is_some() || !mentions.reads.is_empty() {
            covered.extend(used.into_iter().map(str::to_owned));
        }
    }
    decl.input_schema
        .keys()
        .all(|name| covered.contains(name))
        .then_some(found)
}

fn reads_binding(rule: &RulePayloadV3, alias: &str, object_type: &ObjectTypeName) -> bool {
    let mut declared = rule.slice.iter().filter(|slice| slice.name == alias);
    declared.next().is_some_and(|slice| {
        matches!(slice.key, SliceKey::TriggerObject) && slice.object_type == *object_type
    }) && declared.next().is_none()
}

impl<'p> Mentions<'p> {
    fn block(&mut self, program: &'p CoreProgram, block: &'p Block) -> bool {
        block
            .lets
            .iter()
            .all(|binding| self.op(program, &binding.op))
    }

    fn op(&mut self, program: &'p CoreProgram, op: &'p Op) -> bool {
        if let Op::Param { param } = op {
            return program.params.get(*param).is_some_and(|input| {
                self.inputs.insert(input.name.as_str());
                true
            });
        }
        if let Op::Read { path } = op {
            self.reads
                .insert((path.alias.as_str(), path.property.as_str()));
            return path.hops.is_empty();
        }
        if let Op::If {
            then, otherwise, ..
        } = op
        {
            return self.block(program, then) && self.block(program, otherwise);
        }
        matches!(
            op,
            Op::Const { .. } | Op::Un { .. } | Op::Bin { .. } | Op::Unwrap { .. }
        )
    }
}

fn copied_inputs(program: &CoreProgram) -> BTreeSet<String> {
    let ops: BTreeMap<ValueId, &Op> = program
        .body
        .lets
        .iter()
        .map(|binding| (binding.id, &binding.op))
        .keyed();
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
        let ids = fields.remove("ids");
        let Some(mut sources) = self.identities(object, ids.as_ref()) else {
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
        let declared = fields.keys().all(|name| self.inputs.contains(name));
        if self.traced && declared {
            return SavedProtection::Inherited(sources);
        }
        if declared && let Some(combined) = self.combined_in(object, ids.as_ref()) {
            sources.fields.extend(combined.fields.iter().cloned());
            return SavedProtection::Inherited(sources);
        }
        if self.touched.is_empty() {
            return SavedProtection::Unknown;
        }
        sources.types.clone_from(&self.touched);
        SavedProtection::Inherited(sources)
    }

    fn combined_in(&self, object: &FactKey, ids: Option<&RuntimeValue>) -> Option<&Combined> {
        let ids = ids.and_then(RuntimeValue::as_object);
        let only = self.bindings.len() == 1
            && self
                .bindings
                .values()
                .all(|object_type| *object_type == object.object_type);
        self.combined.as_ref().filter(|combined| {
            only || combined
                .bindings
                .iter()
                .all(|name| ids.is_some_and(|ids| ids.contains_key(name)))
        })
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
