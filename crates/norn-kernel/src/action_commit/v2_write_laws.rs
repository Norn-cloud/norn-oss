//! Observe post-state laws against all contributing source declarations.
//! Framing proves the row unchanged, never that a source is complete.

use super::super::super::v2_commit::{LawObservation, WriteLaw};
use super::super::super::v2_lcwa::{SliceClosure, evaluate_slice_closure};
use super::{
    BTreeMap, BTreeSet, Bound, CellHost, Framed, ObjectTypeName, ReadPath, Refused, Rule,
    SliceCoverage, Value, View, footprint, rule_refusal, unwired,
};

fn is_framed(framed: &Framed, row: &Bound, rule: &Rule) -> bool {
    framed.contains(&(row.key.clone(), rule.id.clone()))
}

impl<H: CellHost + ?Sized> View<'_, H> {
    /// Explicit link targets are resolved after initial clearance. Record
    /// post-state occurrences under distinct aliases so pre-state reads of
    /// the same path remain fenced and labelled independently.
    pub(in crate::action_commit::v2_exec) fn post_link_reads(
        &self,
        bound: &[Bound],
        governing: &[ReadPath],
        snapshot: &mut super::Snapshot,
        summary: &mut norn_ir::v2::label::IfcSummary,
    ) -> Result<(), Refused<H::Error>> {
        use norn_ir::v2::{
            idx::{Idx, ValueId},
            label::ImplicitRead,
        };
        let aliases: BTreeMap<_, _> = bound
            .iter()
            .map(|row| (format!("$post.{}", row.name), &row.key))
            .collect();
        let post = View {
            aliases: aliases
                .iter()
                .map(|(alias, key)| (alias.as_str(), *key))
                .collect(),
            pending: BTreeMap::new(),
            types: BTreeMap::new(),
            ..*self
        };
        let paths: Vec<_> = governing
            .iter()
            .filter(|path| !path.hops.is_empty())
            .map(|path| ReadPath {
                alias: format!("$post.{}", path.alias),
                ..path.clone()
            })
            .collect();
        post.snapshot(paths.iter(), snapshot)?;
        summary
            .implicit_reads
            .extend(paths.iter().map(|path| ImplicitRead {
                guard: ValueId::from_raw(0),
                label: super::occurrences(path, Vec::new(), &snapshot.0, &snapshot.1),
            }));
        Ok(())
    }

    /// Unframed post-state write laws of written rows, refusing link-mutated reads.
    ///
    /// # Errors
    /// An alias-less/unadmitted law, bad timezone, or a law reading a mutated link property.
    pub(in crate::action_commit::v2_exec) fn laws(
        &self,
        bound: &[Bound],
        framed: &Framed,
        now_ms: u64,
    ) -> Result<Vec<WriteLaw>, Refused<H::Error>> {
        let sources: BTreeSet<_> = self.links.iter().map(|link| &link.key.source).collect();
        let written = bound.iter().filter(|row| {
            self.pending.contains_key(&row.key) || BTreeSet::contains(&sources, &row.key)
        });
        for row in written.clone().filter(|row| row.state.exists()) {
            let Some(after) = self.pending.get(&row.key) else {
                continue;
            };
            let before = row.state.values.clone().unwrap_or_default();
            for (owner, payloads) in &self.policy.laws {
                for payload in payloads {
                    let program = payload.program.as_ref().ok_or_else(|| {
                        unwired(&format!("{} carries no compiled program", payload.rule_id))
                    })?;
                    let (mut paths, mut ignored) = (BTreeMap::new(), BTreeSet::new());
                    footprint(&program.body, program, &mut paths, &mut ignored);
                    let mut reached = false;
                    for path in paths.keys().filter(|path| !path.hops.is_empty()) {
                        let ty = self.hop_type(owner, path).ok_or_else(|| {
                            unwired(&format!("law {} reads an undeclared link", payload.rule_id))
                        })?;
                        reached |= *ty == row.key.object_type
                            && after.get(path.property.as_str())
                                != before.get(path.property.as_str());
                    }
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
            let mut coverage = self.law_coverage(&row.key.object_type, &rule, now_ms);
            let unchanged = is_framed(framed, row, &rule);
            if unchanged && coverage == SliceCoverage::Native {
                continue;
            }
            let aliases = BTreeMap::from([(alias.as_str(), &row.key)]);
            let tz = self.policy.timezones.get(&row.key.object_type);
            let day = super::super::effects::today_in(now_ms, tz.map(String::as_str))?;
            let counterexample = if unchanged {
                false
            } else {
                match self.evaluate_at(&rule, &BTreeMap::new(), &aliases, day, Some(coverage))? {
                    Some(Value::Bool(holds)) => !holds,
                    Some(_) => return Err(rule_refusal(&rule, "core.contract")),
                    None => {
                        if coverage == SliceCoverage::Native {
                            coverage = SliceCoverage::Partial;
                        }
                        false
                    }
                }
            };
            laws.push(WriteLaw {
                id: rule.id,
                observation: LawObservation::Forall { counterexample },
                coverage,
                policy: rule.on_unknown,
            });
        }
        Ok(laws)
    }

    /// Intersect every contributing mapping, including linked rows. Only an
    /// entirely closed intersection can use the native (closed) verdict.
    fn law_coverage(&self, owner: &ObjectTypeName, rule: &Rule, now_ms: u64) -> SliceCoverage {
        let mut types = BTreeSet::from([owner]);
        for path in rule.reads.keys() {
            let mut ty = owner;
            for hop in &path.hops {
                let Some(target) = self.policy.links.get(&(ty.clone(), hop.0.clone())) else {
                    return SliceCoverage::Partial;
                };
                types.insert(target);
                ty = target;
            }
        }
        let mut coverage = SliceCoverage::Native;
        for ty in types {
            for source in self.policy.sources.get(ty.as_str()).into_iter().flatten() {
                let Some(w) = source else {
                    return SliceCoverage::Partial;
                };
                let declared = SliceCoverage::Declared {
                    watermark_ms: w.as_of,
                    max_lag_ms: w.max_lag_ms,
                    filter_matches: true,
                };
                if evaluate_slice_closure(declared, now_ms) != SliceClosure::Closed {
                    coverage = declared;
                }
            }
        }
        coverage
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
