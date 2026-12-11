//! Enforcement of the `norn.v2/1.0.0` extension `@norn/authoring/v2` envelopes carry.
//!
//! Every action program and entity law is admitted by `norn-core` ([`ProgramFacts`])
//! and summarized by v2 IFC: writes flow to property markings, refusals and commit
//! decisions (`commit_pc`) are public sinks, and governing laws join `commit_pc`
//! unless [`law_flow::framed`] or linear-identity [`law_flow::holds`].
//! `Norn.declassify` requires a policy `reveal` or `declassify` grant on an audited
//! action; `Norn.view` (`view`) requires `reveal` grants only.

mod connector_binding;
mod flow_text;
pub mod law_flow;
mod view;

use flow_text::{describe, release};

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{CoreEnv, ErrorCode};
use norn_ir::access::{
    AccessCondition, AccessRule, decode_policy_declassify_rules, decode_policy_reveal_rules,
};
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{ImplicitRead, IntegrityLevel, LabelExpr, LabelSet, grants_endorse};
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3};
use norn_ir::v2::proof::DiagnosticWitness as FlowWitness;
use norn_ir::{ArtifactEnvelope, DiagnosticSeverity, MarkingId};
use serde_json::Value;

use crate::ifc::v2::admission::{ActionFlows, AdmissionRefusal, ProgramFacts};
use crate::ifc::v2::lattice::LabelCatalog;
use crate::ifc::v2::summary::{DeclassifyGuard, WriteTarget};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, RemediationHint, Span};

/// The extension slot every v2 envelope carries its declaration in.
pub const EXTENSION_KEY: &str = "norn.v2/1.0.0";

/// Diagnostic codes of the v2 extension checks.
pub mod codes {
    /// A v2 program fails core admission.
    pub const CORE_ADMIT: &str = "v2.core.admit";
    /// A `Norn.match` may find no arm.
    pub const MATCH_NON_EXHAUSTIVE: &str = "v2.match.non_exhaustive";
    /// Two arms of a `unique` `Norn.match` both match some value.
    pub const MATCH_OVERLAP: &str = "v2.match.overlap";
    /// A marked value flows to a sink its markings do not allow.
    pub const IFC_FLOW: &str = "v2.ifc.flow";
    /// A modelled action admits a step the claim store would refuse on a
    /// consumed object whose lifecycle still lets it act.
    pub const MC_CLAIM_FAULT: &str = "v2.mc.claim_fault";
    /// Modelled steps reach a state that violates a v2 invariant or law.
    pub const MC_LAW_VIOLATION: &str = "v2.mc.law_violation";
    /// Modelled steps leave a linear object live with no step that can ever
    /// consume it.
    pub const MC_STRANDED_LINEAR: &str = "v2.mc.stranded_linear";
    /// Modelled steps leave an object in a non-terminal lifecycle state no
    /// step can ever leave.
    pub const MC_DEADLOCK: &str = "v2.mc.deadlock";
}

/// Markings a policy lets some role reveal, each with the roles that may.
type Grants = BTreeMap<String, BTreeSet<String>>;

/// The fuel a v2 program may spend.
const BUDGET: u64 = 1_000_000;
/// The JSON pointer of the extension slot in a payload.
pub(crate) const EXT: &str = "/extensions/norn.v2~11.0.0";
/// The JSON pointer of the extension slot in an envelope.
pub(crate) const SLOT: &str = "/payload/extensions/norn.v2~11.0.0";

/// One v2 law and whether core admission admitted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2Law {
    /// The envelope declaring the law.
    pub artifact_id: String,
    /// The law's rule id.
    pub law_id: String,
    /// Why core admission refused the law, or `None` when it was admitted.
    pub refusal: Option<String>,
}

/// Every v2 invariant, law and ledger law of `artifacts`, in order, with its
/// core admission outcome.
#[must_use]
pub fn v2_laws(artifacts: &[ArtifactEnvelope]) -> Vec<V2Law> {
    let mut out = Vec::new();
    for (artifact, payload) in extensions(artifacts) {
        for (_, rule) in laws(at(&payload, EXT)) {
            let law_id = at(&rule, "/ruleId").as_str().unwrap_or_default().to_owned();
            let refusal = match decode(&rule) {
                Ok(payload) => ProgramFacts::admit_rule(&payload, &env(&payload.slice))
                    .err()
                    .map(|refusal| refusal.to_string()),
                Err(error) => Some(error),
            };
            out.push(V2Law {
                artifact_id: artifact.artifact_id.clone(),
                law_id,
                refusal,
            });
        }
    }
    out
}

/// Admit every v2 program of `artifacts`, check each action program's
/// information flow against the markings `base` and `artifacts` declare, and
/// model-check the v2 domain they declare together (`v2_mc`).
#[must_use]
pub fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let candidates = extensions(artifacts);
    if candidates.is_empty() {
        return Vec::new();
    }
    let pool: Vec<&ArtifactEnvelope> = base.iter().chain(artifacts).collect();
    let world = World::new(&pool);
    let mut out = Vec::new();
    for (artifact, payload) in &candidates {
        let ext = at(payload, EXT);
        let mut site = Site {
            artifact: &artifact.artifact_id,
            out: &mut out,
        };
        for (suffix, msg) in law_flow::bad_timezones(ext) {
            site.push(codes::CORE_ADMIT, &format!("{SLOT}{suffix}"), msg);
        }
        if let Some(action) = ext.get("action") {
            world.action(&mut site, payload, action);
        }
        for (index, view) in array(at(ext, "/views")).iter().enumerate() {
            world.view(&mut site, index, view, at(ext, "/object/name").as_str());
        }
        for (pointer, rule) in laws(ext) {
            if let Some((payload, facts)) = site.admit(&pointer, &rule, &env_of(&rule)) {
                site.matches(&pointer, &payload.rule_id, &facts);
            }
        }
    }
    let declared: Vec<_> = pool.iter().map(|a| (*a, payload_json(a))).collect();
    let named: BTreeSet<_> = candidates
        .iter()
        .map(|(a, _)| a.artifact_id.as_str())
        .collect();
    out.extend(connector_binding::check(&candidates, &pool));
    out.extend(crate::v2_mc::check(&declared, &named));
    out
}

/// The marking catalog, v2 object declarations and policies of a pool.
struct World {
    catalog: LabelCatalog,
    /// Every declared marking: the fail-closed label of a path no schema resolves.
    every: LabelSet,
    objects: BTreeMap<String, Value>,
    /// Every v2 invariant, law and ledger law of each object type.
    governed: BTreeMap<String, Vec<Value>>,
    /// The markings each access policy lets some role reveal, with those roles.
    policies: BTreeMap<String, Grants>,
    /// The markings each access policy lets some role reveal or declassify.
    declassifies: BTreeMap<String, Grants>,
}

/// Where findings of one envelope go.
struct Site<'a> {
    artifact: &'a str,
    out: &'a mut Vec<Diagnostic>,
}

/// One action program and where its value flows.
struct Program<'a> {
    pointer: String,
    rule: &'a Value,
    sink: Sink,
}

enum Sink {
    Write {
        binding: String,
        object_type: String,
        property: String,
    },
    Refusal {
        code: String,
        member: String,
    },
}

/// Who may declassify in one action: its ledger, policy, scope and the
/// markings that policy lets some role reveal.
struct Audit<'a> {
    ledger: Option<&'a str>,
    access: Option<&'a str>,
    scope: &'a [String],
    grants: &'a Grants,
}

impl Audit<'_> {
    fn guard<'r>(&'r self, rules: &'r BTreeMap<String, LabelSet>) -> DeclassifyGuard<'r> {
        DeclassifyGuard {
            ledger_category: self.ledger,
            access_policy: self.access,
            scope_required: self.scope,
            rules,
            endorse_granted: self.grants.keys().any(|marking| grants_endorse(marking)),
        }
    }
}

impl World {
    fn new(pool: &[&ArtifactEnvelope]) -> Self {
        let markings = crate::markings::marking_catalog(pool.iter().copied());
        let mut objects = BTreeMap::new();
        let mut governed = BTreeMap::new();
        let mut policies = BTreeMap::new();
        let mut declassifies = BTreeMap::new();
        for artifact in pool {
            let payload = payload_json(artifact);
            if let Some(ext) = payload.pointer(EXT)
                && let Some(object) = ext.get("object")
                && let Some(name) = at(object, "/name").as_str()
            {
                objects.insert(name.to_owned(), object.clone());
                let rules = laws(ext).into_iter().map(|(_, rule)| rule).collect();
                governed.insert(name.to_owned(), rules);
            } else if let Some((name, object)) = law_flow::entity_object_shape(&payload) {
                objects.entry(name).or_insert(object);
            }
            if let Some(id) = at(&payload, "/policyId").as_str()
                && let Ok(mut rules) = decode_policy_reveal_rules(artifact)
            {
                policies.insert(id.to_owned(), grants(&rules));
                if let Ok(extra) = decode_policy_declassify_rules(artifact) {
                    rules.extend(extra);
                }
                declassifies.insert(id.to_owned(), grants(&rules));
            }
        }
        let catalog = LabelCatalog::new(markings.values());
        let every = catalog.label(markings.keys()).unwrap_or_default();
        Self {
            catalog,
            every,
            objects,
            governed,
            policies,
            declassifies,
        }
    }

    /// The reads of every law governing a row `action` consumes, produces
    /// or writes: the commit refuses when one fails, so each bounds the
    /// commit and every write. A read of a property the action writes on
    /// that row carries the write's label; a total law that is a linear
    /// identity over the action's writes, or a [`law_flow::framed`] one,
    /// reads nothing. Each law that reads a marked value is paired with the
    /// label its reads carry, so a flow it taints can name it.
    fn governing(
        &self,
        action: &Value,
        writes: &law_flow::Writes,
    ) -> (Vec<ImplicitRead>, Vec<(String, LabelSet)>) {
        let shape = law_flow::Bindings::of_action(action, &self.objects);
        let (mut out, mut laws) = (Vec::new(), BTreeMap::<String, LabelSet>::new());
        for (binding, object_type) in law_flow::written(action) {
            for rule in self.governed.get(object_type).into_iter().flatten() {
                let Some(core) = decode(rule).ok().and_then(|payload| payload.program) else {
                    continue;
                };
                let trigger = trigger(rule);
                let total = || {
                    decode(rule)
                        .ok()
                        .and_then(|payload| ProgramFacts::admit_rule(&payload, &env_of(rule)).ok())
                        .is_some_and(|facts| facts.total())
                };
                let governs = (trigger.as_str(), binding);
                if law_flow::framed(&core, governs, writes, &shape)
                    || (law_flow::holds(&core, governs, writes, &shape) && total())
                {
                    continue;
                }
                let slice = aliases(rule);
                let mut read = LabelSet::default();
                each_op(&core, &mut |op| {
                    if let Op::Read { path } | Op::Exists { path } = op {
                        let key = (binding.to_owned(), path.property.as_str().to_owned());
                        let label = match writes.get(&key) {
                            Some(write) if path.alias == trigger && path.hops.is_empty() => {
                                self.row(object_type).map_or_else(
                                    |_| self.every.clone(),
                                    |row| self.catalog.join(&row, &write.label),
                                )
                            }
                            _ => self
                                .read(&slice, path)
                                .unwrap_or_else(|| self.every.clone()),
                        };
                        read = self.catalog.join(&read, &label);
                        out.push(ImplicitRead {
                            guard: ValueId::from_raw(0),
                            label: LabelExpr::Static { label },
                        });
                    }
                });
                if !self.catalog.flows_to(&read, &LabelSet::default()) {
                    let id = at(rule, "/ruleId").as_str().unwrap_or_default().to_owned();
                    let entry = laws.entry(id).or_default();
                    *entry = self.catalog.join(entry, &read);
                }
            }
        }
        (out, laws.into_iter().collect())
    }

    /// The label and program of every property `action` writes, per
    /// binding: each write program summarized alone, as the value a law
    /// governing that row reads in the post-state.
    fn writes(&self, action: &Value, env: &CoreEnv, audit: &Audit<'_>) -> law_flow::Writes {
        let aliases = aliases(action);
        let mut out = law_flow::Writes::new();
        for program in programs(action) {
            let Sink::Write {
                binding,
                object_type,
                property,
            } = program.sink
            else {
                continue;
            };
            let Some((output, facts)) = decode(program.rule).ok().and_then(|payload| {
                let facts = ProgramFacts::admit_rule(&payload, env).ok()?;
                Some((payload.output, facts))
            }) else {
                out.insert(
                    (binding, property),
                    law_flow::Written {
                        label: self.every.clone(),
                        program: None,
                        output: None,
                    },
                );
                continue;
            };
            let core = facts.admitted().program();
            let schema = self.schema(core, &aliases);
            let approved = approved(core, audit.grants);
            let target = WriteTarget {
                object_type: ObjectTypeName(object_type.clone()),
                property: PropertyId(property.clone()),
                value: core.body.result,
                sink: self.sink(&object_type, &property).unwrap_or_default(),
            };
            let flows = ActionFlows {
                preconditions: &[],
                identity: &[],
                writes: std::slice::from_ref(&target),
                governing: &[],
                declassify: audit.guard(&approved),
                schema: &schema,
            };
            let report = facts.summarize(&self.catalog, &flows);
            let label = report.summary.writes.first().map_or_else(
                || self.every.clone(),
                |site| self.floor(&site.label, &schema),
            );
            let program = Some(core.clone());
            let output = Some(output);
            out.entry((binding, property))
                .and_modify(|written| {
                    written.label = self.catalog.join(&written.label, &label);
                    written.program = None;
                    written.output = None;
                })
                .or_insert(law_flow::Written {
                    label,
                    program,
                    output,
                });
        }
        out
    }

    /// [`describe`] of `expr`, naming each governing law whose marked reads
    /// its static part carries.
    fn blame(&self, expr: &LabelExpr, laws: &[(String, LabelSet)]) -> String {
        fn statics(catalog: &LabelCatalog, expr: &LabelExpr, acc: LabelSet) -> LabelSet {
            match expr {
                LabelExpr::Static { label } => catalog.join(&acc, label),
                LabelExpr::RowMarkings { .. } | LabelExpr::LinkMarkings { .. } => acc,
                LabelExpr::Join { parts } => parts
                    .iter()
                    .fold(acc, |acc, part| statics(catalog, part, acc)),
                LabelExpr::Endorsed { label } => {
                    let inner = statics(catalog, label, LabelSet::default());
                    catalog.join(&acc, &LabelCatalog::endorse(&inner))
                }
            }
        }
        let carried = statics(&self.catalog, expr, LabelSet::default());
        let named: Vec<&str> = laws
            .iter()
            .filter(|(_, label)| self.catalog.flows_to(label, &carried))
            .map(|(id, _)| id.as_str())
            .collect();
        if named.is_empty() {
            describe(expr)
        } else {
            format!(
                "{} read by governing Norn.law {}",
                describe(expr),
                named.join(", ")
            )
        }
    }

    fn action(&self, site: &mut Site<'_>, payload: &Value, action: &Value) {
        let action_id = at(action, "/contract/actionId")
            .as_str()
            .unwrap_or_default();
        let access = at(action, "/access").as_str();
        let scope: Vec<String> = strings(at(payload, "/scopeRequired"));
        let ledgered = at(payload, "/ledgered").as_bool() == Some(true);
        let none = Grants::new();
        let audit = Audit {
            ledger: ledgered.then_some(action_id),
            access,
            scope: &scope,
            grants: access
                .and_then(|id| self.declassifies.get(id))
                .unwrap_or(&none),
        };
        let aliases = aliases(action);
        let core_env = CoreEnv {
            aliases: aliases
                .keys()
                .map(|alias| (alias.clone(), ReadSource::Snapshot))
                .collect(),
            budget: BUDGET,
        };
        let writes = self.writes(action, &core_env, &audit);
        let (governing, laws) = self.governing(action, &writes);
        let mut deciders = Vec::new();
        let mut untrusted_decider = false;
        for program in programs(action) {
            let Some((rule, facts)) = site.admit(&program.pointer, program.rule, &core_env) else {
                continue;
            };
            site.matches(&program.pointer, &rule.rule_id, &facts);
            let core = facts.admitted().program();
            let schema = self.schema(core, &aliases);
            let approved = approved(core, audit.grants);
            let guard = audit.guard(&approved);
            let result = core.body.result;
            let (object_type, property, sink) = match &program.sink {
                Sink::Write {
                    object_type,
                    property,
                    ..
                } => match self.sink(object_type, property) {
                    Ok(label) => (object_type.clone(), property.clone(), label),
                    Err(reason) => {
                        site.push(
                            codes::IFC_FLOW,
                            &program.pointer,
                            format!("{} writes {object_type}.{property}, {reason}", rule.rule_id),
                        );
                        continue;
                    }
                },
                Sink::Refusal { code, member } => {
                    (code.clone(), member.clone(), LabelSet::default())
                }
            };
            let target = WriteTarget {
                object_type: ObjectTypeName(object_type.clone()),
                property: PropertyId(property.clone()),
                value: result,
                sink,
            };
            let refusal = matches!(&program.sink, Sink::Refusal { member, .. } if member == "when");
            let preconditions = if refusal { vec![result] } else { Vec::new() };
            let flows = ActionFlows {
                preconditions: &preconditions,
                identity: &[],
                writes: std::slice::from_ref(&target),
                governing: &governing,
                declassify: guard,
                schema: &schema,
            };
            let report = facts.summarize(&self.catalog, &flows);
            if !self.public(&report.summary.commit_pc, &schema) {
                untrusted_decider |= self.untrusted(&report.summary.commit_pc, &schema);
                deciders.push(report.summary.commit_pc);
            }
            for finding in report.findings {
                let FlowWitness::IfcFlowPath { source, .. } = finding else {
                    continue;
                };
                let clears = release(self.untrusted(&source, &schema));
                let sink = match &program.sink {
                    Sink::Write { .. } => format!("property {object_type}.{property}"),
                    Sink::Refusal { .. } => format!("refusal {object_type} ({property})"),
                };
                site.push(
                    codes::IFC_FLOW,
                    &program.pointer,
                    format!(
                        "{}: {} flows into {sink} without an approved, audited {clears}",
                        rule.rule_id,
                        self.blame(&source, &laws)
                    ),
                );
            }
        }
        if !deciders.is_empty() {
            let decider = LabelExpr::Join { parts: deciders };
            let clears = release(untrusted_decider);
            site.commits(action_id, &self.blame(&decider, &laws), clears);
        }
    }

    /// Whether the least label `expr` carries is untrusted, so only an
    /// endorsement can clear it.
    fn untrusted(&self, expr: &LabelExpr, schema: &BTreeMap<ReadPath, LabelSet>) -> bool {
        matches!(
            self.floor(expr, schema).integrity,
            IntegrityLevel::Untrusted
        )
    }

    /// Whether the least label `expr` carries is public.
    fn public(&self, expr: &LabelExpr, schema: &BTreeMap<ReadPath, LabelSet>) -> bool {
        let floor = self.floor(expr, schema);
        self.catalog.flows_to(&floor, &LabelSet::default())
    }

    /// The least label `expr` carries: its static part joined with the schema
    /// label of every row it reads, and every marking for a row the schema
    /// does not resolve.
    fn floor(&self, expr: &LabelExpr, schema: &BTreeMap<ReadPath, LabelSet>) -> LabelSet {
        match expr {
            LabelExpr::Static { label } => label.clone(),
            LabelExpr::RowMarkings { path } => schema
                .get(path)
                .cloned()
                .unwrap_or_else(|| self.every.clone()),
            LabelExpr::LinkMarkings { .. } => LabelSet::default(),
            LabelExpr::Join { parts } => parts.iter().fold(LabelSet::default(), |acc, part| {
                self.catalog.join(&acc, &self.floor(part, schema))
            }),
            LabelExpr::Endorsed { label } => LabelCatalog::endorse(&self.floor(label, schema)),
        }
    }

    /// The declared label of `object_type.property`: its own and its row's
    /// markings. An object type no v2 declaration declares has no sink.
    fn sink(&self, object_type: &str, property: &str) -> Result<LabelSet, String> {
        let row = self.row(object_type)?;
        let object = at(
            self.objects.get(object_type).unwrap_or(&NULL),
            "/properties",
        );
        let own = self.marked(at(member(object, property), "/markings"))?;
        Ok(self.catalog.join(&row, &own))
    }

    /// The object-level markings of `object_type`.
    fn row(&self, object_type: &str) -> Result<LabelSet, String> {
        let object = self
            .objects
            .get(object_type)
            .ok_or_else(|| format!("whose object type {object_type} no v2 declaration declares"))?;
        self.marked(at(object, "/markings"))
    }

    fn marked(&self, ids: &Value) -> Result<LabelSet, String> {
        let ids: Vec<MarkingId> = strings(ids).into_iter().map(MarkingId).collect();
        self.catalog.label(&ids).map_err(|unknown| {
            format!("whose marking {:?} the catalog does not declare", unknown.0)
        })
    }

    /// The declared label of `path`: the markings of every object it passes
    /// through and of the property it reads.
    fn read(&self, aliases: &BTreeMap<String, String>, path: &ReadPath) -> Option<LabelSet> {
        let mut object_type = aliases.get(&path.alias)?.clone();
        let mut label = self.row(&object_type).ok()?;
        for hop in &path.hops {
            let links = at(self.objects.get(&object_type)?, "/links");
            object_type = at(member(links, hop.as_str()), "/target")
                .as_str()?
                .to_owned();
            label = self.catalog.join(&label, &self.row(&object_type).ok()?);
        }
        let own = self.sink(&object_type, path.property.as_str()).ok()?;
        Some(self.catalog.join(&label, &own))
    }

    /// The declared label of every path `core` reads, through its links; every
    /// marking for a path no declaration resolves.
    fn schema(
        &self,
        core: &CoreProgram,
        aliases: &BTreeMap<String, String>,
    ) -> BTreeMap<ReadPath, LabelSet> {
        let mut paths = BTreeSet::new();
        each_op(core, &mut |op| {
            if let Op::Read { path } | Op::Exists { path } = op {
                paths.insert(path.clone());
            }
        });
        paths
            .into_iter()
            .map(|path| {
                let label = self
                    .read(aliases, &path)
                    .unwrap_or_else(|| self.every.clone());
                (path, label)
            })
            .collect()
    }
}

impl Site<'_> {
    fn push(&mut self, code: &'static str, pointer: &str, message: String) {
        let severity = crate::codes::lookup(code)
            .map_or(DiagnosticSeverity::Error, |entry| entry.severity.clone());
        self.out.push(Diagnostic {
            code: DiagnosticCode::new(code),
            severity,
            message,
            span: Some(Span::pointer(pointer.to_owned())),
            artifact_id: Some(self.artifact.to_owned()),
            remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            witness: None,
        });
    }

    /// Report an action whose commit or refusal depends on the marked values
    /// `deciders` name: the caller observes which way it went.
    fn commits(&mut self, action_id: &str, decider: &str, release: &str) {
        self.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action"),
            format!(
                "{action_id}: whether it commits or refuses depends on {decider}, which the caller observes; make the operations on it total or {release} it first"
            ),
        );
    }

    /// Decode and admit one rule, reporting why it fails.
    fn admit(
        &mut self,
        pointer: &str,
        rule: &Value,
        env: &CoreEnv,
    ) -> Option<(RulePayloadV3, ProgramFacts)> {
        let payload = match decode(rule) {
            Ok(payload) => payload,
            Err(error) => {
                self.push(codes::CORE_ADMIT, pointer, error);
                return None;
            }
        };
        match ProgramFacts::admit_rule(&payload, env) {
            Ok(facts) => Some((payload, facts)),
            Err(refusal) => {
                let code = match &refusal {
                    AdmissionRefusal::Core(error) if error.code == ErrorCode::Overlap => {
                        codes::MATCH_OVERLAP
                    }
                    AdmissionRefusal::Core(_)
                    | AdmissionRefusal::Lowering(_)
                    | AdmissionRefusal::NoProgram => codes::CORE_ADMIT,
                };
                self.push(code, pointer, format!("{}: {refusal}", payload.rule_id));
                None
            }
        }
    }

    /// Report every match of `facts` that may find no arm or, under `unique`, two.
    fn matches(&mut self, pointer: &str, rule_id: &str, facts: &ProgramFacts) {
        let core = facts.admitted().program();
        for (table, report) in facts.admitted().match_reports() {
            let policy = core.tables.get(*table).map(|spec| spec.hit_policy);
            if policy == Some(HitPolicyV3::Unique) && !report.overlaps.is_empty() {
                self.push(
                    codes::MATCH_OVERLAP,
                    pointer,
                    format!(
                        "{rule_id}: arms {:?} of a unique Norn.match both match some value",
                        report.overlaps
                    ),
                );
            }
            if policy == Some(HitPolicyV3::Collect) {
                continue;
            }
            let uncovered = match &report.exhaustiveness {
                Exhaustiveness::Exhaustive => continue,
                Exhaustiveness::Missing { rows } => format!("{} uncovered row(s)", rows.len()),
                Exhaustiveness::TooLarge { bound } => {
                    format!("a scrutinee space over {bound} values")
                }
            };
            self.push(
                codes::MATCH_NON_EXHAUSTIVE,
                pointer,
                format!("{rule_id}: a Norn.match may find no arm ({uncovered}); add a final P.any() arm or cover every value"),
            );
        }
    }
}

/// The slice alias a law names its governed row by.
fn trigger(rule: &Value) -> String {
    array(at(rule, "/slice"))
        .iter()
        .find(|entry| at(entry, "/key").as_str() == Some("triggerObject"))
        .and_then(|entry| at(entry, "/name").as_str())
        .unwrap_or_default()
        .to_owned()
}

/// The object type of every binding and slice alias of `action`.
fn aliases(action: &Value) -> BTreeMap<String, String> {
    let entries = array(at(action, "/contract/bindings"))
        .iter()
        .chain(array(at(action, "/slice")));
    entries
        .filter_map(|entry| {
            let name = at(entry, "/name").as_str()?;
            Some((
                name.to_owned(),
                at(entry, "/objectType").as_str()?.to_owned(),
            ))
        })
        .collect()
}

/// The `"<marking>/<purpose>"` declassifications of `core` whose marking a
/// role may reveal, each approved to release into the empty label. The
/// summary still checks that the released value carries nothing beyond
/// `<marking>`.
fn approved(core: &CoreProgram, grants: &Grants) -> BTreeMap<String, LabelSet> {
    declassifications(core)
        .into_iter()
        .filter(|rule| {
            law_flow::canonical_declassify_rule(rule)
                .is_some_and(|(marking, _)| granted(grants, marking))
        })
        .map(|rule| (rule, LabelSet::default()))
        .collect()
}

/// The markings `rules` let some role reveal, each with the roles that may; a
/// rule naming no role reveals nothing.
fn grants(rules: &[AccessRule]) -> Grants {
    let mut out = Grants::new();
    for rule in rules {
        let mut revealers = BTreeSet::new();
        let mut markings = Vec::new();
        for condition in &rule.all_of {
            match condition {
                AccessCondition::Role(role) => revealers.extend(role.any_of.iter().cloned()),
                AccessCondition::Marking(marking) => {
                    markings.extend(marking.any_of.iter().map(|id| id.as_str().to_owned()));
                }
                AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Entitlement(_) => {}
            }
        }
        if revealers.is_empty() {
            continue;
        }
        for marking in markings {
            out.entry(marking)
                .or_default()
                .extend(revealers.iter().cloned());
        }
    }
    out
}

/// Whether `grants` reveal `marking`: a grant of a marking covers itself and
/// its dotted descendants.
fn granted(grants: &Grants, marking: &str) -> bool {
    marking
        .match_indices('.')
        .filter_map(|(dot, _)| marking.get(..dot))
        .chain([marking])
        .any(|prefix| grants.contains_key(prefix))
}

/// Every write, refusal condition and refusal payload program of `action`.
fn programs(action: &Value) -> Vec<Program<'_>> {
    let base = format!("{SLOT}/action");
    let mut out = Vec::new();
    for (index, write) in array(at(action, "/writes")).iter().enumerate() {
        out.push(Program {
            pointer: format!("{base}/writes/{index}/rule"),
            rule: at(write, "/rule"),
            sink: Sink::Write {
                binding: at(write, "/binding")
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                object_type: at(write, "/objectType")
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                property: at(write, "/property")
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            },
        });
    }
    for (index, guard) in array(at(action, "/preconditions")).iter().enumerate() {
        let code = at(guard, "/refusal")
            .as_str()
            .unwrap_or_default()
            .to_owned();
        out.push(Program {
            pointer: format!("{base}/preconditions/{index}/rule"),
            rule: at(guard, "/rule"),
            sink: Sink::Refusal {
                code: code.clone(),
                member: "when".to_owned(),
            },
        });
        for (field, rule) in at(guard, "/payload").as_object().into_iter().flatten() {
            out.push(Program {
                pointer: format!("{base}/preconditions/{index}/payload/{field}"),
                rule,
                sink: Sink::Refusal {
                    code: code.clone(),
                    member: field.clone(),
                },
            });
        }
    }
    out
}

/// Every v2 invariant, law and ledger law of one extension, with its pointer.
pub(crate) fn laws(ext: &Value) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for (index, rule) in array(at(ext, "/object/invariants")).iter().enumerate() {
        out.push((format!("{SLOT}/object/invariants/{index}"), rule.clone()));
    }
    for (index, rule) in array(at(ext, "/laws")).iter().enumerate() {
        out.push((format!("{SLOT}/laws/{index}"), rule.clone()));
    }
    for (index, ledger) in array(at(ext, "/ledgers")).iter().enumerate() {
        if at(ledger, "/law").is_object() {
            out.push((
                format!("{SLOT}/ledgers/{index}/law"),
                at(ledger, "/law").clone(),
            ));
        }
    }
    out
}

pub(crate) fn decode(rule: &Value) -> Result<RulePayloadV3, String> {
    serde_json::from_value(rule.clone())
        .map_err(|error| format!("v2 rule does not decode: {error}"))
}

fn env_of(rule: &Value) -> CoreEnv {
    decode(rule).map_or_else(|_| env(&[]), |payload| env(&payload.slice))
}

fn env(slice: &[norn_ir::SliceDeclaration]) -> CoreEnv {
    CoreEnv {
        aliases: slice
            .iter()
            .map(|entry| (entry.name.clone(), ReadSource::Snapshot))
            .collect(),
        budget: BUDGET,
    }
}

/// Every envelope of `artifacts` carrying the extension, with its payload JSON.
fn extensions(artifacts: &[ArtifactEnvelope]) -> Vec<(&ArtifactEnvelope, Value)> {
    artifacts
        .iter()
        .map(|artifact| (artifact, payload_json(artifact)))
        .filter(|(_, payload)| payload.pointer(EXT).is_some())
        .collect()
}

fn payload_json(artifact: &ArtifactEnvelope) -> Value {
    serde_json::to_value(artifact.payload.to_json_value()).map_or(Value::Null, exact)
}

/// `value` with every integral number an integer again: envelope payloads
/// hold binary64 numbers, and v2 types and ids decode only from integers.
fn exact(value: Value) -> Value {
    match value {
        Value::Number(number) => number
            .to_string()
            .strip_suffix(".0")
            .and_then(|text| text.parse::<i64>().ok())
            .map_or(Value::Number(number), Value::from),
        Value::Array(items) => Value::Array(items.into_iter().map(exact).collect()),
        Value::Object(members) => Value::Object(
            members
                .into_iter()
                .map(|(name, member)| (name, exact(member)))
                .collect(),
        ),
        other @ (Value::Null | Value::Bool(_) | Value::String(_)) => other,
    }
}

/// The JSON `null` a missing member reads as.
static NULL: Value = Value::Null;

/// `value` at JSON `pointer`, or `null`.
pub(crate) fn at<'v>(value: &'v Value, pointer: &str) -> &'v Value {
    value.pointer(pointer).unwrap_or(&NULL)
}

/// The member `name` of `value`, or `null`.
fn member<'v>(value: &'v Value, name: &str) -> &'v Value {
    value.get(name).unwrap_or(&NULL)
}

pub(crate) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[][..], Vec::as_slice)
}

fn strings(value: &Value) -> Vec<String> {
    array(value)
        .iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// Visit every operation of `core`: its body, branches, fold steps and match arms.
pub(crate) fn each_op<'a>(core: &'a CoreProgram, visit: &mut impl FnMut(&'a Op)) {
    each_block_op(&core.body, visit);
    for table in core.tables.iter() {
        for arm in table.arms.iter() {
            each_block_op(&arm.body, visit);
            if let Some(guard) = &arm.guard {
                each_block_op(guard, visit);
            }
        }
    }
}

fn each_block_op<'a>(block: &'a Block, visit: &mut impl FnMut(&'a Op)) {
    for binding in &block.lets {
        visit(&binding.op);
        match &binding.op {
            Op::If {
                then, otherwise, ..
            } => {
                each_block_op(then, visit);
                each_block_op(otherwise, visit);
            }
            Op::Fold { step, .. } => each_block_op(step, visit),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

fn declassifications(core: &CoreProgram) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    each_op(core, &mut |op| {
        if let Op::Declassify { rule, .. } = op {
            out.insert(rule.clone());
        }
    });
    out
}
