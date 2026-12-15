//! Seeded multi-entity stateful DST over any admitted pack.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use hegel::TestCase;
use norn_kernel::cell_host::{FactKey, FactState, FactVersion, JsonObject, JsonValue, LinkKey};
use norn_kernel::pack_mbt_support::{CoreProgram, FactChange, Lifecycle, ObjectTypeDef};
use norn_kernel::{CellCommit, CommitError, DecisionRefusal};

use super::coverage::{DomainCoverage, DomainTransition, is_effectively_immutable_with_catalog};
use super::law_parity::{
    OracleGraph, immutable_lifecycle_state, predict_linked_create_law_violation,
    predict_oracle_law_violation, predict_setup_writes,
};
use super::seed::{ensure_unchanged, entity_id, seed_stamped, stamp_link_targets};
use super::synth::{
    GuardEval, RequiredLinkGraph, collect_required_link_graph, evaluate_guards,
    pick_non_lifecycle_mutation, synthesize_guard_satisfying,
};
use super::{
    AdmittedPack, EvidenceLevel, PackEnv, PackHost, action_call_object_type, bail, commit_facts,
    commit_graph, effective_invariants, ensure, fire_transition_decision, load_err, put_fact,
    set_property_decision,
};
use crate::draw;
use crate::runner::{Failure, Settings, drive};

/// Configuration for a seeded multi-entity DST run over an [`AdmittedPack`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackDstConfig {
    pub seed: [u8; 32],
    pub cases: u32,
    pub max_steps: usize,
    pub entities_per_type: u8,
}

impl Default for PackDstConfig {
    fn default() -> Self {
        Self {
            seed: [0xA5; 32],
            cases: 24,
            max_steps: 24,
            entities_per_type: 2,
        }
    }
}

/// One shrinkable operation step in a multi-entity DST sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackDstStep {
    Create {
        type_idx: usize,
        slot: u8,
        nonce: u64,
    },
    FireTransition {
        type_idx: usize,
        slot: u8,
        transition_idx: usize,
        nonce: u64,
    },
    MutateNonLifecycle {
        type_idx: usize,
        slot: u8,
        nonce: u64,
    },
    AdvanceClock {
        delta_millis: u64,
    },
    CleanReopen,
}

/// Summary of a seeded multi-entity DST execution.
#[derive(Debug, Clone)]
pub struct PackDstReport {
    pub evidence: EvidenceLevel,
    pub cases_run: u32,
    pub steps_run: usize,
    pub reopens_verified: usize,
    pub immutable_object_transition_refusals: usize,
    pub immutable_object_mutation_refusals: usize,
    pub coverage: DomainCoverage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mutability {
    Mutable,
    Immutable,
}

#[derive(Clone)]
struct TargetSpec<'a> {
    object_type: &'a ObjectTypeDef,
    lifecycle: Lifecycle,
    guards: Vec<CoreProgram>,
    mutability: Mutability,
    has_invariants: bool,
}

#[derive(Debug, Clone)]
struct RefEntity {
    state: String,
    values: JsonObject,
    version: FactVersion,
    required_links: Vec<LinkKey>,
}

struct DstCaseState<'a, H: PackHost> {
    env: PackEnv<'a>,
    targets: &'a [TargetSpec<'a>],
    entities_per_type: u8,
    host: &'a mut H,
    model: BTreeMap<(usize, u8), RefEntity>,
    extra_facts: BTreeMap<FactKey, (JsonObject, FactVersion)>,
    extra_links: BTreeSet<LinkKey>,
    coverage: DomainCoverage,
    reopens: usize,
    imm_obj_tr_refusals: usize,
    imm_obj_mut_refusals: usize,
}

#[derive(Default)]
struct DstRunAccum {
    cases_run: u32,
    steps_run: usize,
    reopens_verified: usize,
    imm_obj_tr_refusals: usize,
    imm_obj_mut_refusals: usize,
    coverage: DomainCoverage,
}

fn dst_sequence(
    tc: &TestCase,
    targets: &[TargetSpec<'_>],
    per_ty: u8,
    max_steps: usize,
) -> Vec<PackDstStep> {
    let max_tr = targets
        .iter()
        .map(|s| s.lifecycle.transitions.len())
        .max()
        .unwrap_or(1)
        .max(1);
    let last_slot = per_ty.max(1).saturating_sub(1);
    let ent = |tc: &TestCase| (draw::below(tc, targets.len()), draw::int(tc, 0, last_slot));
    let nonce = |tc: &TestCase| draw::int(tc, 1_u64, 9_999);
    draw::many(tc, 1, max_steps.max(1), |tc| {
        match draw::pick(tc, &[3, 5, 3, 1, 1]) {
            0 => {
                let (type_idx, slot) = ent(tc);
                PackDstStep::Create {
                    type_idx,
                    slot,
                    nonce: nonce(tc),
                }
            }
            1 => {
                let (type_idx, slot) = ent(tc);
                PackDstStep::FireTransition {
                    type_idx,
                    slot,
                    transition_idx: draw::below(tc, max_tr),
                    nonce: nonce(tc),
                }
            }
            2 => {
                let (type_idx, slot) = ent(tc);
                PackDstStep::MutateNonLifecycle {
                    type_idx,
                    slot,
                    nonce: nonce(tc),
                }
            }
            3 => PackDstStep::AdvanceClock {
                delta_millis: draw::int(tc, 1_000_u64, 86_399_999),
            },
            _ => PackDstStep::CleanReopen,
        }
    })
}

fn build_targets<'a>(
    pack: &'a AdmittedPack,
    catalog: &norn_kernel::TypeCatalog<'a>,
) -> Vec<TargetSpec<'a>> {
    pack.object_types
        .iter()
        .flat_map(|ty| {
            let has_invariants = !effective_invariants(pack, ty).is_empty();
            let mutability = if is_effectively_immutable_with_catalog(pack, catalog, ty) {
                Mutability::Immutable
            } else {
                Mutability::Mutable
            };
            catalog
                .lifecycles(&ty.name)
                .into_values()
                .filter(|lc| !lc.initial.is_empty() && !lc.transitions.is_empty())
                .map(move |lifecycle| {
                    let guards = lifecycle
                        .transitions
                        .iter()
                        .flat_map(|t| t.guards.iter().cloned())
                        .collect();
                    TargetSpec {
                        object_type: ty,
                        lifecycle,
                        guards,
                        mutability,
                        has_invariants,
                    }
                })
        })
        .collect()
}

/// Runs seeded, shrinkable multi-entity stateful DST on `pack`.
///
/// # Errors
/// Returns the minimized failing step sequence and divergence reason on any oracle mismatch.
pub fn run_pack_dst<H: PackHost, F: FnMut(u32) -> Result<H, String>>(
    pack: &AdmittedPack,
    config: PackDstConfig,
    make_host: F,
) -> Result<PackDstReport, String> {
    ensure!(config.cases > 0, "pack DST requires config.cases >= 1");
    let extra = [action_call_object_type()];
    let catalog = pack.type_catalog(&extra);
    let env = PackEnv {
        pack,
        catalog: &catalog,
    };
    let targets = build_targets(pack, &catalog);
    if targets.is_empty() {
        return Ok(PackDstReport {
            evidence: EvidenceLevel::Unknown,
            cases_run: 0,
            steps_run: 0,
            reopens_verified: 0,
            immutable_object_transition_refusals: 0,
            immutable_object_mutation_refusals: 0,
            coverage: DomainCoverage::default(),
        });
    }
    let mut seed = [0_u8; 8];
    seed.copy_from_slice(config.seed.get(..8).unwrap_or(&[0; 8]));
    let settings = Settings::new(file!())
        .cases(config.cases)
        .seed(u64::from_le_bytes(seed));
    let (factory, accum) = (
        RefCell::new(make_host),
        RefCell::new(DstRunAccum::default()),
    );
    let res = drive(&settings, |tc, rec| {
        let steps = dst_sequence(tc, &targets, config.entities_per_type, config.max_steps);
        rec.borrow_mut().transitions.clone_from(&steps);
        let case_id = {
            let mut a = accum.borrow_mut();
            a.cases_run = a.cases_run.saturating_add(1);
            a.cases_run
        };
        let outcome = (factory.borrow_mut())(case_id)
            .map_err(|e| format!("host factory: {e}"))
            .and_then(|mut host| {
                let mut st = DstCaseState {
                    env,
                    targets: &targets,
                    entities_per_type: config.entities_per_type,
                    host: &mut host,
                    model: BTreeMap::new(),
                    extra_facts: BTreeMap::new(),
                    extra_links: BTreeSet::new(),
                    coverage: DomainCoverage::default(),
                    reopens: 0,
                    imm_obj_tr_refusals: 0,
                    imm_obj_mut_refusals: 0,
                };
                st.execute_all(&steps)?;
                let mut a = accum.borrow_mut();
                a.steps_run = a.steps_run.saturating_add(steps.len());
                a.reopens_verified = a.reopens_verified.saturating_add(st.reopens);
                a.imm_obj_tr_refusals =
                    a.imm_obj_tr_refusals.saturating_add(st.imm_obj_tr_refusals);
                a.imm_obj_mut_refusals = a
                    .imm_obj_mut_refusals
                    .saturating_add(st.imm_obj_mut_refusals);
                a.coverage.merge(&st.coverage);
                Ok(())
            });
        if let Err(reason) = outcome {
            std::panic::resume_unwind(Box::new(reason));
        }
    });
    let acc = accum.into_inner();
    match res {
        Ok(()) => Ok(PackDstReport {
            evidence: EvidenceLevel::Sampled,
            cases_run: acc.cases_run,
            steps_run: acc.steps_run,
            reopens_verified: acc.reopens_verified,
            immutable_object_transition_refusals: acc.imm_obj_tr_refusals,
            immutable_object_mutation_refusals: acc.imm_obj_mut_refusals,
            coverage: acc.coverage,
        }),
        Err(Failure {
            reason,
            transitions,
        }) => {
            bail!(
                "pack DST failed on pack '{}': {reason}; minimal sequence: {transitions:?}",
                pack.name
            )
        }
    }
}

impl<H: PackHost> DstCaseState<'_, H> {
    fn execute_all(&mut self, steps: &[PackDstStep]) -> Result<(), String> {
        for (idx, step) in steps.iter().enumerate() {
            let n = u64::try_from(idx).unwrap_or(0).saturating_add(1);
            match *step {
                PackDstStep::Create {
                    type_idx,
                    slot,
                    nonce,
                } => self.step_create(type_idx, slot, nonce.wrapping_add(n))?,
                PackDstStep::FireTransition {
                    type_idx,
                    slot,
                    transition_idx,
                    nonce,
                } => {
                    self.step_transition(type_idx, slot, transition_idx, nonce.wrapping_add(n))?;
                }
                PackDstStep::MutateNonLifecycle {
                    type_idx,
                    slot,
                    nonce,
                } => {
                    self.step_mutate(type_idx, slot, nonce.wrapping_add(n))?;
                }
                PackDstStep::AdvanceClock { delta_millis } => {
                    let before = self.host.logical_now().as_millis();
                    self.host.advance_clock(delta_millis);
                    let (after, exp) = (
                        self.host.logical_now().as_millis(),
                        before.saturating_add(delta_millis),
                    );
                    ensure!(
                        after == exp,
                        "virtual clock did not advance by exact delta {delta_millis}: before={before}, after={after}, expected={exp}"
                    );
                }
                PackDstStep::CleanReopen => {
                    self.host.reopen()?;
                    self.reopens = self.reopens.saturating_add(1);
                }
            }
            self.assert_complete_model_matches()?;
        }
        self.host.verify_ledger()
    }

    fn verify_bump(
        &self,
        before: usize,
        key: &FactKey,
        prev: FactVersion,
        what: &str,
    ) -> Result<FactState, String> {
        ensure!(
            self.host.ledger_len() == before.saturating_add(1),
            "valid {what} did not append 1 ledger entry"
        );
        let persisted = load_err(self.host, key)?;
        ensure!(
            persisted.version.0 == prev.0.saturating_add(1),
            "{what} did not bump version of {key}: before={prev:?}, after={:?}",
            persisted.version
        );
        Ok(persisted)
    }

    fn step_create(&mut self, type_idx: usize, slot: u8, nonce: u64) -> Result<(), String> {
        let Some(target) = self.targets.get(type_idx) else {
            return Ok(());
        };
        let Some(init_state) = target.lifecycle.initial.first() else {
            return Ok(());
        };
        let (ty, prop) = (target.object_type, target.lifecycle.property.as_str());
        let ty_name = ty.name.as_str();
        let id = entity_id(type_idx, slot);
        let mut values = synthesize_guard_satisfying(
            self.env.pack,
            ty,
            &target.lifecycle,
            &target.guards,
            &id,
            nonce,
        );
        values.insert(prop.to_owned(), JsonValue::String(init_state.clone()));
        let key = FactKey::new(ty_name, &id);
        let exists = self.model.contains_key(&(type_idx, slot));
        let mut graph = collect_required_link_graph(self.env.pack, ty, &key, nonce)?;
        let mut visiting = BTreeSet::new();
        if !exists {
            stamp_link_targets(
                self.host,
                self.env,
                &mut graph.setup_writes,
                nonce,
                &mut visiting,
            )?;
        }
        let before = self.host.ledger_len();
        if let Some(out) =
            seed_stamped(self.host, self.env, ty, &id, &values, nonce, &mut visiting)?
        {
            return self.finish_create(
                (type_idx, slot),
                (ty_name, &key, init_state, exists),
                &values,
                out.result,
                (out.before_commit, out.commits),
            );
        }
        if graph.direct_links.is_empty() {
            let ch = FactChange::Create {
                object_type: ty.name.clone(),
                key: id,
                values: values.clone(),
            };
            let res = commit_facts(
                self.host,
                self.env.catalog,
                key.clone(),
                vec![ch],
                format!("dst-create-{nonce}"),
            );
            return self.finish_create(
                (type_idx, slot),
                (ty_name, &key, init_state, exists),
                &values,
                res,
                (before, 1),
            );
        }
        self.step_create_linked(
            (type_idx, slot),
            (ty_name, &key, init_state, exists),
            values,
            before,
            graph,
        )
    }

    fn finish_create(
        &mut self,
        id_pair: (usize, u8),
        (ty_name, key, init_state, exists): (&str, &FactKey, &str, bool),
        values: &JsonObject,
        res: Result<(), DecisionRefusal<H::Error>>,
        (before, commits): (usize, usize),
    ) -> Result<(), String> {
        match (exists, res) {
            (false, Ok(())) => {
                ensure!(
                    self.host.ledger_len() == before.saturating_add(commits),
                    "create did not append {commits} ledger entry(s)"
                );
                let eff = self
                    .env
                    .catalog
                    .effective_object_values(&key.object_type, values)
                    .map_err(|e| format!("predict effective values for {key}: {e}"))?;
                let ent = RefEntity {
                    state: init_state.into(),
                    values: eff,
                    version: FactVersion(u64::try_from(commits).unwrap_or(1)),
                    required_links: Vec::new(),
                };
                self.model.insert(id_pair, ent);
                Ok(())
            }
            (true, Err(DecisionRefusal::ObjectExists { .. })) => {
                ensure_unchanged(self.host, before, "duplicate create refusal")
            }
            (ex, other) => bail!("create mismatch for {ty_name} (exists={ex}): {other:?}"),
        }
    }

    fn step_create_linked(
        &mut self,
        id_pair: (usize, u8),
        (ty_name, key, init_state, exists): (&str, &FactKey, &str, bool),
        values: JsonObject,
        before: usize,
        graph: RequiredLinkGraph,
    ) -> Result<(), String> {
        if exists {
            let loaded = load_err(self.host, key)?;
            let c = CellCommit {
                writes: vec![put_fact(key.clone(), FactVersion::ABSENT, values)],
                ..CellCommit::empty()
            };
            return match self.host.commit(c) {
                Err(CommitError::Conflict { .. }) => {
                    ensure!(
                        loaded.exists(),
                        "expected {key} to exist on duplicate create"
                    );
                    ensure_unchanged(self.host, before, "duplicate linked create refusal")
                }
                other => bail!("duplicate linked create for {ty_name} returned {other:?}"),
            };
        }
        let pred_subj = self
            .env
            .catalog
            .effective_object_values(&key.object_type, &values)
            .map_err(|e| format!("predict effective values for {key}: {e}"))?;
        let pred_setup = predict_setup_writes(self.env.catalog, &graph.setup_writes)?;
        let direct_keys: Vec<_> = graph.direct_links.iter().map(|lw| lw.key.clone()).collect();
        let all_links: Vec<_> = graph
            .setup_links
            .iter()
            .chain(&graph.direct_links)
            .map(|lw| lw.key.clone())
            .collect();
        let law_viol = predict_linked_create_law_violation(
            self.env,
            &self.snapshot_facts(),
            &self.extra_links,
            &pred_setup,
            (key, &pred_subj),
            &all_links,
        );
        match (
            law_viol,
            commit_graph(self.host, graph, key.clone(), values, Vec::new()),
        ) {
            (false, Ok(_)) => {
                ensure!(
                    self.host.ledger_len() == before.saturating_add(1),
                    "linked create did not append 1 ledger entry"
                );
                for (sk, eff) in pred_setup {
                    self.extra_facts.insert(sk, (eff, FactVersion(1)));
                }
                self.extra_links.extend(all_links);
                let ent = RefEntity {
                    state: init_state.into(),
                    values: pred_subj,
                    version: FactVersion(1),
                    required_links: direct_keys,
                };
                self.model.insert(id_pair, ent);
                Ok(())
            }
            (true, Err(CommitError::Law { .. } | CommitError::InvariantViolation { .. })) => {
                ensure_unchanged(self.host, before, "law/invariant refusal on linked create")
            }
            (lv, other) => {
                bail!("linked create mismatch for {ty_name} (law_violated={lv}): {other:?}")
            }
        }
    }

    fn record_imm_obj_refusal(
        &mut self,
        res: Result<(), DecisionRefusal<H::Error>>,
        before: usize,
        ty_name: &str,
        kind: &str,
    ) -> Result<(), String> {
        let Err(DecisionRefusal::InvalidOutput { reason }) = res else {
            bail!("expected immutable object refusal on {kind} for {ty_name}: {res:?}");
        };
        ensure!(
            reason.ends_with(" is immutable"),
            "expected immutable object refusal on {kind} for {ty_name}: {reason}"
        );
        ensure_unchanged(
            self.host,
            before,
            &format!("immutable object {kind} refusal"),
        )?;
        self.coverage
            .hit_immutable_refusal(ty_name, "<object>", "<immutable_object>");
        Ok(())
    }

    fn step_transition(
        &mut self,
        type_idx: usize,
        slot: u8,
        tr_idx: usize,
        nonce: u64,
    ) -> Result<(), String> {
        let Some(target) = self.targets.get(type_idx) else {
            return Ok(());
        };
        let Some(tr) = tr_idx
            .checked_rem(target.lifecycle.transitions.len())
            .and_then(|i| target.lifecycle.transitions.get(i))
        else {
            return Ok(());
        };
        let (ty_name, prop) = (
            target.object_type.name.as_str(),
            target.lifecycle.property.as_str(),
        );
        let id = entity_id(type_idx, slot);
        let key = FactKey::new(ty_name, &id);
        let before = self.host.ledger_len();
        let res = fire_transition_decision(
            self.host,
            self.env.catalog,
            (ty_name, prop, &id),
            tr.id.as_str(),
            nonce,
        );
        let Some(entry) = self.model.get(&(type_idx, slot)).cloned() else {
            return match res {
                Err(DecisionRefusal::ObjectMissing { .. }) => {
                    ensure_unchanged(self.host, before, "transition on missing entity")
                }
                other => bail!("expected ObjectMissing on absent {ty_name}: {other:?}"),
            };
        };
        let dt = DomainTransition::new(ty_name, prop, tr.id.as_str(), &entry.state, &tr.to);
        if target.mutability == Mutability::Immutable {
            self.record_imm_obj_refusal(res, before, ty_name, "transition")?;
            self.imm_obj_tr_refusals = self.imm_obj_tr_refusals.saturating_add(1);
            return Ok(());
        }
        if !tr.from.iter().any(|s| s == &entry.state) {
            let Err(refusal @ DecisionRefusal::NotFromState { .. }) = res else {
                bail!(
                    "expected NotFromState for {ty_name} '{}' from '{}': {res:?}",
                    tr.id.as_str(),
                    entry.state
                );
            };
            self.host.record_decision_refusal(&refusal);
            ensure_unchanged(self.host, before, "disallowed transition")?;
            self.coverage.hit_disallowed_transition(dt);
            return Ok(());
        }
        let guard = evaluate_guards(&tr.guards, &entry.values);
        let (proposed, lv) = if guard == GuardEval::True {
            let mut p = entry.values.clone();
            p.insert(prop.to_owned(), JsonValue::String(tr.to.clone()));
            let lv = self.predict_law_violation(target.has_invariants, &key, &p);
            (Some(p), lv)
        } else {
            (None, false)
        };
        match (guard, lv, res) {
            (GuardEval::False, _, Err(DecisionRefusal::GuardFalse { .. })) => {
                ensure_unchanged(self.host, before, "guard false refusal")
            }
            (GuardEval::Error(_), _, Err(DecisionRefusal::GuardError { .. })) => {
                ensure_unchanged(self.host, before, "guard error refusal")
            }
            (
                GuardEval::True,
                true,
                Err(DecisionRefusal::Law { .. } | DecisionRefusal::InvariantViolation { .. }),
            ) => ensure_unchanged(self.host, before, "post-transition law refusal"),
            (GuardEval::True, false, Ok(())) => {
                let p = self.verify_bump(before, &key, entry.version, "transition")?;
                if let (Some(s), Some(vals)) = (self.model.get_mut(&(type_idx, slot)), proposed) {
                    s.state.clone_from(&tr.to);
                    s.values = vals;
                    s.version = p.version;
                }
                self.coverage.hit_transition(dt);
                Ok(())
            }
            (g, lv, other) => bail!(
                "transition oracle mismatch for {ty_name} '{}' from '{}' (guard={g:?}, law_violated={lv}): {other:?}",
                tr.id.as_str(),
                entry.state
            ),
        }
    }

    fn step_mutate(&mut self, type_idx: usize, slot: u8, nonce: u64) -> Result<(), String> {
        let Some(target) = self.targets.get(type_idx) else {
            return Ok(());
        };
        let Some(existing) = self.model.get(&(type_idx, slot)).cloned() else {
            return Ok(());
        };
        let Some((mp, mv)) =
            pick_non_lifecycle_mutation(self.env.pack, target.object_type, &existing.values, nonce)
        else {
            return Ok(());
        };
        let ty_name = target.object_type.name.as_str();
        let id = entity_id(type_idx, slot);
        let key = FactKey::new(ty_name, &id);
        let before = self.host.ledger_len();
        let res = set_property_decision(
            self.host,
            self.env.catalog,
            (ty_name, &id, &mp),
            mv.clone(),
            nonce,
        );
        if target.mutability == Mutability::Immutable {
            self.record_imm_obj_refusal(res, before, ty_name, "mutation")?;
            self.imm_obj_mut_refusals = self.imm_obj_mut_refusals.saturating_add(1);
            return Ok(());
        }
        let imm_lc =
            immutable_lifecycle_state(self.env.catalog, &target.object_type.name, &existing.values);
        if let Some((p, s)) = imm_lc {
            let Err(refusal @ DecisionRefusal::ImmutableStateWrite { .. }) = res else {
                bail!(
                    "mutation oracle mismatch for {ty_name}.{mp} (obj_immutable=false, immutable_state={p:?}/{s:?}): {res:?}"
                );
            };
            self.host.record_decision_refusal(&refusal);
            ensure_unchanged(self.host, before, "immutable state mutation refusal")?;
            self.coverage.hit_immutable_refusal(ty_name, p, s);
            return Ok(());
        }
        let mut proposed = existing.values.clone();
        proposed.insert(mp.clone(), mv.clone());
        let lv = self.predict_law_violation(target.has_invariants, &key, &proposed);
        match (lv, res) {
            (
                true,
                Err(DecisionRefusal::Law { .. } | DecisionRefusal::InvariantViolation { .. }),
            ) => ensure_unchanged(self.host, before, "law/invariant violation on mutate"),
            (false, Ok(())) => {
                let p = self.verify_bump(before, &key, existing.version, "mutation")?;
                let actual = p.values.as_ref().and_then(|v| v.get(&mp));
                ensure!(
                    actual == Some(&mv),
                    "mutation of {key}.{mp} did not persist: expected {mv:?}, got {actual:?}"
                );
                if let Some(entry) = self.model.get_mut(&(type_idx, slot)) {
                    entry.values = proposed;
                    entry.version = p.version;
                }
                Ok(())
            }
            (lv, other) => bail!(
                "mutation oracle mismatch for {ty_name}.{mp} (obj_immutable=false, immutable_state=None, law_violated={lv}): {other:?}"
            ),
        }
    }

    fn snapshot_facts(&self) -> BTreeMap<FactKey, (JsonObject, FactVersion)> {
        let mut facts = self.extra_facts.clone();
        for (&(type_idx, slot), ent) in &self.model {
            if let Some(t) = self.targets.get(type_idx) {
                let k = FactKey::new(t.object_type.name.as_str(), entity_id(type_idx, slot));
                facts.insert(k, (ent.values.clone(), ent.version));
            }
        }
        facts
    }

    fn predict_law_violation(&self, has_inv: bool, key: &FactKey, proposed: &JsonObject) -> bool {
        if self.env.pack.laws.is_empty() && !has_inv {
            return false;
        }
        let mut facts = self.snapshot_facts();
        let next = facts
            .get(key)
            .map_or(FactVersion(1), |(_, v)| FactVersion(v.0.saturating_add(1)));
        facts.insert(key.clone(), (proposed.clone(), next));
        let g = OracleGraph {
            pack: self.env.pack,
            catalog: self.env.catalog,
            facts: &facts,
            links: &self.extra_links,
        };
        predict_oracle_law_violation(&g, std::slice::from_ref(key))
    }

    fn assert_complete_model_matches(&self) -> Result<(), String> {
        let slots = self.entities_per_type.max(1);
        for (type_idx, target) in self.targets.iter().enumerate() {
            let ty_name = target.object_type.name.as_str();
            for slot in 0..slots {
                let key = FactKey::new(ty_name, entity_id(type_idx, slot));
                match self.model.get(&(type_idx, slot)) {
                    None => {
                        let loaded = load_err(self.host, &key)?;
                        ensure!(
                            !loaded.exists(),
                            "oracle divergence: {key} unexpectedly exists in host (version={:?})",
                            loaded.version
                        );
                    }
                    Some(exp) => {
                        self.assert_fact_matches(&key, &exp.values, exp.version)?;
                        for lk in &exp.required_links {
                            self.assert_link_exists(lk)?;
                        }
                    }
                }
            }
        }
        for (k, (v, ver)) in &self.extra_facts {
            self.assert_fact_matches(k, v, *ver)?;
        }
        for lk in &self.extra_links {
            self.assert_link_exists(lk)?;
        }
        Ok(())
    }

    fn assert_fact_matches(
        &self,
        key: &FactKey,
        exp_vals: &JsonObject,
        exp_ver: FactVersion,
    ) -> Result<(), String> {
        let loaded = load_err(self.host, key)?;
        ensure!(
            loaded.exists()
                && loaded.version == exp_ver
                && loaded.values.as_ref() == Some(exp_vals),
            "oracle divergence on {key}: expected (ver={exp_ver:?}, values={exp_vals:?}), got (exists={}, ver={:?}, values={:?})",
            loaded.exists(),
            loaded.version,
            loaded.values
        );
        Ok(())
    }

    fn assert_link_exists(&self, link_key: &LinkKey) -> Result<(), String> {
        let st = self
            .host
            .load_link(link_key)
            .map_err(|e| format!("load_link {link_key}: {e}"))?;
        ensure!(
            st.exists(),
            "oracle divergence: link {link_key} missing from host"
        );
        Ok(())
    }
}
