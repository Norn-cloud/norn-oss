use std::collections::{BTreeMap, BTreeSet};

use norn_core::{AdmittedCore, Value};
use norn_ir::v2::core::{Block, CoreProgram, Let, Op, ReadPath, RulePayloadV3};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Invariant, ObjectTypeName, SliceKey};
use serde_json::Value as Json;

use super::super::agreement::Solver;
use super::super::solver::{
    CoreProofOutcome, GoalContext, core_program::certify_core, prove_core_program,
};
use super::limits::{UpgradeFields, clear_limits, covers, same_kind};
use super::weave::{Resolve, Slot, Slots, Weave, evaluate, text};
use crate::ifc::v2::admission::ProgramFacts;
use crate::residual_slicer::{CertBudget, LawCertificate, LawSite};
use crate::v2_ext::{decode, env, laws, payload_json};

#[derive(Clone)]
pub(crate) struct Declaration {
    pub(crate) pointer: String,
    pub(crate) source: Json,
    standalone: bool,
}

fn may_declare_laws(artifact: &ArtifactEnvelope) -> bool {
    if artifact.kind() == ArtifactKind::Law {
        return true;
    }
    let map = artifact.payload.as_object_map();
    let has_invariants = map
        .get("objectType")
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|object| object.get("invariants"))
        .and_then(norn_ir::JsonValue::as_array)
        .is_some_and(|items| !items.is_empty());
    if has_invariants {
        return true;
    }
    map.get("extensions")
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|ext| ext.get(crate::v2_ext::EXTENSION_KEY))
        .and_then(norn_ir::JsonValue::as_object)
        .is_some_and(|v2| {
            ["laws", "ledgers"].into_iter().any(|key| {
                v2.get(key)
                    .and_then(norn_ir::JsonValue::as_array)
                    .is_some_and(|items| !items.is_empty())
            })
        })
}

pub(crate) fn declarations(
    artifacts: &[ArtifactEnvelope],
) -> BTreeMap<(String, String), Option<Declaration>> {
    let mut out = BTreeMap::new();
    for artifact in artifacts {
        if !may_declare_laws(artifact) {
            continue;
        }
        let payload = payload_json(artifact);
        let mut insert = |id: &str, declaration| {
            out.entry((artifact.artifact_id.clone(), id.to_owned()))
                .and_modify(|entry| *entry = None)
                .or_insert(Some(declaration));
        };
        for (pointer, source) in laws(&payload) {
            let id = source
                .get("ruleId")
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned();
            insert(
                &id,
                Declaration {
                    pointer,
                    source,
                    standalone: false,
                },
            );
        }
        if artifact.kind() == ArtifactKind::Law {
            let id = payload
                .get("id")
                .and_then(Json::as_str)
                .unwrap_or(&artifact.artifact_id)
                .to_owned();
            insert(
                &id,
                Declaration {
                    pointer: "/payload".into(),
                    source: payload,
                    standalone: true,
                },
            );
        }
    }
    out
}

impl Declaration {
    pub(crate) fn rule(&self) -> Option<RulePayloadV3> {
        if !self.standalone {
            return decode(&self.source).ok();
        }
        let source = &self.source;
        if let Some(rule) = source.get("rule") {
            if source.get("response").is_some() || source.get("modality").is_some() {
                return None;
            }
            return decode(rule).ok();
        }
        let modality = source
            .pointer("/modality/kind")
            .or_else(|| source.get("modality"))?
            .as_str()?;
        if !matches!(modality, "always" | "never")
            || source.pointer("/response/kind")?.as_str()? != "predicate"
            || source.get("timing").is_some_and(|v| !v.is_null())
            || source
                .get("exceptions")
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        {
            return None;
        }
        let program: CoreProgram =
            serde_json::from_value(source.pointer("/response/expression")?.clone()).ok()?;
        let subject = source.get("subject")?.as_str()?;
        let snapshot = Invariant::snapshot(ObjectTypeName(subject.to_owned()));
        let mut rule = RulePayloadV3 {
            rule_id: source.get("id")?.as_str()?.to_owned(),
            rule_version: norn_ir::v2::core::RuleVersionV3::default(),
            params: program
                .params
                .iter()
                .map(|p| (p.name.clone(), p.ty.clone()))
                .collect(),
            output: CoreType::Bool,
            slice: vec![snapshot],
            program,
            bound: None,
            on_unknown: norn_ir::v2::closure::LawPolicy::default(),
        };
        let mut combined = Weave::default();
        combined.inputs(&rule.program)?;
        let mut result = weave(&rule, &mut combined, None)?;
        if modality == "never" {
            result = combined.not(result)?;
        }
        if let Some(condition) = source.get("condition").filter(|value| !value.is_null()) {
            rule.program = serde_json::from_value(condition.clone()).ok()?;
            let premise = weave(&rule, &mut combined, None)?;
            result = combined.implies(premise, result)?;
        }
        rule.program = combined.program(result);
        Some(rule)
    }

    pub(crate) fn certify(&self, id: &str, solver: &mut dyn Solver) -> Option<LawCertificate> {
        let rule = self.rule()?;
        if id.is_empty() || id != rule.rule_id {
            return None;
        }
        let (core, _) = predicate(&rule, None)?;
        let site = site(id, &core)?;
        certify_core(&core, site, solver)
    }

    pub(crate) fn attached(&self, id: &str) -> Option<(RulePayloadV3, LawSite)> {
        let rule = self
            .rule()
            .filter(|rule| !self.standalone && !id.is_empty() && id == rule.rule_id)?;
        let (core, _) = predicate(&rule, None)?;
        let site = site(id, &core)?;
        Some((rule, site))
    }

    pub(crate) fn is_standalone(&self) -> bool {
        self.standalone
    }

    pub(crate) fn site_for_rule(rule: &RulePayloadV3) -> Option<LawSite> {
        let (core, _) = predicate(rule, None)?;
        site(&rule.rule_id, &core)
    }

    pub(crate) fn certify_rule(rule: &RulePayloadV3, solver: &mut dyn Solver) -> bool {
        let Some((core, _)) = predicate(rule, None) else {
            return false;
        };
        let Some(site) = site(&rule.rule_id, &core) else {
            return false;
        };
        certify_core(&core, site, solver).is_some()
    }

    fn scope(&self) -> Option<Json> {
        if !self.standalone {
            return None;
        }
        let mut scope = self.source.clone();
        let fields = scope.as_object_mut()?;
        if fields.remove("rule").is_none() {
            fields.remove("response");
            fields.remove("modality");
            fields.remove("condition");
        }
        Some(scope)
    }

    pub(crate) fn implication(
        &self,
        old: &Self,
        fields: &UpgradeFields<'_>,
    ) -> Option<Result<(), BTreeMap<String, String>>> {
        let new_rule = self.rule()?;
        let mut old_rule = old.rule()?;
        if self.scope() != old.scope()
            || new_rule.slice != old_rule.slice
            || new_rule.params != old_rule.params
            || new_rule.rule_id != old_rule.rule_id
            || new_rule.on_unknown.effective() != old_rule.on_unknown.effective()
            || new_rule.bound != old_rule.bound
        {
            return None;
        }
        let new_reads = total_reads(&new_rule)?;
        let old_reads = total_reads(&old_rule)?;
        if without_limits(&new_rule) == without_limits(&old_rule)
            && old_reads.iter().all(|(path, ty)| {
                new_reads.get(path) == Some(ty)
                    || fields
                        .installed(&old_rule, path)
                        .is_some_and(|limit| covers(ty, limit))
            })
        {
            return Some(Ok(()));
        }
        let mut lets = std::mem::take(&mut old_rule.program.body.lets);
        widen_dropped_reads(&mut lets, &old_rule, &new_reads, fields)?;
        old_rule.program.body.lets = lets;
        let (core, reads) = predicate(&old_rule, Some(&new_rule))?;
        let site = site(&old_rule.rule_id, &core)?;
        let context = GoalContext::for_site(&site, site.semantics_version, site.arithmetic_scale);
        match prove_core_program(&core, &context, &CertBudget::default()) {
            CoreProofOutcome::Proved { certificates } if site.covers(&certificates) => Some(Ok(())),
            CoreProofOutcome::Refuted { model }
                if replay(&new_rule, &reads, &model) == Some(true)
                    && replay(&old_rule, &reads, &model) == Some(false) =>
            {
                let mut assignment = BTreeMap::new();
                for (param, value) in core.program().params.iter().zip(model) {
                    assignment.insert(param.name.clone(), text(&value)?);
                }
                Some(Err(assignment))
            }
            CoreProofOutcome::Unknown(_)
            | CoreProofOutcome::Proved { .. }
            | CoreProofOutcome::Refuted { .. } => None,
        }
    }
}

fn total_reads(rule: &RulePayloadV3) -> Option<BTreeMap<ReadPath, CoreType>> {
    let facts = ProgramFacts::admit_rule(rule, &env(&rule.slice)).ok()?;
    facts.total().then(|| facts.admitted().read_types().clone())
}

fn widen_dropped_reads(
    lets: &mut [Let],
    rule: &RulePayloadV3,
    kept: &BTreeMap<ReadPath, CoreType>,
    fields: &UpgradeFields<'_>,
) -> Option<()> {
    for binding in lets {
        if let Op::Read { path } = &binding.op
            && !kept.contains_key(path)
        {
            let installed = fields.installed(rule, path)?;
            let candidate = fields.candidate(rule, path)?;
            if !same_kind(&binding.ty, installed)
                || !covers(&binding.ty, installed)
                || !same_kind(&binding.ty, candidate)
            {
                return None;
            }
            binding.ty = candidate.clone();
        } else if let Op::If {
            then, otherwise, ..
        } = &mut binding.op
        {
            widen_dropped_reads(&mut then.lets, rule, kept, fields)?;
            widen_dropped_reads(&mut otherwise.lets, rule, kept, fields)?;
        }
    }
    Some(())
}

fn without_limits(rule: &RulePayloadV3) -> RulePayloadV3 {
    let mut rule = rule.clone();
    clear_block_limits(&mut rule.program.body);
    for table in rule.program.tables.iter_mut() {
        table.columns.iter_mut().for_each(clear_limits);
        for arm in table.arms.iter_mut() {
            arm.guard.iter_mut().for_each(clear_block_limits);
            clear_block_limits(&mut arm.body);
        }
    }
    rule
}

fn clear_block_limits(block: &mut Block) {
    for binding in &mut block.lets {
        if !matches!(binding.op, Op::ReadSetting { .. }) {
            clear_limits(&mut binding.ty);
        }
        if let Op::If {
            then, otherwise, ..
        } = &mut binding.op
        {
            clear_block_limits(then);
            clear_block_limits(otherwise);
        } else if let Op::Fold { step, .. } | Op::AgreeBy { step, .. } = &mut binding.op {
            clear_block_limits(step);
        }
    }
}

fn site(id: &str, core: &AdmittedCore) -> Option<LawSite> {
    let params = &core.program().params;
    let scale = params
        .iter()
        .find_map(|param| {
            if let CoreType::Decimal(amount) = &param.ty {
                Some(amount.scale)
            } else if let CoreType::Quantity(quantity) = &param.ty {
                Some(quantity.amount.scale)
            } else {
                None
            }
        })
        .unwrap_or(0);
    Some(LawSite {
        law_id: id.to_owned(),
        program_digest: *core.digest(),
        writer_set_digest: norn_canonical::digest_of(
            norn_canonical::HashProfile::Norn1,
            &("all-in-domain-post-states", params),
        )
        .ok()?,
        semantics_version: 3,
        arithmetic_scale: u32::from(scale),
        expected_goals: BTreeSet::new(),
    })
}

const RULE_BUDGET: u64 = norn_core::fuel::V2_RULE_FUEL;

fn total(rule: &RulePayloadV3) -> bool {
    rule.output == CoreType::Bool && total_reads(rule).is_some()
}

fn own_read(rule: &RulePayloadV3, path: &ReadPath) -> Option<Slot> {
    let [entry] = rule.slice.as_slice() else {
        return None;
    };
    (!entry.optional
        && entry.key == SliceKey::TriggerObject
        && path.alias == entry.name
        && path.hops.is_empty())
    .then(|| Slot::Row(path.clone()))
}

fn weave(
    rule: &RulePayloadV3,
    combined: &mut Weave,
    resolve: Option<Resolve<'_>>,
) -> Option<ValueId> {
    if !total(rule) {
        return None;
    }
    combined.rule(rule, resolve)
}

fn predicate(
    rule: &RulePayloadV3,
    premise: Option<&RulePayloadV3>,
) -> Option<(AdmittedCore, Slots)> {
    let mut combined = Weave::default();
    combined.inputs(&rule.program)?;
    let append = |rule: &RulePayloadV3, combined: &mut Weave| {
        weave(
            rule,
            combined,
            Some(&|path: &ReadPath| own_read(rule, path)),
        )
    };
    let mut result = append(rule, &mut combined)?;
    if let Some(premise) = premise {
        let premise = append(premise, &mut combined)?;
        result = combined.implies(premise, result)?;
    }
    combined.admit(result, RULE_BUDGET)
}

fn replay(rule: &RulePayloadV3, slots: &Slots, model: &[Value]) -> Option<bool> {
    if let Value::Bool(holds) = evaluate(
        rule,
        &|path: &ReadPath| Some(Slot::Row(path.clone())),
        slots,
        model,
    )? {
        Some(holds)
    } else {
        None
    }
}
