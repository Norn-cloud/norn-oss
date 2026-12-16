#![doc = " V2 action declarations, policy metadata, admitted rules, and evaluation."]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::{
    admission::{ActionFlows, ProgramFacts},
    lattice::LabelCatalog,
    summary::{DeclassifyGuard, WriteTarget},
};
use norn_checker::v2_ext::coverage::{Sources, sources};
use norn_checker::v2_ext::law_flow::{self, Bindings, Writes};
use norn_core::{Abs, CoreEnv, Date, EvalExit, ValidatedInputs, Value, eval};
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
    ArtifactEnvelope, ArtifactKind, ConstraintClass, Invariant, JsonValue, MarkingId, MarkingIr,
    ObjectTypeName, PropertyId, RuntimeValue, SettingValue, SliceDeclaration, SliceKey,
};
use serde::Deserialize;

use crate::cell_host::{
    CellHost, FactKey, FactVersion, JsonObject, LinkKey, LinkReadTarget, LinkWrite,
};
use crate::refusal::RefusalCategory;

use super::super::{
    types::ActionCall,
    v2_claims::claim_commit_pc,
    v2_labels::{joined, occurrences, visited},
    v2_lcwa::{SliceCoverage, UnknownPolicy},
};
use super::bind::read_target;
use super::values::{decode, present};
use super::{Bound, FUEL_BUDGET, Refused, V2_EXTENSION, invalid, rule_refusal, typed, unwired};
use norn_core::persisted::core;

#[path = "v2_write_laws.rs"]
mod write_laws;

#[doc = " Every complete link target set the turn read from the host, by source and link."]
pub(super) type LinkLog = RefCell<BTreeMap<(FactKey, String), Vec<LinkReadTarget>>>;

#[doc = " Policy metadata a v2 commit checks beyond its action root: markings, links,"]
#[doc = " write laws, lifecycles, settings, `noOverlap`, timezones and reveal grants."]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct V2Policy {
    pub markings: Vec<MarkingIr>,
    pub objects: BTreeMap<ObjectTypeName, Vec<MarkingId>>,
    pub properties: BTreeMap<(ObjectTypeName, String), Vec<MarkingId>>,
    pub reveals: BTreeMap<String, BTreeSet<String>>,
    pub links: BTreeMap<(ObjectTypeName, String), ObjectTypeName>,
    pub sources: Sources,
    pub laws: BTreeMap<ObjectTypeName, Vec<RulePayloadV3>>,
    pub lifecycles: BTreeMap<ObjectTypeName, Vec<V2Lifecycle>>,
    pub settings: BTreeMap<String, Vec<V2Setting>>,
    pub no_overlap: BTreeMap<ObjectTypeName, Vec<V2NoOverlap>>,
    pub timezones: BTreeMap<ObjectTypeName, String>,
}

#[doc = " `noOverlap`: no two rows of one partition hold overlapping half-open"]
#[doc = " `[start, end)` intervals."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct V2NoOverlap {
    pub id: String,
    #[serde(default)]
    pub partition_by: Vec<String>,
    pub start: String,
    pub end: String,
}

#[doc = " One admitted version of a setting, active on `[from, to)` calendar dates."]
#[derive(Debug, Clone, PartialEq)]
pub struct V2Setting {
    pub from: Date,
    pub to: Option<Date>,
    pub value: SettingValue,
}

#[doc = " One lifecycle an object type declares over a property."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct V2Lifecycle {
    pub property: String,
    #[serde(default)]
    pub initial: Vec<String>,
    #[serde(default)]
    pub transitions: Vec<V2Transition>,
}

impl V2Lifecycle {
    #[doc = " Whether a new row may enter this lifecycle at `state`."]
    #[must_use]
    pub fn starts_at(&self, state: &str) -> bool {
        self.initial.iter().any(|initial| initial == state)
    }
}

#[doc = " One declared transition of a lifecycle."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct V2Transition {
    pub id: String,
    #[serde(default)]
    pub from: Vec<String>,
    pub to: String,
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
    lifecycles: Vec<V2Lifecycle>,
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
}

#[derive(Deserialize)]
struct EntityExt {
    #[serde(default)]
    laws: Vec<RulePayloadV3>,
    #[serde(default)]
    ledgers: Vec<LedgerWire>,
    #[serde(default, rename = "noOverlap")]
    no_overlap: Vec<V2NoOverlap>,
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
    #[doc = " Reject the superseded unclassified extension form; invariants now live"]
    #[doc = " on `EntityIR` object/interface declarations as classified wrappers."]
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
    #[doc = " The policy of an admitted artifact set, from its entity artifacts,"]
    #[doc = " with each subtype inheriting its supertype chain's metadata."]
    #[doc = " # Errors"]
    #[doc = " An entity whose markings, object type or v2 extension does not decode,"]
    #[doc = " or a norm the definitions do not ground."]
    pub fn from_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        crate::normative::bind_norms(artifacts)?;
        let mut policy = Self {
            sources: sources(artifacts)
                .map_err(|(id, path, code)| format!("{id}{path}: {code}"))?,
            ..Self::default()
        };
        for artifact in artifacts {
            if artifact.kind() == ArtifactKind::Policy {
                policy.reveal_rules(artifact)?;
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
            if !object.lifecycles.is_empty() {
                policy
                    .lifecycles
                    .insert(object.name.clone(), object.lifecycles);
            }
            for link in object.links {
                policy
                    .links
                    .insert((object.name.clone(), link.id), link.target);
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
                if let Some(declared) = ext.object {
                    if let Some(tz) = declared.timezone {
                        policy.timezones.insert(object.name.clone(), tz);
                    }
                    policy
                        .objects
                        .entry(object.name.clone())
                        .or_default()
                        .extend(declared.markings);
                    for (id, property) in declared.properties {
                        policy
                            .properties
                            .entry((object.name.clone(), id))
                            .or_default()
                            .extend(property.markings);
                    }
                }
            }
            for invariant in object.invariants {
                if invariant.rule.rule_id != invariant.id.as_str()
                    || !invariant.binds_owner(object.name.as_str())
                {
                    return Err(format!(
                        "{}: invariant {} has an invalid snapshot binding",
                        artifact.artifact_id,
                        invariant.id.as_str()
                    ));
                }
                if invariant.classification == ConstraintClass::Integrity {
                    let mut rule = invariant.rule;
                    rule.rule_id = Invariant::law_id(object.name.as_str(), invariant.id.as_str());
                    if rule.slice.is_empty() {
                        rule.slice.push(Invariant::snapshot(object.name.clone()));
                    }
                    policy
                        .laws
                        .entry(object.name.clone())
                        .or_default()
                        .push(rule);
                }
            }
        }
        super::inherit::resolve(policy, artifacts)
    }

    fn reveal_rules(&mut self, artifact: &ArtifactEnvelope) -> Result<(), String> {
        let wire: PolicyWire = decode(artifact.payload.to_json_value())
            .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
        let Some(id) = wire.policy_id else {
            return Ok(());
        };
        let mut rules = decode_policy_reveal_rules(artifact)?;
        rules.extend(decode_policy_declassify_rules(artifact)?);
        let granted = self.reveals.entry(id).or_default();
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
        Ok(())
    }

    #[doc = " Whether `access` has a `norn.reveal` rule naming some role that"]
    #[doc = " covers `marking`."]
    fn reveal_granted(&self, access: Option<&str>, marking: &str) -> bool {
        let Some(granted) = access.and_then(|id| self.reveals.get(id)) else {
            return false;
        };
        marking
            .match_indices('.')
            .filter_map(|(dot, _)| marking.get(..dot))
            .chain([marking])
            .any(|prefix| granted.contains(prefix))
    }

    #[doc = " The object-level markings of `object_type`."]
    pub(super) fn object_label(
        &self,
        catalog: &LabelCatalog,
        object_type: &ObjectTypeName,
    ) -> LabelSet {
        self.objects
            .get(object_type)
            .and_then(|ids| catalog.label(ids).ok())
            .unwrap_or_default()
    }

    #[doc = " The declared label of `object_type.property`: its own and its object's markings."]
    pub(super) fn label(
        &self,
        catalog: &LabelCatalog,
        object_type: &ObjectTypeName,
        property: &str,
    ) -> LabelSet {
        let own = self
            .properties
            .get(&(object_type.clone(), property.to_owned()))
            .and_then(|ids| catalog.label(ids).ok())
            .unwrap_or_default();
        catalog.join(&own, &self.object_label(catalog, object_type))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ActionExt {
    pub(super) action: ActionDecl,
    #[serde(default)]
    pub(super) refusals: Vec<RefusalDecl>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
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
    pub(super) confidential_outcome: Option<Vec<MarkingId>>,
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
pub(super) struct RefusalDecl {
    pub(super) code: String,
    pub(super) category: RefusalCategory,
}

#[doc = " The row a path reaches, the stored links it traversed and the row it"]
#[doc = " stood on before each hop."]
type Walked = Option<(FactKey, Vec<LinkKey>, Vec<FactKey>)>;
pub(super) type WrittenLaw<'b> = (&'b Bound, String, Rule);
pub(super) type Guard = (String, Rule, Vec<(String, Rule)>);
#[doc = " Each `(row, law)` a commit leaves unchanged ([`law_flow::framed`])."]
pub(super) type Framed = BTreeSet<(FactKey, String)>;

pub(super) struct Rule {
    on_unknown: UnknownPolicy,
    pub(super) id: String,
    pub(super) output: CoreType,
    pub(super) facts: ProgramFacts,
    #[doc = " Every path the program reads (`Some` type) or only tests (`None`)."]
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
    let program = &payload.program;
    let mut reads = BTreeMap::new();
    let mut declassify = BTreeSet::new();
    footprint(&program.body, program, &mut reads, &mut declassify);
    let facts = ProgramFacts::admit_rule(payload, env)
        .map_err(|e| unwired(&format!("{}: {e}", payload.rule_id)))?;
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
            Op::Fold { step, .. } => footprint(step, program, reads, declassify),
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
);

impl<H: CellHost + ?Sized> View<'_, H> {
    fn walk(&self, start: &FactKey, path: &ReadPath) -> Result<Walked, Refused<H::Error>> {
        let mut at = start.clone();
        let (mut walked, mut visits) = (Vec::new(), Vec::new());
        let pending: BTreeMap<(&FactKey, &String), &FactKey> = self
            .links
            .iter()
            .filter(|write| matches!(write.mutation, crate::cell_host::LinkMutation::Add { .. }))
            .map(|write| ((&write.key.source, &write.key.link), &write.key.target))
            .collect();
        for hop in &path.hops {
            visits.push(at.clone());
            let next = match pending.get(&(&at, &hop.0)).map(|&target| target.clone()) {
                Some(next) => Some((next, false)),
                None => read_target(self.host, &at, &hop.0, self.log)?.map(|next| (next, true)),
            };
            let Some((next, stored)) = next else {
                return Ok(None);
            };
            if stored {
                walked.push(LinkKey::new(at, hop.0.clone(), next.clone()));
            }
            at = next;
        }
        Ok(Some((at, walked, visits)))
    }

    #[doc = " The stored row and links each of `paths` reaches, and every stored"]
    #[doc = " row it passes through under [`visited`]; a path ending on an absent"]
    #[doc = " row records only the rows before it and its links."]
    pub(super) fn snapshot<'r>(
        &self,
        paths: impl Iterator<Item = &'r ReadPath>,
        (rows, links): &mut Snapshot,
    ) -> Result<(), Refused<H::Error>> {
        for path in paths {
            let Some(start) = self.aliases.get(path.alias.as_str()) else {
                continue;
            };
            let Some((key, walked, visits)) = self.walk(start, path)? else {
                continue;
            };
            for (hop, row) in visits.into_iter().enumerate() {
                let state = self.host.load(&row).map_err(super::super::host_failure)?;
                if state.exists() {
                    rows.insert(visited(path, hop), (row, state.version));
                }
            }
            if !walked.is_empty() {
                links.insert(path.clone(), walked);
            }
            let state = self.host.load(&key).map_err(super::super::host_failure)?;
            if state.exists() {
                rows.insert(path.clone(), (key, state.version));
            }
        }
        Ok(())
    }

    #[doc = " The declared label of `path`: its property's and every object's on the way."]
    pub(super) fn path_label(&self, catalog: &LabelCatalog, path: &ReadPath) -> Option<LabelSet> {
        let mut at = (*self.types.get(path.alias.as_str())?).clone();
        let mut label = self.policy.object_label(catalog, &at);
        for hop in &path.hops {
            at = self.policy.links.get(&(at, hop.0.clone()))?.clone();
            label = catalog.join(&label, &self.policy.object_label(catalog, &at));
        }
        Some(catalog.join(
            &label,
            &self.policy.label(catalog, &at, path.property.as_str()),
        ))
    }

    #[doc = " Every law of every row in `written`, admitted at its trigger alias."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A law with no trigger object, or one core admission refuses."]
    pub(super) fn written_laws<'b>(
        &self,
        written: impl Iterator<Item = &'b Bound>,
    ) -> Result<Vec<WrittenLaw<'b>>, Refused<H::Error>> {
        let mut out = Vec::new();
        for row in written {
            for payload in self
                .policy
                .laws
                .get(&row.key.object_type)
                .into_iter()
                .flatten()
            {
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
                out.push((row, alias.to_owned(), admit(payload, &env)?));
            }
        }
        Ok(out)
    }

    #[doc = " Every read of the laws of `written`, rooted at each row's binding,"]
    #[doc = " but those of a total linear identity over `writes`, and each law of an"]
    #[doc = " existing row every binding of that row leaves [`law_flow::framed`]:"]
    #[doc = " its post-state value is its pre-state value, so it is neither read"]
    #[doc = " nor observed again."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " As [`Self::written_laws`]."]
    pub(super) fn governing_paths(
        &self,
        written: &[&Bound],
        (writes, shape): (&Writes, &Bindings),
    ) -> Result<(Vec<ReadPath>, Framed), Refused<H::Error>> {
        let (mut paths, mut framed) = (Vec::new(), Framed::new());
        for (row, alias, rule) in self.written_laws(written.iter().copied())? {
            let program = rule.facts.admitted().program();
            let mut unchanged = row.state.exists();
            for other in written.iter().filter(|other| other.key == row.key) {
                unchanged &= law_flow::framed(program, (&alias, &other.name), writes, shape);
            }
            if unchanged {
                framed.insert((row.key.clone(), rule.id));
                continue;
            }
            if law_flow::holds(program, (&alias, &row.name), writes, shape) && rule.facts.total() {
                continue;
            }
            for path in rule.reads.into_keys() {
                let alias = row.name.clone();
                paths.push(ReadPath { alias, ..path });
            }
        }
        Ok((paths, framed))
    }

    fn value(
        &self,
        key: &FactKey,
        property: &str,
    ) -> Result<Option<RuntimeValue>, Refused<H::Error>> {
        let values = match self.pending.get(key) {
            Some(values) => Some(values.clone()),
            None => {
                self.host
                    .load(key)
                    .map_err(super::super::host_failure)?
                    .values
            }
        };
        Ok(values
            .and_then(|mut values| values.remove(property))
            .filter(|value| *value != RuntimeValue::Null))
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
        let mut reads = BTreeMap::new();
        for (path, ty) in &rule.reads {
            let Some(start) = aliases.get(path.alias.as_str()) else {
                continue;
            };
            let raw = match self.walk(start, path)? {
                Some((key, _, _)) => self.value(&key, path.property.as_str())?,
                None => None,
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
            reads.insert(path.clone(), value);
        }
        let settings = super::effects::settings(self.policy, admitted, today)
            .ok_or_else(|| rule_refusal(rule, "core.setting"))?;
        let validated = ValidatedInputs::new(admitted, params, reads)
            .and_then(|validated| validated.with_settings(admitted, settings))
            .map_err(|_contract| rule_refusal(rule, "core.contract"))?;
        let report =
            eval(admitted, &validated).map_err(|_contract| rule_refusal(rule, "core.contract"))?;
        match report.exit {
            EvalExit::Value(value)
                if Abs::of(&rule.output).is_ok_and(|abs| abs.contains(&value)) =>
            {
                Ok(Some(value))
            }
            EvalExit::Value(_) => Err(rule_refusal(rule, "core.out_of_range")),
            EvalExit::Trap(_) => Err(rule_refusal(rule, "core.trap")),
            EvalExit::OutOfFuel => Err(rule_refusal(rule, "core.fuel")),
        }
    }
}

fn trigger_alias(payload: &RulePayloadV3) -> Option<&str> {
    payload
        .slice
        .iter()
        .find(|entry| matches!(entry.key, SliceKey::TriggerObject))
        .map(|entry| entry.name.as_str())
}

#[doc = " The IFC summaries one v2 call is cleared under."]
pub(super) struct Summaries {
    #[doc = " Every write, guard and payload, with the governing law reads and the"]
    #[doc = " liveness of every claimed key as implicit reads."]
    pub(super) main: IfcSummary,
    #[doc = " Every guard condition and refusal payload, each written to a public sink."]
    pub(super) refusals: IfcSummary,
    pub(super) refusal_sinks: BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
}

#[doc = " What the summary reads beyond the programs: the governing law paths, the"]
#[doc = " snapshot, the claim delta and the bound rows."]
pub(super) type Facts<'a> = (&'a [ReadPath], &'a Snapshot, &'a ClaimDelta, &'a [Bound]);

#[doc = " The path whose row markings label the liveness of `binding`'s row."]
pub(super) fn liveness_path(binding: &str) -> ReadPath {
    ReadPath {
        alias: binding.to_owned(),
        hops: Vec::new(),
        property: PropertyId(String::new()),
    }
}

#[doc = " The summaries `call` is cleared under."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A program whose flow the static analysis already refuses."]
pub(super) fn summarize<H: CellHost + ?Sized>(
    call: &ActionCall<'_>,
    decl: &ActionDecl,
    (catalog, outcome): (&LabelCatalog, Option<&LabelSet>),
    view: &View<'_, H>,
    writes: &[Rule],
    guards: &[Guard],
    (governing, (rows, links), delta, bound): Facts<'_>,
) -> Result<Summaries, Refused<H::Error>> {
    let policy = view.policy;
    let declared: BTreeMap<&str, &MarkingIr> = policy
        .markings
        .iter()
        .map(|marking| (marking.id.as_str(), marking))
        .collect();
    let declassify: BTreeMap<String, LabelSet> = writes
        .iter()
        .chain(guards.iter().flat_map(|(_, rule, payload)| {
            std::iter::once(rule).chain(payload.iter().map(|(_, rule)| rule))
        }))
        .flat_map(|rule| rule.declassify.iter())
        .filter(|rule| {
            law_flow::canonical_declassify_rule(rule).is_some_and(|(marking, _)| {
                declared.contains_key(marking)
                    && policy.reveal_granted(decl.access.as_deref(), marking)
            })
        })
        .map(|rule| (rule.clone(), LabelSet::default()))
        .collect();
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
            .collect();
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
    let every = catalog
        .label(policy.markings.iter().map(|marking| &marking.id))
        .unwrap_or_default();
    let guard = ValueId::from_raw(0);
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
                let parts = vec![LabelExpr::Static {
                    label: view
                        .path_label(catalog, path)
                        .unwrap_or_else(|| every.clone()),
                }];
                occurrences(path, parts, rows, links)
            };
            ImplicitRead { guard, label }
        })
        .collect();
    let public = || LabelExpr::Static {
        label: LabelSet::default(),
    };
    let liveness = claim_commit_pc(public(), delta, |claim: &ClaimRef| {
        bound
            .iter()
            .find(|row| row.key.object_type == claim.object_type && row.key.key == claim.object_id)
            .map(|row| liveness_path(&row.name))
            .filter(|path| rows.contains_key(path))
            .map_or_else(public, |path| LabelExpr::RowMarkings { path })
    });
    implicit.push(ImplicitRead {
        guard,
        label: liveness,
    });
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
