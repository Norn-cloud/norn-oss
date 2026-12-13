//! The symbolic per-expression IFC summary of one v2 core program.
//!
//! Every value carries three labels:
//!
//! - `explicit`: the data it was computed from; lowered to the rule target by
//!   an approved [`Op::Declassify`].
//! - `implicit`: the branch conditions, match scrutinees, guards and fold
//!   lengths that selected it. An approved [`Op::Declassify`] lowers the
//!   expression's internal selection flow (recording the full observed source
//!   on [`DeclassifySite`]), while `bind` still joins any enclosing branch
//!   `pc` back in so a secret enclosing branch is never stripped.
//! - `raw`: both, ignoring every declassification. Traps and write-set
//!   identity read this one; preconditions read the observed label so an
//!   audited, approved declassification can drive a refusal while runtime
//!   clearance still checks every [`DeclassifySite`].
//!
//! The summary has three levels. `commit_pc` joins what decides commit or
//! refusal: every trap the [`TotalityReport`] keeps (its operands and the
//! branch pc it sits under), every match that may find no arm, every
//! precondition, every governing kernel [`ImplicitRead`], and every value
//! of a program whose fuel bound exceeds its budget. A total expression adds
//! nothing to it. `write_set_pc` joins `commit_pc` with the
//! values that fix target identity, existence and created cardinality. Each
//! write joins its value's label with `write_set_pc`, so a secret that only
//! feeds a total derive taints that field and nothing else.
//!
//! A setting read is public, reviewed configuration: its value carries only
//! the label of the date it is read at, and a non-optional read that may find
//! no active version is a trap site, so that date's label joins `commit_pc`.
//!
//! Integrity joins like every other axis, so a value computed from, or
//! selected by, an untrusted read is untrusted, and a trusted write, a
//! refusal or the commit decision it reaches is a finding. An approved
//! [`Op::Endorse`] on an audited action whose access policy grants endorsement
//! ([`DeclassifyGuard::endorse_granted`]) raises one value back to trusted on
//! all three labels and is recorded as an [`EndorseSite`]; it never lowers a
//! confidentiality axis.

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

/// One property the program writes, the value written, and the label of the
/// property's declared sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTarget {
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    pub value: ValueId,
    pub sink: LabelSet,
}

/// The action facts an [`Op::Declassify`] needs, and its approved rules.
#[derive(Debug, Clone, Copy)]
pub struct DeclassifyGuard<'a> {
    /// The ledger category of the event the action appends; `None` when it
    /// appends none.
    pub ledger_category: Option<&'a str>,
    /// The access policy the action is bound to.
    pub access_policy: Option<&'a str>,
    pub scope_required: &'a [String],
    /// Approved rule name to the label it lowers to.
    pub rules: &'a BTreeMap<String, LabelSet>,
    /// The access policy grants some role `norn.reveal` or `norn.declassify`
    /// on a reserved untrusted marking ([`norn_ir::v2::label::grants_endorse`]),
    /// which authorizes [`Op::Endorse`].
    pub endorse_granted: bool,
}

impl DeclassifyGuard<'_> {
    /// Ledgered with a category, bound to an access policy and tenant-scoped.
    #[must_use]
    pub fn audited(&self) -> bool {
        let named = |value: Option<&str>| value.is_some_and(|text| !text.trim().is_empty());
        named(self.ledger_category)
            && named(self.access_policy)
            && !self.scope_required.is_empty()
            && self.scope_required.iter().all(|dim| !dim.trim().is_empty())
    }
}

/// What [`summarize`] reads.
#[derive(Debug, Clone, Copy)]
pub struct SummaryInput<'a> {
    pub program: &'a CoreProgram,
    pub totality: &'a TotalityReport,
    pub matches: &'a BTreeMap<TableId, MatchReport>,
    /// Boolean values the commit refuses on.
    pub preconditions: &'a [ValueId],
    /// Values fixing target identity, existence, created cardinality or order.
    pub identity: &'a [ValueId],
    pub writes: &'a [WriteTarget],
    /// Governing invariant, link-law, uniqueness and claim-liveness reads.
    pub governing: &'a [ImplicitRead],
    pub declassify: DeclassifyGuard<'a>,
    /// Schema-declared label of each read path: a lower bound of the row's
    /// dynamic markings. A path without one is bounded below by public.
    pub schema: &'a BTreeMap<ReadPath, LabelSet>,
    /// The program's static fuel bound exceeds its budget: whether it runs
    /// out of fuel depends on every value it reaches, so all of them join
    /// `commit_pc`.
    pub fuel_over_budget: bool,
}

static NO_RULES: BTreeMap<String, LabelSet> = BTreeMap::new();
static NO_MATCHES: BTreeMap<TableId, MatchReport> = BTreeMap::new();
static NO_SCHEMA: BTreeMap<ReadPath, LabelSet> = BTreeMap::new();

impl Default for DeclassifyGuard<'_> {
    /// An unaudited action with no approved rule: every declassification is
    /// a finding.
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
    /// The input of a program with no match tables, preconditions, identity
    /// values, governing reads, declassification rules or schema labels.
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

/// Parse a canonical `"<boundary>/<justification>"` endorsement rule id:
/// `<boundary>` is `schema`, `signature` or `approval`, and `<justification>`
/// is a non-empty `snake_case` name.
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
    /// Rows whose markings bound only confidentiality: an endorsement vouched
    /// for their integrity.
    vouched: BTreeSet<ReadPath>,
}

impl Sym {
    fn read(path: &ReadPath) -> Self {
        let links = if path.hops.is_empty() {
            BTreeSet::new()
        } else {
            BTreeSet::from([path.clone()])
        };
        Self {
            fixed: LabelSet::default(),
            rows: BTreeSet::from([path.clone()]),
            links,
            vouched: BTreeSet::new(),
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

    fn join_expr(&mut self, expr: &LabelExpr, catalog: &LabelCatalog) {
        match expr {
            LabelExpr::Static { label } => self.fixed = catalog.join(&self.fixed, label),
            LabelExpr::RowMarkings { path } => {
                self.rows.insert(path.clone());
            }
            LabelExpr::LinkMarkings { path } => {
                self.links.insert(path.clone());
            }
            LabelExpr::Join { parts } => {
                for part in parts {
                    self.join_expr(part, catalog);
                }
            }
            LabelExpr::Endorsed { label } => {
                let mut inner = Self::default();
                inner.join_expr(label, catalog);
                self.join_in(&inner.endorsed(), catalog);
            }
        }
    }

    fn expr(&self) -> LabelExpr {
        let mut parts: Vec<LabelExpr> = Vec::new();
        if self.fixed != LabelSet::default() {
            parts.push(LabelExpr::Static {
                label: self.fixed.clone(),
            });
        }
        parts.extend(
            self.rows
                .iter()
                .map(|path| LabelExpr::RowMarkings { path: path.clone() }),
        );
        parts.extend(
            self.links
                .iter()
                .map(|path| LabelExpr::LinkMarkings { path: path.clone() }),
        );
        let mut vouched: Vec<LabelExpr> = self
            .vouched
            .iter()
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
    values: BTreeMap<ValueId, Labels>,
    deps: BTreeMap<ValueId, Vec<ValueId>>,
    commit: Sym,
    sites: Vec<DeclassifySite>,
    endorsements: Vec<EndorseSite>,
    findings: Vec<DiagnosticWitness>,
}

/// Compute the symbolic IFC summary of `input.program` and its static
/// findings.
#[must_use]
pub fn summarize(catalog: &LabelCatalog, input: &SummaryInput<'_>) -> SummaryReport {
    let mut walk = Walk {
        catalog,
        input,
        values: BTreeMap::new(),
        deps: BTreeMap::new(),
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
        walk.commit.join_expr(&read.label, catalog);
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

    /// The join of every label the program reaches: the fail-closed label of
    /// a value the walk never bound.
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
        let (mut labels, deps) = match op {
            Op::Const { .. } | Op::Param { .. } | Op::ReadSetting { as_of: None, .. } => {
                (Labels::default(), Vec::new())
            }
            Op::ReadSetting {
                as_of: Some(value), ..
            } => (self.labels(*value), vec![*value]),
            Op::Read { path } | Op::Exists { path } => {
                let read = Sym::read(path);
                let labels = Labels {
                    explicit: read.clone(),
                    implicit: Sym::default(),
                    raw: read,
                };
                (labels, Vec::new())
            }
            Op::Un { arg: value, .. }
            | Op::Unwrap { value }
            | Op::Field { record: value, .. }
            | Op::Take { text: value, .. }
            | Op::Tokens { text: value, .. } => (self.labels(*value), vec![*value]),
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
        let may_miss = input.matches.get(&table).is_none_or(|report| {
            !matches!(report.exhaustiveness, Exhaustiveness::Exhaustive)
                || (spec.hit_policy == HitPolicyV3::Unique && !report.overlaps.is_empty())
        });
        if may_miss && spec.hit_policy != HitPolicyV3::Collect {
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

    /// An approved declassification is a leaf of the flow graph: it lowers the
    /// value's observed label (explicit data and internal selection flow) to
    /// the rule's target. A `"<marking>/<purpose>"` rule releases only what
    /// that declared marking and the target cover, so it never launders any
    /// other marking. `bind` still joins the enclosing branch `pc` after this
    /// returns, so declassification never strips an enclosing secret `pc`.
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
                        .label([&MarkingId(marking.to_owned())])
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
                source: observed.expr(),
                path: vec![value, at],
                sink: target.cloned().unwrap_or_default(),
            });
            return (source, vec![value]);
        };
        self.sites.push(DeclassifySite {
            at,
            rule: rule.to_owned(),
            from: observed.expr(),
            to: to.clone(),
        });
        let labels = Labels {
            explicit: Sym::fixed(to.clone()),
            implicit: Sym::default(),
            raw: source.raw,
        };
        (labels, Vec::new())
    }

    /// An endorsement raises the value's integrity to trusted on its
    /// explicit, implicit and raw labels and keeps every confidentiality
    /// axis, so it launders no marking. It is a leaf of the flow graph like
    /// an approved declassification, and `bind` still joins the enclosing
    /// branch `pc`, so an endorsement under an untrusted branch stays
    /// untrusted. Only a canonical `"<boundary>/<justification>"` rule on an
    /// audited action whose access policy grants endorsement is approved; any
    /// other is a finding and endorses nothing.
    fn endorse(&mut self, at: ValueId, value: ValueId, rule: &str) -> (Labels, Vec<ValueId>) {
        let source = self.labels(value);
        let observed = source.observed(self.catalog);
        let guard = self.input.declassify;
        let approved =
            canonical_endorse_rule(rule).filter(|_| guard.audited() && guard.endorse_granted);
        let Some(boundary) = approved else {
            self.findings.push(DiagnosticWitness::IfcFlowPath {
                source: observed.expr(),
                path: vec![value, at],
                sink: LabelSet::default(),
            });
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
        let rows = sym
            .rows
            .iter()
            .filter_map(|path| self.input.schema.get(path))
            .fold(sym.fixed.clone(), |acc, label| {
                self.catalog.join(&acc, label)
            });
        sym.vouched
            .iter()
            .filter_map(|path| self.input.schema.get(path))
            .fold(rows, |acc, label| {
                self.catalog.join(&acc, &LabelCatalog::endorse(label))
            })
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

    /// The dependency chain from a value whose own read or declassification
    /// cannot flow to `sink`, through to `sink_value`; the write set when no
    /// single value is to blame.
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
                && !self.catalog.flows_to(&self.lower_bound(own), sink)
            {
                return (own.expr(), chain.into_iter().rev().collect());
            }
            for dep in deps {
                let mut next = chain.clone();
                next.push(*dep);
                stack.push(next);
            }
        }
        (write_set.expr(), vec![sink_value])
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_ir::v2::core::{CoreProgram, ReadPath, TotalityReport};
    use norn_ir::v2::label::{IntegrityLevel, LabelExpr, LabelSet};
    use norn_ir::v2::proof::DiagnosticWitness::IfcFlowPath;
    use serde_json::{Value, from_value, json};

    use super::{DeclassifyGuard, SummaryInput, WriteTarget, summarize};
    use crate::ifc::v2::lattice::LabelCatalog;

    fn de<T: serde::de::DeserializeOwned>(value: Value) -> T {
        from_value(value).expect("fixture decodes")
    }

    #[test]
    #[rustfmt::skip]
    fn declassification_lowers_data_never_commit_pc_or_residency_and_flows_carry_paths() {
        let marking = |id: &str| json!({ "id": id, "label": id, "severity": "high", "category": id, "mask": { "kind": "null" } });
        let vault = json!({ "id": "untrusted.vault", "label": "vault", "severity": "low", "category": "local_only", "mask": { "kind": "null" } });
        let catalog = LabelCatalog::new(&[de(marking("pii")), de(marking("local_only")), de(marking("untrusted.web")), de(vault)]);
        let label = |id: &str| catalog.label([&norn_ir::MarkingId(id.into())]).expect("declared");
        let path = |property: &str| json!({ "alias": "emp", "property": property });
        let (pii, ssn): (ReadPath, ReadPath) = (de(path("salary")), de(path("ssn")));
        let bind = |id: u32, op: Value| json!({ "id": id, "ty": { "kind": "bool" }, "op": op });
        let blk = |id: u32, op: Value| json!({ "lets": [bind(id, op)], "result": id });
        let ops = [
            json!({ "kind": "read", "path": path("salary") }),
            json!({ "kind": "declassify", "value": 0, "rule": "band" }),
            json!({ "kind": "declassify", "value": 0, "rule": "nope" }),
            json!({ "kind": "read", "path": path("ssn") }),
            json!({ "kind": "declassify", "value": 3, "rule": "band" }),
            json!({ "kind": "bin", "fun": "add", "lhs": 1, "rhs": 1 }),
        ];
        let lets: Vec<_> = (0..).zip(ops).map(|(id, op)| bind(id, op)).collect();
        let program: CoreProgram = de(json!({ "params": [], "body": { "lets": lets, "result": 5 } }));
        let totality: TotalityReport = de(json!({ "traps": [{ "at": 5, "kind": "overflow" }], "costBound": 6 }));
        let target = |value: u32| WriteTarget {
            object_type: de(json!("hr.E")), property: de(json!(format!("p{value}"))),
            value: de(json!(value)), sink: LabelSet::default(),
        };
        let (writes, rules) = ([target(1), target(0)], BTreeMap::from([("band".to_owned(), LabelSet::default())]));
        let schema = BTreeMap::from([(pii.clone(), label("pii")), (ssn.clone(), label("local_only")), (de(path("note")), label("untrusted.web"))]);
        let scope = ["tenant".to_owned()];
        let audited = DeclassifyGuard { ledger_category: Some("payroll"), access_policy: Some("payroll.access"), scope_required: &scope, rules: &rules, endorse_granted: true };
        let row = |path: &ReadPath| LabelExpr::RowMarkings { path: path.clone() };
        let flow = |source, path: &[u32]| IfcFlowPath { source, path: path.iter().map(|id| de(json!(id))).collect(), sink: LabelSet::default() };
        for guard in [audited, DeclassifyGuard { ledger_category: None, ..audited }] {
            let input = SummaryInput { declassify: guard, schema: &schema, ..SummaryInput::new(&program, &totality, &writes) };
            let report = summarize(&catalog, &input);
            assert_eq!(report.summary.commit_pc, row(&pii));
            let mut expected = vec![flow(row(&pii), &[0, 2]), flow(row(&ssn), &[3, 4]), flow(row(&pii), &[1]), flow(row(&pii), &[0])];
            if guard.ledger_category.is_none() {
                expected[2] = flow(row(&pii), &[0, 1]);
                expected.insert(0, flow(row(&pii), &[0, 1]));
            }
            assert_eq!(report.findings, expected);
            assert_eq!(report.summary.declassify.len(), usize::from(guard.audited()));
        }
        let c_bool = |v: bool| json!({ "kind": "const", "value": { "kind": "bool", "value": v } });
        let branch_prog: CoreProgram = de(json!({ "params": [], "body": { "lets": [
            bind(0, json!({ "kind": "read", "path": path("salary") })),
            bind(3, json!({ "kind": "if", "cond": 0, "then": blk(1, c_bool(true)), "otherwise": blk(2, c_bool(false)) })),
            bind(6, json!({ "kind": "declassify", "value": 3, "rule": "band" })),
            bind(7, json!({ "kind": "if", "cond": 0, "then": blk(4, json!({ "kind": "declassify", "value": 0, "rule": "band" })), "otherwise": blk(5, c_bool(false)) })),
        ], "result": 6 } }));
        let (empty, public) = (TotalityReport { traps: Vec::new(), cost_bound: 4 }, LabelExpr::Static { label: LabelSet::default() });
        for (id, pc, findings) in [(6_u32, public, 0_usize), (7_u32, row(&pii), 1_usize)] {
            let (pre, write) = ([de(json!(id))], [target(id)]);
            let rep = summarize(&catalog, &SummaryInput { preconditions: &pre, declassify: audited, schema: &schema, ..SummaryInput::new(&branch_prog, &empty, &write) });
            assert_eq!((rep.summary.commit_pc, rep.findings.len(), &rep.summary.declassify[0].from), (pc, findings, &row(&pii)));
        }
        for (id, level, local_only) in [("untrusted.web", 3, false), ("untrusted.vault", 1, true)] {
            let raw = label(id);
            assert_eq!((raw.integrity, raw.level, raw.local_only, raw.bits, catalog.flows_to(&LabelCatalog::endorse(&raw), &LabelSet::default())), (IntegrityLevel::Untrusted, level, local_only, 0, false));
        }
        let end = |value: u32, rule: &str| json!({ "kind": "endorse", "value": value, "rule": rule });
        let iff = |cond: u32, then: Value, [a, b]: [u32; 2]| json!({ "kind": "if", "cond": cond, "then": blk(a, then), "otherwise": blk(b, c_bool(false)) });
        let (unaudited, ungranted, tainted) = (DeclassifyGuard::default(), DeclassifyGuard { endorse_granted: false, ..audited }, WriteTarget { sink: label("untrusted.web"), ..target(1) });
        let vetted = |value: u32| WriteTarget { sink: label("pii"), ..target(value) };
        for (extra, write, guard, want) in [(vec![], target(1), audited, (1, 0)), (vec![], tainted, audited, (0, 0)), (vec![bind(2, json!({ "kind": "bin", "fun": "add", "lhs": 0, "rhs": 1 }))], target(2), audited, (1, 0)),
            (vec![bind(2, end(1, "schema/note_shape"))], vetted(2), audited, (0, 1)), (vec![bind(2, end(1, "schema/note_shape"))], vetted(2), unaudited, (2, 0)), (vec![bind(2, end(1, "schema/note_shape"))], vetted(2), ungranted, (2, 0)),
            (vec![bind(2, end(1, "vibes/ok"))], vetted(2), audited, (2, 0)), (vec![bind(4, iff(1, end(0, "approval/clerk"), [2, 3]))], vetted(4), audited, (1, 1)), (vec![bind(2, end(1, "signature/feed")), bind(5, iff(2, c_bool(true), [3, 4]))], vetted(5), audited, (0, 1))] {
            let lets: Vec<Value> = [bind(0, json!({ "kind": "read", "path": path("qty") })), bind(1, json!({ "kind": "read", "path": path("note") }))].into_iter().chain(extra).collect();
            let program: CoreProgram = de(json!({ "params": [], "body": { "lets": lets, "result": write.value } }));
            let rep = summarize(&catalog, &SummaryInput { declassify: guard, schema: &schema, ..SummaryInput::new(&program, &empty, std::slice::from_ref(&write)) });
            assert_eq!((rep.findings.len(), rep.summary.endorse.len()), want, "{write:?}");
        }
    }
}
