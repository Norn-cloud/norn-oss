use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_checker::ifc::v2::admission::{ActionFlows, ProgramFacts};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::summary::{DeclassifyGuard, WriteTarget};
use norn_core::CoreEnv;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::{IfcSummary, IntegrityLevel, LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{MarkingId, MarkingIr, ObjectTypeName, SliceDeclaration, SliceKey};
use norn_kernel::RefusalCategory;
use serde::Deserialize;
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, Visitor};

use crate::authz::AuthzKeys;

pub use norn_core::fuel::V2_RULE_FUEL as FUEL_BUDGET;
const UNKNOWN_LINEAGE: &str = "norn.unknown-lineage";

pub const CHANGE_RULES: &str = "changeRules";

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
    Interface(InterfaceWire),
    Refusal(RefusalDef),
    Action(Box<ActionDef>),
    Law(Box<RulePayloadV3>),
    Ledger(LedgerWire),
    NoOverlap(NoOverlapWire),
    ChangeRules(ChangeRulesWire),
    Other,
}

impl DefinitionWire {
    fn from_kind_str<E: de::Error>(kind: &str, raw: &str) -> Result<Self, E> {
        match kind {
            "object" => serde_json::from_str(raw).map(Self::Object),
            "interface" => serde_json::from_str(raw).map(Self::Interface),
            "refusal" => serde_json::from_str(raw).map(Self::Refusal),
            "action" => serde_json::from_str(raw).map(|a| Self::Action(Box::new(a))),
            "law" => serde_json::from_str(raw).map(|l| Self::Law(Box::new(l))),
            "ledger" => serde_json::from_str(raw).map(Self::Ledger),
            "noOverlap" => serde_json::from_str(raw).map(Self::NoOverlap),
            CHANGE_RULES => serde_json::from_str(raw).map(Self::ChangeRules),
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
                                Some("interface") => {
                                    decoded = Some(DefinitionWire::Interface(map.next_value()?));
                                }
                                Some("refusal") => {
                                    decoded = Some(DefinitionWire::Refusal(map.next_value()?));
                                }
                                Some("action") => {
                                    decoded =
                                        Some(DefinitionWire::Action(Box::new(map.next_value()?)));
                                }
                                Some("law") => {
                                    decoded =
                                        Some(DefinitionWire::Law(Box::new(map.next_value()?)));
                                }
                                Some("ledger") => {
                                    decoded = Some(DefinitionWire::Ledger(map.next_value()?));
                                }
                                Some("noOverlap") => {
                                    decoded = Some(DefinitionWire::NoOverlap(map.next_value()?));
                                }
                                Some(CHANGE_RULES) => {
                                    decoded = Some(DefinitionWire::ChangeRules(map.next_value()?));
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
    confidential_outcome: Option<norn_ir::v2::label::ConfidentialOutcome>,
    #[serde(default)]
    review: Option<norn_ir::v2::review::ReviewMapping>,
    #[serde(default)]
    decision_basis: Option<norn_ir::v2::decision::DecisionBasis>,
    #[serde(default)]
    count_binding: Option<norn_ir::v2::decision::CountBinding>,
    #[serde(default)]
    authority: Option<String>,
}

impl ActionDef {
    #[must_use]
    pub const fn has_confidential_outcome(&self) -> bool {
        self.confidential_outcome.is_some()
    }

    #[must_use]
    pub fn unsupported_wasm_clause(&self) -> Option<&'static str> {
        let has_link_hops = self
            .writes
            .iter()
            .map(|write| &write.rule)
            .chain(
                self.preconditions
                    .iter()
                    .flat_map(|guard| std::iter::once(&guard.rule).chain(guard.payload.values())),
            )
            .any(|rule| {
                rule.program
                    .read_paths()
                    .iter()
                    .any(|path| !path.hops.is_empty())
            });
        let has_unbound_slice_links = self.slice.iter().any(|entry| {
            matches!(entry.key, SliceKey::Link { .. })
                && !self
                    .contract
                    .bindings
                    .iter()
                    .any(|binding| binding.name == entry.name)
        });
        let has_unsupported_slice = self.slice.iter().any(|entry| {
            matches!(
                entry.key,
                SliceKey::Parameter { .. }
                    | SliceKey::Predicate { .. }
                    | SliceKey::Property { .. }
                    | SliceKey::TriggerBefore
                    | SliceKey::TriggerAfter
                    | SliceKey::TriggerChanges
            )
        });
        [
            (self.count_binding.is_some(), "countBinding"),
            (self.decision_basis.is_some(), "decisionBasis"),
            (self.authority.is_some(), "authority"),
            (self.review.is_some(), "review"),
            (!self.owned_rows.is_empty(), "ownedRows"),
            (!self.timers.is_empty(), "timers"),
            (!self.commands.is_empty(), "commands"),
            (!self.transfers.is_empty(), "transfers"),
            (self.accept_receipt.is_some(), "acceptReceipt"),
            (!self.link_writes.is_empty(), "linkWrites"),
            (self.system_params > 0, "systemParams"),
            (self.confidential_outcome.is_some(), "confidentialOutcome"),
            (has_link_hops || has_unbound_slice_links, "linkReads"),
            (has_unsupported_slice, "slice"),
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
#[serde(rename_all = "camelCase")]
struct OwnedRowWire {
    child_type: ObjectTypeName,
}

#[derive(Deserialize)]
struct ObjectWire {
    name: ObjectTypeName,
    #[serde(default)]
    extends: Option<ObjectTypeName>,
    #[serde(default)]
    implements: BTreeSet<String>,
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default)]
    properties: BTreeMap<String, PropertyWire>,
    #[serde(default)]
    invariants: Vec<RulePayloadV3>,
    #[serde(default, rename = "ownedRows")]
    owned_rows: BTreeMap<String, OwnedRowWire>,
}

#[derive(Deserialize)]
struct InterfaceWire {
    name: String,
    #[serde(default)]
    extends: Vec<String>,
    #[serde(default)]
    implements: BTreeSet<String>,
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default)]
    properties: Option<InterfacePropertiesWire>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum InterfacePropertiesWire {
    Map(BTreeMap<String, PropertyWire>),
    List(Vec<InterfacePropertyWire>),
}

#[derive(Deserialize)]
struct InterfacePropertyWire {
    id: String,
    #[serde(default)]
    markings: Vec<MarkingId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LedgerWire {
    #[serde(default)]
    object_type: Option<ObjectTypeName>,
    #[serde(default)]
    law: Option<RulePayloadV3>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoOverlapWire {
    object_type: ObjectTypeName,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChangeRulesWire {
    object_types: BTreeSet<ObjectTypeName>,
}

#[derive(Deserialize)]
struct PropertyWire {
    #[serde(default)]
    named: Option<norn_ir::PropertyTypeName>,
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default, rename = "type")]
    ty: Option<MaybeCoreType>,
    #[serde(default, rename = "nonBlank")]
    non_blank: bool,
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

pub(crate) struct LocalLaw {
    pub(crate) alias: String,
    pub(crate) rule: Rule,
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
        BindingMode::PRIMARY_ORDER
            .into_iter()
            .find_map(|mode| bindings.iter().find(|binding| binding.mode == mode))
            .map(|binding| binding.name.as_str())
    }
}

pub struct Definitions {
    pub actions: BTreeMap<String, Action>,
    pub refusals: BTreeMap<String, RefusalDef>,
    pub properties: BTreeMap<(ObjectTypeName, String), Vec<MarkingId>>,
    pub types: BTreeMap<(ObjectTypeName, String), CoreType>,
    pub(crate) non_blank: BTreeSet<(ObjectTypeName, String)>,
    pub(crate) object_parents: BTreeMap<ObjectTypeName, Option<ObjectTypeName>>,
    object_interfaces: BTreeMap<ObjectTypeName, BTreeSet<String>>,
    object_markings: BTreeMap<ObjectTypeName, Vec<MarkingId>>,
    interface_parents: BTreeMap<String, BTreeSet<String>>,
    interface_markings: BTreeMap<String, Vec<MarkingId>>,
    interface_properties: BTreeMap<(String, String), Vec<MarkingId>>,
    owned_child_types: BTreeSet<ObjectTypeName>,
    pub(crate) core_references:
        BTreeMap<ObjectTypeName, BTreeMap<String, norn_ir::PropertyTypeName>>,
    pub(crate) laws: BTreeMap<ObjectTypeName, Vec<LocalLaw>>,
    pub(crate) unsupported_law_types: BTreeSet<ObjectTypeName>,
    pub(crate) has_global_unsupported_law: bool,
    change_ruled: BTreeSet<ObjectTypeName>,
    pub catalog: LabelCatalog,
    pub declassify: BTreeMap<String, LabelSet>,
    declassify_grants: BTreeMap<String, BTreeMap<String, Vec<MarkingId>>>,
    pub endorse_granted: bool,
    pub authz: AuthzKeys,
    pub scope: BTreeMap<String, String>,
    pub checker_receipt: String,
}

impl Definitions {
    #[must_use]
    pub fn unsupported_wasm_clause(&self, action: &Action) -> Option<&'static str> {
        if let Some(clause) = action.def.unsupported_wasm_clause() {
            return Some(clause);
        }
        if self.authz.scoped.contains(&action.def.contract.action_id) {
            return Some("scopedAccess");
        }
        if action.rules().any(|rule| {
            rule.facts
                .admitted()
                .read_types()
                .keys()
                .any(|path| !path.hops.is_empty())
        }) || summary_uses_links(&action.summary)
        {
            return Some("linkReads");
        }
        if !action.def.writes.is_empty()
            && (self.has_global_unsupported_law
                || action
                    .def
                    .writes
                    .iter()
                    .any(|write| self.unsupported_law_types.contains(&write.object_type)))
        {
            return Some("writeLaws");
        }
        if self.changes_ruled_record(&action.def) {
            return Some(CHANGE_RULES);
        }
        if action.def.writes.iter().any(|write| {
            self.touches_owned_child_hierarchy(&write.object_type)
                || action
                    .binding_type(&write.binding)
                    .is_some_and(|ty| self.touches_owned_child_hierarchy(ty))
        }) {
            return Some("ownedRows");
        }
        None
    }

    fn changes_ruled_record(&self, action: &ActionDef) -> bool {
        action.writes.iter().any(|write| {
            let binding = action
                .contract
                .bindings
                .iter()
                .find(|binding| binding.name == write.binding);
            binding.is_none_or(|binding| {
                binding.mode != BindingMode::Produce
                    && (self.change_ruled.contains(&binding.object_type)
                        || self.change_ruled.contains(&write.object_type))
            })
        })
    }

    #[must_use]
    pub fn is_owned_child_type(&self, object_type: &ObjectTypeName) -> bool {
        !self.owned_child_types.is_empty()
            && self
                .owned_child_types
                .iter()
                .any(|child| self.is_a(object_type.as_str(), child.as_str()) != Some(false))
    }

    #[must_use]
    pub fn touches_owned_child_hierarchy(&self, object_type: &ObjectTypeName) -> bool {
        self.is_owned_child_type(object_type)
            || (!self.owned_child_types.is_empty()
                && self
                    .owned_child_types
                    .iter()
                    .any(|child| self.is_a(child.as_str(), object_type.as_str()) != Some(false)))
    }

    pub(crate) fn field_type(&self, object_type: &ObjectTypeName, id: &str) -> Option<&CoreType> {
        let mut name = object_type;
        for _ in 0..=self.object_parents.len() {
            if let Some(ty) = self.types.get(&(name.clone(), id.to_owned())) {
                return Some(ty);
            }
            name = self.object_parents.get(name)?.as_ref()?;
        }
        None
    }

    pub(crate) fn is_non_blank(&self, object_type: &ObjectTypeName, id: &str) -> bool {
        let mut name = object_type;
        for _ in 0..=self.object_parents.len() {
            if self.non_blank.contains(&(name.clone(), id.to_owned())) {
                return true;
            }
            let Some(Some(parent)) = self.object_parents.get(name) else {
                break;
            };
            name = parent;
        }
        false
    }

    #[must_use]
    pub fn is_a(&self, object_type: &str, ancestor: &str) -> Option<bool> {
        let known = |name: &str| {
            self.object_parents
                .contains_key(&ObjectTypeName(name.to_owned()))
        };
        let mut implements = false;
        let start = ObjectTypeName(object_type.to_owned());
        let mut next = Some(&start);
        for _ in 0..=self.object_parents.len() {
            let Some(name) = next else {
                return (!implements || known(ancestor)).then_some(false);
            };
            if name.as_str() == ancestor {
                return Some(true);
            }
            let interfaces = self.object_interfaces.get(name)?;
            if interfaces.contains(ancestor) {
                return Some(true);
            }
            implements |= !interfaces.is_empty();
            next = self.object_parents.get(name)?.as_ref();
        }
        None
    }

    #[must_use]
    pub fn server_decides(&self, action_id: &str) -> bool {
        self.authz.scoped.contains(action_id)
            || self.actions.get(action_id).is_some_and(|action| {
                action.def.authority.is_some()
                    || action.def.decision_basis.is_some_and(|basis| {
                        basis != norn_ir::v2::decision::DecisionBasis::RecordObservation
                    })
            })
    }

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
            .clearance_label(ids)
            .map_err(|e| error("declassify grant", format!("{e:?}")))
    }

    pub fn from_json(text: &str) -> Result<Self, DefsError> {
        let wire: Wire = serde_json::from_str(text).map_err(|e| error("definitions", e))?;
        let catalog = LabelCatalog::new(&wire.markings);
        let mut defs = Self {
            actions: BTreeMap::new(),
            refusals: BTreeMap::new(),
            properties: BTreeMap::new(),
            types: BTreeMap::new(),
            non_blank: BTreeSet::new(),
            object_parents: BTreeMap::new(),
            object_interfaces: BTreeMap::new(),
            object_markings: BTreeMap::new(),
            interface_parents: BTreeMap::new(),
            interface_markings: BTreeMap::new(),
            interface_properties: BTreeMap::new(),
            owned_child_types: BTreeSet::new(),
            core_references: BTreeMap::new(),
            laws: BTreeMap::new(),
            unsupported_law_types: BTreeSet::new(),
            has_global_unsupported_law: false,
            change_ruled: BTreeSet::new(),
            catalog,
            declassify: BTreeMap::new(),
            declassify_grants: wire.declassify.grants,
            endorse_granted: wire.declassify.endorse_granted,
            authz: wire.authz,
            scope: wire.scope,
            checker_receipt: wire.checker_receipt,
        };
        let mut decls = Vec::new();
        let mut raw_laws: Vec<(RulePayloadV3, Option<ObjectTypeName>)> = Vec::new();
        for definition in wire.authoring.definitions {
            match definition {
                DefinitionWire::Object(object) => defs.register_object(object, &mut raw_laws),
                DefinitionWire::Interface(interface) => defs.register_interface(interface),
                DefinitionWire::Refusal(refusal) => {
                    if defs
                        .refusals
                        .get(&refusal.code)
                        .is_some_and(|existing| existing != &refusal)
                    {
                        return Err(error(
                            "refusal",
                            format!("conflicting declarations for {}", refusal.code),
                        ));
                    }
                    defs.refusals.insert(refusal.code.clone(), refusal);
                }
                DefinitionWire::Action(action) => decls.push(*action),
                DefinitionWire::Law(law) => raw_laws.push((*law, None)),
                DefinitionWire::Ledger(ledger) => {
                    if let Some(law) = ledger.law {
                        raw_laws.push((law, ledger.object_type));
                    }
                }
                DefinitionWire::NoOverlap(no_overlap) => {
                    defs.unsupported_law_types.insert(no_overlap.object_type);
                }
                DefinitionWire::ChangeRules(ruled) => defs.change_ruled.extend(ruled.object_types),
                DefinitionWire::Other => {}
            }
        }
        for (rule, ids) in &wire.declassify.rules {
            let label = defs
                .catalog
                .reading_label(ids)
                .map_err(|e| error("marking", format!("{e:?}")))?;
            defs.declassify.insert(rule.clone(), label);
        }
        if !defs.scope.contains_key("org") {
            return Err(error("scope", "org is required"));
        }
        for (law, fallback_owner) in raw_laws {
            defs.register_law(law, fallback_owner.as_ref());
        }
        for def in decls {
            let action = defs.admit(def, wire.declassify.ledger_category.as_deref())?;
            defs.actions
                .insert(action.def.contract.action_id.clone(), action);
        }
        Ok(defs)
    }

    fn register_object(
        &mut self,
        object: ObjectWire,
        raw_laws: &mut Vec<(RulePayloadV3, Option<ObjectTypeName>)>,
    ) {
        self.object_parents
            .insert(object.name.clone(), object.extends);
        self.object_interfaces
            .insert(object.name.clone(), object.implements);
        if !object.markings.is_empty() {
            self.object_markings
                .entry(object.name.clone())
                .or_default()
                .extend(object.markings);
        }
        for row in object.owned_rows.into_values() {
            self.owned_child_types.insert(row.child_type);
        }
        let references = self.core_references.entry(object.name.clone()).or_default();
        for (name, property) in object.properties {
            if let Some(reference) = property.named {
                references.insert(name.clone(), reference);
            }
            let key = (object.name.clone(), name);
            if property.non_blank {
                self.non_blank.insert(key.clone());
            }
            if let Some(MaybeCoreType::Core(ty)) = property.ty {
                self.types.insert(key.clone(), ty);
            }
            self.properties.insert(key, property.markings);
        }
        for invariant in object.invariants {
            raw_laws.push((invariant, Some(object.name.clone())));
        }
    }

    fn register_interface(&mut self, interface: InterfaceWire) {
        let parents = self
            .interface_parents
            .entry(interface.name.clone())
            .or_default();
        parents.extend(interface.extends);
        parents.extend(interface.implements);
        if !interface.markings.is_empty() {
            self.interface_markings
                .entry(interface.name.clone())
                .or_default()
                .extend(interface.markings);
        }
        match interface.properties {
            Some(InterfacePropertiesWire::Map(fields)) => {
                for (name, prop) in fields {
                    if !prop.markings.is_empty() {
                        self.interface_properties
                            .entry((interface.name.clone(), name))
                            .or_default()
                            .extend(prop.markings);
                    }
                }
            }
            Some(InterfacePropertiesWire::List(fields)) => {
                for prop in fields {
                    if !prop.markings.is_empty() {
                        self.interface_properties
                            .entry((interface.name.clone(), prop.id))
                            .or_default()
                            .extend(prop.markings);
                    }
                }
            }
            None => {}
        }
    }

    fn register_law(&mut self, payload: RulePayloadV3, fallback_owner: Option<&ObjectTypeName>) {
        let single_trigger = payload.params.is_empty()
            && payload.output == CoreType::Bool
            && matches!(
                payload.slice.as_slice(),
                [entry] if entry.key == SliceKey::TriggerObject
            );
        if !single_trigger {
            self.mark_unsupported_law(&payload.slice, fallback_owner);
            return;
        }
        let Some(entry) = payload.slice.first() else {
            self.mark_unsupported_law(&payload.slice, fallback_owner);
            return;
        };
        let owner = entry.object_type.clone();
        let alias = entry.name.clone();
        let env = CoreEnv {
            aliases: BTreeMap::from([(alias.clone(), ReadSource::Snapshot)]),
            budget: FUEL_BUDGET,
        };
        let Ok(facts) = ProgramFacts::admit_rule(&payload, &env) else {
            self.unsupported_law_types.insert(owner);
            return;
        };
        let valid_reads = facts
            .admitted()
            .read_types()
            .keys()
            .all(|path| path.hops.is_empty() && path.alias == alias)
            && payload
                .program
                .read_paths()
                .iter()
                .all(|path| path.hops.is_empty() && path.alias == alias);
        if !valid_reads {
            self.unsupported_law_types.insert(owner);
            return;
        }
        self.laws.entry(owner).or_default().push(LocalLaw {
            alias,
            rule: Rule {
                id: payload.rule_id,
                output: payload.output,
                facts,
            },
        });
    }

    fn mark_unsupported_law(
        &mut self,
        slice: &[SliceDeclaration],
        fallback_owner: Option<&ObjectTypeName>,
    ) {
        if let Some(owner) = fallback_owner {
            self.unsupported_law_types.insert(owner.clone());
        }
        if slice.is_empty() {
            if fallback_owner.is_none() {
                self.has_global_unsupported_law = true;
            }
            return;
        }
        for entry in slice {
            self.unsupported_law_types.insert(entry.object_type.clone());
        }
    }

    #[must_use]
    pub fn canonical_type(&self, object_type: &ObjectTypeName) -> ObjectTypeName {
        norn_kernel::CanonicalKey::try_from_parent_map(
            &norn_kernel::FactKey::new(object_type.as_str(), ""),
            &self.object_parents,
        )
        .map_or_else(|| object_type.clone(), |key| key.object_type().clone())
    }

    fn ancestor_objects(&self, object_type: &ObjectTypeName) -> Vec<ObjectTypeName> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut name = object_type;
        for _ in 0..=self.object_parents.len() {
            if !seen.insert(name.clone()) {
                break;
            }
            out.push(name.clone());
            let Some(Some(parent)) = self.object_parents.get(name) else {
                break;
            };
            name = parent;
        }
        out
    }

    fn ancestor_interfaces(&self, objects: &[ObjectTypeName]) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut pending: Vec<String> = objects
            .iter()
            .filter_map(|name| self.object_interfaces.get(name))
            .flatten()
            .cloned()
            .collect();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some(parents) = self.interface_parents.get(&name) {
                pending.extend(parents.iter().cloned());
            }
            out.push(name);
        }
        out
    }

    pub(crate) fn object_markings(&self, object_type: &ObjectTypeName) -> Vec<MarkingId> {
        let objects = self.ancestor_objects(object_type);
        let interfaces = self.ancestor_interfaces(&objects);
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for name in &objects {
            if let Some(ids) = self.object_markings.get(name) {
                for id in ids {
                    if seen.insert(id.clone()) {
                        out.push(id.clone());
                    }
                }
            }
        }
        for name in &interfaces {
            if let Some(ids) = self.interface_markings.get(name) {
                for id in ids {
                    if seen.insert(id.clone()) {
                        out.push(id.clone());
                    }
                }
            }
        }
        out
    }

    pub(crate) fn field_markings(
        &self,
        object_type: &ObjectTypeName,
        property: &str,
    ) -> Vec<MarkingId> {
        let objects = self.ancestor_objects(object_type);
        let interfaces = self.ancestor_interfaces(&objects);
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut push_all = |ids: &[MarkingId]| {
            for id in ids {
                if seen.insert(id.clone()) {
                    out.push(id.clone());
                }
            }
        };
        for name in &objects {
            if let Some(ids) = self.object_markings.get(name) {
                push_all(ids);
            }
            if let Some(ids) = self.properties.get(&(name.clone(), property.to_owned())) {
                push_all(ids);
            }
        }
        for name in &interfaces {
            if let Some(ids) = self.interface_markings.get(name) {
                push_all(ids);
            }
            if let Some(ids) = self
                .interface_properties
                .get(&(name.clone(), property.to_owned()))
            {
                push_all(ids);
            }
        }
        out
    }

    fn unrevealable_label(ids: &[MarkingId]) -> LabelSet {
        let overflow = if ids.is_empty() {
            BTreeSet::from([MarkingId(UNKNOWN_LINEAGE.to_owned())])
        } else {
            ids.iter().cloned().collect()
        };
        LabelSet {
            level: u8::MAX,
            bits: 0,
            overflow,
            local_only: true,
            integrity: IntegrityLevel::Trusted,
        }
    }

    #[must_use]
    pub fn field_label(&self, object_type: &ObjectTypeName, property: &str) -> LabelSet {
        let ids = self.field_markings(object_type, property);
        self.catalog
            .reading_label(&ids)
            .unwrap_or_else(|_error| Self::unrevealable_label(&ids))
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
                    self.field_label(&write.object_type, write.property.as_str()),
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
                sink: self.field_label(&write.object_type, write.property.as_str()),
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
                        self.field_label(object_type, path.property.as_str()),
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

fn expr_uses_links(expr: &LabelExpr) -> bool {
    match expr {
        LabelExpr::Static { .. } => false,
        LabelExpr::RowMarkings { path } => !path.hops.is_empty(),
        LabelExpr::LinkMarkings { .. } => true,
        LabelExpr::Join { parts } => parts.iter().any(expr_uses_links),
        LabelExpr::Endorsed { label } => expr_uses_links(label),
    }
}

fn summary_uses_links(summary: &IfcSummary) -> bool {
    expr_uses_links(&summary.commit_pc)
        || expr_uses_links(&summary.write_set_pc)
        || summary
            .writes
            .iter()
            .any(|write| expr_uses_links(&write.label))
        || summary
            .implicit_reads
            .iter()
            .any(|read| expr_uses_links(&read.label))
        || summary
            .declassify
            .iter()
            .any(|site| expr_uses_links(&site.from))
        || summary
            .endorse
            .iter()
            .any(|site| expr_uses_links(&site.from))
}
