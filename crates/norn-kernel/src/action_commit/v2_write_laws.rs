use super::super::super::v2_commit::{LawObservation, WriteLaw};
use super::super::super::v2_lcwa::{SliceClosure, evaluate_slice_closure};
use super::{
    BTreeMap, BTreeSet, Bound, CellHost, Framed, ObjectTypeName, ReadPath, Refused, Rule,
    SliceCoverage, TypeCatalog, Value, View, law_flow, rule_refusal, unwired,
};
use norn_ir::Keyed as _;

fn is_framed(framed: &Framed, row: &Bound, rule: &Rule) -> bool {
    framed.contains(&(row.key.clone(), rule.id.clone()))
}

impl<H: CellHost + ?Sized> View<'_, H> {
    pub(in crate::action_commit::v2_exec) fn post_link_reads(
        &self,
        catalog: &TypeCatalog<'_>,
        (bound, governing): (&[Bound], &[ReadPath]),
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
            .keyed();
        let post = View {
            aliases: aliases
                .iter()
                .map(|(alias, key)| (alias.as_str(), *key))
                .keyed(),
            pending: BTreeMap::new(),
            types: aliases
                .iter()
                .map(|(alias, key)| (alias.as_str(), &key.object_type))
                .keyed(),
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
        post.snapshot(catalog, paths.iter(), snapshot)?;
        summary
            .implicit_reads
            .extend(paths.iter().map(|path| ImplicitRead {
                guard: ValueId::from_raw(0),
                label: super::occurrences(path, Vec::new(), &snapshot.0, &snapshot.1, &snapshot.2),
            }));
        Ok(())
    }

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
            let before = row.state.carried();
            for (property, law) in self.linked_fields(&row.key.object_type)? {
                let before = before.and_then(|values| values.get(&property));
                if after.get(&property) != before {
                    return Err(unwired(&format!(
                        "law {law} reads a changed {} property through a link",
                        row.key.object_type.as_str()
                    )));
                }
            }
        }
        let mut laws = Vec::new();
        for (row, alias, rule) in self.written_laws(written)? {
            let mut coverage = self.law_coverage(&row.key.object_type, rule, now_ms);
            let unchanged = is_framed(framed, row, rule);
            if unchanged && coverage == SliceCoverage::Native {
                continue;
            }
            let aliases = BTreeMap::from([(alias, &row.key)]);
            let tz = self.policy.timezones.get(&row.key.object_type);
            let day = super::super::effects::today_in(now_ms, tz.map(String::as_str))?;
            let counterexample = if unchanged {
                false
            } else {
                match self.evaluate_at(rule, &BTreeMap::new(), &aliases, day, Some(coverage))? {
                    Some(Value::Bool(holds)) => !holds,
                    Some(_) => return Err(rule_refusal(rule, "core.contract")),
                    None => {
                        if coverage == SliceCoverage::Native {
                            coverage = SliceCoverage::Partial;
                        }
                        false
                    }
                }
            };
            laws.push(WriteLaw {
                id: rule.id.clone(),
                observation: LawObservation::Forall { counterexample },
                coverage,
                policy: rule.on_unknown,
            });
        }
        Ok(laws)
    }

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

    pub(in crate::action_commit::v2_exec) fn linked_fields(
        &self,
        reached: &ObjectTypeName,
    ) -> Result<BTreeMap<String, String>, Refused<H::Error>> {
        let target = |from: &str, link: &str| {
            let named = (ObjectTypeName(from.to_owned()), link.to_owned());
            let target = self.policy.links.get(&named)?;
            Some(target.as_str().to_owned())
        };
        let mut found = BTreeMap::new();
        for (owner, payloads) in self.policy.laws.iter() {
            for law in payloads {
                for (path, end) in law_flow::linked_reads(&law.program, owner.as_str(), &target) {
                    let end = end.ok_or_else(|| {
                        unwired(&format!("law {} reads an undeclared link", law.rule_id))
                    })?;
                    if end == reached.as_str() {
                        found
                            .entry(path.property.as_str().to_owned())
                            .or_insert_with(|| law.rule_id.clone());
                    }
                }
            }
        }
        Ok(found)
    }
}
