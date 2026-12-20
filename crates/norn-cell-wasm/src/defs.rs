use std::collections::BTreeMap;
use std::fmt;

use norn_checker::ifc::v2::admission::{ActionFlows, ProgramFacts};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::summary::{DeclassifyGuard, WriteTarget};
use norn_core::CoreEnv;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::{IfcSummary, LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{MarkingId, MarkingIr, ObjectTypeName, SliceDeclaration};
use norn_kernel::RefusalCategory;
use serde::Deserialize;
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};

use crate::authz::AuthzKeys;

pub use norn_core::fuel::V2_RULE_FUEL as FUEL_BUDGET;

crate::string_error!(DefsError);

fn error(context: &str, detail: impl fmt::Display) -> DefsError {
    DefsError(format!("{context}: {detail}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Wire {
    authoring: Authoring,
    markings: Vec<MarkingIr>,
    #[serde(default)]
    declassify: DeclassifyWire,
    authz: AuthzKeys,
    scope: BTreeMap<String, String>,
    checker_receipt: String,
}

#[derive(Deserialize)]
struct Authoring {
    definitions: Vec<DefinitionWire>,
}

enum DefinitionWire {
    Object(ObjectWire),
    Refusal(RefusalDef),
    Action(Box<ActionDef>),
    Other,
}

impl DefinitionWire {
    fn from_kind_str<E: de::Error>(kind: &str, raw: &str) -> Result<Self, E> {
        match kind {
            "object" => serde_json::from_str(raw).map(Self::Object),
            "refusal" => serde_json::from_str(raw).map(Self::Refusal),
            "action" => serde_json::from_str(raw).map(|a| Self::Action(Box::new(a))),
            _ => return Ok(Self::Other),
        }
        .map_err(E::custom)
    }
}

impl<'de> Deserialize<'de> for DefinitionWire {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DefVisitor;
        impl<'de> Visitor<'de> for DefVisitor {
            type Value = DefinitionWire;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a definition envelope with kind and payload")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut kind: Option<String> = None;
                let mut decoded: Option<DefinitionWire> = None;
                let mut deferred: Option<serde_json::Value> = None;
                while let Some(field) = map.next_key::<String>()? {
                    match field.as_str() {
                        "kind" => {
                            if kind.is_some() {
                                return Err(de::Error::duplicate_field("kind"));
                            }
                            kind = Some(map.next_value()?);
                        }
                        "payload" => {
                            if decoded.is_some() || deferred.is_some() {
                                return Err(de::Error::duplicate_field("payload"));
                            }
                            match kind.as_deref() {
                                Some("object") => {
                                    decoded = Some(DefinitionWire::Object(map.next_value()?));
                                }
                                Some("refusal") => {
                                    decoded = Some(DefinitionWire::Refusal(map.next_value()?));
                                }
                                Some("action") => {
                                    decoded =
                                        Some(DefinitionWire::Action(Box::new(map.next_value()?)));
                                }
                                Some(_) => {
                                    let _: IgnoredAny = map.next_value()?;
                                    decoded = Some(DefinitionWire::Other);
                                }
                                None => deferred = Some(map.next_value()?),
                            }
                        }
                        _ => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                if let Some(item) = decoded {
                    return Ok(item);
                }
                let kind = kind.ok_or_else(|| de::Error::missing_field("kind"))?;
                let payload = deferred.ok_or_else(|| de::Error::missing_field("payload"))?;
                let raw = serde_json::to_string(&payload).map_err(de::Error::custom)?;
                DefinitionWire::from_kind_str(&kind, &raw)
            }
        }
        deserializer.deserialize_map(DefVisitor)
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeclassifyWire {
    ledger_category: Option<String>,
    #[serde(default)]
    rules: BTreeMap<String, Vec<MarkingId>>,
    #[serde(default)]
    grants: BTreeMap<String, BTreeMap<String, Vec<MarkingId>>>,
    #[serde(default)]
    endorse_granted: bool,
}

fn count_map<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    struct MapLen;
    impl<'de> Visitor<'de> for MapLen {
        type Value = usize;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut count = 0_usize;
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
                count = count.saturating_add(1);
            }
            Ok(count)
        }
    }
    deserializer.deserialize_map(MapLen)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionDef {
    pub contract: ActionContractV2,
    #[serde(default)]
    pub input_schema: BTreeMap<String, CoreType>,
    #[serde(default)]
    pub slice: Vec<SliceDeclaration>,
    #[serde(default)]
    pub writes: Vec<WriteDef>,
    #[serde(default)]
    pub preconditions: Vec<GuardDef>,
    #[serde(default)]
    pub refusals: Vec<String>,
    pub access: String,
    pub scope: Vec<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    owned_rows: Vec<IgnoredAny>,
    #[serde(default)]
    timers: Vec<IgnoredAny>,
    #[serde(default)]
    commands: Vec<IgnoredAny>,
    #[serde(default)]
    transfers: Vec<IgnoredAny>,
    #[serde(default)]
    accept_receipt: Option<IgnoredAny>,
    #[serde(default)]
    link_writes: Vec<IgnoredAny>,
    #[serde(default, deserialize_with = "count_map")]
    system_params: usize,
    #[serde(default)]
    confidential_outcome: Option<Vec<IgnoredAny>>,
    #[serde(default)]
    review: Option<norn_ir::v2::review::ReviewMapping>,
    #[serde(default)]
    decision_basis: Option<norn_ir::v2::decision::DecisionBasis>,
    #[serde(default)]
    count_binding: Option<norn_ir::v2::decision::CountBinding>,
}

impl ActionDef {
    #[must_use]
    pub fn unsupported_wasm_clause(&self) -> Option<&'static str> {
        [
            (self.count_binding.is_some(), "countBinding"),
            (self.decision_basis.is_some(), "decisionBasis"),
            (self.review.is_some(), "review"),
            (!self.owned_rows.is_empty(), "ownedRows"),
            (!self.timers.is_empty(), "timers"),
            (!self.commands.is_empty(), "commands"),
            (!self.transfers.is_empty(), "transfers"),
            (self.accept_receipt.is_some(), "acceptReceipt"),
            (!self.link_writes.is_empty(), "linkWrites"),
            (self.system_params > 0, "systemParams"),
            (self.confidential_outcome.is_some(), "confidentialOutcome"),
        ]
        .into_iter()
        .find_map(|(used, name)| used.then_some(name))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteDef {
    pub binding: String,
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    pub rule: RulePayloadV3,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuardDef {
    pub refusal: String,
    pub rule: RulePayloadV3,
    #[serde(default)]
    pub payload: BTreeMap<String, RulePayloadV3>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefusalDef {
    pub code: String,
    pub category: RefusalCategory,
    #[serde(
        default,
        deserialize_with = "norn_ir::v2::refusal::deserialize_optional_refusal_message"
    )]
    pub message: Option<String>,
    #[serde(default)]
    pub payload: BTreeMap<String, CoreType>,
}

#[derive(Deserialize)]
struct ObjectWire {
    name: ObjectTypeName,
    #[serde(default)]
    extends: Option<ObjectTypeName>,
    properties: BTreeMap<String, PropertyWire>,
}

#[derive(Deserialize)]
struct PropertyWire {
    #[serde(default)]
    named: Option<norn_ir::PropertyTypeName>,
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default, rename = "type")]
    ty: Option<MaybeCoreType>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MaybeCoreType {
    Core(CoreType),
    Other(IgnoredAny),
}

pub struct Rule {
    pub id: String,
    pub output: CoreType,
    pub facts: ProgramFacts,
}

pub struct Guard {
    pub refusal: String,
    pub rule: Rule,
    pub payload: Vec<(String, Rule)>,
}

pub struct Action {
    pub def: ActionDef,
    pub writes: Vec<(usize, Rule)>,
    pub guards: Vec<Guard>,
    pub summary: IfcSummary,
    pub sinks: BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
}

impl Action {
    pub fn binding_type(&self, name: &str) -> Option<&ObjectTypeName> {
        self.def
            .contract
            .bindings
            .iter()
            .find(|binding| binding.name == name)
            .map(|binding| &binding.object_type)
    }

    pub fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.writes
            .iter()
            .map(|(_, rule)| rule)
            .chain(self.guards.iter().flat_map(|guard| {
                std::iter::once(&guard.rule).chain(guard.payload.iter().map(|(_, rule)| rule))
            }))
    }

    pub fn trigger(&self) -> Option<&str> {
        let bindings = &self.def.contract.bindings;
        bindings
            .iter()
            .find(|binding| binding.mode != BindingMode::Produce)
            .or_else(|| bindings.first())
            .map(|binding| binding.name.as_str())
    }
}

pub struct Definitions {
    pub actions: BTreeMap<String, Action>,
    pub refusals: BTreeMap<String, RefusalDef>,
    pub properties: BTreeMap<(ObjectTypeName, String), Vec<MarkingId>>,
    pub types: BTreeMap<(ObjectTypeName, String), CoreType>,
    pub(crate) object_parents: BTreeMap<ObjectTypeName, ObjectTypeName>,
    pub(crate) core_references:
        BTreeMap<ObjectTypeName, BTreeMap<String, norn_ir::PropertyTypeName>>,
    pub catalog: LabelCatalog,
    pub declassify: BTreeMap<String, LabelSet>,
    declassify_grants: BTreeMap<String, BTreeMap<String, Vec<MarkingId>>>,
    pub endorse_granted: bool,
    pub authz: AuthzKeys,
    pub scope: BTreeMap<String, String>,
    pub checker_receipt: String,
}

impl Definitions {
    pub(crate) fn release_authority(
        &self,
        action: &str,
        roles: &[String],
    ) -> Result<LabelSet, DefsError> {
        let Some(grants) = self.declassify_grants.get(action) else {
            return Ok(LabelSet::default());
        };
        let ids = roles.iter().filter_map(|role| grants.get(role)).flatten();
        self.catalog
            .label(ids)
            .map_err(|e| error("declassify grant", format!("{e:?}")))
    }

    pub fn from_json(text: &str) -> Result<Self, DefsError> {
        let wire: Wire = serde_json::from_str(text).map_err(|e| error("definitions", e))?;
        let catalog = LabelCatalog::new(&wire.markings);
        let label = |ids: &[MarkingId]| {
            catalog
                .label(ids)
                .map_err(|e| error("marking", format!("{e:?}")))
        };
        let mut properties = BTreeMap::new();
        let mut types = BTreeMap::new();
        let mut object_parents = BTreeMap::new();
        let mut core_references = BTreeMap::<_, BTreeMap<_, _>>::new();
        let mut refusals = BTreeMap::new();
        let mut decls = Vec::new();
        for definition in wire.authoring.definitions {
            match definition {
                DefinitionWire::Object(object) => {
                    if let Some(parent) = object.extends {
                        object_parents.insert(object.name.clone(), parent);
                    }
                    let references = core_references.entry(object.name.clone()).or_default();
                    for (name, property) in object.properties {
                        if let Some(reference) = property.named {
                            references.insert(name.clone(), reference);
                        }
                        let key = (object.name.clone(), name);
                        if let Some(MaybeCoreType::Core(ty)) = property.ty {
                            types.insert(key.clone(), ty);
                        }
                        properties.insert(key, property.markings);
                    }
                }
                DefinitionWire::Refusal(refusal) => {
                    if refusals
                        .get(&refusal.code)
                        .is_some_and(|existing| existing != &refusal)
                    {
                        return Err(error(
                            "refusal",
                            format!("conflicting declarations for {}", refusal.code),
                        ));
                    }
                    refusals.insert(refusal.code.clone(), refusal);
                }
                DefinitionWire::Action(action) => decls.push(*action),
                DefinitionWire::Other => {}
            }
        }
        let mut declassify = BTreeMap::new();
        for (rule, ids) in &wire.declassify.rules {
            declassify.insert(rule.clone(), label(ids)?);
        }
        if !wire.scope.contains_key("org") {
            return Err(error("scope", "org is required"));
        }
        let mut defs = Self {
            actions: BTreeMap::new(),
            refusals,
            properties,
            types,
            object_parents,
            core_references,
            catalog,
            declassify,
            declassify_grants: wire.declassify.grants,
            endorse_granted: wire.declassify.endorse_granted,
            authz: wire.authz,
            scope: wire.scope,
            checker_receipt: wire.checker_receipt,
        };
        for def in decls {
            let action = defs.admit(def, wire.declassify.ledger_category.as_deref())?;
            defs.actions
                .insert(action.def.contract.action_id.clone(), action);
        }
        Ok(defs)
    }

    #[must_use]
    pub fn canonical_type(&self, object_type: &ObjectTypeName) -> ObjectTypeName {
        let mut current = object_type;
        let mut steps = 0_usize;
        while let Some(parent) = self.object_parents.get(current) {
            if steps >= self.object_parents.len() {
                break;
            }
            current = parent;
            steps = steps.saturating_add(1);
        }
        current.clone()
    }

    #[must_use]
    pub fn label(&self, object_type: &ObjectTypeName, property: &str) -> LabelSet {
        self.properties
            .get(&(object_type.clone(), property.to_owned()))
            .and_then(|ids| self.catalog.label(ids).ok())
            .unwrap_or_default()
    }

    fn admit(&self, def: ActionDef, ledger: Option<&str>) -> Result<Action, DefsError> {
        let aliases: BTreeMap<String, ReadSource> = def
            .contract
            .bindings
            .iter()
            .filter(|binding| binding.mode != BindingMode::Produce)
            .map(|binding| (binding.name.clone(), ReadSource::Snapshot))
            .collect();
        let env = CoreEnv {
            aliases,
            budget: FUEL_BUDGET,
        };
        let rule = |payload: &RulePayloadV3| -> Result<Rule, DefsError> {
            let facts =
                ProgramFacts::admit_rule(payload, &env).map_err(|e| error(&payload.rule_id, e))?;
            Ok(Rule {
                id: payload.rule_id.clone(),
                output: payload.output.clone(),
                facts,
            })
        };
        let writes = def
            .writes
            .iter()
            .enumerate()
            .map(|(index, write)| Ok((index, rule(&write.rule)?)))
            .collect::<Result<Vec<_>, DefsError>>()?;
        let guards = def
            .preconditions
            .iter()
            .map(|guard| {
                let payload = guard
                    .payload
                    .iter()
                    .map(|(name, payload)| Ok((name.clone(), rule(payload)?)))
                    .collect::<Result<_, DefsError>>()?;
                Ok(Guard {
                    refusal: guard.refusal.clone(),
                    rule: rule(&guard.rule)?,
                    payload,
                })
            })
            .collect::<Result<Vec<_>, DefsError>>()?;
        let sinks = def
            .writes
            .iter()
            .map(|write| {
                (
                    (write.object_type.clone(), write.property.clone()),
                    self.label(&write.object_type, write.property.as_str()),
                )
            })
            .collect();
        let mut action = Action {
            def,
            writes,
            guards,
            sinks,
            summary: empty_summary(),
        };
        action.summary = self.summarize(&action, ledger);
        Ok(action)
    }

    fn summarize(&self, action: &Action, ledger: Option<&str>) -> IfcSummary {
        let audit = DeclassifyGuard {
            ledger_category: ledger,
            access_policy: Some(action.def.access.as_str()),
            scope_required: &action.def.scope,
            rules: &self.declassify,
            endorse_granted: self.endorse_granted,
        };
        let mut parts = Vec::new();
        for (index, rule) in &action.writes {
            let target = action.def.writes.get(*index).map(|write| WriteTarget {
                object_type: write.object_type.clone(),
                property: write.property.clone(),
                value: rule.facts.admitted().program().body.result,
                sink: self.label(&write.object_type, write.property.as_str()),
            });
            parts.push(self.summary_of(action, rule, target.as_slice(), false, audit));
        }
        for guard_def in &action.guards {
            parts.push(self.summary_of(action, &guard_def.rule, &[], true, audit));
            for (_, rule) in &guard_def.payload {
                parts.push(self.summary_of(action, rule, &[], true, audit));
            }
        }
        join(parts)
    }

    fn summary_of(
        &self,
        action: &Action,
        rule: &Rule,
        writes: &[WriteTarget],
        precondition: bool,
        audit: DeclassifyGuard<'_>,
    ) -> IfcSummary {
        let schema: BTreeMap<ReadPath, LabelSet> = rule
            .facts
            .admitted()
            .read_types()
            .keys()
            .filter_map(|path| {
                action.binding_type(&path.alias).map(|object_type| {
                    (
                        path.clone(),
                        self.label(object_type, path.property.as_str()),
                    )
                })
            })
            .collect();
        let result = [rule.facts.admitted().program().body.result];
        let preconditions: &[ValueId] = if precondition { &result } else { &[] };
        let flows = ActionFlows {
            preconditions,
            identity: &[],
            writes,
            governing: &[],
            declassify: audit,
            schema: &schema,
        };
        rule.facts.summarize(&self.catalog, &flows).summary
    }
}

fn empty_summary() -> IfcSummary {
    let public = LabelExpr::Static {
        label: LabelSet::default(),
    };
    IfcSummary {
        commit_pc: public.clone(),
        write_set_pc: public,
        writes: Vec::new(),
        implicit_reads: Vec::new(),
        declassify: Vec::new(),
        endorse: Vec::new(),
    }
}

fn join(parts: Vec<IfcSummary>) -> IfcSummary {
    let mut out = empty_summary();
    let (mut commit, mut write_set) = (Vec::new(), Vec::new());
    for part in parts {
        commit.push(part.commit_pc);
        write_set.push(part.write_set_pc);
        out.writes.extend(part.writes);
        out.implicit_reads.extend(part.implicit_reads);
        out.declassify.extend(part.declassify);
        out.endorse.extend(part.endorse);
    }
    out.commit_pc = LabelExpr::Join { parts: commit };
    out.write_set_pc = LabelExpr::Join { parts: write_set };
    out
}
