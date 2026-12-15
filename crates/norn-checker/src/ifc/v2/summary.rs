//! Symbolic per-expression IFC summary of one v2 core program.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::MarkingId;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, TotalityReport};
use norn_ir::v2::idx::{TableId, ValueId};
use norn_ir::v2::label::{
    DeclassifySite, EndorseSite, EndorsementBoundary, IfcSummary, ImplicitRead, LabelExpr,
    LabelSet, WriteSite,
};
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3, MatchReport};
use norn_ir::v2::proof::DiagnosticWitness;

use super::lattice::LabelCatalog;

/// One property the program writes, the value written, and its declared sink label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTarget {
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    pub value: ValueId,
    pub sink: LabelSet,
}

/// Action audit facts and approved declassification/endorsement rules.
#[derive(Debug, Clone, Copy)]
pub struct DeclassifyGuard<'a> {
    pub ledger_category: Option<&'a str>,
    pub access_policy: Option<&'a str>,
    pub scope_required: &'a [String],
    pub rules: &'a BTreeMap<String, LabelSet>,
    pub endorse_granted: bool,
}

impl DeclassifyGuard<'_> {
    /// Ledgered with a category, bound to an access policy and tenant-scoped.
    #[must_use]
    pub fn audited(&self) -> bool {
        let named = |v: Option<&str>| v.is_some_and(|t| !t.trim().is_empty());
        named(self.ledger_category)
            && named(self.access_policy)
            && !self.scope_required.is_empty()
            && self.scope_required.iter().all(|d| !d.trim().is_empty())
    }
}

/// What [`summarize`] reads.
#[derive(Debug, Clone, Copy)]
pub struct SummaryInput<'a> {
    pub program: &'a CoreProgram,
    pub totality: &'a TotalityReport,
    pub matches: &'a BTreeMap<TableId, MatchReport>,
    pub preconditions: &'a [ValueId],
    pub identity: &'a [ValueId],
    pub writes: &'a [WriteTarget],
    pub governing: &'a [ImplicitRead],
    pub declassify: DeclassifyGuard<'a>,
    pub schema: &'a BTreeMap<ReadPath, LabelSet>,
    pub fuel_over_budget: bool,
}

static NO_RULES: BTreeMap<String, LabelSet> = BTreeMap::new();
static NO_MATCHES: BTreeMap<TableId, MatchReport> = BTreeMap::new();
static NO_SCHEMA: BTreeMap<ReadPath, LabelSet> = BTreeMap::new();

impl Default for DeclassifyGuard<'_> {
    fn default() -> Self {
        Self {
            ledger_category: None,
            access_policy: None,
            scope_required: &[],
            rules: &NO_RULES,
            endorse_granted: false,
        }
    }
}

impl<'a> SummaryInput<'a> {
    /// Minimal input with no match tables, preconditions, identity, governing reads or schema.
    #[must_use]
    pub fn new(
        program: &'a CoreProgram,
        totality: &'a TotalityReport,
        writes: &'a [WriteTarget],
    ) -> Self {
        Self {
            program,
            totality,
            matches: &NO_MATCHES,
            preconditions: &[],
            identity: &[],
            writes,
            governing: &[],
            declassify: DeclassifyGuard::default(),
            schema: &NO_SCHEMA,
            fuel_over_budget: false,
        }
    }
}

/// Parse a canonical `"<boundary>/<justification>"` endorsement rule id.
#[must_use]
pub fn canonical_endorse_rule(rule: &str) -> Option<EndorsementBoundary> {
    let (boundary, justification) = rule.split_once('/')?;
    if justification.is_empty()
        || !justification
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return None;
    }
    match boundary {
        "schema" => Some(EndorsementBoundary::Schema),
        "signature" => Some(EndorsementBoundary::Signature),
        "approval" => Some(EndorsementBoundary::Approval),
        _ => None,
    }
}

/// The summary and every illegal flow found statically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryReport {
    pub summary: IfcSummary,
    pub findings: Vec<DiagnosticWitness>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Sym {
    fixed: LabelSet,
    rows: BTreeSet<ReadPath>,
    links: BTreeSet<ReadPath>,
    vouched: BTreeSet<ReadPath>,
}

impl Sym {
    fn read(path: &ReadPath) -> Self {
        Self {
            fixed: LabelSet::default(),
            rows: BTreeSet::from([path.clone()]),
            links: (!path.hops.is_empty())
                .then(|| path.clone())
                .into_iter()
                .collect(),
            vouched: BTreeSet::new(),
        }
    }

    fn fixed(label: LabelSet) -> Self {
        Self {
            fixed: label,
            ..Self::default()
        }
    }

    fn join_in(&mut self, other: &Self, cat: &LabelCatalog) {
        self.fixed = cat.join(&self.fixed, &other.fixed);
        self.rows.extend(other.rows.iter().cloned());
        self.links.extend(other.links.iter().cloned());
        self.vouched.extend(other.vouched.iter().cloned());
    }

    fn endorsed(&self) -> Self {
        Self {
            fixed: LabelCatalog::endorse(&self.fixed),
            rows: BTreeSet::new(),
            links: self.links.clone(),
            vouched: self.vouched.union(&self.rows).cloned().collect(),
        }
    }

    fn join_expr(&mut self, expr: &LabelExpr, cat: &LabelCatalog) {
        match expr {
            LabelExpr::Static { label } => self.fixed = cat.join(&self.fixed, label),
            LabelExpr::RowMarkings { path } => {
                self.rows.insert(path.clone());
            }
            LabelExpr::LinkMarkings { path } => {
                self.links.insert(path.clone());
            }
            LabelExpr::Join { parts } => {
                for p in parts {
                    self.join_expr(p, cat);
                }
            }
            LabelExpr::Endorsed { label } => {
                let mut inner = Self::default();
                inner.join_expr(label, cat);
                self.join_in(&inner.endorsed(), cat);
            }
        }
    }

    fn expr(&self) -> LabelExpr {
        let mut parts = Vec::new();
        if self.fixed != LabelSet::default() {
            parts.push(LabelExpr::Static {
                label: self.fixed.clone(),
            });
        }
        parts.extend(
            self.rows
                .iter()
                .map(|p| LabelExpr::RowMarkings { path: p.clone() }),
        );
        parts.extend(
            self.links
                .iter()
                .map(|p| LabelExpr::LinkMarkings { path: p.clone() }),
        );
        let mut vouched: Vec<_> = self
            .vouched
            .iter()
            .map(|p| LabelExpr::RowMarkings { path: p.clone() })
            .collect();
        if let Some(only) = vouched.pop() {
            let label = if vouched.is_empty() {
                only
            } else {
                vouched.push(only);
                LabelExpr::Join { parts: vouched }
            };
            parts.push(LabelExpr::Endorsed {
                label: Box::new(label),
            });
        }
        match parts.len() {
            0 => LabelExpr::Static {
                label: LabelSet::default(),
            },
            1 => parts.pop().unwrap_or(LabelExpr::Join { parts: Vec::new() }),
            _ => LabelExpr::Join { parts },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Labels {
    explicit: Sym,
    implicit: Sym,
    raw: Sym,
}

impl Labels {
    fn join_in(&mut self, other: &Self, cat: &LabelCatalog) {
        self.explicit.join_in(&other.explicit, cat);
        self.implicit.join_in(&other.implicit, cat);
        self.raw.join_in(&other.raw, cat);
    }

    fn join_pc(&mut self, pc: &Sym, cat: &LabelCatalog) {
        self.implicit.join_in(pc, cat);
        self.raw.join_in(pc, cat);
    }

    fn observed(&self, cat: &LabelCatalog) -> Sym {
        let mut label = self.explicit.clone();
        label.join_in(&self.implicit, cat);
        label
    }

    fn endorsed(&self) -> Self {
        Self {
            explicit: self.explicit.endorsed(),
            implicit: self.implicit.endorsed(),
            raw: self.raw.endorsed(),
        }
    }
}

struct Walk<'a> {
    catalog: &'a LabelCatalog,
    input: &'a SummaryInput<'a>,
    nodes: BTreeMap<ValueId, (Labels, Vec<ValueId>)>,
    commit: Sym,
    sites: Vec<DeclassifySite>,
    endorsements: Vec<EndorseSite>,
    findings: Vec<DiagnosticWitness>,
}

/// Compute the symbolic IFC summary of `input.program` and its static findings.
#[must_use]
pub fn summarize(catalog: &LabelCatalog, input: &SummaryInput<'_>) -> SummaryReport {
    let mut walk = Walk {
        catalog,
        input,
        nodes: BTreeMap::new(),
        commit: Sym::default(),
        sites: Vec::new(),
        endorsements: Vec::new(),
        findings: Vec::new(),
    };
    walk.block(&input.program.body, &Sym::default());
    for trap in &input.totality.traps {
        let label = walk.raw(trap.at);
        walk.commit.join_in(&label, catalog);
    }
    for &value in input.preconditions {
        let label = walk.labels(value).observed(catalog);
        walk.commit.join_in(&label, catalog);
    }
    for read in input.governing {
        walk.commit.join_expr(&read.label, catalog);
    }
    if input.fuel_over_budget {
        let all = walk.everything();
        walk.commit.join_in(&all, catalog);
    }
    let mut write_set = walk.commit.clone();
    for &value in input.identity {
        let label = walk.raw(value);
        write_set.join_in(&label, catalog);
    }
    let writes = input
        .writes
        .iter()
        .map(|target| walk.write(target, &write_set))
        .collect();
    SummaryReport {
        summary: IfcSummary {
            commit_pc: walk.commit.expr(),
            write_set_pc: write_set.expr(),
            writes,
            implicit_reads: input.governing.to_vec(),
            declassify: walk.sites,
            endorse: walk.endorsements,
        },
        findings: walk.findings,
    }
}

impl Walk<'_> {
    fn labels(&self, value: ValueId) -> Labels {
        self.nodes.get(&value).map_or_else(
            || {
                let all = self.everything();
                Labels {
                    explicit: all.clone(),
                    implicit: all.clone(),
                    raw: all,
                }
            },
            |(l, _)| l.clone(),
        )
    }

    fn raw(&self, value: ValueId) -> Sym {
        self.labels(value).raw
    }

    fn everything(&self) -> Sym {
        let mut all = Sym::default();
        for (labels, _) in self.nodes.values() {
            all.join_in(&labels.raw, self.catalog);
        }
        all
    }

    fn block(&mut self, block: &Block, pc: &Sym) -> Labels {
        for b in &block.lets {
            self.bind(b.id, &b.op, pc);
        }
        self.labels(block.result)
    }

    fn bind(&mut self, id: ValueId, op: &Op, pc: &Sym) {
        let (mut labels, deps) = match op {
            Op::Const { .. } | Op::Param { .. } | Op::ReadSetting { as_of: None, .. } => {
                (Labels::default(), Vec::new())
            }
            Op::Read { path } | Op::Exists { path } => {
                let read = Sym::read(path);
                (
                    Labels {
                        explicit: read.clone(),
                        implicit: Sym::default(),
                        raw: read,
                    },
                    Vec::new(),
                )
            }
            Op::ReadSetting { as_of: Some(v), .. }
            | Op::Un { arg: v, .. }
            | Op::Unwrap { value: v }
            | Op::Field { record: v, .. }
            | Op::Take { text: v, .. }
            | Op::Tokens { text: v, .. } => (self.labels(*v), vec![*v]),
            Op::Record { fields } => self.operands(&fields.values().copied().collect::<Vec<_>>()),
            Op::List { items } => self.operands(items),
            Op::Bin { lhs: a, rhs: b, .. }
            | Op::Div { num: a, den: b, .. }
            | Op::DateAddMonths {
                date: a, months: b, ..
            }
            | Op::StartsWith { text: a, prefix: b }
            | Op::DaysBetween { from: a, to: b }
            | Op::SecondsBetween { from: a, to: b }
            | Op::AddDays { date: a, days: b }
            | Op::AddSeconds {
                instant: a,
                seconds: b,
            }
            | Op::ListConcat { lhs: a, rhs: b }
            | Op::ScaledBinary { lhs: a, rhs: b, .. } => self.operands(&[*a, *b]),
            Op::Tally {
                list,
                filter,
                measure,
            } => self.operands(&crate::v2_ext::tally_operands(
                *list,
                filter.as_ref(),
                measure,
            )),
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => self.operands(&[*local, *zone, *policy]),
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => self.operands(&[*a_start, *a_end, *b_start, *b_end]),
            Op::If {
                cond,
                then,
                otherwise,
            } => self.branch(*cond, [then, otherwise], pc),
            Op::Match { table, scrutinees } => self.matching(*table, scrutinees, pc),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.fold([*list, *init, *acc, *elem], step, pc),
            Op::Declassify { value, rule } => self.declassify(id, *value, rule),
            Op::Endorse { value, rule } => self.endorse(id, *value, rule),
        };
        labels.join_pc(pc, self.catalog);
        self.nodes.insert(id, (labels, deps));
    }

    fn operands(&self, values: &[ValueId]) -> (Labels, Vec<ValueId>) {
        let mut labels = Labels::default();
        for &v in values {
            labels.join_in(&self.labels(v), self.catalog);
        }
        (labels, values.to_vec())
    }

    fn selected(&self, selector: &Sym, arms: &[Labels]) -> Labels {
        let mut labels = Labels::default();
        for arm in arms {
            labels.join_in(arm, self.catalog);
        }
        labels.join_pc(selector, self.catalog);
        labels
    }

    fn branch(
        &mut self,
        cond: ValueId,
        [then, otherwise]: [&Block; 2],
        pc: &Sym,
    ) -> (Labels, Vec<ValueId>) {
        let selector = self.raw(cond);
        let mut branch_pc = pc.clone();
        branch_pc.join_in(&selector, self.catalog);
        let arms = [then, otherwise].map(|b| self.block(b, &branch_pc));
        (
            self.selected(&selector, &arms),
            vec![cond, then.result, otherwise.result],
        )
    }

    fn matching(
        &mut self,
        table: TableId,
        scrutinees: &[ValueId],
        pc: &Sym,
    ) -> (Labels, Vec<ValueId>) {
        let mut running = pc.clone();
        for &v in scrutinees {
            running.join_in(&self.raw(v), self.catalog);
        }
        let mut deps = scrutinees.to_vec();
        let mut arms = Vec::new();
        let Some(spec) = self.input.program.tables.get(table) else {
            let all = self.everything();
            self.commit.join_in(&all, self.catalog);
            return (self.selected(&all, &arms), deps);
        };
        for arm in spec.arms.iter() {
            if let Some(guard) = &arm.guard {
                let g = self.block(guard, &running);
                running.join_in(&g.raw, self.catalog);
                deps.push(guard.result);
            }
            arms.push(self.block(&arm.body, &running));
            deps.push(arm.body.result);
        }
        let may_miss = self.input.matches.get(&table).is_none_or(|r| {
            !matches!(r.exhaustiveness, Exhaustiveness::Exhaustive)
                || (spec.hit_policy == HitPolicyV3::Unique && !r.overlaps.is_empty())
        });
        if may_miss && spec.hit_policy != HitPolicyV3::Collect {
            self.commit.join_in(&running, self.catalog);
        }
        (self.selected(&running, &arms), deps)
    }

    fn fold(
        &mut self,
        [list, init, acc, elem]: [ValueId; 4],
        step: &Block,
        pc: &Sym,
    ) -> (Labels, Vec<ValueId>) {
        let list_labels = self.labels(list);
        let mut step_pc = pc.clone();
        step_pc.join_in(&list_labels.raw, self.catalog);
        let mut elem_labels = list_labels.clone();
        elem_labels.join_pc(&step_pc, self.catalog);
        self.nodes.insert(elem, (elem_labels, vec![list]));
        let mut acc_labels = self.labels(init);
        let (sites_len, end_len, find_len) = (
            self.sites.len(),
            self.endorsements.len(),
            self.findings.len(),
        );
        loop {
            self.sites.truncate(sites_len);
            self.endorsements.truncate(end_len);
            self.findings.truncate(find_len);
            self.nodes.insert(acc, (acc_labels.clone(), vec![init]));
            let stepped = self.block(step, &step_pc);
            let mut next = acc_labels.clone();
            next.join_in(&stepped, self.catalog);
            if next == acc_labels {
                break;
            }
            acc_labels = next;
        }
        (
            self.selected(&list_labels.raw, &[acc_labels]),
            vec![list, init, step.result],
        )
    }

    fn refuse_site(&mut self, observed: &Sym, value: ValueId, at: ValueId, sink: LabelSet) {
        self.findings.push(DiagnosticWitness::IfcFlowPath {
            source: observed.expr(),
            path: vec![value, at],
            sink,
        });
    }

    fn declassify(&mut self, at: ValueId, value: ValueId, rule: &str) -> (Labels, Vec<ValueId>) {
        let source = self.labels(value);
        let observed = source.observed(self.catalog);
        let target = self.input.declassify.rules.get(rule);
        let from_lower = self.lower_bound(&observed);
        let releases = |to: &LabelSet| match rule.split_once('/') {
            Some((marking, purpose)) => {
                !marking.is_empty()
                    && !purpose.is_empty()
                    && !purpose.contains('/')
                    && self
                        .catalog
                        .label([&MarkingId(marking.to_owned())])
                        .is_ok_and(|allowed| {
                            let ceiling = self.catalog.join(&allowed, to);
                            self.catalog.flows_to(&from_lower, &ceiling)
                        })
            }
            None => true,
        };
        let approved = target.filter(|to| {
            self.input.declassify.audited()
                && (!from_lower.local_only || to.local_only)
                && releases(to)
        });
        let Some(to) = approved else {
            self.refuse_site(&observed, value, at, target.cloned().unwrap_or_default());
            return (source, vec![value]);
        };
        self.sites.push(DeclassifySite {
            at,
            rule: rule.to_owned(),
            from: observed.expr(),
            to: to.clone(),
        });
        (
            Labels {
                explicit: Sym::fixed(to.clone()),
                implicit: Sym::default(),
                raw: source.raw,
            },
            Vec::new(),
        )
    }

    fn endorse(&mut self, at: ValueId, value: ValueId, rule: &str) -> (Labels, Vec<ValueId>) {
        let source = self.labels(value);
        let observed = source.observed(self.catalog);
        let guard = self.input.declassify;
        let Some(boundary) =
            canonical_endorse_rule(rule).filter(|_| guard.audited() && guard.endorse_granted)
        else {
            self.refuse_site(&observed, value, at, LabelSet::default());
            return (source, vec![value]);
        };
        self.endorsements.push(EndorseSite {
            at,
            rule: rule.to_owned(),
            boundary,
            from: observed.expr(),
        });
        (source.endorsed(), Vec::new())
    }

    fn lower_bound(&self, sym: &Sym) -> LabelSet {
        let join_paths = |init: LabelSet, paths: &BTreeSet<ReadPath>, endorse: bool| {
            paths
                .iter()
                .filter_map(|p| self.input.schema.get(p))
                .fold(init, |acc, label| {
                    let eff = if endorse {
                        std::borrow::Cow::Owned(LabelCatalog::endorse(label))
                    } else {
                        std::borrow::Cow::Borrowed(label)
                    };
                    self.catalog.join(&acc, &eff)
                })
        };
        let rows = join_paths(sym.fixed.clone(), &sym.rows, false);
        join_paths(rows, &sym.vouched, true)
    }

    fn write(&mut self, target: &WriteTarget, write_set: &Sym) -> WriteSite {
        let mut label = self.labels(target.value).observed(self.catalog);
        label.join_in(write_set, self.catalog);
        if !self
            .catalog
            .flows_to(&self.lower_bound(&label), &target.sink)
        {
            let (source, path) = self.flow_path(target.value, &target.sink, write_set);
            self.findings.push(DiagnosticWitness::IfcFlowPath {
                source,
                path,
                sink: target.sink.clone(),
            });
        }
        WriteSite {
            object_type: target.object_type.clone(),
            property: target.property.clone(),
            value: target.value,
            label: label.expr(),
        }
    }

    fn flow_path(
        &self,
        sink_value: ValueId,
        sink: &LabelSet,
        write_set: &Sym,
    ) -> (LabelExpr, Vec<ValueId>) {
        let mut seen = BTreeSet::new();
        let mut stack = vec![vec![sink_value]];
        while let Some(chain) = stack.pop() {
            let Some(&value) = chain.last() else {
                continue;
            };
            if !seen.insert(value) {
                continue;
            }
            let (own, deps) = match self.nodes.get(&value) {
                Some((labels, deps)) => (Some(&labels.explicit), deps.as_slice()),
                None => (None, &[][..]),
            };
            if deps.is_empty()
                && let Some(own) = own
                && !self.catalog.flows_to(&self.lower_bound(own), sink)
            {
                return (own.expr(), chain.into_iter().rev().collect());
            }
            for &dep in deps {
                let mut next = chain.clone();
                next.push(dep);
                stack.push(next);
            }
        }
        (write_set.expr(), vec![sink_value])
    }
}
