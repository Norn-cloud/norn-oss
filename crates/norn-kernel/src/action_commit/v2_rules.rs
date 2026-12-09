//! The definitions a v2 action is checked against: its declaration, the
//! policy of its object types, its admitted rules and their evaluation over
//! one snapshot or the commit's post-state.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::admission::{ActionFlows, ProgramFacts};
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::summary::{DeclassifyGuard, WriteTarget};
use norn_core::{Abs, CoreEnv, Date, Dec, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::access::{AccessCondition, decode_policy_reveal_rules};
use norn_ir::action::ActionLedgerEffect;
use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::claims::{ClaimDelta, ClaimRef};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{IfcSummary, ImplicitRead, LabelExpr, LabelSet};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, JsonValue, MarkingId, MarkingIr, ObjectTypeName, PropertyId,
    RuntimeValue, SliceDeclaration, SliceKey,
};
use serde::Deserialize;
use serde::de::{DeserializeOwned, IntoDeserializer};

use crate::cell_host::{
    CellHost, FactKey, FactVersion, JsonObject, LinkKey, LinkReadTarget, LinkWrite,
};
use crate::refusal::RefusalCategory;

use super::super::types::ActionCall;
use super::super::v2_claims::claim_commit_pc;
use super::super::v2_commit::{LawObservation, WriteLaw};
use super::super::v2_lcwa::{SliceCoverage, UnknownPolicy};
use super::bind::read_target;
use super::{Bound, FUEL_BUDGET, Refused, V2_EXTENSION, invalid, typed, unwired};

/// Every complete link target set the turn read from the host, by source and link.
pub(super) type LinkLog = RefCell<BTreeMap<(FactKey, String), Vec<LinkReadTarget>>>;

/// What a v2 commit is checked against beyond its action root: the declared
/// markings, every object's and property's markings, every link's target,
/// every object type's write laws (laws, invariants and ledger laws) and the
/// markings each access policy has a `norn.reveal` rule for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct V2Policy {
    pub markings: Vec<MarkingIr>,
    pub objects: BTreeMap<ObjectTypeName, Vec<MarkingId>>,
    pub properties: BTreeMap<(ObjectTypeName, String), Vec<MarkingId>>,
    pub reveals: BTreeMap<String, BTreeSet<String>>,
    pub links: BTreeMap<(ObjectTypeName, String), ObjectTypeName>,
    pub laws: BTreeMap<ObjectTypeName, Vec<RulePayloadV3>>,
    pub lifecycles: BTreeMap<ObjectTypeName, Vec<V2Lifecycle>>,
}

/// One lifecycle an object type declares over a property.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct V2Lifecycle {
    pub property: String,
    #[serde(default)]
    pub initial: Vec<String>,
    #[serde(default)]
    pub transitions: Vec<V2Transition>,
}

impl V2Lifecycle {
    /// Whether a new row may enter this lifecycle at `state`.
    #[must_use]
    pub fn starts_at(&self, state: &str) -> bool {
        self.initial.iter().any(|initial| initial == state)
    }
}

/// One declared transition of a lifecycle.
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
    #[serde(default)]
    object: Option<ObjectExt>,
}

#[derive(Deserialize)]
struct LedgerWire {
    law: RulePayloadV3,
}

#[derive(Deserialize)]
struct ObjectExt {
    #[serde(default)]
    invariants: Vec<RulePayloadV3>,
    #[serde(default)]
    markings: Vec<MarkingId>,
    #[serde(default)]
    properties: BTreeMap<String, MarkedWire>,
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
    /// The policy of an admitted artifact set, from its entity artifacts.
    ///
    /// # Errors
    /// An entity whose markings, object type or v2 extension does not decode.
    pub fn from_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let mut policy = Self::default();
        for artifact in artifacts {
            if artifact.kind() == ArtifactKind::Policy {
                policy.reveal_rules(artifact)?;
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
                laws.extend(ext.ledgers.into_iter().map(|ledger| ledger.law));
                if let Some(declared) = ext.object {
                    laws.extend(declared.invariants);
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
        }
        Ok(policy)
    }

    fn reveal_rules(&mut self, artifact: &ArtifactEnvelope) -> Result<(), String> {
        let wire: PolicyWire = decode(artifact.payload.to_json_value())
            .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
        let Some(id) = wire.policy_id else {
            return Ok(());
        };
        let rules = decode_policy_reveal_rules(artifact)?;
        let granted = self.reveals.entry(id).or_default();
        for condition in rules.iter().flat_map(|rule| &rule.all_of) {
            if let AccessCondition::Marking(marking) = condition {
                granted.extend(marking.any_of.iter().map(|id| id.as_str().to_owned()));
            }
        }
        Ok(())
    }

    /// Whether `access` has a `norn.reveal` rule covering `marking`.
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

    fn object_label(&self, catalog: &LabelCatalog, object_type: &ObjectTypeName) -> LabelSet {
        self.objects
            .get(object_type)
            .and_then(|ids| catalog.label(ids).ok())
            .unwrap_or_default()
    }

    /// The declared label of `object_type.property`: its own and its object's markings.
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

type Walked = Option<(FactKey, Vec<LinkKey>)>;
pub(super) type WrittenLaw<'b> = (&'b Bound, String, Rule);
pub(super) type Guard<'a> = (&'a str, Rule, Vec<(String, Rule)>);

pub(super) struct Rule {
    pub(super) id: String,
    pub(super) output: CoreType,
    pub(super) facts: ProgramFacts,
    /// Every path the program reads (`Some` type) or only tests (`None`).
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
    let program = payload
        .program
        .clone()
        .ok_or_else(|| unwired(&format!("{} carries no compiled program", payload.rule_id)))?;
    let mut reads = BTreeMap::new();
    let mut declassify = BTreeSet::new();
    footprint(&program.body, &program, &mut reads, &mut declassify);
    let facts = ProgramFacts::admit(program, env)
        .map_err(|e| unwired(&format!("{}: {e}", payload.rule_id)))?;
    Ok(Rule {
        id: payload.rule_id.clone(),
        output: payload.output.clone(),
        facts,
        reads,
        declassify,
    })
}

fn footprint(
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
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. } => {}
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
}

pub(super) type Snapshot = (
    BTreeMap<ReadPath, (FactKey, FactVersion)>,
    BTreeMap<ReadPath, Vec<LinkKey>>,
);

impl<H: CellHost + ?Sized> View<'_, H> {
    fn walk(&self, start: &FactKey, path: &ReadPath) -> Result<Walked, Refused<H::Error>> {
        let mut at = start.clone();
        let mut walked = Vec::new();
        let pending: BTreeMap<(&FactKey, &String), &FactKey> = self
            .links
            .iter()
            .map(|write| ((&write.key.source, &write.key.link), &write.key.target))
            .collect();
        for hop in &path.hops {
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
        Ok(Some((at, walked)))
    }

    /// The stored row and links each of `paths` reaches; a path ending on
    /// an absent row records only its links.
    pub(super) fn snapshot<'r>(
        &self,
        paths: impl Iterator<Item = &'r ReadPath>,
        (rows, links): &mut Snapshot,
    ) -> Result<(), Refused<H::Error>> {
        for path in paths {
            let Some(start) = self.aliases.get(path.alias.as_str()) else {
                continue;
            };
            let Some((key, walked)) = self.walk(start, path)? else {
                continue;
            };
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

    /// The declared label of `path`: its property's and every object's on the way.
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

    /// Every law of every row in `written`, admitted at its trigger alias.
    ///
    /// # Errors
    /// A law with no trigger object, or one core admission refuses.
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

    /// Every read of the laws of `written`, rooted at each row's binding.
    ///
    /// # Errors
    /// As [`Self::written_laws`].
    pub(super) fn governing_paths<'b>(
        &self,
        written: impl Iterator<Item = &'b Bound>,
    ) -> Result<Vec<ReadPath>, Refused<H::Error>> {
        Ok(self
            .written_laws(written)?
            .into_iter()
            .flat_map(|(row, _, rule)| {
                rule.reads.into_keys().map(move |path| ReadPath {
                    alias: row.name.clone(),
                    ..path
                })
            })
            .collect())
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
        self.evaluate_at(rule, inputs, &self.aliases)
    }

    fn evaluate_at(
        &self,
        rule: &Rule,
        inputs: &BTreeMap<String, Value>,
        aliases: &BTreeMap<&str, &FactKey>,
    ) -> Result<Value, Refused<H::Error>> {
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
            let Some((key, _)) = self.walk(start, path)? else {
                continue;
            };
            let Some(raw) = self.value(&key, path.property.as_str())? else {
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
        let validated = ValidatedInputs::new(admitted, params, reads)
            .map_err(|_contract| rule_refusal(rule, "core.contract"))?;
        let report =
            eval(admitted, &validated).map_err(|_contract| rule_refusal(rule, "core.contract"))?;
        match report.exit {
            EvalExit::Value(value)
                if Abs::of(&rule.output).is_ok_and(|abs| abs.contains(&value)) =>
            {
                Ok(value)
            }
            EvalExit::Value(_) => Err(rule_refusal(rule, "core.out_of_range")),
            EvalExit::Trap(_) => Err(rule_refusal(rule, "core.trap")),
            EvalExit::OutOfFuel => Err(rule_refusal(rule, "core.fuel")),
        }
    }

    /// Every write law of the rows this commit writes, observed over the
    /// post-state. A changed property another type's law reads through a
    /// link refuses: no inverse link read can find the rows it governs.
    ///
    /// # Errors
    /// An alias-less or unadmitted law, or a law reaching a changed property
    /// through a link.
    pub(super) fn laws(&self, bound: &[Bound]) -> Result<Vec<WriteLaw>, Refused<H::Error>> {
        let written = bound
            .iter()
            .filter(|row| self.pending.contains_key(&row.key));
        for row in written.clone().filter(|row| row.state.exists()) {
            let Some(after) = self.pending.get(&row.key) else {
                continue;
            };
            let before = row.state.values.clone().unwrap_or_default();
            for (owner, payloads) in &self.policy.laws {
                for payload in payloads {
                    let Some(program) = &payload.program else {
                        continue;
                    };
                    let (mut paths, mut ignored) = (BTreeMap::new(), BTreeSet::new());
                    footprint(&program.body, program, &mut paths, &mut ignored);
                    let reached = paths.keys().any(|path| {
                        !path.hops.is_empty()
                            && after.get(path.property.as_str())
                                != before.get(path.property.as_str())
                            && self.hop_type(owner, path) == Some(&row.key.object_type)
                    });
                    if reached {
                        return Err(unwired(&format!(
                            "law {} reads a changed {} property through a link",
                            payload.rule_id,
                            row.key.object_type.as_str()
                        )));
                    }
                }
            }
        }
        let mut laws = Vec::new();
        for (row, alias, rule) in self.written_laws(written)? {
            let aliases = BTreeMap::from([(alias.as_str(), &row.key)]);
            let holds = matches!(
                self.evaluate_at(&rule, &BTreeMap::new(), &aliases),
                Ok(Value::Bool(true))
            );
            laws.push(WriteLaw {
                id: rule.id,
                observation: LawObservation::Forall {
                    counterexample: !holds,
                },
                coverage: SliceCoverage::Native,
                policy: UnknownPolicy::Refuse,
            });
        }
        Ok(laws)
    }

    fn hop_type<'p>(
        &'p self,
        owner: &'p ObjectTypeName,
        path: &ReadPath,
    ) -> Option<&'p ObjectTypeName> {
        let mut at = owner;
        for hop in &path.hops {
            at = self.policy.links.get(&(at.clone(), hop.0.clone()))?;
        }
        Some(at)
    }
}

fn trigger_alias(payload: &RulePayloadV3) -> Option<&str> {
    payload
        .slice
        .iter()
        .find(|entry| matches!(entry.key, SliceKey::TriggerObject))
        .map(|entry| entry.name.as_str())
}

/// The IFC summaries one v2 call is cleared under.
pub(super) struct Summaries {
    /// Every write, guard and payload, with the governing law reads and the
    /// liveness of every claimed key as implicit reads.
    pub(super) main: IfcSummary,
    /// Every guard condition and refusal payload, each written to a public sink.
    pub(super) refusals: IfcSummary,
    pub(super) refusal_sinks: BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
}

/// What the summary reads beyond the programs: the governing law paths, the
/// snapshot, the claim delta and the bound rows.
pub(super) type Facts<'a> = (&'a [ReadPath], &'a Snapshot, &'a ClaimDelta, &'a [Bound]);

/// The path whose row markings label the liveness of `binding`'s row.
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
    catalog: &LabelCatalog,
    view: &View<'_, H>,
    writes: &[Rule],
    guards: &[Guard<'_>],
    (governing, (rows, links), delta, bound): Facts<'_>,
) -> Summaries {
    let policy = view.policy;
    let ledger = (call.action.ledgered == ActionLedgerEffect::AppendEvent)
        .then_some(call.action.action_id.as_str());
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
            rule.split_once('/').is_some_and(|(marking, _)| {
                declared.contains_key(marking)
                    && policy.reveal_granted(decl.access.as_deref(), marking)
            })
        })
        .map(|rule| (rule.clone(), LabelSet::default()))
        .collect();
    let audit = DeclassifyGuard {
        ledger_category: ledger,
        access_policy: decl.access.as_deref(),
        scope_required: &decl.scope,
        rules: &declassify,
    };
    let part = |rule: &Rule, targets: &[WriteTarget], precondition: bool| {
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
        rule.facts.summarize(catalog, &flows).summary
    };
    let mut main = Vec::new();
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
        main.push(part(rule, target.as_slice(), false));
    }
    let (mut refusals, mut refusal_sinks) = (Vec::new(), BTreeMap::new());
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
                sink: LabelSet::default(),
            };
            refusal_sinks.insert(
                (target.object_type.clone(), target.property.clone()),
                LabelSet::default(),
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
            let schema = view
                .path_label(catalog, path)
                .unwrap_or_else(|| every.clone());
            let mut parts = vec![LabelExpr::Static { label: schema }];
            if rows.contains_key(path) {
                parts.push(LabelExpr::RowMarkings { path: path.clone() });
            }
            if links.contains_key(path) {
                parts.push(LabelExpr::LinkMarkings { path: path.clone() });
            }
            ImplicitRead {
                guard,
                label: LabelExpr::Join { parts },
            }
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
    Summaries {
        main: joined(main, implicit),
        refusals: joined(refusals, Vec::new()),
        refusal_sinks,
    }
}

fn joined(parts: Vec<IfcSummary>, implicit_reads: Vec<ImplicitRead>) -> IfcSummary {
    let (mut commit, mut write_set) = (Vec::new(), Vec::new());
    let mut out = IfcSummary {
        commit_pc: LabelExpr::Static {
            label: LabelSet::default(),
        },
        write_set_pc: LabelExpr::Static {
            label: LabelSet::default(),
        },
        writes: Vec::new(),
        implicit_reads,
        declassify: Vec::new(),
    };
    for part in parts {
        commit.push(part.commit_pc);
        write_set.push(part.write_set_pc);
        out.writes.extend(part.writes);
        out.implicit_reads.extend(part.implicit_reads);
        out.declassify.extend(part.declassify);
    }
    out.commit_pc = LabelExpr::Join { parts: commit };
    out.write_set_pc = LabelExpr::Join { parts: write_set };
    out
}

pub(super) fn core(ty: &CoreType, value: &RuntimeValue) -> Option<Value> {
    match (ty, value) {
        (CoreType::Option { .. }, RuntimeValue::Null) => Some(Value::None),
        (CoreType::Option { inner }, present) => {
            core(inner, present).map(|v| Value::Some(Box::new(v)))
        }
        (CoreType::Bool, RuntimeValue::Bool(flag)) => Some(Value::Bool(*flag)),
        (CoreType::Int(_), RuntimeValue::Number(number)) => {
            number.to_string().parse().ok().map(Value::Int)
        }
        (CoreType::Decimal(decimal), RuntimeValue::Number(number)) => {
            rescale(Dec::parse(&number.to_string())?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Decimal(decimal), RuntimeValue::String(text)) => {
            rescale(Dec::parse(text)?, decimal.scale).map(Value::Dec)
        }
        (CoreType::Quantity(quantity), RuntimeValue::Number(number)) => {
            rescale(Dec::parse(&number.to_string())?, quantity.amount.scale).map(Value::Dec)
        }
        (CoreType::Quantity(quantity), RuntimeValue::String(text)) => {
            rescale(Dec::parse(text)?, quantity.amount.scale).map(Value::Dec)
        }
        (
            CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency,
            RuntimeValue::String(text),
        ) => Some(Value::Text(text.clone())),
        (CoreType::Date, RuntimeValue::String(text)) => Date::parse(text).map(Value::Date),
        (
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt,
            _,
        ) => None,
    }
}

pub(super) fn runtime<X>(value: &Value, ty: &CoreType) -> Result<RuntimeValue, Refused<X>> {
    let fail = || unwired("a v2 value has no stored form");
    match (value, ty) {
        (Value::Dec(number), CoreType::Decimal(decimal)) => {
            let scaled = rescale(*number, decimal.scale).ok_or_else(fail)?;
            Ok(RuntimeValue::String(scaled.to_string()))
        }
        (Value::Dec(number), _) => Ok(RuntimeValue::String(number.to_string())),
        (Value::Bool(flag), _) => Ok(RuntimeValue::Bool(*flag)),
        (Value::Int(number), _) => {
            RuntimeValue::from_json_text(number.to_string()).map_err(|_e| fail())
        }
        (Value::Text(text), _) => Ok(RuntimeValue::String(text.clone())),
        (Value::Date(date), _) => Ok(RuntimeValue::String(date.to_string())),
        (Value::None, _) => Ok(RuntimeValue::Null),
        (Value::Some(inner), _) => runtime(inner, present(ty)),
        (Value::Json(text), _) => RuntimeValue::from_json_text(text).map_err(|_e| fail()),
        (Value::List(_) | Value::Record(_) | Value::Instant(_) | Value::Duration(_), _) => {
            Err(fail())
        }
    }
}

pub(super) fn rule_refusal<X>(rule: &Rule, code: &str) -> Refused<X> {
    typed(
        code,
        RefusalCategory::Precondition,
        &format!("{} cannot be evaluated", rule.id),
    )
}

/// `number` at `scale` decimal places, exactly; `None` when it has more.
fn rescale(number: Dec, scale: u8) -> Option<Dec> {
    let grow = scale.checked_sub(number.scale())?;
    let factor = 10_i128.checked_pow(u32::from(grow))?;
    Dec::new(number.mantissa().checked_mul(factor)?, scale)
}

fn present(ty: &CoreType) -> &CoreType {
    match ty {
        CoreType::Option { inner } => inner,
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => ty,
    }
}

/// Decode typed data from IR JSON, keeping every exact integer an integer.
///
/// # Errors
/// The value does not have the shape of `T`.
pub(super) fn decode<T: DeserializeOwned>(value: JsonValue) -> Result<T, String> {
    T::deserialize(value.into_deserializer()).map_err(|e: serde::de::value::Error| e.to_string())
}
