//! `LAW-EXAMPLE-1` → real cell runtime parity driver and DST governing-law oracle.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use norn_kernel::cell_host::{
    FactKey, FactMutation, FactVersion, FactWrite, JsonObject, JsonValue, LinkKey,
};
use norn_kernel::governing_laws::{
    LawEvaluationError, LinkTargets, LinkedTarget, evaluate_linked, link_law_index, reaches,
};
use norn_kernel::pack_mbt_support::{
    CoreProgram, DataQualityOutcome, DataQualityRuleRef, LawExampleVerdict as Verdict, Lifecycle,
    ObjectTypeDef, ObjectTypeName, PropertyId, Transition,
    evaluate_law_example_runtime as evaluate_law_example, law_content_pin,
};
use norn_kernel::{CellCommit, CommitError, FactEvent, TurnFuel, TypeCatalog};

use super::coverage::DomainCoverage;
use super::driver::assert_zero_ledger_writes;
use super::synth::{
    GuardEval, collect_required_link_graph, evaluate_guards, synthesize_guard_satisfying,
};
use super::{
    AdmittedPack, LawExampleCase, PackEnv, PackHost, bail, bfs_from, effective_invariants, ensure,
    lock, put_fact,
};

const KERNEL_LAW_FUEL: u64 = 1_000_000;

pub(crate) fn run_law_example_parity_phase<H: PackHost>(
    env: PackEnv<'_>,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    coverage: &Arc<Mutex<DomainCoverage>>,
) -> Result<usize, String> {
    for (idx, ex) in env.pack.law_examples.iter().enumerate() {
        verify_single_law_example(env, ex, idx, make_host, coverage)?;
    }
    Ok(env.pack.law_examples.len())
}

fn build_atomic_subject_commit(
    env: PackEnv<'_>,
    subject_ty: &str,
    key: &FactKey,
    subject_values: JsonObject,
    seed: u64,
) -> Result<CellCommit<FactEvent, JsonObject, JsonObject>, String> {
    let (mut writes, mut links, mut events) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(ty) = env.pack.object_type(subject_ty) {
        let g = collect_required_link_graph(env.pack, ty, key, seed)?;
        writes.extend(g.setup_writes);
        links.extend(g.setup_links);
        links.extend(g.direct_links);
        events = subject_evidence(env, ty, key, &subject_values, seed)?;
    }
    writes.push(put_fact(key.clone(), FactVersion::ABSENT, subject_values));
    Ok(CellCommit {
        writes,
        links,
        events,
        ..CellCommit::empty()
    })
}

fn subject_evidence(
    env: PackEnv<'_>,
    ty: &ObjectTypeDef,
    key: &FactKey,
    subject: &JsonObject,
    seed: u64,
) -> Result<Vec<FactEvent>, String> {
    let unreach = |why: String| format!("law example subject {key} is unreachable: {why}");
    let mut created = subject.clone();
    let steps = lifecycle_steps(env.catalog, ty, subject, &mut created).map_err(&unreach)?;
    if steps.is_empty() {
        return Ok(Vec::new());
    }
    let (mut cur, mut repaired) = (created.clone(), BTreeSet::new());
    for (lc, tr, _) in &steps {
        if evaluate_guards(&tr.guards, &cur) != GuardEval::True {
            let sat = synthesize_guard_satisfying(env.pack, ty, lc, &tr.guards, &key.key, seed);
            let inputs = tr
                .guards
                .iter()
                .flat_map(CoreProgram::read_paths)
                .filter(|p| p.alias == "self" && p.hops.is_empty());
            for p in inputs {
                let name = p.property.as_str();
                if let Some(v) = sat.get(name) {
                    created.insert(name.to_owned(), v.clone());
                    cur.insert(name.to_owned(), v.clone());
                    repaired.insert(name.to_owned());
                }
            }
            if evaluate_guards(&tr.guards, &cur) != GuardEval::True {
                return Err(unreach(format!(
                    "no guard-satisfying values for {}",
                    tr.id.as_str()
                )));
            }
        }
        cur.insert(
            lc.property.as_str().to_owned(),
            JsonValue::String(tr.to.clone()),
        );
    }
    let mut events = vec![FactEvent::Created {
        key: key.clone(),
        values: created,
    }];
    for (lc, tr, from) in steps {
        events.push(FactEvent::Transitioned {
            key: key.clone(),
            lifecycle: lc.property,
            transition: tr.id,
            from,
            to: tr.to,
        });
    }
    for prop in repaired {
        let value = subject.get(&prop).cloned().unwrap_or(JsonValue::Null);
        events.push(FactEvent::Set {
            key: key.clone(),
            property: PropertyId(prop),
            value,
        });
    }
    Ok(events)
}

fn lifecycle_steps(
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
    subject: &JsonObject,
    created: &mut JsonObject,
) -> Result<Vec<(Lifecycle, Transition, String)>, String> {
    let mut steps = Vec::new();
    for lc in catalog.lifecycles(&ty.name).into_values() {
        let prop = lc.property.as_str().to_owned();
        let Some(state) = subject.get(&prop).and_then(JsonValue::as_str) else {
            continue;
        };
        if lc.initial.iter().any(|i| i == state) {
            continue;
        }
        let Some((mut from, path)) = bfs_from(&lc, &lc.initial).remove(state) else {
            bail!("no declared path reaches {prop} {state:?}");
        };
        created.insert(prop, JsonValue::String(from.clone()));
        for id in path {
            let tr = lc
                .transitions
                .iter()
                .find(|t| t.id.as_str() == id)
                .ok_or_else(|| format!("undeclared transition {id}"))?;
            let left = std::mem::replace(&mut from, tr.to.clone());
            steps.push((lc.clone(), tr.clone(), left));
        }
    }
    Ok(steps)
}

fn verify_single_law_example<H: PackHost>(
    env: PackEnv<'_>,
    ex: &LawExampleCase,
    idx: usize,
    make_host: &mut impl FnMut(&str) -> Result<H, String>,
    coverage: &Arc<Mutex<DomainCoverage>>,
) -> Result<(), String> {
    let tag = format!("LAW-EXAMPLE-1 '{}'", ex.name);
    let (pos, law) = env
        .pack
        .laws
        .iter()
        .enumerate()
        .find(|(_, l)| l.id == ex.law_id)
        .ok_or_else(|| format!("{tag}: unknown law '{}'", ex.law_id))?;
    let expected_aid = env
        .pack
        .law_envelopes
        .get(pos)
        .map(|e| e.artifact_id.as_str())
        .ok_or_else(|| format!("{tag}: missing retained envelope for law '{}'", law.id))?;
    let verdict = evaluate_law_example(law, &JsonValue::Object(ex.subject.clone()))
        .map_err(|e| format!("{tag}: checker error: {e}"))?;
    ensure!(
        verdict == ex.expected,
        "{tag}: expected {:?}, checker returned {verdict:?}",
        ex.expected
    );
    let pin =
        law_content_pin(law).map_err(|e| format!("{tag}: failed pinning law '{}': {e}", law.id))?;
    let mut host = make_host(&format!("law-example-{idx}"))?;
    let key = FactKey::new(law.subject.as_str(), format!("law-ex-{idx}"));
    let seed = u64::try_from(idx).unwrap_or(0).saturating_add(1);
    let commit =
        build_atomic_subject_commit(env, law.subject.as_str(), &key, ex.subject.clone(), seed)?;
    let before = host.ledger_len();
    match (&verdict, host.commit(commit)) {
        (v @ (Verdict::Holds | Verdict::NotApplicable | Verdict::Excepted { .. }), Ok(_)) => {
            let host_pin = host.governing_law_pin(law.subject.as_str(), expected_aid);
            ensure!(
                host_pin.as_deref() == Some(pin.as_str()),
                "{tag}: host runtime model does not attach exact law pin for '{}' ({expected_aid}): expected {pin}, host has {host_pin:?}",
                law.id
            );
            let lbl = match v {
                Verdict::Holds => "accepted",
                Verdict::NotApplicable => "NotApplicable",
                Verdict::Excepted { .. } | Verdict::Violated => "Excepted",
            };
            ensure!(
                host.ledger_len() == before.saturating_add(1),
                "{tag}: {lbl} commit did not advance ledger"
            );
            if *v == Verdict::Holds {
                lock(coverage).hit_law_hold(law.id.clone());
            }
            host.verify_ledger()
        }
        (
            Verdict::Violated,
            Err(CommitError::Law {
                key: err_key,
                reason: LawEvaluationError::Violated(fail),
            }),
        ) => {
            let pin_ok = matches!(
                &fail.rule_ref,
                DataQualityRuleRef::Law { artifact_id, law_id, version }
                    if law_id == &law.id && artifact_id == expected_aid && version == &pin
            );
            ensure!(
                err_key == key && pin_ok && fail.outcome == DataQualityOutcome::NotSatisfied,
                "{tag}: runtime violated wrong law/subject/outcome: key={err_key:?} expected={key:?}, rule_ref={:?} expected=({expected_aid}, {}), outcome={:?}",
                fail.rule_ref,
                law.id,
                fail.outcome
            );
            assert_zero_ledger_writes(&host, before, &ex.name, "law violation")?;
            lock(coverage).hit_law_violation(law.id.clone());
            host.verify_ledger()
        }
        (v, outcome) => bail!("{tag} parity mismatch: checker={v:?}, runtime={outcome:?}"),
    }
}

pub(crate) struct OracleGraph<'a> {
    pub(crate) pack: &'a AdmittedPack,
    pub(crate) catalog: &'a TypeCatalog<'a>,
    pub(crate) facts: &'a BTreeMap<FactKey, (JsonObject, FactVersion)>,
    pub(crate) links: &'a BTreeSet<LinkKey>,
}

struct ShadowLinks<'a> {
    catalog: &'a TypeCatalog<'a>,
    facts: &'a BTreeMap<FactKey, (JsonObject, FactVersion)>,
    links: &'a BTreeSet<LinkKey>,
    subject: FactKey,
}

impl LinkTargets for ShadowLinks<'_> {
    fn target(&mut self, link: &str) -> Result<Option<LinkedTarget>, LawEvaluationError> {
        let mut ms = self.links.iter().filter(|e| {
            e.link == link
                && e.source.key == self.subject.key
                && reaches(
                    self.catalog,
                    &self.subject.object_type,
                    &e.source.object_type,
                )
        });
        let Some(edge) = ms.next() else {
            return Ok(None);
        };
        if ms.next().is_some() {
            return Err(LawEvaluationError::Unsupported(format!(
                "more than one target on link {link}"
            )));
        }
        let Some((values, ver)) = self.facts.get(&edge.target) else {
            return Err(LawEvaluationError::Unsupported(format!(
                "missing target {} for link {link}",
                edge.target
            )));
        };
        Ok(Some(LinkedTarget {
            key: edge.target.clone(),
            version: ver.0,
            values: values.clone(),
        }))
    }

    fn sources(
        &mut self,
        _role: &str,
        source: &ObjectTypeName,
        link: &str,
    ) -> Result<Vec<LinkedTarget>, LawEvaluationError> {
        let out = self
            .links
            .iter()
            .filter(|e| {
                e.link == link
                    && e.target.key == self.subject.key
                    && reaches(
                        self.catalog,
                        &self.subject.object_type,
                        &e.target.object_type,
                    )
                    && reaches(self.catalog, &e.source.object_type, source)
            })
            .filter_map(|e| {
                let (values, ver) = self.facts.get(&e.source)?;
                Some(LinkedTarget {
                    key: e.source.clone(),
                    version: ver.0,
                    values: values.clone(),
                })
            })
            .collect();
        Ok(out)
    }
}

pub(crate) fn immutable_lifecycle_state(
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeName,
    values: &JsonObject,
) -> Option<(String, String)> {
    catalog
        .lifecycles(ty)
        .into_iter()
        .find_map(|(prop_id, lc)| {
            let cur = values.get(prop_id.as_str())?.as_str()?;
            lc.immutable
                .iter()
                .any(|s| s == cur)
                .then(|| (prop_id.as_str().to_owned(), cur.to_owned()))
        })
}

pub(crate) fn predict_oracle_law_violation(g: &OracleGraph<'_>, touched: &[FactKey]) -> bool {
    let Ok(index) = link_law_index(g.catalog) else {
        return true;
    };
    let (mut neighbors, mut fuel) = (BTreeSet::new(), TurnFuel::new(KERNEL_LAW_FUEL));
    let mut violates = |key: &FactKey, vals: &JsonObject| {
        let mut links = ShadowLinks {
            catalog: g.catalog,
            facts: g.facts,
            links: g.links,
            subject: key.clone(),
        };
        !matches!(evaluate_linked(g.catalog, key, vals, &mut links, &mut fuel), Ok(f) if f.is_empty())
    };
    for key in touched {
        let Some((proposed, _)) = g.facts.get(key) else {
            continue;
        };
        let inv_fail = g
            .pack
            .object_type(key.object_type.as_str())
            .is_some_and(|def| {
                effective_invariants(g.pack, def)
                    .iter()
                    .any(|p| evaluate_guards(std::slice::from_ref(p), proposed) == GuardEval::False)
            });
        if inv_fail || violates(key, proposed) {
            return true;
        }
        if index.is_empty() {
            continue;
        }
        for e in g.links {
            if e.target == *key
                && e.source != *key
                && index.forward.iter().any(|(s, l, dt)| {
                    *s == e.source.object_type
                        && *l == e.link
                        && reaches(g.catalog, &key.object_type, dt)
                })
            {
                neighbors.insert(e.source.clone());
            }
            if e.source == *key
                && e.target != *key
                && index.inverse.iter().any(|(s, ds, l)| {
                    *s == e.target.object_type
                        && *l == e.link
                        && reaches(g.catalog, &key.object_type, ds)
                })
            {
                neighbors.insert(e.target.clone());
            }
        }
    }
    let tset: BTreeSet<&FactKey> = touched.iter().collect();
    neighbors
        .into_iter()
        .any(|n| !tset.contains(&n) && g.facts.get(&n).is_some_and(|(v, _)| violates(&n, v)))
}

pub(crate) fn predict_setup_writes(
    catalog: &TypeCatalog<'_>,
    writes: &[FactWrite],
) -> Result<Vec<(FactKey, JsonObject)>, String> {
    writes
        .iter()
        .filter_map(|w| match &w.mutation {
            FactMutation::Put { values } => Some(
                catalog
                    .effective_object_values(&w.key.object_type, values)
                    .map(|eff| (w.key.clone(), eff))
                    .map_err(|e| format!("predict effective values for {}: {e}", w.key)),
            ),
            FactMutation::Delete => None,
        })
        .collect()
}

pub(crate) fn predict_linked_create_law_violation(
    env: PackEnv<'_>,
    base_facts: &BTreeMap<FactKey, (JsonObject, FactVersion)>,
    base_links: &BTreeSet<LinkKey>,
    setup_writes: &[(FactKey, JsonObject)],
    subject: (&FactKey, &JsonObject),
    new_links: &[LinkKey],
) -> bool {
    let mut facts = base_facts.clone();
    facts.extend(
        setup_writes
            .iter()
            .map(|(k, e)| (k.clone(), (e.clone(), FactVersion(1)))),
    );
    facts.insert(subject.0.clone(), (subject.1.clone(), FactVersion(1)));
    let mut links = base_links.clone();
    links.extend(new_links.iter().cloned());
    let mut touched: Vec<_> = setup_writes.iter().map(|(k, _)| k.clone()).collect();
    touched.push(subject.0.clone());
    predict_oracle_law_violation(
        &OracleGraph {
            pack: env.pack,
            catalog: env.catalog,
            facts: &facts,
            links: &links,
        },
        &touched,
    )
}
