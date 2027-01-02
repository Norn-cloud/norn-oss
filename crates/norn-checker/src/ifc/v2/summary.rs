use std::collections::{BTreeMap, BTreeSet};

use norn_ir::MarkingId;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::core::{Block, CoreProgram, Op, ReadPath, TotalityReport};
use norn_ir::v2::idx::{TableId, ValueId};
use norn_ir::v2::label::{
    DeclassifySite, EndorseSite, EndorsementBoundary, IfcSummary, ImplicitRead, LabelExpr,
    LabelSet, WriteSite,
};
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3, MatchReport, MatchTable};
use norn_ir::v2::proof::DiagnosticWitness;

use super::lattice::LabelCatalog;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTarget {
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    pub value: ValueId,
    pub sink: LabelSet,
}

#[derive(Debug, Clone, Copy)]
pub struct DeclassifyGuard<'a> {
    pub ledger_category: Option<&'a str>,
    pub access_policy: Option<&'a str>,
    pub scope_required: &'a [String],
    pub rules: &'a BTreeMap<String, LabelSet>,
    pub endorse_granted: bool,
}

impl DeclassifyGuard<'_> {
    #[must_use]
    pub fn audited(&self) -> bool {
        let named = |value: Option<&str>| value.is_some_and(|text| !text.trim().is_empty());
        named(self.ledger_category)
            && named(self.access_policy)
            && !self.scope_required.is_empty()
            && self.scope_required.iter().all(|dim| !dim.trim().is_empty())
    }
}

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

#[must_use]
pub fn canonical_endorse_rule(rule: &str) -> Option<EndorsementBoundary> {
    let (boundary, justification) = rule.split_once('/')?;
    let named = !justification.is_empty()
        && justification
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if !named {
        return None;
    }
    match boundary {
        "schema" => Some(EndorsementBoundary::Schema),
        "signature" => Some(EndorsementBoundary::Signature),
        "approval" => Some(EndorsementBoundary::Approval),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreOpFlow<'a> {
    Operands(Vec<ValueId>),
    Read(&'a ReadPath),
    AgreeBy {
        list: ValueId,
        elem: ValueId,
        step: &'a Block,
    },
    Branch {
        cond: ValueId,
        then: &'a Block,
        otherwise: &'a Block,
    },
    Match {
        table: TableId,
        scrutinees: &'a [ValueId],
    },
    Fold {
        list: ValueId,
        init: ValueId,
        acc: ValueId,
        elem: ValueId,
        step: &'a Block,
    },
    Declassify {
        value: ValueId,
        rule: &'a str,
    },
    Endorse {
        value: ValueId,
        rule: &'a str,
    },
}

#[must_use]
pub fn core_op_flow(op: &Op) -> CoreOpFlow<'_> {
    match op {
        Op::Const { .. } | Op::Param { .. } | Op::ReadSetting { as_of: None, .. } => {
            CoreOpFlow::Operands(Vec::new())
        }
        Op::Read { path } | Op::Exists { path } => CoreOpFlow::Read(path),
        Op::ReadSetting {
            as_of: Some(value), ..
        }
        | Op::Un { arg: value, .. }
        | Op::Unwrap { value }
        | Op::Field { record: value, .. }
        | Op::Take { text: value, .. }
        | Op::Tokens { text: value, .. } => CoreOpFlow::Operands(vec![*value]),
        Op::Record { fields } => CoreOpFlow::Operands(fields.values().copied().collect()),
        Op::List { items } => CoreOpFlow::Operands(items.clone()),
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
        | Op::ScaledBinary { lhs: a, rhs: b, .. } => CoreOpFlow::Operands(vec![*a, *b]),
        Op::ListQuery { list, query } => {
            let mut ids = vec![*list];
            ids.extend(query.operand());
            CoreOpFlow::Operands(ids)
        }
        Op::AgreeBy {
            list, elem, step, ..
        } => CoreOpFlow::AgreeBy {
            list: *list,
            elem: *elem,
            step,
        },
        Op::Tally {
            list,
            filter,
            measure,
        } => CoreOpFlow::Operands(crate::v2_ext::tally_operands(
            *list,
            filter.as_ref(),
            measure,
        )),
        Op::ResolveLocalTimestamp {
            local,
            zone,
            policy,
        } => CoreOpFlow::Operands(vec![*local, *zone, *policy]),
        Op::IntervalsOverlap {
            a_start,
            a_end,
            b_start,
            b_end,
        } => CoreOpFlow::Operands(vec![*a_start, *a_end, *b_start, *b_end]),
        Op::If {
            cond,
            then,
            otherwise,
        } => CoreOpFlow::Branch {
            cond: *cond,
            then,
            otherwise,
        },
        Op::Match { table, scrutinees } => CoreOpFlow::Match {
            table: *table,
            scrutinees,
        },
        Op::Fold {
            list,
            init,
            acc,
            elem,
            step,
        } => CoreOpFlow::Fold {
            list: *list,
            init: *init,
            acc: *acc,
            elem: *elem,
            step,
        },
        Op::Declassify { value, rule } => CoreOpFlow::Declassify {
            value: *value,
            rule,
        },
        Op::Endorse { value, rule } => CoreOpFlow::Endorse {
            value: *value,
            rule,
        },
    }
}

#[must_use]
pub fn match_table_can_trap(spec: &MatchTable, report: Option<&MatchReport>) -> bool {
    let may_miss = report.is_none_or(|report| {
        !matches!(report.exhaustiveness, Exhaustiveness::Exhaustive)
            || (spec.hit_policy == HitPolicyV3::Unique && !report.overlaps.is_empty())
    });
    may_miss && spec.hit_policy != HitPolicyV3::Collect
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryReport {
    pub summary: IfcSummary,
    pub findings: Vec<DiagnosticWitness>,
    pub written_releases: BTreeSet<ValueId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PathBits {
    Small(u64),
    Large(Vec<u64>),
}

impl Default for PathBits {
    fn default() -> Self {
        Self::Small(0)
    }
}

impl PathBits {
    fn singleton(id: u32) -> Self {
        let idx = usize::try_from(id).unwrap_or(0);
        if idx < 64 {
            Self::Small(1u64 << idx)
        } else {
            let word = idx >> 6;
            let mut words = vec![0u64; word.saturating_add(1)];
            if let Some(slot) = words.get_mut(word) {
                *slot = 1u64 << (idx & 63);
            }
            Self::Large(words)
        }
    }

    fn insert(&mut self, id: u32) {
        let idx = usize::try_from(id).unwrap_or(0);
        match self {
            Self::Small(bits) if idx < 64 => {
                *bits |= 1u64 << idx;
            }
            Self::Small(bits) => {
                let word = idx >> 6;
                let mut words = vec![0u64; word.saturating_add(1)];
                if let Some(first) = words.first_mut() {
                    *first = *bits;
                }
                if let Some(slot) = words.get_mut(word) {
                    *slot |= 1u64 << (idx & 63);
                }
                *self = Self::Large(words);
            }
            Self::Large(words) => {
                let word = idx >> 6;
                if word >= words.len() {
                    words.resize(word.saturating_add(1), 0);
                }
                if let Some(slot) = words.get_mut(word) {
                    *slot |= 1u64 << (idx & 63);
                }
            }
        }
    }

    fn union_with(&mut self, other: &Self) {
        match (self, other) {
            (Self::Small(a), Self::Small(b)) => *a |= *b,
            (Self::Large(a), Self::Small(b)) => {
                if *b != 0 {
                    if a.is_empty() {
                        a.push(*b);
                    } else if let Some(first) = a.first_mut() {
                        *first |= *b;
                    }
                }
            }
            (lhs @ Self::Small(_), Self::Large(b)) => {
                let Self::Small(a) = *lhs else {
                    return;
                };
                let mut words = b.clone();
                if a != 0 {
                    if words.is_empty() {
                        words.push(a);
                    } else if let Some(first) = words.first_mut() {
                        *first |= a;
                    }
                }
                *lhs = Self::Large(words);
            }
            (Self::Large(a), Self::Large(b)) => {
                if b.len() > a.len() {
                    a.resize(b.len(), 0);
                }
                for (dst, &src) in a.iter_mut().zip(b) {
                    *dst |= src;
                }
            }
        }
    }

    fn for_each(&self, mut f: impl FnMut(usize)) {
        match self {
            Self::Small(bits) => {
                let mut w = *bits;
                while w != 0 {
                    let tz = usize::try_from(w.trailing_zeros()).unwrap_or(0);
                    f(tz);
                    w &= w.wrapping_sub(1);
                }
            }
            Self::Large(words) => {
                for (word_idx, &bits) in words.iter().enumerate() {
                    let mut w = bits;
                    while w != 0 {
                        let tz = usize::try_from(w.trailing_zeros()).unwrap_or(0);
                        f(word_idx.saturating_mul(64).saturating_add(tz));
                        w &= w.wrapping_sub(1);
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct PathInterner {
    paths: Vec<ReadPath>,
    ids: BTreeMap<ReadPath, u32>,
}

impl PathInterner {
    fn intern(&mut self, path: &ReadPath) -> u32 {
        if let Some(&id) = self.ids.get(path) {
            return id;
        }
        let id = u32::try_from(self.paths.len()).unwrap_or(u32::MAX);
        self.paths.push(path.clone());
        self.ids.insert(path.clone(), id);
        id
    }

    fn sorted_paths(&self, bits: &PathBits) -> Vec<&ReadPath> {
        let mut out = Vec::new();
        bits.for_each(|idx| {
            if let Some(path) = self.paths.get(idx) {
                out.push(path);
            }
        });
        out.sort_unstable();
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Sym {
    fixed: LabelSet,
    rows: PathBits,
    links: PathBits,
    vouched: PathBits,
}

impl Sym {
    fn read(path: &ReadPath, interner: &mut PathInterner) -> Self {
        let id = interner.intern(path);
        let links = if path.hops.is_empty() {
            PathBits::default()
        } else {
            PathBits::singleton(id)
        };
        Self {
            fixed: LabelSet::default(),
            rows: PathBits::singleton(id),
            links,
            vouched: PathBits::default(),
        }
    }

    fn fixed(label: LabelSet) -> Self {
        Self {
            fixed: label,
            ..Self::default()
        }
    }

    fn join_in(&mut self, other: &Self, catalog: &LabelCatalog) {
        self.fixed = catalog.join(&self.fixed, &other.fixed);
        self.rows.union_with(&other.rows);
        self.links.union_with(&other.links);
        self.vouched.union_with(&other.vouched);
    }

    fn endorsed(&self) -> Self {
        let mut vouched = self.vouched.clone();
        vouched.union_with(&self.rows);
        Self {
            fixed: LabelCatalog::endorse(&self.fixed),
            rows: PathBits::default(),
            links: self.links.clone(),
            vouched,
        }
    }

    fn join_expr(&mut self, expr: &LabelExpr, catalog: &LabelCatalog, interner: &mut PathInterner) {
        match expr {
            LabelExpr::Static { label } => self.fixed = catalog.join(&self.fixed, label),
            LabelExpr::RowMarkings { path } => {
                let id = interner.intern(path);
                self.rows.insert(id);
            }
            LabelExpr::LinkMarkings { path } => {
                let id = interner.intern(path);
                self.links.insert(id);
            }
            LabelExpr::Join { parts } => {
                for part in parts {
                    self.join_expr(part, catalog, interner);
                }
            }
            LabelExpr::Endorsed { label } => {
                let mut inner = Self::default();
                inner.join_expr(label, catalog, interner);
                self.join_in(&inner.endorsed(), catalog);
            }
        }
    }

    fn expr(&self, interner: &PathInterner) -> LabelExpr {
        let mut parts: Vec<LabelExpr> = Vec::new();
        if self.fixed != LabelSet::default() {
            parts.push(LabelExpr::Static {
                label: self.fixed.clone(),
            });
        }
        parts.extend(
            interner
                .sorted_paths(&self.rows)
                .into_iter()
                .map(|path| LabelExpr::RowMarkings { path: path.clone() }),
        );
        parts.extend(
            interner
                .sorted_paths(&self.links)
                .into_iter()
                .map(|path| LabelExpr::LinkMarkings { path: path.clone() }),
        );
        let mut vouched: Vec<LabelExpr> = interner
            .sorted_paths(&self.vouched)
            .into_iter()
            .map(|path| LabelExpr::RowMarkings { path: path.clone() })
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
    fn join_in(&mut self, other: &Self, catalog: &LabelCatalog) {
        self.explicit.join_in(&other.explicit, catalog);
        self.implicit.join_in(&other.implicit, catalog);
        self.raw.join_in(&other.raw, catalog);
    }

    fn observed(&self, catalog: &LabelCatalog) -> Sym {
        let mut label = self.explicit.clone();
        label.join_in(&self.implicit, catalog);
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
    interner: PathInterner,
    values: BTreeMap<ValueId, Labels>,
    deps: BTreeMap<ValueId, Vec<ValueId>>,
    relabeled: BTreeMap<ValueId, ValueId>,
    commit: Sym,
    sites: Vec<DeclassifySite>,
    endorsements: Vec<EndorseSite>,
    findings: Vec<DiagnosticWitness>,
}

#[must_use]
pub fn summarize(catalog: &LabelCatalog, input: &SummaryInput<'_>) -> SummaryReport {
    let mut walk = Walk {
        catalog,
        input,
        interner: PathInterner::default(),
        values: BTreeMap::new(),
        deps: BTreeMap::new(),
        relabeled: BTreeMap::new(),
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
    for value in input.preconditions {
        let label = walk.labels(*value).observed(catalog);
        walk.commit.join_in(&label, catalog);
    }
    for read in input.governing {
        walk.commit
            .join_expr(&read.label, catalog, &mut walk.interner);
    }
    if input.fuel_over_budget {
        let everything = walk.everything();
        walk.commit.join_in(&everything, catalog);
    }
    let mut write_set = walk.commit.clone();
    for value in input.identity {
        let label = walk.raw(*value);
        write_set.join_in(&label, catalog);
    }
    let writes = input
        .writes
        .iter()
        .map(|target| walk.write(target, &write_set))
        .collect();
    let written_releases = walk.written_releases();
    SummaryReport {
        summary: IfcSummary {
            commit_pc: walk.commit.expr(&walk.interner),
            write_set_pc: write_set.expr(&walk.interner),
            writes,
            implicit_reads: input.governing.to_vec(),
            declassify: walk.sites,
            endorse: walk.endorsements,
        },
        findings: walk.findings,
        written_releases,
    }
}

impl Walk<'_> {
    fn labels(&self, value: ValueId) -> Labels {
        self.values.get(&value).cloned().unwrap_or_else(|| {
            let everything = self.everything();
            Labels {
                explicit: everything.clone(),
                implicit: everything.clone(),
                raw: everything,
            }
        })
    }

    fn raw(&self, value: ValueId) -> Sym {
        self.labels(value).raw
    }

    fn written_releases(&self) -> BTreeSet<ValueId> {
        if self.sites.is_empty() {
            return BTreeSet::new();
        }
        let mut open: Vec<ValueId> = self.input.writes.iter().map(|to| to.value).collect();
        let mut used = BTreeSet::new();
        while let Some(value) = open.pop() {
            if used.insert(value) {
                open.extend(self.deps.get(&value).into_iter().flatten());
                open.extend(self.relabeled.get(&value));
            }
        }
        let released = self.sites.iter().map(|site| site.at);
        released.filter(|at| used.contains(at)).collect()
    }

    fn everything(&self) -> Sym {
        let mut all = Sym::default();
        for labels in self.values.values() {
            all.join_in(&labels.raw, self.catalog);
        }
        all
    }

    fn block(&mut self, block: &Block, pc: &Sym) -> Labels {
        for binding in &block.lets {
            self.bind(binding.id, &binding.op, pc);
        }
        self.labels(block.result)
    }

    fn bind(&mut self, id: ValueId, op: &Op, pc: &Sym) {
        let (mut labels, deps) = match core_op_flow(op) {
            CoreOpFlow::Operands(ids) => self.operands(&ids),
            CoreOpFlow::Read(path) => {
                let read = Sym::read(path, &mut self.interner);
                let labels = Labels {
                    explicit: read.clone(),
                    implicit: Sym::default(),
                    raw: read,
                };
                (labels, Vec::new())
            }
            CoreOpFlow::AgreeBy { list, elem, step } => {
                let mut labels = self.labels(list);
                let mut step_pc = pc.clone();
                step_pc.join_in(&labels.raw, self.catalog);
                labels.implicit.join_in(&step_pc, self.catalog);
                labels.raw.join_in(&step_pc, self.catalog);
                self.values.insert(elem, labels);
                self.deps.insert(elem, vec![list]);
                let label = self.block(step, &step_pc);
                (self.selected(&step_pc, &[label]), vec![list, step.result])
            }
            CoreOpFlow::Branch {
                cond,
                then,
                otherwise,
            } => self.branch(cond, [then, otherwise], pc),
            CoreOpFlow::Match { table, scrutinees } => self.matching(table, scrutinees, pc),
            CoreOpFlow::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.fold([list, init, acc, elem], step, pc),
            CoreOpFlow::Declassify { value, rule } => self.declassify(id, value, rule),
            CoreOpFlow::Endorse { value, rule } => self.endorse(id, value, rule),
        };
        labels.implicit.join_in(pc, self.catalog);
        labels.raw.join_in(pc, self.catalog);
        self.deps.insert(id, deps);
        self.values.insert(id, labels);
    }

    fn operands(&self, values: &[ValueId]) -> (Labels, Vec<ValueId>) {
        let mut labels = Labels::default();
        for value in values {
            labels.join_in(&self.labels(*value), self.catalog);
        }
        (labels, values.to_vec())
    }

    fn selected(&self, selector: &Sym, arms: &[Labels]) -> Labels {
        let mut labels = Labels::default();
        for arm in arms {
            labels.join_in(arm, self.catalog);
        }
        labels.implicit.join_in(selector, self.catalog);
        labels.raw.join_in(selector, self.catalog);
        labels
    }

    fn branch(&mut self, cond: ValueId, blocks: [&Block; 2], pc: &Sym) -> (Labels, Vec<ValueId>) {
        let selector = self.raw(cond);
        let mut branch_pc = pc.clone();
        branch_pc.join_in(&selector, self.catalog);
        let [then, otherwise] = blocks;
        let arms = [then, otherwise].map(|block| self.block(block, &branch_pc));
        let deps = vec![cond, then.result, otherwise.result];
        (self.selected(&selector, &arms), deps)
    }

    fn matching(
        &mut self,
        table: TableId,
        scrutinees: &[ValueId],
        pc: &Sym,
    ) -> (Labels, Vec<ValueId>) {
        let mut running = pc.clone();
        for value in scrutinees {
            running.join_in(&self.raw(*value), self.catalog);
        }
        let mut deps = scrutinees.to_vec();
        let mut arms = Vec::new();
        let input = self.input;
        let Some(spec) = input.program.tables.get(table) else {
            let everything = self.everything();
            self.commit.join_in(&everything, self.catalog);
            return (self.selected(&everything, &arms), deps);
        };
        for arm in spec.arms.iter() {
            if let Some(guard) = &arm.guard {
                let guard_labels = self.block(guard, &running);
                running.join_in(&guard_labels.raw, self.catalog);
                deps.push(guard.result);
            }
            arms.push(self.block(&arm.body, &running));
            deps.push(arm.body.result);
        }
        if match_table_can_trap(spec, input.matches.get(&table)) {
            self.commit.join_in(&running, self.catalog);
        }
        (self.selected(&running, &arms), deps)
    }

    fn fold(&mut self, ids: [ValueId; 4], step: &Block, pc: &Sym) -> (Labels, Vec<ValueId>) {
        let [list, init, acc, elem] = ids;
        let list_labels = self.labels(list);
        let mut step_pc = pc.clone();
        step_pc.join_in(&list_labels.raw, self.catalog);
        let mut acc_labels = self.labels(init);
        let (sites_len, findings_len) = (self.sites.len(), self.findings.len());
        let endorsements_len = self.endorsements.len();
        loop {
            self.sites.truncate(sites_len);
            self.endorsements.truncate(endorsements_len);
            self.findings.truncate(findings_len);
            let mut elem_labels = list_labels.clone();
            elem_labels.implicit.join_in(&step_pc, self.catalog);
            elem_labels.raw.join_in(&step_pc, self.catalog);
            self.values.insert(elem, elem_labels);
            self.values.insert(acc, acc_labels.clone());
            self.deps.insert(elem, vec![list]);
            self.deps.insert(acc, vec![init]);
            let stepped = self.block(step, &step_pc);
            let mut next = acc_labels.clone();
            next.join_in(&stepped, self.catalog);
            if next == acc_labels {
                break;
            }
            acc_labels = next;
        }
        let selector = list_labels.raw;
        (
            self.selected(&selector, &[acc_labels]),
            vec![list, init, step.result],
        )
    }

    fn declassify(&mut self, at: ValueId, value: ValueId, rule: &str) -> (Labels, Vec<ValueId>) {
        let input = self.input;
        let source = self.labels(value);
        let observed = source.observed(self.catalog);
        let target = input.declassify.rules.get(rule);
        let from_lower = self.lower_bound(&observed);
        let releases = |to: &LabelSet| match rule.split_once('/') {
            Some((marking, purpose)) => {
                !marking.is_empty()
                    && !purpose.is_empty()
                    && !purpose.contains('/')
                    && self
                        .catalog
                        .reading_label([&MarkingId(marking.to_owned())])
                        .is_ok_and(|allowed| {
                            let ceiling = self.catalog.join(&allowed, to);
                            self.catalog.flows_to(&from_lower, &ceiling)
                        })
            }
            None => true,
        };
        let approved = target.filter(|to| {
            input.declassify.audited() && (!from_lower.local_only || to.local_only) && releases(to)
        });
        let Some(to) = approved else {
            self.findings.push(DiagnosticWitness::IfcFlowPath {
                source: observed.expr(&self.interner),
                path: vec![value, at],
                sink: target.cloned().unwrap_or_default(),
            });
            return (source, vec![value]);
        };
        self.relabeled.insert(at, value);
        self.sites.push(DeclassifySite {
            at,
            rule: rule.to_owned(),
            from: observed.expr(&self.interner),
            to: to.clone(),
        });
        let labels = Labels {
            explicit: Sym::fixed(to.clone()),
            implicit: Sym::default(),
            raw: source.raw,
        };
        (labels, Vec::new())
    }

    fn endorse(&mut self, at: ValueId, value: ValueId, rule: &str) -> (Labels, Vec<ValueId>) {
        let source = self.labels(value);
        let observed = source.observed(self.catalog);
        let guard = self.input.declassify;
        let approved =
            canonical_endorse_rule(rule).filter(|_| guard.audited() && guard.endorse_granted);
        let Some(boundary) = approved else {
            self.findings.push(DiagnosticWitness::IfcFlowPath {
                source: observed.expr(&self.interner),
                path: vec![value, at],
                sink: LabelSet::default(),
            });
            return (source, vec![value]);
        };
        self.relabeled.insert(at, value);
        self.endorsements.push(EndorseSite {
            at,
            rule: rule.to_owned(),
            boundary,
            from: observed.expr(&self.interner),
        });
        (source.endorsed(), Vec::new())
    }

    fn lower_bound(&self, sym: &Sym) -> LabelSet {
        let mut acc = sym.fixed.clone();
        sym.rows.for_each(|idx| {
            if let Some(path) = self.interner.paths.get(idx)
                && let Some(label) = self.input.schema.get(path)
            {
                acc = self.catalog.join(&acc, label);
            }
        });
        sym.vouched.for_each(|idx| {
            if let Some(path) = self.interner.paths.get(idx)
                && let Some(label) = self.input.schema.get(path)
            {
                acc = self.catalog.join(&acc, &LabelCatalog::endorse(label));
            }
        });
        acc
    }

    fn written(&self, sym: &Sym) -> LabelSet {
        self.catalog.writing_label(&self.lower_bound(sym))
    }

    fn write(&mut self, target: &WriteTarget, write_set: &Sym) -> WriteSite {
        let mut label = self.labels(target.value).observed(self.catalog);
        label.join_in(write_set, self.catalog);
        if !self.catalog.flows_to(&self.written(&label), &target.sink) {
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
            label: label.expr(&self.interner),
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
            let deps = self.deps.get(&value).map_or(&[][..], Vec::as_slice);
            let own = self.values.get(&value).map(|labels| &labels.explicit);
            if deps.is_empty()
                && let Some(own) = own
                && !self.catalog.flows_to(&self.written(own), sink)
            {
                return (own.expr(&self.interner), chain.into_iter().rev().collect());
            }
            for dep in deps {
                let mut next = chain.clone();
                next.push(*dep);
                stack.push(next);
            }
        }
        (write_set.expr(&self.interner), vec![sink_value])
    }
}
