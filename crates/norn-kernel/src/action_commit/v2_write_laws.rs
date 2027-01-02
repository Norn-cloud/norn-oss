use super::super::super::v2_commit::{LawObservation, WriteLaw};
use super::super::super::v2_labels::visited;
use super::super::super::v2_lcwa::{SliceClosure, evaluate_slice_closure};
use super::{
    BTreeMap, BTreeSet, Bound, CellHost, FactKey, Framed, IfcSummary, ObjectTypeName, ReadPath,
    Refused, Rule, SliceCoverage, TypeCatalog, Value, View, rule_refusal,
};

fn is_framed(framed: &Framed, row: &Bound, rule: &Rule) -> bool {
    framed.contains(&(row.key.clone(), rule.id.clone()))
}

fn observed(rule: &Rule, counterexample: bool, coverage: SliceCoverage) -> WriteLaw {
    WriteLaw {
        id: rule.id.clone(),
        observation: LawObservation::Forall { counterexample },
        coverage,
        policy: rule.on_unknown,
    }
}

pub(in crate::action_commit::v2_exec) fn passed(
    path: &ReadPath,
) -> impl Iterator<Item = ReadPath> + '_ {
    let ended = (!path.hops.is_empty()).then(|| path.clone());
    (1..path.hops.len())
        .map(|hop| visited(path, hop))
        .chain(ended)
}

impl<H: CellHost + ?Sized> View<'_, H> {
    pub(in crate::action_commit::v2_exec) fn post_link_reads(
        &self,
        catalog: &TypeCatalog<'_>,
        (bound, governing): (&[Bound], &[ReadPath]),
        snapshot: &mut super::Snapshot,
        summary: &mut IfcSummary,
    ) -> Result<(), Refused<H::Error>> {
        let aliases: BTreeMap<_, _> = bound
            .iter()
            .map(|row| (format!("$post.{}", row.name), &row.key))
            .collect();
        let paths: Vec<_> = governing
            .iter()
            .filter(|path| !path.hops.is_empty())
            .map(|path| ReadPath {
                alias: format!("$post.{}", path.alias),
                ..path.clone()
            })
            .collect();
        self.reads_after(catalog, (&aliases, &paths), snapshot, summary)
    }

    pub(super) fn reads_after(
        &self,
        catalog: &TypeCatalog<'_>,
        (aliases, paths): (&BTreeMap<String, &FactKey>, &[ReadPath]),
        snapshot: &mut super::Snapshot,
        summary: &mut IfcSummary,
    ) -> Result<(), Refused<H::Error>> {
        use norn_ir::v2::{
            idx::{Idx, ValueId},
            label::ImplicitRead,
        };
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
        post.snapshot(catalog, paths.iter(), snapshot)?;
        self.name_reached(paths.iter(), &BTreeSet::new(), snapshot)?;
        summary
            .implicit_reads
            .extend(paths.iter().map(|path| ImplicitRead {
                guard: ValueId::from_raw(0),
                label: super::occurrences(path, Vec::new(), &snapshot.0, &snapshot.1, &snapshot.2),
            }));
        Ok(())
    }

    pub(in crate::action_commit::v2_exec) fn name_reached<'r>(
        &self,
        paths: impl Iterator<Item = &'r ReadPath>,
        kept: &BTreeSet<ReadPath>,
        snapshot: &mut super::Snapshot,
    ) -> Result<(), Refused<H::Error>> {
        for path in paths {
            for reached in passed(path).filter(|reached| !kept.contains(reached)) {
                if let Some((key, _)) = snapshot.0.get_mut(&reached)
                    && self
                        .policy
                        .can_be(&key.object_type)
                        .any(|held| *held != key.object_type)
                {
                    *key = self.exact(key)?;
                }
            }
        }
        Ok(())
    }

    pub(in crate::action_commit::v2_exec) fn laws<'b>(
        &self,
        bound: impl IntoIterator<Item = &'b Bound>,
        framed: &Framed,
        now_ms: u64,
    ) -> Result<Vec<WriteLaw>, Refused<H::Error>> {
        let sources: BTreeSet<_> = self.links.iter().map(|link| &link.key.source).collect();
        let written = bound.into_iter().filter(|row| {
            let mut pending = self.pending.keys();
            self.pending.contains_key(&row.key)
                || pending.any(|held| self.policy.may_be_one(held, &row.key))
                || BTreeSet::contains(&sources, &row.key)
        });
        let mut laws = Vec::new();
        for (row, alias, rule) in self.written_laws(written)? {
            let coverage = self.law_coverage(&row.key.object_type, rule, now_ms);
            let unchanged = is_framed(framed, row, rule);
            if unchanged && coverage == SliceCoverage::Native {
                continue;
            }
            if unchanged {
                laws.push(observed(rule, false, coverage));
            } else {
                laws.push(self.judge((alias, &row.key, rule), coverage, now_ms)?);
            }
        }
        Ok(laws)
    }

    pub(super) fn judge_linked(
        &self,
        linked: &[super::far_laws::Judged<'_>],
        now_ms: u64,
    ) -> Result<Vec<WriteLaw>, Refused<H::Error>> {
        let mut laws = Vec::with_capacity(linked.len());
        for group in linked.chunk_by(|(_, left), (_, right)| std::ptr::eq(*left, *right)) {
            let Some((_, law)) = group.first() else {
                continue;
            };
            let (alias, rule) = super::admitted_law(&law.rule)?;
            let coverage = self.law_coverage(law.owner(), &rule, now_ms);
            for (owner, _) in group {
                laws.push(self.judge((&alias, owner, &rule), coverage, now_ms)?);
            }
        }
        Ok(laws)
    }

    fn judge(
        &self,
        (alias, key, rule): (&str, &FactKey, &Rule),
        mut coverage: SliceCoverage,
        now_ms: u64,
    ) -> Result<WriteLaw, Refused<H::Error>> {
        let aliases = BTreeMap::from([(alias, key)]);
        let tz = self.policy.timezones.get(&key.object_type);
        let day = super::super::effects::today_in(now_ms, tz.map(String::as_str))?;
        let counterexample =
            match self.evaluate_at(rule, &BTreeMap::new(), &aliases, day, Some(coverage))? {
                Some(Value::Bool(holds)) => !holds,
                Some(_) => return Err(rule_refusal(rule, "core.contract")),
                None => {
                    if coverage == SliceCoverage::Native {
                        coverage = SliceCoverage::Partial;
                    }
                    false
                }
            };
        Ok(observed(rule, counterexample, coverage))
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
}
