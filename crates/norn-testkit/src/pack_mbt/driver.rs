//! Generic IR-driven Model-Based Testing (MBT) driver over any [`AdmittedPack`] and [`PackHost`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use norn_kernel::cell_host::{FactKey, JsonObject, JsonValue};
use norn_kernel::pack_mbt_support::{
    CoreProgram, FactChange, Lifecycle, ObjectTypeDef, Transition,
};
use norn_kernel::{CellCommit, CommitError, DecisionRefusal};

use super::cedar::run_cedar_and_sod_phase;
use super::coverage::{
    DomainCoverage, DomainCoveragePlan, DomainCoverageReport, DomainTransition,
    distinct_lifecycle_state, is_effectively_immutable_with_catalog,
};
use super::law_parity::run_law_example_parity_phase;
use super::seed::{seed_stamped, stamp_link_targets, try_fire_receipt_transition_action};
use super::synth::{
    collect_required_link_graph, guards_hold, pick_non_lifecycle_mutation,
    synthesize_guard_satisfying, synthesize_guard_violating_at_state, synthesize_object,
};
use super::{
    AdmittedPack, EvidenceLevel, PackEnv, PackHost, action_call_object_type, bail, bfs_from,
    commit_facts, commit_graph, ensure, fire_transition_decision, load_err, lock, put_fact,
    set_property_decision,
};

/// Summary of one full IR-driven MBT execution against a [`PackHost`].
#[derive(Debug, Clone)]
pub struct PackMbtReport {
    pub pack_name: String,
    pub evidence: Vec<(&'static str, EvidenceLevel)>,
    pub valid_transitions_run: usize,
    pub disallowed_transitions_checked: usize,
    pub immutable_refusals_checked: usize,
    pub cedar_checks_run: usize,
    pub law_examples_checked: usize,
    pub uncovered_guard_refusals: Vec<String>,
    pub coverage: DomainCoverageReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LawMode {
    Strict,
    AllowRefusal,
}

#[derive(Default)]
struct LifecycleStats {
    valid: usize,
    disallowed: usize,
    immutable: usize,
    uncovered_guard_refusals: Vec<String>,
}

struct LifecycleCtx<'a> {
    env: PackEnv<'a>,
    object_type: &'a ObjectTypeDef,
    lifecycle: &'a Lifecycle,
    coverage: &'a Arc<Mutex<DomainCoverage>>,
}

/// Runs the complete generic IR-driven MBT suite on `pack` using `make_host`.
///
/// # Errors
/// Returns a detailed error if any lifecycle, immutability, Cedar/`SoD`, ledger, or law check fails.
pub fn run_pack_mbt<H: PackHost, F: FnMut(&str) -> Result<H, String>>(
    pack: &AdmittedPack,
    mut make_host: F,
) -> Result<PackMbtReport, String> {
    let plan = DomainCoveragePlan::from_pack(pack);
    let driver_cov = Arc::new(Mutex::new(DomainCoverage::default()));
    let extra = [action_call_object_type()];
    let catalog = pack.type_catalog(&extra);
    let env = PackEnv {
        pack,
        catalog: &catalog,
    };

    let lc = run_lifecycle_phase(env, &mut make_host, &driver_cov)?;
    let cedar_checks_run = run_cedar_and_sod_phase(env, &mut make_host, &driver_cov)?;
    let law_examples_checked = run_law_example_parity_phase(env, &mut make_host, &driver_cov)?;

    let probe = make_host("coverage-probe")?;
    let unified = build_unified_coverage(&driver_cov, probe.read_observed_coverage());
    let report = unified.report(pack.name.clone(), &plan);
    let ev = |ok: bool| {
        if ok {
            EvidenceLevel::ExhaustiveFinite
        } else {
            EvidenceLevel::Bounded
        }
    };
    Ok(PackMbtReport {
        pack_name: pack.name.clone(),
        evidence: vec![
            (
                "lifecycle_walks_and_refusals",
                ev(report.uncovered_transitions.is_empty()
                    && lc.uncovered_guard_refusals.is_empty()),
            ),
            (
                "immutable_state_refusals",
                ev(report.uncovered_immutable_refusals.is_empty()),
            ),
            (
                "cedar_and_sod_matrix",
                ev(report.uncovered_cedar_allows.is_empty()
                    && report.uncovered_cedar_denies.is_empty()),
            ),
            (
                "law_example_runtime_parity",
                if law_examples_checked == 0 {
                    EvidenceLevel::Unknown
                } else {
                    EvidenceLevel::RuntimeEnforced
                },
            ),
        ],
        valid_transitions_run: lc.valid,
        disallowed_transitions_checked: lc.disallowed,
        immutable_refusals_checked: lc.immutable,
        cedar_checks_run,
        law_examples_checked,
        uncovered_guard_refusals: lc.uncovered_guard_refusals,
        coverage: report,
    })
}

fn build_unified_coverage(
    driver_cov: &Arc<Mutex<DomainCoverage>>,
    host_obs: Option<DomainCoverage>,
) -> DomainCoverage {
    let snap = lock(driver_cov).clone();
    let Some(mut obs) = host_obs else { return snap };
    for (r, n) in snap.cedar_allows {
        let e = obs.cedar_allows.entry(r).or_insert(0);
        *e = e.saturating_add(n);
    }
    for (r, n) in snap.cedar_denies {
        let e = obs.cedar_denies.entry(r).or_insert(0);
        *e = e.saturating_add(n);
    }
    obs
}

fn run_lifecycle_phase<H: PackHost>(
    env: PackEnv<'_>,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    coverage: &Arc<Mutex<DomainCoverage>>,
) -> Result<LifecycleStats, String> {
    let (mut totals, mut seq) = (LifecycleStats::default(), 0u64);
    for ty in &env.pack.object_types {
        if is_effectively_immutable_with_catalog(env.pack, env.catalog, ty) {
            seq = seq.saturating_add(1);
            verify_immutable_entity(env.pack, ty, make_host, coverage, seq)?;
            totals.immutable = totals.immutable.saturating_add(1);
            continue;
        }
        for lifecycle in env.catalog.lifecycles(&ty.name).into_values() {
            let paths = bfs_from(&lifecycle, &lifecycle.initial);
            let ctx = LifecycleCtx {
                env,
                object_type: ty,
                lifecycle: &lifecycle,
                coverage,
            };
            exercise_valid_transitions(&ctx, &paths, make_host, &mut seq, &mut totals)?;
            exercise_negative_and_immutable(&ctx, &paths, make_host, &mut seq, &mut totals)?;
        }
    }
    Ok(totals)
}

fn verify_immutable_entity<H: PackHost>(
    pack: &AdmittedPack,
    ty: &ObjectTypeDef,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    coverage: &Arc<Mutex<DomainCoverage>>,
    seq: u64,
) -> Result<(), String> {
    let ty_name = ty.name.as_str();
    let mut host = make_host(&format!("immutable-entity-{ty_name}-{seq}"))?;
    let id = format!("imm-entity-{seq}");
    let mut vals = synthesize_object(pack, ty, &id, seq);
    let key = FactKey::new(ty_name, &id);
    let graph = collect_required_link_graph(pack, ty, &key, seq)?;
    commit_graph(&mut host, graph, key.clone(), vals.clone(), Vec::new())
        .map_err(|e| format!("immutable entity {ty_name}: seed commit failed: {e}"))?;
    if let Some((p, alt)) = pick_non_lifecycle_mutation(pack, ty, &vals, seq) {
        vals.insert(p, alt);
    }
    let loaded = load_err(&host, &key)?;
    let before = host.ledger_len();
    let upd = CellCommit {
        writes: vec![put_fact(key, loaded.version, vals)],
        ..CellCommit::empty()
    };
    match host.commit(upd) {
        Err(CommitError::ImmutableObject { .. }) => {
            assert_zero_ledger_writes(&host, before, ty_name, "immutable entity write")?;
            lock(coverage).hit_immutable_refusal(ty_name, "<object>", "<immutable_object>");
            host.verify_ledger()
        }
        other => bail!(
            "immutable entity {ty_name} did not refuse mutation with ImmutableObject: {other:?}"
        ),
    }
}

pub(crate) fn collect_prefix_guards(lc: &Lifecycle, prefix: &[String]) -> Vec<CoreProgram> {
    prefix
        .iter()
        .filter_map(|id| lc.transitions.iter().find(|t| t.id.as_str() == id))
        .flat_map(|t| t.guards.iter().cloned())
        .collect()
}

fn seed_with_guards<H: PackHost>(
    host: &mut H,
    ctx: &LifecycleCtx<'_>,
    id: &str,
    init_state: &str,
    guards: &[CoreProgram],
    prefix: &[String],
    seq: u64,
) -> Result<JsonObject, String> {
    let prop = ctx.lifecycle.property.as_str();
    let mut vals = synthesize_guard_satisfying(
        ctx.env.pack,
        ctx.object_type,
        ctx.lifecycle,
        guards,
        id,
        seq,
    );
    vals.insert(prop.to_owned(), JsonValue::String(init_state.to_owned()));
    seed_and_walk(
        host,
        ctx.env,
        (ctx.object_type, prop, id),
        vals.clone(),
        prefix,
        LawMode::Strict,
        &mut BTreeSet::new(),
    )?;
    Ok(vals)
}

fn exercise_valid_transitions<H: PackHost>(
    ctx: &LifecycleCtx<'_>,
    paths: &BTreeMap<String, (String, Vec<String>)>,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    seq: &mut u64,
    totals: &mut LifecycleStats,
) -> Result<(), String> {
    let (ty_name, prop) = (
        ctx.object_type.name.as_str(),
        ctx.lifecycle.property.as_str(),
    );
    for tr in &ctx.lifecycle.transitions {
        for from in &tr.from {
            let Some((init_state, prefix)) = paths.get(from) else {
                continue;
            };
            *seq = seq.saturating_add(1);
            let mut host = make_host(&format!("lc-{ty_name}-{prop}-{}", *seq))?;
            let id = format!("mbt-{}", *seq);
            let mut guards = collect_prefix_guards(ctx.lifecycle, prefix);
            guards.extend(tr.guards.iter().cloned());
            seed_with_guards(&mut host, ctx, &id, init_state, &guards, prefix, *seq)?;
            fire_transition_expect_ok(
                &mut host,
                ctx,
                &id,
                tr.id.as_str(),
                &tr.to,
                seq.saturating_add(1000),
            )?;
            lock(ctx.coverage).hit_transition(DomainTransition::new(
                ty_name,
                prop,
                tr.id.as_str(),
                from,
                &tr.to,
            ));
            totals.valid = totals.valid.saturating_add(1);
            host.verify_ledger()?;
            exercise_guard_refusal(
                ctx,
                (tr, from, init_state, prefix, &id, *seq),
                make_host,
                totals,
            )?;
        }
    }
    Ok(())
}

fn exercise_guard_refusal<H: PackHost>(
    ctx: &LifecycleCtx<'_>,
    (tr, from, init_state, prefix, id, seq): (&Transition, &str, &str, &[String], &str, u64),
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    totals: &mut LifecycleStats,
) -> Result<(), String> {
    if tr.guards.is_empty() {
        return Ok(());
    }
    let (ty_name, prop, tr_id) = (
        ctx.object_type.name.as_str(),
        ctx.lifecycle.property.as_str(),
        tr.id.as_str(),
    );
    let label = format!("{ty_name}.{prop}.{tr_id}@{from}");
    let Some((mut bad, single_mut)) = synthesize_guard_violating_at_state(
        ctx.env.pack,
        ctx.object_type,
        ctx.lifecycle,
        from,
        &tr.guards,
        id,
        seq,
    ) else {
        totals.uncovered_guard_refusals.push(label);
        return Ok(());
    };
    let mut neg = if prefix.is_empty() {
        let mut h = make_host(&format!("lc-guard-{ty_name}-{seq}"))?;
        bad.insert(prop.to_owned(), JsonValue::String(init_state.to_owned()));
        if !seed_and_walk(
            &mut h,
            ctx.env,
            (ctx.object_type, prop, id),
            bad,
            &[],
            LawMode::AllowRefusal,
            &mut BTreeSet::new(),
        )? {
            totals.uncovered_guard_refusals.push(label);
            return Ok(());
        }
        h
    } else if let Some(h) = reach_guard_violating_source(
        make_host,
        ctx,
        (from, init_state, prefix, id, seq),
        &bad,
        single_mut.as_ref(),
    )? {
        h
    } else {
        totals.uncovered_guard_refusals.push(label);
        return Ok(());
    };
    let before = neg.ledger_len();
    match fire_transition_decision(
        &mut neg,
        ctx.env.catalog,
        (ty_name, prop, id),
        tr_id,
        seq.saturating_add(2000),
    ) {
        Err(DecisionRefusal::GuardFalse { .. }) => {
            assert_zero_ledger_writes(&neg, before, ty_name, "guard refusal")?;
            totals.disallowed = totals.disallowed.saturating_add(1);
            neg.verify_ledger()
        }
        Err(other) => bail!("{label}: expected typed DecisionRefusal::GuardFalse, got {other:?}"),
        Ok(()) => bail!("{label}: transition unexpectedly committed despite false guard witness"),
    }
}

fn reach_guard_violating_source<H: PackHost>(
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    ctx: &LifecycleCtx<'_>,
    (from, init_state, prefix, id, seq): (&str, &str, &[String], &str, u64),
    bad: &JsonObject,
    single_mut: Option<&(String, JsonValue)>,
) -> Result<Option<H>, String> {
    let (ty_name, prop) = (
        ctx.object_type.name.as_str(),
        ctx.lifecycle.property.as_str(),
    );
    let pguards = collect_prefix_guards(ctx.lifecycle, prefix);
    let mut seed_bad = bad.clone();
    seed_bad.insert(prop.to_owned(), JsonValue::String(init_state.to_owned()));
    if pguards.is_empty() || guards_hold(&pguards, &seed_bad) {
        let mut h = make_host(&format!("lc-guard-direct-{ty_name}-{seq}"))?;
        if seed_and_walk(
            &mut h,
            ctx.env,
            (ctx.object_type, prop, id),
            seed_bad,
            prefix,
            LawMode::AllowRefusal,
            &mut BTreeSet::new(),
        )? {
            return Ok(Some(h));
        }
    }
    if ctx.lifecycle.immutable.iter().any(|s| s == from) {
        return Ok(None);
    }
    let Some((mp, mv)) = single_mut else {
        return Ok(None);
    };
    let mut h = make_host(&format!("lc-guard-fallback-{ty_name}-{seq}"))?;
    seed_with_guards(&mut h, ctx, id, init_state, &pguards, prefix, seq)?;
    match set_property_decision(
        &mut h,
        ctx.env.catalog,
        (ty_name, id, mp),
        mv.clone(),
        seq.saturating_add(1500),
    ) {
        Ok(()) => Ok(Some(h)),
        Err(DecisionRefusal::Law { .. } | DecisionRefusal::InvariantViolation { .. }) => Ok(None),
        Err(err) => bail!("failed setting guard-violating property {ty_name}.{mp}: {err}"),
    }
}

fn exercise_negative_and_immutable<H: PackHost>(
    ctx: &LifecycleCtx<'_>,
    paths: &BTreeMap<String, (String, Vec<String>)>,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    seq: &mut u64,
    totals: &mut LifecycleStats,
) -> Result<(), String> {
    let (ty_name, prop) = (
        ctx.object_type.name.as_str(),
        ctx.lifecycle.property.as_str(),
    );
    let imm: BTreeSet<&str> = ctx.lifecycle.immutable.iter().map(String::as_str).collect();
    for (state, (init_state, prefix)) in paths {
        *seq = seq.saturating_add(1);
        let mut host = make_host(&format!("lc-neg-{ty_name}-{state}-{}", *seq))?;
        let id = format!("neg-{}", *seq);
        let guards = collect_prefix_guards(ctx.lifecycle, prefix);
        let init_vals = seed_with_guards(&mut host, ctx, &id, init_state, &guards, prefix, *seq)?;

        for tr in &ctx.lifecycle.transitions {
            if tr.from.iter().any(|src| src == state) {
                continue;
            }
            let before = host.ledger_len();
            match fire_transition_decision(
                &mut host,
                ctx.env.catalog,
                (ty_name, prop, &id),
                tr.id.as_str(),
                seq.saturating_add(3000),
            ) {
                Err(refusal @ DecisionRefusal::NotFromState { .. }) => {
                    host.record_decision_refusal(&refusal);
                    assert_zero_ledger_writes(&host, before, ty_name, "disallowed transition")?;
                    lock(ctx.coverage).hit_disallowed_transition(DomainTransition::new(
                        ty_name,
                        prop,
                        tr.id.as_str(),
                        state,
                        &tr.to,
                    ));
                    totals.disallowed = totals.disallowed.saturating_add(1);
                }
                other => bail!(
                    "{ty_name}.{prop}: disallowed transition '{}' from '{state}' returned {other:?}",
                    tr.id.as_str()
                ),
            }
        }
        let before = host.ledger_len();
        let alt = JsonValue::String(distinct_lifecycle_state(ctx.lifecycle, state));
        match set_property_decision(
            &mut host,
            ctx.env.catalog,
            (ty_name, &id, prop),
            alt,
            seq.saturating_add(4000),
        ) {
            Err(DecisionRefusal::LifecyclePropertySet { .. }) => {
                assert_zero_ledger_writes(&host, before, ty_name, "direct lifecycle set")?;
                totals.disallowed = totals.disallowed.saturating_add(1);
            }
            other => bail!("{ty_name}.{prop}: direct write in '{state}' returned {other:?}"),
        }
        if imm.contains(state.as_str()) {
            let Some((mp, mv)) =
                pick_non_lifecycle_mutation(ctx.env.pack, ctx.object_type, &init_vals, *seq)
            else {
                bail!(
                    "{ty_name}.{prop}: immutable state '{state}' has no writable non-lifecycle property to verify IMMUTABLE_STATE_WRITE"
                );
            };
            let before = host.ledger_len();
            match set_property_decision(
                &mut host,
                ctx.env.catalog,
                (ty_name, &id, &mp),
                mv,
                seq.saturating_add(5000),
            ) {
                Err(refusal @ DecisionRefusal::ImmutableStateWrite { .. }) => {
                    host.record_decision_refusal(&refusal);
                    assert_zero_ledger_writes(&host, before, ty_name, "immutable state write")?;
                    lock(ctx.coverage).hit_immutable_refusal(ty_name, prop, state);
                    totals.immutable = totals.immutable.saturating_add(1);
                }
                other => bail!(
                    "{ty_name}.{prop}: mutation in immutable state '{state}' returned {other:?}"
                ),
            }
        }
        host.verify_ledger()?;
    }
    Ok(())
}

fn check_decision<E: std::fmt::Display>(
    res: Result<(), DecisionRefusal<E>>,
    allow_law: bool,
    ctx: &str,
) -> Result<bool, String> {
    match res {
        Ok(()) => Ok(true),
        Err(DecisionRefusal::Law { .. } | DecisionRefusal::InvariantViolation { .. })
            if allow_law =>
        {
            Ok(false)
        }
        Err(err) => bail!("{ctx}: {err}"),
    }
}

pub(crate) fn seed_and_walk<H: PackHost>(
    host: &mut H,
    env: PackEnv<'_>,
    (ty, prop, id): (&ObjectTypeDef, &str, &str),
    values: JsonObject,
    path: &[String],
    law_mode: LawMode,
    visiting: &mut BTreeSet<String>,
) -> Result<bool, String> {
    let allow = law_mode == LawMode::AllowRefusal;
    let ty_name = ty.name.as_str();
    let key = FactKey::new(ty_name, id);
    let mut graph = collect_required_link_graph(env.pack, ty, &key, 1)?;
    let ctx = format!("seed {ty_name}/{id}");
    if let Some(created) = seed_stamped(host, env, ty, id, &values, 1, visiting)? {
        if !check_decision(created.result, allow, &ctx)? {
            return Ok(false);
        }
    } else if graph.direct_links.is_empty() {
        let ch = FactChange::Create {
            object_type: ty.name.clone(),
            key: id.into(),
            values,
        };
        if !check_decision(
            commit_facts(host, env.catalog, key, vec![ch], format!("seed-{id}")),
            allow,
            &ctx,
        )? {
            return Ok(false);
        }
    } else {
        stamp_link_targets(host, env, &mut graph.setup_writes, 1, visiting)?;
        match commit_graph(host, graph, key, values, Vec::new()) {
            Ok(_) => {}
            Err(CommitError::Law { .. } | CommitError::InvariantViolation { .. }) if allow => {
                return Ok(false);
            }
            Err(err) => bail!("seed {ty_name}/{id} with required links: {err}"),
        }
    }
    for (idx, tr_id) in path.iter().enumerate() {
        let n = u64::try_from(idx).unwrap_or(0).saturating_add(1);
        let res = fire_transition_decision(host, env.catalog, (ty_name, prop, id), tr_id, n);
        if !check_decision(res, allow, &format!("walk {ty_name}/{id} via {tr_id}"))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn fire_transition_expect_ok<H: PackHost>(
    host: &mut H,
    ctx: &LifecycleCtx<'_>,
    id: &str,
    tr_id: &str,
    expected_to: &str,
    nonce: u64,
) -> Result<(), String> {
    let (ty_name, prop) = (
        ctx.object_type.name.as_str(),
        ctx.lifecycle.property.as_str(),
    );
    let before = if let Some(b) = try_fire_receipt_transition_action(
        host,
        ctx.env,
        ctx.object_type,
        (prop, id, tr_id),
        nonce,
    )? {
        b
    } else {
        let b = host.ledger_len();
        fire_transition_decision(host, ctx.env.catalog, (ty_name, prop, id), tr_id, nonce)
            .map_err(|e| format!("{ty_name}.{prop}.{tr_id} failed: {e}"))?;
        b
    };
    ensure!(
        host.ledger_len() == before.saturating_add(1),
        "{ty_name}.{prop}.{tr_id} did not append exactly 1 ledger entry"
    );
    let loaded = load_err(host, &FactKey::new(ty_name, id))?;
    let actual = loaded.values.as_ref().and_then(|v| v.get(prop)?.as_str());
    ensure!(
        actual == Some(expected_to),
        "{ty_name}.{prop}.{tr_id}: expected state '{expected_to}', got {actual:?}"
    );
    Ok(())
}

pub(crate) fn assert_zero_ledger_writes<H: PackHost>(
    host: &H,
    before: usize,
    subject: &str,
    context: &str,
) -> Result<(), String> {
    let after = host.ledger_len();
    ensure!(
        after == before,
        "{subject} ({context}): expected zero ledger writes, ledger grew from {before} to {after}"
    );
    Ok(())
}
