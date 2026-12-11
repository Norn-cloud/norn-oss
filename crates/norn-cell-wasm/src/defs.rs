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

use crate::authz::AuthzKeys;

pub const FUEL_BUDGET: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefsError(pub String);

impl fmt::Display for DefsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for DefsError {}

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

#[derive(Deserialize)]
struct DefinitionWire {
    kind: String,
    payload: serde_json::Value,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeclassifyWire {
    ledger_category: Option<String>,
    #[serde(default)]
    rules: BTreeMap<String, Vec<MarkingId>>,
    #[serde(default)]
    endorse_granted: bool,
}

#[derive(Debug, Clone, Deserialize)]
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
    pub owned_rows: Vec<serde_json::Value>,
    #[serde(default)]
    pub timers: Vec<serde_json::Value>,
    #[serde(default)]
    pub commands: Vec<serde_json::Value>,
    #[serde(default)]
    pub transfers: Vec<serde_json::Value>,
    #[serde(default)]
    pub accept_receipt: Option<serde_json::Value>,
    #[serde(default)]
    pub link_writes: Vec<serde_json::Value>,
    #[serde(default)]
    pub system_params: BTreeMap<String, serde_json::Value>,
}

impl ActionDef {
    /// The first server-only clause this action declares that the local WASM
    /// cell does not execute, if any.
    #[must_use]
    pub(crate) fn unsupported_wasm_clause(&self) -> Option<&'static str> {
        if !self.owned_rows.is_empty() {
            Some("ownedRows")
        } else if !self.timers.is_empty() {
            Some("timers")
        } else if !self.commands.is_empty() {
            Some("commands")
        } else if !self.transfers.is_empty() {
            Some("transfers")
        } else if self.accept_receipt.is_some() {
            Some("acceptReceipt")
        } else if !self.link_writes.is_empty() {
            Some("linkWrites")
        } else if !self.system_params.is_empty() {
            Some("systemParams")
        } else {
            None
        }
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RefusalDef {
    pub code: String,
    pub category: RefusalCategory,
    #[serde(default)]
    pub payload: BTreeMap<String, CoreType>,
}

#[derive(Debug, Clone, Deserialize)]
struct ObjectWire {
    name: ObjectTypeName,
    properties: BTreeMap<String, PropertyWire>,
}

#[derive(Debug, Clone, Deserialize)]
struct PropertyWire {
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default, rename = "type")]
    ty: Option<serde_json::Value>,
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
    pub catalog: LabelCatalog,
    pub declassify: BTreeMap<String, LabelSet>,
    pub endorse_granted: bool,
    pub authz: AuthzKeys,
    pub scope: BTreeMap<String, String>,
    pub checker_receipt: String,
}

impl Definitions {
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
        let mut refusals = BTreeMap::new();
        let mut decls = Vec::new();
        for definition in wire.authoring.definitions {
            match definition.kind.as_str() {
                "object" => {
                    let object: ObjectWire = decode(definition.payload, "object")?;
                    for (name, property) in object.properties {
                        let key = (object.name.clone(), name);
                        let ty = property.ty.map(serde_json::from_value::<CoreType>);
                        if let Some(Ok(ty)) = ty {
                            types.insert(key.clone(), ty);
                        }
                        properties.insert(key, property.markings);
                    }
                }
                "refusal" => {
                    let refusal: RefusalDef = decode(definition.payload, "refusal")?;
                    refusals.insert(refusal.code.clone(), refusal);
                }
                "action" => decls.push(decode::<ActionDef>(definition.payload, "action")?),
                _ => {}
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
            catalog,
            declassify,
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
            let program = payload
                .program
                .clone()
                .ok_or_else(|| error(&payload.rule_id, "the rule carries no compiled program"))?;
            let facts = ProgramFacts::admit_output(program, &payload.output, &env)
                .map_err(|e| error(&payload.rule_id, e))?;
            Ok(Rule {
                id: payload.rule_id.clone(),
                output: payload.output.clone(),
                facts,
            })
        };
        let mut writes = Vec::new();
        for (index, write) in def.writes.iter().enumerate() {
            writes.push((index, rule(&write.rule)?));
        }
        let mut guards = Vec::new();
        for guard in &def.preconditions {
            let payload = guard
                .payload
                .iter()
                .map(|(name, payload)| rule(payload).map(|rule| (name.clone(), rule)))
                .collect::<Result<_, _>>()?;
            guards.push(Guard {
                refusal: guard.refusal.clone(),
                rule: rule(&guard.rule)?,
                payload,
            });
        }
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

fn decode<T: for<'de> Deserialize<'de>>(
    payload: serde_json::Value,
    kind: &str,
) -> Result<T, DefsError> {
    serde_json::from_value(payload).map_err(|e| error(kind, e))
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
