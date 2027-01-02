use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use norn_checker::entity_instance::EffectiveObjectType;
use norn_checker::ifc::v2::{
    admission::{ActionFlows, ProgramFacts},
    lattice::LabelCatalog,
    summary::{DeclassifyGuard, WriteTarget},
};
use norn_checker::judged_fields::JudgedFields;
use norn_checker::v2_ext::coverage::{Sources, sources};
use norn_checker::v2_ext::law_flow::{self, Bindings, Writes};
use norn_core::{Abs, CoreEnv, Date, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::Keyed as _;
use norn_ir::access::{
    AccessCondition, decode_policy_declassify_rules, decode_policy_reveal_rules,
};
use norn_ir::action::ActionLedgerEffect;
use norn_ir::v2::claims::{ActionContractV2, ClaimDelta, ClaimRef};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{IfcSummary, ImplicitRead, LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceName, Invariant, JsonValue, LinkCardinality, LinkId,
    MarkingId, MarkingIr, Multiplicity, ObjectTypeName, PropertyId, RuntimeValue, SettingValue,
    SliceDeclaration, SliceKey,
};
use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::cell_host::{
    CellHost, FactKey, FactVersion, JsonObject, LinkKey, LinkReadTarget, LinkWrite,
};
use crate::commit::CommitModel;
use crate::decision_commit::TypeCatalog;
use crate::refusal::RefusalCategory;

use super::super::{
    types::ActionCall,
    v2_claims::claim_commit_pc,
    v2_labels::{
        Beyond, HostSnapshot, LabelRefusal, Traced, instantiate, joined, occurrences, visited,
    },
    v2_lcwa::{SliceCoverage, UnknownPolicy},
};
use super::beyond::beyond;
use super::bind::{Linked, link_holder, read_target};
use super::values::{decode, present};
use super::{Bound, FUEL_BUDGET, Refused, V2_EXTENSION, invalid, rule_refusal, typed, unwired};
use norn_core::persisted::core;

#[path = "v2_far_laws.rs"]
pub(super) mod far_laws;
#[path = "v2_fits.rs"]
mod fits;
#[path = "v2_list_laws.rs"]
mod list_laws;
#[path = "v2_write_laws.rs"]
pub(super) mod write_laws;

pub(super) type LinkLog = RefCell<BTreeMap<(FactKey, String), Vec<LinkReadTarget>>>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct V2Policy {
    pub evidence_fields: super::review::EvidenceFields,
    pub markings: Vec<MarkingIr>,
    pub objects: BTreeMap<ObjectTypeName, Vec<MarkingId>>,
    pub properties: BTreeMap<(ObjectTypeName, String), Vec<MarkingId>>,
    field_types: BTreeMap<ObjectTypeName, BTreeMap<String, CoreType>>,
    judged: JudgedFields,
    pub reveals: BTreeMap<String, BTreeSet<String>>,
    pub declassifies: BTreeMap<String, BTreeSet<String>>,
    pub links: BTreeMap<(ObjectTypeName, String), ObjectTypeName>,
    pub(super) types: law_flow::TypesByKind,
    pub optional_links: BTreeSet<(ObjectTypeName, String)>,
    pub restated_links: BTreeMap<(ObjectTypeName, String), BTreeSet<ObjectTypeName>>,
    pub sources: Sources,
    pub laws: LawTable,
    pub(super) list_laws: norn_checker::v2_ext::list_laws::ListLaws,
    far_laws: Vec<far_laws::FarLaw>,
    pub settings: BTreeMap<String, Vec<V2Setting>>,
    pub no_overlap: BTreeMap<ObjectTypeName, Vec<V2NoOverlap>>,
    pub timezones: BTreeMap<ObjectTypeName, String>,
    pub derived_aggregates: Vec<norn_ir::v2::DerivedAggregate>,
    pub reversals: Vec<norn_ir::v2::ReversalSpec>,
}

#[test]
fn named_writes_intersect_registry_constraints_with_core_refinements()
-> Result<(), serde_json::Error> {
    use crate::decision_commit::TypeCatalog;
    use norn_ir::{ObjectTypeDef, PropertyTypeDef};
    use serde_json::json;

    let types: Vec<PropertyTypeDef> = serde_json::from_value(json!([
        {"name":"demo.code","type":{"kind":"text"},"constraints":{"minLength":1,"pattern":"^[A-Z]+$"}},
        {"name":"demo.amount","type":{"kind":"decimal","scale":2},"constraints":{"min":"0.00","max":"5.00"}}
    ]))?;
    let items: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name":"demo.Item","properties":[
            {"id":"code","type":{"kind":"ref","name":"demo.code"}},
            {"id":"amount","type":{"kind":"ref","name":"demo.amount"},"constraints":{"nullable":true}}
        ]},
        {"name":"demo.Plain","properties":[
            {"id":"code","type":{"kind":"text"},"constraints":{"minLength":1,"pattern":"^[A-Z]+$"}},
            {"id":"amount","type":{"kind":"decimal","scale":2},
             "constraints":{"nullable":true,"min":"0.00","max":"5.00"}}
        ]},
        {"name":"demo.Child","extends":"demo.Plain","properties":[]}
    ]))?;
    let catalog = TypeCatalog::new(&items).with_property_types(&types);
    let mut policy = V2Policy::default();
    for item in items.iter().filter(|item| item.extends.is_none()) {
        policy.object_policy(&item.name, serde_json::from_value(json!({"properties":{
            "code":{"type":{"kind":"text","maxBytes":3}},
            "amount":{"type":{"kind":"option","inner":{"kind":"decimal","scale":2,"lo":"0.00","hi":"4.00"}}}
        }}))?);
    }
    for (code, amount, ok) in [
        ("USD", None, true),
        ("A", Some("4.00"), true),
        ("", None, false),
        ("usd", None, false),
        ("LONG", None, false),
        ("USD", Some("4.01"), false),
        ("USD", Some("-1.00"), false),
    ] {
        let row: JsonObject = [
            ("code".to_owned(), code.into()),
            (
                "amount".to_owned(),
                amount.map_or(RuntimeValue::Null, RuntimeValue::from),
            ),
        ]
        .into();
        for item in &items {
            let name = item.name.as_str();
            let pending = [(FactKey::new(name, "sample"), row.clone())].into();
            let checked = policy.check_fields::<()>(&catalog, &pending, |_, _, _| false);
            assert_eq!(checked.is_ok(), ok, "{name} {code} {amount:?}");
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct V2NoOverlap {
    pub id: String,
    #[serde(default)]
    pub partition_by: Vec<String>,
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct V2Setting {
    pub from: Date,
    pub to: Option<Date>,
    pub value: SettingValue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntityWire {
    #[serde(default)]
    markings: Vec<MarkingIr>,
    #[serde(default)]
    object_type: Option<ObjectWire>,
    #[serde(default)]
    extensions: BTreeMap<String, JsonValue>,
}

#[derive(Deserialize)]
struct ObjectWire {
    name: ObjectTypeName,
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default)]
    properties: Vec<PropertyWire>,
    #[serde(default)]
    links: Vec<LinkWire>,
    #[serde(default)]
    invariants: Vec<Invariant>,
}

#[derive(Deserialize)]
struct PropertyWire {
    id: String,
    #[serde(default)]
    markings: Vec<MarkingId>,
}

#[derive(Deserialize)]
struct LinkWire {
    id: String,
    target: ObjectTypeName,
    #[serde(default)]
    cardinality: Option<JsonValue>,
}

#[derive(Deserialize)]
struct EntityExt {
    #[serde(default)]
    laws: Vec<RulePayloadV3>,
    #[serde(default)]
    ledgers: Vec<LedgerWire>,
    #[serde(default, rename = "noOverlap")]
    no_overlap: Vec<V2NoOverlap>,
    #[serde(default, rename = "derivedAggregates")]
    derived_aggregates: Vec<norn_ir::v2::DerivedAggregate>,
    #[serde(default)]
    reversal: Option<norn_ir::v2::ReversalSpec>,
    #[serde(default)]
    object: Option<ObjectExt>,
}

#[derive(Deserialize)]
struct LedgerWire {
    #[serde(default)]
    law: Option<RulePayloadV3>,
}

fn reject_extension_invariants<'de, D: serde::Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(serde::de::Error::custom(
        "declare classified invariants on objectType",
    ))
}

#[derive(Deserialize)]
struct ObjectExt {
    #[serde(
        default,
        rename = "invariants",
        deserialize_with = "reject_extension_invariants"
    )]
    _unclassified: (),
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default)]
    properties: BTreeMap<String, MarkedWire>,
    #[serde(default)]
    timezone: Option<String>,
}

#[derive(Deserialize)]
struct MarkedWire {
    #[serde(default, rename = "type")]
    ty: Option<JsonValue>,
    #[serde(default)]
    markings: Vec<MarkingId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PolicyWire {
    #[serde(default)]
    policy_id: Option<String>,
}

impl V2Policy {
    pub fn from_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        crate::normative::bind_norms(artifacts)?;
        let mut policy = Self {
            evidence_fields: super::review::evidence_fields(artifacts)?,
            judged: JudgedFields::of_artifacts(artifacts),
            sources: sources(artifacts)
                .map_err(|(id, path, code)| format!("{id}{path}: {code}"))?,
            ..Self::default()
        };
        for artifact in artifacts {
            if artifact.kind() == ArtifactKind::Policy {
                policy.marking_rules(artifact)?;
                continue;
            }
            if artifact.kind() == ArtifactKind::Setting {
                let (key, version) = decode(artifact.payload.to_json_value())
                    .and_then(super::effects::setting_version)
                    .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
                policy.settings.entry(key).or_default().push(version);
                continue;
            }
            if artifact.kind() != ArtifactKind::Entity {
                continue;
            }
            let entity: EntityWire = decode(artifact.payload.to_json_value())
                .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
            policy.markings.extend(entity.markings);
            let Some(object) = entity.object_type else {
                continue;
            };
            policy
                .objects
                .entry(object.name.clone())
                .or_default()
                .extend(object.markings);
            for property in object.properties {
                policy
                    .properties
                    .insert((object.name.clone(), property.id), property.markings);
            }
            for link in object.links {
                let named = (object.name.clone(), link.id);
                let optional = link
                    .cardinality
                    .and_then(|held| decode::<LinkCardinality>(held).ok())
                    .is_some_and(|held| held.to == Multiplicity::One && !held.required);
                let again = policy.links.insert(named.clone(), link.target).is_some();
                if !optional {
                    policy.optional_links.remove(&named);
                } else if !again {
                    policy.optional_links.insert(named);
                }
            }
            if let Some(ext) = entity.extensions.get(V2_EXTENSION) {
                let ext: EntityExt =
                    decode(ext.clone()).map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
                let laws = policy.laws.entry(object.name.clone()).or_default();
                laws.extend(ext.laws);
                laws.extend(ext.ledgers.into_iter().filter_map(|ledger| ledger.law));
                if !ext.no_overlap.is_empty() {
                    policy
                        .no_overlap
                        .entry(object.name.clone())
                        .or_default()
                        .extend(ext.no_overlap);
                }
                policy.derived_aggregates.extend(ext.derived_aggregates);
                if let Some(reversal) = ext.reversal {
                    policy.reversals.push(reversal);
                }
                if let Some(declared) = ext.object {
                    policy.object_policy(&object.name, declared);
                }
            }
            for invariant in object.invariants {
                let rule = invariant
                    .integrity_on(object.name.as_str(), &object.name)
                    .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
                if let Some(rule) = rule {
                    policy
                        .laws
                        .entry(object.name.clone())
                        .or_default()
                        .push(rule);
                }
            }
        }
        policy.derived_aggregates.sort_by(|a, b| {
            (a.parent.as_str(), a.property.as_str()).cmp(&(b.parent.as_str(), b.property.as_str()))
        });
        policy
            .reversals
            .sort_by(|a, b| a.event.as_str().cmp(b.event.as_str()));
        super::inherit::resolve(policy, artifacts)
    }

    pub fn interface_laws(
        artifacts: &[ArtifactEnvelope],
    ) -> Result<BTreeMap<ObjectTypeName, Vec<RulePayloadV3>>, String> {
        super::inherit::interface_laws(artifacts)
    }

    pub fn interfaces_of_each(
        artifacts: &[ArtifactEnvelope],
    ) -> Result<BTreeMap<String, BTreeSet<InterfaceName>>, String> {
        super::inherit::interfaces_of_each(artifacts)
    }

    pub fn derived_aggregates_of(
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Vec<norn_ir::v2::DerivedAggregate>, String> {
        let mut out = Vec::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Entity {
                continue;
            }
            let entity: EntityWire = decode(artifact.payload.to_json_value())
                .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
            if let Some(ext) = entity.extensions.get(V2_EXTENSION) {
                let ext: EntityExt =
                    decode(ext.clone()).map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
                out.extend(ext.derived_aggregates);
            }
        }
        out.sort_by(|a, b| {
            (a.parent.as_str(), a.property.as_str()).cmp(&(b.parent.as_str(), b.property.as_str()))
        });
        Ok(out)
    }

    pub fn reversals_of(
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Vec<norn_ir::v2::ReversalSpec>, String> {
        let mut out = Vec::new();
        for artifact in artifacts {
            if artifact.kind() != ArtifactKind::Entity {
                continue;
            }
            let entity: EntityWire = decode(artifact.payload.to_json_value())
                .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
            if let Some(ext) = entity.extensions.get(V2_EXTENSION) {
                let ext: EntityExt =
                    decode(ext.clone()).map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
                if let Some(rev) = ext.reversal {
                    out.push(rev);
                }
            }
        }
        out.sort_by(|a, b| a.event.as_str().cmp(b.event.as_str()));
        Ok(out)
    }

    pub fn stated_interfaces(
        value: &JsonValue,
        known: impl Fn(&InterfaceName) -> bool,
    ) -> Vec<InterfaceName> {
        norn_checker::inherited_rules::stated_interfaces(value, known)
    }

    fn object_policy(&mut self, name: &ObjectTypeName, declared: ObjectExt) {
        if let Some(tz) = declared.timezone {
            self.timezones.insert(name.clone(), tz);
        }
        self.objects
            .entry(name.clone())
            .or_default()
            .extend(declared.markings);
        let types = self.field_types.entry(name.clone()).or_default();
        for (id, property) in declared.properties {
            if let Some(ty) = property.ty.and_then(|value| decode(value).ok()) {
                types.insert(id.clone(), ty);
            }
            self.properties
                .entry((name.clone(), id))
                .or_default()
                .extend(property.markings);
        }
    }

    pub(super) fn field_type(
        &self,
        object_type: &ObjectTypeName,
        property: &str,
    ) -> Option<&CoreType> {
        self.field_types.get(object_type)?.get(property)
    }

    pub(super) fn laws_of(
        &self,
        object_type: &ObjectTypeName,
    ) -> impl Iterator<Item = &RulePayloadV3> {
        self.laws.get(object_type).into_iter().flatten()
    }

    pub(super) fn check_fields<X>(
        &self,
        catalog: &crate::decision_commit::TypeCatalog<'_>,
        pending: &BTreeMap<FactKey, JsonObject>,
        kept: impl Fn(&FactKey, &str, Option<&RuntimeValue>) -> bool,
    ) -> Result<(), Refused<X>> {
        for (key, values) in pending {
            let kept = |id: &str| kept(key, id, values.get(id));
            let object = catalog.effective_type(&key.object_type);
            let owners = || object.into_iter().flat_map(EffectiveObjectType::owners);
            let forms = || {
                owners().filter_map(|owner| self.field_types.get(&ObjectTypeName(owner.to_owned())))
            };
            let form = |id: &str| forms().find_map(|held| held.get(id));
            if !catalog.fields_in_range(
                &key.object_type,
                (values, &kept),
                None,
                forms().next().is_some().then_some(&form),
            ) {
                return Err(typed(
                    "core.out_of_range",
                    RefusalCategory::Precondition,
                    "a field is outside its stated limits",
                ));
            }
        }
        Ok(())
    }

    fn marking_rules(&mut self, artifact: &ArtifactEnvelope) -> Result<(), String> {
        let wire: PolicyWire = decode(artifact.payload.to_json_value())
            .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
        let Some(id) = wire.policy_id else {
            return Ok(());
        };
        for (index, rules) in [
            (&mut self.reveals, decode_policy_reveal_rules(artifact)?),
            (
                &mut self.declassifies,
                decode_policy_declassify_rules(artifact)?,
            ),
        ] {
            let granted = index.entry(id.clone()).or_default();
            for rule in &rules {
                let (mut named, mut marked) = (false, Vec::new());
                for condition in &rule.all_of {
                    if let AccessCondition::Role(role) = condition {
                        named |= !role.any_of.is_empty();
                    }
                    if let AccessCondition::Marking(marking) = condition {
                        marked.extend(marking.any_of.iter().map(|id| id.as_str().to_owned()));
                    }
                }
                if named {
                    granted.extend(marked);
                }
            }
        }
        Ok(())
    }

    fn declassify_granted(&self, access: Option<&str>, marking: &str) -> bool {
        let Some(granted) = access.and_then(|id| self.declassifies.get(id)) else {
            return false;
        };
        marking
            .match_indices('.')
            .filter_map(|(dot, _)| marking.get(..dot))
            .chain([marking])
            .any(|prefix| granted.contains(prefix))
    }

    fn declared(
        &self,
        start: &ObjectTypeName,
        (hops, property): (&[LinkId], &str),
    ) -> Option<BTreeSet<&MarkingId>> {
        let whole =
            |object_type: &ObjectTypeName| self.objects.get(object_type).into_iter().flatten();
        let mut at = start;
        let mut found: BTreeSet<&MarkingId> = whole(at).collect();
        for hop in hops {
            at = self.links.get(&(at.clone(), hop.0.clone()))?;
            found.extend(whole(at));
        }
        let field = (at.clone(), property.to_owned());
        found.extend(self.properties.get(&field).into_iter().flatten());
        Some(found)
    }

    pub(super) fn link_target(
        &self,
        from: &ObjectTypeName,
        link: &LinkId,
    ) -> Option<ObjectTypeName> {
        self.links.get(&(from.clone(), link.0.clone())).cloned()
    }

    pub(super) fn stages(
        &self,
        start: &ObjectTypeName,
        hops: &[LinkId],
    ) -> Option<law_flow::Stages> {
        law_flow::stages(start, hops, &self.types, &|from, link| {
            self.link_target(from, link)
        })
    }

    fn every_marking(&self) -> BTreeSet<String> {
        self.markings
            .iter()
            .map(|marking| marking.id.as_str().to_owned())
            .collect()
    }

    pub(super) fn object_label(
        &self,
        catalog: &LabelCatalog,
        object_type: &ObjectTypeName,
    ) -> LabelSet {
        self.objects
            .get(object_type)
            .map_or_default(|ids| catalog.closed_label(ids))
    }

    pub(super) fn label(
        &self,
        catalog: &LabelCatalog,
        object_type: &ObjectTypeName,
        property: &str,
    ) -> LabelSet {
        let own = self
            .properties
            .get(&(object_type.clone(), property.to_owned()))
            .map_or_default(|ids| catalog.closed_label(ids));
        catalog.join(&own, &self.object_label(catalog, object_type))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ActionExt {
    pub(super) action: ActionDecl,
    #[serde(default, deserialize_with = "unique_refusals")]
    pub(super) refusals: Vec<RefusalDecl>,
}

fn unique_refusals<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Vec<RefusalDecl>, D::Error> {
    let items = Vec::<RefusalDecl>::deserialize(input)?;
    let mut codes = BTreeSet::new();
    if items.iter().any(|decl| !codes.insert(&decl.code)) {
        return Err(serde::de::Error::custom("duplicate action refusal code"));
    }
    Ok(items)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ActionDecl {
    pub(super) contract: ActionContractV2,
    #[serde(default)]
    pub(super) input_schema: BTreeMap<String, CoreType>,
    #[serde(default)]
    pub(super) slice: Vec<SliceDeclaration>,
    #[serde(default)]
    pub(super) writes: Vec<WriteDecl>,
    #[serde(default)]
    pub(super) preconditions: Vec<GuardDecl>,
    #[serde(default)]
    pub(super) access: Option<String>,
    #[serde(default)]
    pub(super) scope: Vec<String>,
    #[serde(default)]
    pub(super) confidential_outcome: Option<norn_ir::v2::label::ConfidentialOutcome>,
    #[serde(default)]
    pub(super) review: Option<norn_ir::v2::review::ReviewMapping>,
    #[serde(default)]
    pub(super) decision_basis: Option<norn_ir::v2::decision::DecisionBasis>,
    #[serde(default)]
    pub(super) count_binding: Option<norn_ir::v2::decision::CountBinding>,
    #[serde(default)]
    pub(super) authority: Option<String>,
    #[serde(default)]
    pub(super) reverses: Option<norn_ir::v2::ActionReversal>,
    #[serde(default, rename = "refusals")]
    _refusals: IgnoredAny,
    #[serde(default, rename = "timezone")]
    _timezone: IgnoredAny,
    #[serde(default, rename = "systemParams")]
    _system_params: IgnoredAny,
    #[serde(default, rename = "linkWrites")]
    _link_writes: IgnoredAny,
    #[serde(default, rename = "transfers")]
    _transfers: IgnoredAny,
    #[serde(default, rename = "commands")]
    _commands: IgnoredAny,
    #[serde(default, rename = "timers")]
    _timers: IgnoredAny,
    #[serde(default, rename = "acceptReceipt")]
    _accept_receipt: IgnoredAny,
    #[serde(default, rename = "ownedRows")]
    _owned_rows: IgnoredAny,
    #[serde(default, rename = "distinctFrom")]
    _distinct_from: IgnoredAny,
}

#[derive(Deserialize)]
pub(super) struct WriteDecl {
    pub(super) binding: String,
    pub(super) property: PropertyId,
    pub(super) rule: RulePayloadV3,
}

#[derive(Deserialize)]
pub(super) struct GuardDecl {
    pub(super) refusal: String,
    pub(super) rule: RulePayloadV3,
    #[serde(default)]
    pub(super) payload: BTreeMap<String, RulePayloadV3>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RefusalDecl {
    pub(super) code: String,
    pub(super) category: RefusalCategory,
    #[serde(
        default,
        deserialize_with = "norn_ir::v2::refusal::deserialize_optional_refusal_message"
    )]
    pub(super) message: Option<String>,
    #[serde(default, rename = "payload")]
    _payload: BTreeMap<String, CoreType>,
}

pub(super) type WrittenLaw<'b, 'p> = (&'b Bound, &'p str, &'p Rule);
pub(super) type Guard = (String, Rule, Vec<(String, Rule)>);
pub(super) type Framed = BTreeSet<(FactKey, String)>;
pub(super) type Governing = (Vec<ReadPath>, Framed, Vec<ReadPath>);

type LawSources = BTreeMap<ObjectTypeName, Vec<RulePayloadV3>>;
type PreparedLaws = BTreeMap<ObjectTypeName, OnceLock<Result<Vec<(String, Rule)>, String>>>;

#[derive(Clone, Default)]
pub struct LawTable {
    sources: LawSources,
    prepared: Arc<OnceLock<PreparedLaws>>,
}

impl std::fmt::Debug for LawTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.sources.fmt(f)
    }
}

impl PartialEq for LawTable {
    fn eq(&self, other: &Self) -> bool {
        self.sources == other.sources
    }
}

impl Eq for LawTable {}

impl std::ops::Deref for LawTable {
    type Target = LawSources;

    fn deref(&self) -> &LawSources {
        &self.sources
    }
}

impl std::ops::DerefMut for LawTable {
    fn deref_mut(&mut self) -> &mut LawSources {
        self.prepared = Arc::default();
        &mut self.sources
    }
}

impl LawTable {
    fn for_type<X>(&self, ty: &ObjectTypeName) -> Result<&[(String, Rule)], Refused<X>> {
        let Some(payloads) = self.sources.get(ty).filter(|laws| !laws.is_empty()) else {
            return Ok(&[]);
        };
        let slots = self.prepared.get_or_init(|| {
            self.sources
                .keys()
                .map(|name| (name.clone(), OnceLock::new()))
                .collect()
        });
        let slot = slots
            .get(ty)
            .ok_or_else(|| unwired("missing law declaration"))?;
        slot.get_or_init(|| {
            payloads
                .iter()
                .map(|payload| {
                    let alias = trigger_alias(payload).ok_or_else(|| {
                        format!("law {} declares no trigger object", payload.rule_id)
                    })?;
                    let env = CoreEnv {
                        aliases: BTreeMap::from([(alias.to_owned(), ReadSource::Snapshot)]),
                        budget: FUEL_BUDGET,
                    };
                    Ok((alias.to_owned(), prepare_rule(payload, &env)?))
                })
                .collect()
        })
        .as_deref()
        .map_err(|reason| unwired(reason))
    }
}

#[test]
fn law_preparation_is_lazy_and_bound_to_each_policy_revision() {
    use norn_ir::v2::closure::LawPolicy;
    let docs: serde_json::Value = serde_json::from_str(include_str!(
        "../../../norn-checker/tests/fixtures/v2/treasury.json"
    ))
    .expect("domain");
    let payload: RulePayloadV3 = serde_json::from_value(
        docs[3]["payload"]["extensions"]["norn.v2/1.0.0"]["laws"][0].clone(),
    )
    .expect("law");
    let name = ObjectTypeName("treasury.CashCount".into());
    let other = ObjectTypeName("treasury.Other".into());
    norn_testkit::finite::check_property(
        [UnknownPolicy::RequireApproval, UnknownPolicy::Refuse],
        |policy| {
            let mut good = payload.clone();
            good.on_unknown = LawPolicy::Explicit(policy);
            let mut broken = good.clone();
            broken.slice.clear();
            let mut table = LawTable::default();
            table.insert(name.clone(), vec![good]);
            table.insert(other.clone(), vec![broken.clone()]);
            let warm = table.for_type::<()>(&name).expect("active type");
            assert_eq!(warm.len(), 1);
            assert!(
                table
                    .prepared
                    .get()
                    .and_then(|slots| slots.get(&other))
                    .expect("other")
                    .get()
                    .is_none()
            );
            let mut copy = table.clone();
            assert!(std::ptr::eq(warm, copy.for_type::<()>(&name).expect("hit")));
            let next = if policy == UnknownPolicy::Refuse {
                UnknownPolicy::RequireApproval
            } else {
                UnknownPolicy::Refuse
            };
            copy.get_mut(&name)
                .expect("law")
                .first_mut()
                .expect("first")
                .on_unknown = LawPolicy::Explicit(next);
            let changed = copy.for_type::<()>(&name).expect("recompile");
            assert_eq!(
                changed.first().expect("changed").1.on_unknown,
                next,
                "stale law"
            );
            assert_eq!(warm.first().expect("original").1.on_unknown, policy);
            let mut revised = payload.clone();
            revised.slice.first_mut().expect("trigger").name = "recount".into();
            let Op::Read { path } = &mut revised.program.body.lets.first_mut().expect("read").op
            else {
                panic!("expected read");
            };
            path.alias = "recount".into();
            path.property = PropertyId("new_band".into());
            copy.insert(name.clone(), vec![revised.clone()]);
            let (alias, rule) = copy
                .for_type::<()>(&name)
                .expect("revision")
                .first()
                .expect("law");
            assert_eq!(alias, "recount");
            assert_eq!(rule.facts.admitted().program(), &revised.program);
            assert_eq!(warm.first().expect("original").0, "count");
            copy.insert(name.clone(), vec![broken]);
            for key in [&name, &other] {
                assert!(
                    matches!(copy.for_type::<()>(key), Err(super::ActionRefusal::V2Refused {reason}) if reason == "law treasury.no_major_variance declares no trigger object")
                );
            }
        },
    );
}

pub(super) struct Rule {
    on_unknown: UnknownPolicy,
    pub(super) id: String,
    pub(super) output: CoreType,
    pub(super) facts: ProgramFacts,
    pub(super) reads: BTreeMap<ReadPath, Option<CoreType>>,
    pub(super) declassify: BTreeSet<String>,
}

pub(super) fn evaluate_pure(rule: &Rule, inputs: &BTreeMap<String, Value>) -> Option<Value> {
    let admitted = rule.facts.admitted();
    let params = admitted
        .program()
        .params
        .iter()
        .map(|param| inputs.get(&param.name).cloned())
        .collect::<Option<Vec<_>>>()?;
    let validated = ValidatedInputs::new(admitted, params, BTreeMap::new()).ok()?;
    match eval(admitted, &validated).ok()?.exit {
        EvalExit::Value(value) => Some(value),
        EvalExit::Trap(_) | EvalExit::OutOfFuel => None,
    }
}

pub(super) fn admit<X>(payload: &RulePayloadV3, env: &CoreEnv) -> Result<Rule, Refused<X>> {
    prepare_rule(payload, env).map_err(|reason| unwired(&reason))
}

fn prepare_rule(payload: &RulePayloadV3, env: &CoreEnv) -> Result<Rule, String> {
    let program = &payload.program;
    let mut reads = BTreeMap::new();
    let mut declassify = BTreeSet::new();
    footprint(&program.body, program, &mut reads, &mut declassify);
    let facts =
        ProgramFacts::admit_rule(payload, env).map_err(|e| format!("{}: {e}", payload.rule_id))?;
    Ok(Rule {
        on_unknown: payload.on_unknown.effective(),
        id: payload.rule_id.clone(),
        output: payload.output.clone(),
        facts,
        reads,
        declassify,
    })
}

pub(super) fn footprint(
    block: &Block,
    program: &CoreProgram,
    reads: &mut BTreeMap<ReadPath, Option<CoreType>>,
    declassify: &mut BTreeSet<String>,
) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } => {
                reads.insert(path.clone(), Some(binding.ty.clone()));
            }
            Op::Exists { path } => {
                reads.entry(path.clone()).or_insert(None);
            }
            Op::If {
                then, otherwise, ..
            } => {
                footprint(then, program, reads, declassify);
                footprint(otherwise, program, reads, declassify);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => {
                footprint(step, program, reads, declassify);
            }
            Op::Match { table, .. } => {
                for arm in program
                    .tables
                    .get(*table)
                    .into_iter()
                    .flat_map(|t| t.arms.iter())
                {
                    if let Some(guard) = &arm.guard {
                        footprint(guard, program, reads, declassify);
                    }
                    footprint(&arm.body, program, reads, declassify);
                }
            }
            Op::Declassify { rule, .. } => {
                declassify.insert(rule.clone());
            }
            Op::Const { .. }
            | Op::Endorse { .. }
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
            | Op::ListQuery { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

pub(super) struct View<'a, H: ?Sized> {
    pub(super) host: &'a H,
    pub(super) policy: &'a V2Policy,
    pub(super) aliases: BTreeMap<&'a str, &'a FactKey>,
    pub(super) types: BTreeMap<&'a str, &'a ObjectTypeName>,
    pub(super) pending: BTreeMap<FactKey, JsonObject>,
    pub(super) links: &'a [LinkWrite],
    pub(super) log: &'a LinkLog,
    pub(super) today: Date,
}

pub(super) type Snapshot = (
    BTreeMap<ReadPath, (FactKey, FactVersion)>,
    BTreeMap<ReadPath, Vec<LinkKey>>,
    BTreeMap<ReadPath, Traced>,
);

struct Walked {
    end: Option<FactKey>,
    links: Vec<LinkKey>,
    visits: Vec<FactKey>,
    empty: Option<ObjectTypeName>,
    unknown: bool,
}

impl<H: CellHost + ?Sized> View<'_, H> {
    fn walk(&self, start: &FactKey, path: &ReadPath) -> Result<Walked, Refused<H::Error>> {
        let mut at = start.clone();
        let (mut links, mut visits) = (Vec::new(), Vec::new());
        for hop in &path.hops {
            visits.push(at.clone());
            if let Some(next) = self.adds(&at, &hop.0) {
                at = next.clone();
                continue;
            }
            let holder = link_holder(self.host, self.policy, &at, &hop.0)?;
            let mut empty = None;
            let mut unknown = false;
            if let Some(holder) = holder {
                let mut linked = read_target(self.host, &holder, &hop.0, self.log)?;
                if let Linked::To(next) = &linked
                    && self.removes(&holder, (&hop.0, next))
                {
                    linked = Linked::Empty;
                }
                match linked {
                    Linked::To(next) => {
                        links.push(LinkKey::new(holder, hop.0.clone(), next.clone()));
                        at = next;
                        continue;
                    }
                    Linked::Empty => {
                        let named = (holder.object_type, hop.0.clone());
                        if self.policy.optional_links.contains(&named) {
                            empty = Some(named.0);
                        }
                    }
                    Linked::Unknown => unknown = true,
                }
            }
            return Ok(Walked {
                end: None,
                links,
                visits,
                empty,
                unknown,
            });
        }
        Ok(Walked {
            end: Some(at),
            links,
            visits,
            empty: None,
            unknown: false,
        })
    }

    fn adds(&self, source: &FactKey, link: &str) -> Option<&FactKey> {
        let mut writes = self.links.iter();
        let write = writes.rfind(|write| {
            matches!(write.mutation, crate::cell_host::LinkMutation::Add { .. })
                && write.key.link == link
                && self.policy.may_be_one(&write.key.source, source)
        });
        write.map(|write| &write.key.target)
    }

    fn removes(&self, source: &FactKey, (link, target): (&str, &FactKey)) -> bool {
        self.links.iter().any(|write| {
            matches!(write.mutation, crate::cell_host::LinkMutation::Remove)
                && write.key.link == link
                && self.policy.may_be_one(&write.key.source, source)
                && self.policy.may_be_one(&write.key.target, target)
        })
    }

    pub(super) fn snapshot<'r>(
        &self,
        catalog: &TypeCatalog<'_>,
        paths: impl Iterator<Item = &'r ReadPath>,
        (rows, links, traced): &mut Snapshot,
    ) -> Result<(), Refused<H::Error>> {
        for path in paths {
            let Some(start) = self.aliases.get(path.alias.as_str()) else {
                continue;
            };
            let walked = self.walk(start, path)?;
            let hops = walked.visits.len();
            let mut present = Vec::with_capacity(hops);
            for (hop, row) in walked.visits.into_iter().enumerate() {
                let state = self.host.load(&row).map_err(super::super::host_failure)?;
                if state.exists() {
                    present.push((visited(path, hop), (row, state.version)));
                }
            }
            let stopped = walked.empty.filter(|_| present.len() == hops);
            let proven = stopped.is_some();
            rows.extend(present);
            let read = traced.entry(path.clone()).or_default();
            let declared = self.declared(path);
            if let Some(stopped) = stopped {
                let left = path.hops.get(hops.saturating_sub(1)..).unwrap_or_default();
                let left = (left, path.property.as_str());
                for stated in [declared, self.declared_from(&stopped, left)] {
                    let stated = stated.unwrap_or_else(|| self.policy.every_marking());
                    read.declared.extend(stated);
                }
                let every = || self.policy.every_marking();
                let found =
                    beyond((catalog, self.policy), &stopped, left).unwrap_or_else(|| Beyond {
                        record: every(),
                        field: every(),
                        every: every(),
                    });
                read.declared.extend(found.field.iter().cloned());
                read.beyond.record.extend(found.record);
                read.beyond.field.extend(found.field);
                read.beyond.every.extend(found.every);
                read.empty = Some(hops);
            } else {
                read.declared.extend(declared.unwrap_or_default());
            }
            if proven || !walked.links.is_empty() {
                links.insert(path.clone(), walked.links);
            }
            let Some(key) = walked.end else {
                continue;
            };
            let state = self.host.load(&key).map_err(super::super::host_failure)?;
            if state.exists() {
                rows.insert(path.clone(), (key, state.version));
            }
        }
        Ok(())
    }

    pub(super) fn path_label(&self, catalog: &LabelCatalog, path: &ReadPath) -> Option<LabelSet> {
        let start = self.types.get(path.alias.as_str())?;
        let read = (path.hops.as_slice(), path.property.as_str());
        Some(catalog.closed_label(self.policy.declared(start, read)?))
    }

    fn stored_label(
        &self,
        catalog: &LabelCatalog,
        path: &ReadPath,
        (rows, links, traced): &Snapshot,
    ) -> LabelExpr {
        let every =
            || catalog.reading_label(self.policy.markings.iter().map(|marking| &marking.id));
        let label = self.path_label(catalog, path);
        let parts = vec![LabelExpr::Static {
            label: label.unwrap_or_else(|| every().unwrap_or_default()),
        }];
        occurrences(path, parts, rows, links, traced)
    }

    const fn fits<'f>(&'f self, types: &'f TypeCatalog<'f>) -> fits::Fits<'f> {
        fits::Fits {
            types,
            policy: self.policy,
            starts: &self.types,
        }
    }

    pub(super) fn misread<'r>(
        &self,
        (types, catalog): (&TypeCatalog<'_>, &LabelCatalog),
        rules: impl Iterator<Item = &'r Rule>,
        snapshot: &Snapshot,
    ) -> Vec<ImplicitRead> {
        if self.policy.markings.is_empty() {
            return Vec::new();
        }
        let fits = self.fits(types);
        rules
            .flat_map(|rule| fits.misread(rule))
            .map(|path| ImplicitRead {
                guard: ValueId::from_raw(0),
                label: self.stored_label(catalog, path, snapshot),
            })
            .collect()
    }

    fn declared(&self, path: &ReadPath) -> Option<BTreeSet<String>> {
        let start = self.types.get(path.alias.as_str())?;
        self.declared_from(start, (path.hops.as_slice(), path.property.as_str()))
    }

    fn declared_from(
        &self,
        start: &ObjectTypeName,
        read: (&[LinkId], &str),
    ) -> Option<BTreeSet<String>> {
        let ids = self.policy.declared(start, read)?.into_iter();
        Some(ids.map(|id| id.as_str().to_owned()).collect())
    }

    pub(super) fn reads_unmarked(
        &self,
        catalog: &LabelCatalog,
        rule: &Rule,
        at: &HostSnapshot<'_, H>,
    ) -> Result<bool, H::Error> {
        for path in rule.reads.keys() {
            let Some(label) = self.path_label(catalog, path) else {
                return Ok(false);
            };
            let declared = vec![LabelExpr::Static { label }];
            let read = occurrences(path, declared, at.rows, at.links, at.traced);
            let label = match instantiate(&read, at, catalog) {
                Ok(label) => label,
                Err(refusal) => {
                    return if let LabelRefusal::Host(error) = refusal {
                        Err(error)
                    } else {
                        Ok(false)
                    };
                }
            };
            if label.level != 0 || label.bits != 0 || !label.overflow.is_empty() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn written_laws<'b>(
        &self,
        written: impl Iterator<Item = &'b Bound>,
    ) -> Result<Vec<WrittenLaw<'b, '_>>, Refused<H::Error>> {
        let mut out = Vec::new();
        for row in written {
            for (alias, rule) in self.policy.laws.for_type(&row.key.object_type)? {
                out.push((row, alias.as_str(), rule));
            }
        }
        Ok(out)
    }

    pub(super) fn governing_paths(
        &self,
        catalog: &TypeCatalog<'_>,
        written: &[&Bound],
        (writes, shape): (&Writes, &Bindings),
    ) -> Result<Governing, Refused<H::Error>> {
        let (mut paths, mut framed) = (Vec::new(), Framed::new());
        for (row, alias, rule) in self.written_laws(written.iter().copied())? {
            let program = rule.facts.admitted().program();
            let mut unchanged = row.state.exists();
            for other in written.iter().filter(|other| other.key == row.key) {
                unchanged &= law_flow::framed(program, (alias, &other.name), writes, shape);
            }
            if unchanged {
                framed.insert((row.key.clone(), rule.id.clone()));
                continue;
            }
            let governs = (alias, row.name.as_str());
            let total = rule.facts.total();
            if total && law_flow::holds(program, governs, writes, shape) {
                continue;
            }
            let presence = if total {
                law_flow::only_presence(program, governs, writes, shape)
            } else {
                BTreeSet::new()
            };
            for path in rule.reads.keys() {
                if presence.contains(path) {
                    continue;
                }
                let alias = row.name.clone();
                paths.push(ReadPath {
                    alias,
                    ..path.clone()
                });
            }
        }
        let mut compared = Vec::new();
        for row in written.iter().filter(|row| row.state.exists()) {
            let changed: BTreeSet<&String> = writes
                .keys()
                .filter(|(binding, _)| *binding == row.name)
                .map(|(_, property)| property)
                .collect();
            if changed.is_empty() {
                continue;
            }
            compared.extend(super::change::read_by_changes(
                catalog,
                row,
                changed.iter().copied(),
            )?);
            let linked = self.policy.linked_fields(&row.key.object_type);
            for property in changed
                .into_iter()
                .filter(|property| linked.contains(property.as_str()))
            {
                compared.push(ReadPath {
                    alias: row.name.clone(),
                    hops: Vec::new(),
                    property: PropertyId(property.clone()),
                });
            }
        }
        Ok((paths, framed, compared))
    }

    fn value(
        &self,
        key: &FactKey,
        property: &str,
    ) -> Result<Option<RuntimeValue>, Refused<H::Error>> {
        let related = || {
            let mut pending = self.pending.iter();
            let held = pending.find(|(held, _)| self.policy.may_be_one(held, key));
            held.map(|(_, values)| values)
        };
        let value = match self.pending.get(key).or_else(related) {
            Some(values) => values.get(property).cloned(),
            None => self
                .host
                .load(key)
                .map_err(super::super::host_failure)?
                .values
                .and_then(|mut values| values.remove(property)),
        };
        Ok(value.filter(|value| *value != RuntimeValue::Null))
    }

    pub(super) fn evaluate(
        &self,
        rule: &Rule,
        inputs: &BTreeMap<String, Value>,
    ) -> Result<Value, Refused<H::Error>> {
        self.evaluate_at(rule, inputs, &self.aliases, self.today, None)?
            .ok_or_else(|| rule_refusal(rule, "core.contract"))
    }

    fn evaluate_at(
        &self,
        rule: &Rule,
        inputs: &BTreeMap<String, Value>,
        aliases: &BTreeMap<&str, &FactKey>,
        today: Date,
        law_coverage: Option<SliceCoverage>,
    ) -> Result<Option<Value>, Refused<H::Error>> {
        let admitted = rule.facts.admitted();
        let params = admitted
            .program()
            .params
            .iter()
            .map(|param| inputs.get(&param.name).cloned())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| invalid("$input"))?;
        let mut reads = Vec::with_capacity(rule.reads.len());
        for (path, ty) in &rule.reads {
            let Some(start) = aliases.get(path.alias.as_str()) else {
                continue;
            };
            let walked = self.walk(start, path)?;
            if walked.unknown {
                if law_coverage.is_some() {
                    return Ok(None);
                }
                return Err(rule_refusal(rule, "core.read"));
            }
            let raw = if let Some(key) = walked.end {
                self.value(&key, path.property.as_str())?
            } else {
                if walked.empty.is_none() {
                    if law_coverage.is_some() {
                        return Ok(None);
                    }
                    if ty.is_some() {
                        return Err(rule_refusal(rule, "core.read"));
                    }
                }
                None
            };
            let Some(raw) = raw else {
                if let Some(coverage) = law_coverage
                    && (coverage != SliceCoverage::Native
                        || ty
                            .as_ref()
                            .is_some_and(|t| !matches!(t, CoreType::Option { .. })))
                {
                    return Ok(None);
                }
                continue;
            };
            let value = match ty {
                Some(ty) => {
                    core(present(ty), &raw).ok_or_else(|| rule_refusal(rule, "core.read"))?
                }
                None => Value::Bool(true),
            };
            reads.push((path, value));
        }
        self.run(rule, params, reads, today).map(Some)
    }

    fn run(
        &self,
        rule: &Rule,
        params: Vec<Value>,
        reads: Vec<(&ReadPath, Value)>,
        today: Date,
    ) -> Result<Value, Refused<H::Error>> {
        let admitted = rule.facts.admitted();
        let settings = super::effects::settings(self.policy, admitted, today)
            .ok_or_else(|| rule_refusal(rule, "core.setting"))?;
        let validated = ValidatedInputs::from_ordered_reads(admitted, params, reads)
            .and_then(|validated| validated.with_settings(admitted, settings))
            .map_err(|_contract| rule_refusal(rule, "core.contract"))?;
        let report =
            eval(admitted, &validated).map_err(|_contract| rule_refusal(rule, "core.contract"))?;
        match report.exit {
            EvalExit::Value(value) => Abs::rule_output(&rule.output, value)
                .ok_or_else(|| rule_refusal(rule, "core.out_of_range")),
            EvalExit::Trap(_) => Err(rule_refusal(rule, "core.trap")),
            EvalExit::OutOfFuel => Err(rule_refusal(rule, "core.fuel")),
        }
    }
}

fn admitted_law<X>(payload: &RulePayloadV3) -> Result<(String, Rule), Refused<X>> {
    let alias = trigger_alias(payload).ok_or_else(|| {
        unwired(&format!(
            "law {} declares no trigger object",
            payload.rule_id
        ))
    })?;
    let env = CoreEnv {
        aliases: BTreeMap::from([(alias.to_owned(), ReadSource::Snapshot)]),
        budget: FUEL_BUDGET,
    };
    Ok((alias.to_owned(), admit(payload, &env)?))
}

fn trigger_alias(payload: &RulePayloadV3) -> Option<&str> {
    payload
        .slice
        .iter()
        .find(|entry| matches!(entry.key, SliceKey::TriggerObject))
        .map(|entry| entry.name.as_str())
}

pub(super) struct Summaries {
    pub(super) main: IfcSummary,
    pub(super) refusals: IfcSummary,
    pub(super) refusal_sinks: BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
}

pub(super) type Facts<'a> = (
    &'a [ReadPath],
    &'a [ReadPath],
    &'a Snapshot,
    &'a ClaimDelta,
    &'a [Bound],
);

pub(super) fn liveness_path(binding: &str) -> ReadPath {
    ReadPath {
        alias: binding.to_owned(),
        hops: Vec::new(),
        property: PropertyId(String::new()),
    }
}

pub(super) fn summarize<H: CellHost + ?Sized>(
    call: &ActionCall<'_>,
    decl: &ActionDecl,
    (types, catalog, outcome): (&TypeCatalog<'_>, &LabelCatalog, Option<&LabelSet>),
    view: &View<'_, H>,
    writes: &[Rule],
    guards: &[Guard],
    (governing, compared, snapshot, delta, bound): Facts<'_>,
) -> Result<Summaries, Refused<H::Error>> {
    let rows = &snapshot.0;
    let policy = view.policy;
    let declared: BTreeMap<&str, &MarkingIr> = policy
        .markings
        .iter()
        .map(|marking| (marking.id.as_str(), marking))
        .keyed();
    let declassify: BTreeMap<String, LabelSet> = writes
        .iter()
        .chain(guards.iter().flat_map(|(_, rule, payload)| {
            std::iter::once(rule).chain(payload.iter().map(|(_, rule)| rule))
        }))
        .flat_map(|rule| rule.declassify.iter())
        .filter(|rule| {
            law_flow::canonical_declassify_rule(rule).is_some_and(|(marking, _)| {
                declared.contains_key(marking)
                    && policy.declassify_granted(decl.access.as_deref(), marking)
            })
        })
        .map(|rule| (rule.clone(), LabelSet::default()))
        .keyed();
    let audit = DeclassifyGuard {
        ledger_category: (call.action.ledgered == ActionLedgerEffect::AppendEvent)
            .then_some(call.action.action_id.as_str()),
        access_policy: decl.access.as_deref(),
        scope_required: &decl.scope,
        rules: &declassify,
        endorse_granted: policy.endorse_granted(decl.access.as_deref()),
    };
    let mut flagged = None;
    let mut part = |rule: &Rule, targets: &[WriteTarget], precondition: bool| {
        let schema: BTreeMap<ReadPath, LabelSet> = rule
            .reads
            .keys()
            .filter_map(|path| Some((path.clone(), view.path_label(catalog, path)?)))
            .keyed();
        let result = [rule.facts.admitted().program().body.result];
        let flows = ActionFlows {
            preconditions: if precondition { &result } else { &[] },
            identity: &[],
            writes: targets,
            governing: &[],
            declassify: audit,
            schema: &schema,
        };
        let report = rule.facts.summarize(catalog, &flows);
        if !report.findings.is_empty() {
            flagged.get_or_insert_with(|| rule.id.clone());
        }
        report.summary
    };
    let mut main = Vec::new();
    let mut stored: BTreeMap<(&str, &PropertyId), Vec<LabelExpr>> = BTreeMap::new();
    for (write, rule) in decl.writes.iter().zip(writes) {
        let target = view
            .types
            .get(write.binding.as_str())
            .map(|object_type| WriteTarget {
                object_type: (*object_type).clone(),
                property: write.property.clone(),
                value: rule.facts.admitted().program().body.result,
                sink: policy.label(catalog, object_type, write.property.as_str()),
            });
        let summary = part(rule, target.as_slice(), false);
        let key = (write.binding.as_str(), &write.property);
        let labels = summary.writes.iter().map(|site| site.label.clone());
        stored.entry(key).or_default().extend(labels);
        main.push(summary);
    }
    let (mut refusals, mut refusal_sinks) = (Vec::new(), BTreeMap::new());
    let refusal_sink = outcome.cloned().unwrap_or_default();
    for (code, rule, payload) in guards {
        main.push(part(rule, &[], true));
        main.extend(payload.iter().map(|(_, rule)| part(rule, &[], true)));
        let members = std::iter::once(("when", rule))
            .chain(payload.iter().map(|(name, rule)| (name.as_str(), rule)));
        for (member, rule) in members {
            let target = WriteTarget {
                object_type: ObjectTypeName(format!("$refusal/{code}")),
                property: PropertyId(member.to_owned()),
                value: rule.facts.admitted().program().body.result,
                sink: refusal_sink.clone(),
            };
            refusal_sinks.insert(
                (target.object_type.clone(), target.property.clone()),
                refusal_sink.clone(),
            );
            refusals.push(part(rule, std::slice::from_ref(&target), member == "when"));
        }
    }
    let guard = ValueId::from_raw(0);
    let from_store = |path: &ReadPath| view.stored_label(catalog, path, snapshot);
    let mut implicit: Vec<ImplicitRead> = governing
        .iter()
        .map(|path| {
            let own = stored.get(&(path.alias.as_str(), &path.property));
            let label = if let (Some(own), Some(object_type)) =
                (own, view.types.get(path.alias.as_str()))
                && path.hops.is_empty()
            {
                let mut parts: Vec<LabelExpr> = std::iter::once(LabelExpr::Static {
                    label: policy.object_label(catalog, object_type),
                })
                .chain(own.iter().cloned())
                .collect();
                let row_only = liveness_path(&path.alias);
                if rows.contains_key(&row_only) {
                    parts.push(LabelExpr::RowMarkings { path: row_only });
                }
                LabelExpr::Join { parts }
            } else {
                from_store(path)
            };
            ImplicitRead { guard, label }
        })
        .collect();
    implicit.extend(compared.iter().map(|path| ImplicitRead {
        guard,
        label: from_store(path),
    }));
    let public = || LabelExpr::Static {
        label: LabelSet::default(),
    };
    let model = CommitModel::new(types);
    let liveness = claim_commit_pc(public(), delta, |claim: &ClaimRef| {
        let canonical_claim = model.canonical_claim(claim);
        let named = bound
            .iter()
            .filter(|row| model.canonical_key(&row.key) == canonical_claim);
        let parts = named
            .map(|row| liveness_path(&row.name))
            .filter(|path| rows.contains_key(path))
            .map(|path| LabelExpr::RowMarkings { path });
        LabelExpr::Join {
            parts: parts.collect(),
        }
    });
    implicit.push(ImplicitRead {
        guard,
        label: liveness,
    });
    let fits = view.fits(types);
    let has_markings = !policy.markings.is_empty();
    let rules = decl.writes.iter().zip(writes).filter(|_| has_markings);
    let told = rules.filter(|(write, rule)| {
        let object_type = view.types.get(write.binding.as_str());
        object_type.is_none_or(|held| fits.can_refuse(held, write.property.as_str(), rule))
    });
    let told = told.filter_map(|(write, _)| stored.get(&(write.binding.as_str(), &write.property)));
    implicit.extend(told.flatten().map(|label| ImplicitRead {
        guard,
        label: label.clone(),
    }));
    if let Some(rule) = flagged {
        return Err(typed(
            "ifc.v2.flow",
            RefusalCategory::Permission,
            &format!("{rule} lets marked data reach a sink its markings do not allow"),
        ));
    }
    Ok(Summaries {
        main: joined(main, implicit),
        refusals: joined(refusals, Vec::new()),
        refusal_sinks,
    })
}

#[cfg(test)]
#[test]
fn unknown_or_required_empty_link_never_becomes_none() {
    use crate::cell_host::{
        CellCommit, CommitError, CommitReceipt, DueTimer, FactState, LinkMarkingsLookup, LinkState,
        Observed, Performed,
    };
    use serde_json::json;

    #[derive(Debug)]
    struct E;

    impl std::fmt::Display for E {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("mock host error")
        }
    }

    impl std::error::Error for E {}

    struct LinkModeHost {
        unknown_links: bool,
    }

    impl CellHost for LinkModeHost {
        type Event = ();
        type Command = ();
        type Input = ();
        type Error = E;

        fn load(&self, _: &FactKey) -> Result<FactState, E> {
            Ok(FactState::default())
        }

        fn load_link(&self, _: &LinkKey) -> Result<LinkState, E> {
            Ok(LinkState::default())
        }

        fn read_link_targets(
            &self,
            _: &FactKey,
            _: &str,
            _: usize,
            _: u64,
        ) -> Result<Option<Vec<LinkReadTarget>>, E> {
            if self.unknown_links {
                Ok(None)
            } else {
                Ok(Some(Vec::new()))
            }
        }

        fn fact_property_markings(
            &self,
            _: &FactKey,
            _: FactVersion,
            _: Option<&[&str]>,
        ) -> Result<Option<BTreeSet<String>>, E> {
            Ok(Some(BTreeSet::new()))
        }

        fn link_markings(&self, _: &LinkKey) -> Result<LinkMarkingsLookup, E> {
            Ok(LinkMarkingsLookup::Known(BTreeSet::new()))
        }

        fn publish(&mut self, _: &CommitReceipt) -> Result<(), E> {
            Ok(())
        }

        fn commit(&mut self, _: CellCommit<(), (), ()>) -> Result<CommitReceipt, CommitError<E>> {
            Err(CommitError::ObservationAuthorization)
        }

        fn perform(&mut self) -> Result<Option<Performed<()>>, E> {
            Ok(None)
        }

        fn observe(&mut self) -> Result<Option<Observed<()>>, E> {
            Ok(None)
        }

        fn clock(&mut self) -> Result<Option<DueTimer<()>>, E> {
            Ok(None)
        }
    }

    let payload: RulePayloadV3 = serde_json::from_value(json!({
        "ruleId": "demo.read_opt",
        "ruleVersion": "3",
        "params": {},
        "output": {"kind": "option", "inner": {"kind": "text", "maxBytes": 16}},
        "slice": [{"name": "child", "objectType": "demo.Child", "key": "triggerObject"}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {
                        "id": 0,
                        "ty": {"kind": "option", "inner": {"kind": "text", "maxBytes": 16}},
                        "op": {"kind": "read", "path": {"alias": "child", "hops": ["parent"], "property": "code"}}
                    }
                ],
                "result": 0
            }
        }
    }))
    .unwrap();
    let env = CoreEnv {
        aliases: BTreeMap::from([("child".to_owned(), ReadSource::Snapshot)]),
        budget: FUEL_BUDGET,
    };
    let rule = prepare_rule(&payload, &env).unwrap();
    let child_key = FactKey::new("demo.Child", "c1");
    let child_type = ObjectTypeName("demo.Child".to_owned());

    norn_testkit::finite::check_property([0_u8, 1, 2], |case| {
        let mut policy = V2Policy::default();
        policy.links.insert(
            (child_type.clone(), "parent".to_owned()),
            ObjectTypeName("demo.Parent".to_owned()),
        );
        if case != 2 {
            policy
                .optional_links
                .insert((child_type.clone(), "parent".to_owned()));
        }
        let host = LinkModeHost {
            unknown_links: case == 1,
        };
        let log = RefCell::new(BTreeMap::new());
        let view = View {
            host: &host,
            policy: &policy,
            aliases: BTreeMap::from([("child", &child_key)]),
            types: BTreeMap::from([("child", &child_type)]),
            pending: BTreeMap::new(),
            links: &[],
            log: &log,
            today: Date::new(2027, 1, 1).unwrap(),
        };
        let result = view.evaluate(&rule, &BTreeMap::new());
        match case {
            0 => assert_eq!(
                result.as_ref().ok(),
                Some(&Value::None),
                "case 0: {result:?}"
            ),
            _ => assert!(
                matches!(
                    result,
                    Err(super::ActionRefusal::V2Domain { ref refusal, .. })
                        if refusal.code == "core.read"
                ),
                "case {case} must fail closed with core.read: {result:?}"
            ),
        }
    });
}
