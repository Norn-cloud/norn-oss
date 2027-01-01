use super::super::super::v2_commit::{LawObservation, WriteLaw};
use super::super::super::v2_lcwa::{SliceClosure, evaluate_slice_closure};
use super::{
    BTreeMap, BTreeSet, Bound, CellHost, Framed, LinkId, ObjectTypeName, ReadPath, Refused, Rule,
    SliceCoverage, TypeCatalog, Value, View, law_flow, rule_refusal, unwired,
};

type Places = BTreeMap<String, String>;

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
            .collect();
        let post = View {
            aliases: aliases
                .iter()
                .map(|(alias, key)| (alias.as_str(), *key))
                .collect(),
            pending: BTreeMap::new(),
            types: aliases
                .iter()
                .map(|(alias, key)| (alias.as_str(), &key.object_type))
                .collect(),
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
            let (fields, _) = self.linked_fields(&row.key.object_type)?;
            for (property, law) in fields {
                let before = before.and_then(|values| values.get(&property));
                if after.get(&property) != before {
                    return Err(unwired(&format!(
                        "law {law} reads a changed {} property through a link",
                        row.key.object_type.as_str()
                    )));
                }
            }
        }
        for row in written.clone().filter(|row| row.state.exists()) {
            let (_, hops) = self.linked_fields(&row.key.object_type)?;
            let mut moved = self.links.iter().filter(|link| link.key.source == row.key);
            if let Some(law) = moved.find_map(|link| hops.get(&link.key.link)) {
                return Err(unwired(&format!(
                    "law {law} reads on through a changed link of {}",
                    row.key.object_type.as_str()
                )));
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

    fn law_coverage(&self, owner: &ObjectTypeName, rule: &Rule, now_ms: u64) -> SliceCoverage {
        let mut types = BTreeSet::from([owner.clone()]);
        for path in rule.reads.keys() {
            let Some(stages) = self.policy.stages(owner, &path.hops) else {
                return SliceCoverage::Partial;
            };
            types.extend(stages.into_iter().flatten());
        }
        self.coverage_of(&types, now_ms)
    }

    pub(super) fn coverage_of(
        &self,
        types: &BTreeSet<ObjectTypeName>,
        now_ms: u64,
    ) -> SliceCoverage {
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
    ) -> Result<(Places, Places), Refused<H::Error>> {
        let policy = self.policy;
        let target = |from: &ObjectTypeName, link: &LinkId| policy.link_target(from, link);
        let (mut fields, mut hops) = (Places::new(), Places::new());
        for (owner, payloads) in &policy.laws {
            for law in payloads {
                let reads = law_flow::linked_reads(&law.program, owner, &policy.types, &target);
                for (path, stages) in reads {
                    let stages = stages.ok_or_else(|| {
                        unwired(&format!("law {} reads an undeclared link", law.rule_id))
                    })?;
                    if stages.last().is_some_and(|ends| ends.contains(reached)) {
                        fields
                            .entry(path.property.as_str().to_owned())
                            .or_insert_with(|| law.rule_id.clone());
                    }
                    for (stage, next) in stages.iter().zip(path.hops.iter().skip(1)) {
                        if stage.contains(reached) {
                            hops.entry(next.0.clone())
                                .or_insert_with(|| law.rule_id.clone());
                        }
                    }
                }
            }
        }
        Ok((fields, hops))
    }
}
