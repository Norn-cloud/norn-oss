use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Lifecycle, PropertyId};
use serde_json::Value as Json;

use crate::v2_ext::{EXT, array, at, decode, payload_json};

const ACTION_KEYS: [&str; 22] = [
    "acceptReceipt",
    "access",
    "authority",
    "commands",
    "confidentialOutcome",
    "contract",
    "countBinding",
    "decisionBasis",
    "distinctFrom",
    "inputSchema",
    "linkWrites",
    "ownedRows",
    "preconditions",
    "refusals",
    "review",
    "scope",
    "slice",
    "systemParams",
    "timers",
    "timezone",
    "transfers",
    "writes",
];
const EXTENSION_KEYS: [&str; 8] = [
    "action",
    "commands",
    "makerChecker",
    "noOverlap",
    "quantityEffects",
    "refusals",
    "timers",
    "unique",
];
const PARENT_ROWS_EFFECT: &str = "mutate_parent_with_rows";

pub(super) struct Write {
    pub(super) alias: String,
    pub(super) property: PropertyId,
    pub(super) rule: RulePayloadV3,
    pub(super) moves_lifecycle: bool,
}

pub(super) struct Action {
    pub(super) id: String,
    pub(super) produced: BTreeSet<String>,
    pub(super) created: Vec<String>,
    pub(super) updated: Vec<String>,
    pub(super) writes: Vec<Write>,
    pub(super) guards: Vec<Option<RulePayloadV3>>,
}

pub(super) struct Writers {
    pub(super) lifecycles: Vec<Lifecycle>,
    pub(super) inherited: Vec<Lifecycle>,
    pub(super) actions: Vec<Action>,
}

fn mentions(value: &Json, name: &str) -> bool {
    if let Json::String(text) = value {
        text == name
    } else if let Json::Array(items) = value {
        items.iter().any(|item| mentions(item, name))
    } else if let Json::Object(fields) = value {
        fields
            .iter()
            .any(|(key, item)| key == name || mentions(item, name))
    } else {
        false
    }
}

const fn passive(kind: &ArtifactKind) -> bool {
    matches!(
        kind,
        ArtifactKind::Relation
            | ArtifactKind::Policy
            | ArtifactKind::Law
            | ArtifactKind::Setting
            | ArtifactKind::Widget
            | ArtifactKind::Labels
            | ArtifactKind::Membership
            | ArtifactKind::DefinedConcept
    )
}

struct Item<'a> {
    local: bool,
    id: &'a str,
    kind: ArtifactKind,
    payload: Json,
}

pub(in super::super) struct Pool<'a>(Vec<Item<'a>>);

impl<'a> Pool<'a> {
    pub(in super::super) fn new(
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
    ) -> Option<Self> {
        let mut seen = BTreeSet::new();
        for artifact in artifacts {
            if !seen.insert(artifact.artifact_id.as_str()) {
                return None;
            }
        }
        let local = artifacts.iter().map(|artifact| (true, artifact));
        let inherited = base
            .iter()
            .filter(|artifact| !seen.contains(artifact.artifact_id.as_str()))
            .map(|artifact| (false, artifact));
        let items = local
            .chain(inherited)
            .map(|(local, artifact)| Item {
                local,
                id: &artifact.artifact_id,
                kind: artifact.kind(),
                payload: payload_json(artifact),
            })
            .collect();
        Some(Self(items))
    }

    pub(super) fn declares(&self, artifact: &str, object: &str) -> bool {
        self.0.iter().any(|item| {
            item.local
                && item.id == artifact
                && at(&item.payload, "/objectType/name").as_str() == Some(object)
        })
    }

    pub(super) fn sibling_laws(
        &self,
        artifact: &str,
        object: &str,
        exclude_id: &str,
    ) -> Vec<RulePayloadV3> {
        let mut out = Vec::new();
        for item in &self.0 {
            if !item.local || item.id != artifact {
                continue;
            }
            for (_, source) in crate::v2_ext::laws(&item.payload) {
                let Ok(rule) = decode(&source) else {
                    continue;
                };
                if rule.rule_id == exclude_id || !rule.params.is_empty() {
                    continue;
                }
                if let [entry] = rule.slice.as_slice()
                    && entry.object_type.as_str() == object
                    && rule.on_unknown.effective() == norn_ir::v2::closure::UnknownPolicy::Refuse
                {
                    out.push(rule);
                }
            }
        }
        out
    }
}

type Types = BTreeMap<String, Vec<Lifecycle>>;

fn types(pool: &Pool<'_>, owner: &str) -> Option<Types> {
    let mut types = Types::new();
    for Item { kind, payload, .. } in &pool.0 {
        if *kind != ArtifactKind::Entity {
            continue;
        }
        let object = at(payload, "/objectType");
        let Some(name) = at(object, "/name").as_str() else {
            continue;
        };
        let parents = at(object, "/extends");
        if mentions(parents, owner) || (name == owner && !parents.is_null()) {
            return None;
        }
        let lifecycles = match object.get("lifecycles") {
            None => Vec::new(),
            Some(declared) => serde_json::from_value(declared.clone()).ok()?,
        };
        if types.insert(name.to_owned(), lifecycles).is_some() {
            return None;
        }
    }
    Some(types)
}

fn names(value: &Json) -> Option<Vec<&str>> {
    if value.is_null() {
        return Some(Vec::new());
    }
    value.as_array()?.iter().map(Json::as_str).collect()
}

fn inherited(pool: &Pool<'_>, owner: &str) -> Option<Vec<Lifecycle>> {
    let entities = || {
        pool.0
            .iter()
            .filter(|item| item.kind == ArtifactKind::Entity)
            .map(|item| &item.payload)
    };
    let object =
        entities().find(|payload| at(payload, "/objectType/name").as_str() == Some(owner))?;
    let mut pending = names(at(object, "/objectType/implements"))?;
    pending.extend(names(at(at(object, EXT), "/object/implements"))?);
    let mut seen = BTreeSet::new();
    let mut lifecycles = Vec::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name) {
            continue;
        }
        let mut declared = entities()
            .map(|payload| at(payload, "/interface"))
            .filter(|interface| at(interface, "/name").as_str() == Some(name));
        let interface = declared.next()?;
        if declared.next().is_some() {
            return None;
        }
        if let Some(own) = interface.get("lifecycles") {
            let own: Vec<Lifecycle> = serde_json::from_value(own.clone()).ok()?;
            lifecycles.extend(own);
        }
        pending.extend(names(at(interface, "/extends"))?);
    }
    Some(lifecycles)
}

impl Writers {
    pub(super) fn collect(pool: &Pool<'_>, owner: &str) -> Option<Self> {
        let mut types = types(pool, owner)?;
        let mut actions = BTreeMap::new();
        for Item {
            local,
            kind,
            payload,
            ..
        } in &pool.0
        {
            if *kind == ArtifactKind::Action {
                for action in Action::read(payload, *local, owner, &types)? {
                    if actions.insert(action.id.clone(), action).is_some() {
                        return None;
                    }
                }
            } else if *kind != ArtifactKind::Entity && !passive(kind) && mentions(payload, owner) {
                return None;
            }
        }
        Some(Self {
            lifecycles: types.remove(owner)?,
            inherited: inherited(pool, owner)?,
            actions: actions.into_values().collect(),
        })
    }
}

impl Action {
    fn read(payload: &Json, local: bool, owner: &str, types: &Types) -> Option<Vec<Self>> {
        if !at(payload, "/synchronousRule").is_null() {
            return None;
        }
        let named = mentions(payload, owner);
        let action = at(at(payload, EXT), "/action");
        if !action.is_object() || !at(payload, "/effectProgram").is_null() {
            return (!named && !mentions(payload, PARENT_ROWS_EFFECT)).then(Vec::new);
        }
        let contract: ActionContractV2 =
            serde_json::from_value(at(action, "/contract").clone()).ok()?;
        let bindings: BTreeMap<&str, (&str, BindingMode)> = contract
            .bindings
            .iter()
            .map(|binding| {
                (
                    binding.name.as_str(),
                    (binding.object_type.as_str(), binding.mode),
                )
            })
            .collect();
        if bindings.len() != contract.bindings.len() {
            return None;
        }
        let mut writes = Vec::new();
        for write in array(at(action, "/writes")) {
            let alias = at(write, "/binding").as_str()?;
            let property = PropertyId(at(write, "/property").as_str()?.to_owned());
            let (ty, _) = bindings.get(alias)?;
            let lifecycles = types.get(*ty)?;
            if write
                .get("objectType")
                .is_some_and(|declared| declared.as_str() != Some(*ty))
            {
                return None;
            }
            writes.push(Write {
                alias: alias.to_owned(),
                moves_lifecycle: lifecycles
                    .iter()
                    .any(|lifecycle| lifecycle.property == property),
                property,
                rule: decode(at(write, "/rule")).ok()?,
            });
        }
        let produced: BTreeSet<String> = bindings
            .iter()
            .filter(|(_, (_, mode))| *mode == BindingMode::Produce)
            .map(|(name, _)| (*name).to_owned())
            .collect();
        let owns = |name: &str| bindings.get(name).is_some_and(|(ty, _)| *ty == owner);
        if bindings
            .values()
            .any(|(ty, mode)| *mode == BindingMode::Produce && !types.contains_key(*ty))
        {
            return None;
        }
        if !named || contract.preflight_only {
            return Some(Vec::new());
        }
        let within = |value: &Json, allowed: &[&str]| {
            value
                .as_object()
                .is_some_and(|fields| fields.keys().all(|key| allowed.contains(&key.as_str())))
        };
        if !local
            || !within(at(payload, EXT), &EXTENSION_KEYS)
            || !within(action, &ACTION_KEYS)
            || mentions(at(action, "/ownedRows"), owner)
            || at(action, "/acceptReceipt/binding")
                .as_str()
                .is_some_and(owns)
        {
            return None;
        }
        let written: BTreeSet<&str> = writes.iter().map(|write| write.alias.as_str()).collect();
        let updated = written
            .into_iter()
            .filter(|name| owns(name) && !produced.contains(*name))
            .map(str::to_owned)
            .collect();
        Some(vec![Self {
            id: contract.action_id.clone(),
            created: produced.iter().filter(|name| owns(name)).cloned().collect(),
            produced,
            updated,
            writes,
            guards: array(at(action, "/preconditions"))
                .iter()
                .map(|guard| decode(at(guard, "/rule")).ok())
                .collect(),
        }])
    }
}
