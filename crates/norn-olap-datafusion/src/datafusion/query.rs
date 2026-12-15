use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use unicode_normalization::UnicodeNormalization as _;

use super::catalog;
use super::ingest;
use super::storage::{self, Need, Tenant, Version};
use super::values::{Cell, Dec, period_start};
use super::{Engine, Outcome, STALE, UNSUPPORTED, engine_error, refusal};
use norn_cell::analytics::backend::{ReadSnapshot, SnapshotProvenance};
use norn_cell::analytics::{
    AsOf, BucketTotals, Column, ColumnKind, ColumnProfile, Dimension, EvaluateRequest,
    EvaluateResponse, Filter, Grain, GroupKey, Literal, Lowered, MemberRow, MembersRequest,
    MembersResponse, MembershipDigest, OutlierSummary, PROFILE_DAY_BINS, PROFILE_OUTLIER_EXAMPLES,
    PROFILE_OUTLIER_K, ProfileRequest, ProfileResponse, Source, TIME_LINK_COLUMN, TableSchema,
    TenantId, Test, TimeLink, Value, nearest_rank, profile_ranks,
};

pub(super) struct Snapshot {
    pub schema: TableSchema,
    pub model_pin: String,
    pub segments: Vec<catalog::Segment>,
}

pub(super) fn mirror_snapshot(
    tenant: &Tenant,
    world: &str,
    table: &str,
    frontier: u64,
    expected: Option<&str>,
) -> Outcome<Snapshot> {
    tenant.catalog.read(|state| {
        let reached = catalog::frontier(state, world);
        if reached < frontier {
            return Err(refusal(
                "analytics.frontier_behind",
                format!("the mirror is at {reached}"),
            ));
        }
        let model_pin = state
            .meta
            .get("model_pin")
            .cloned()
            .filter(|p| expected.is_some_and(|e| p == e))
            .ok_or_else(|| refusal(STALE, "the mirror is of another model"))?;
        Ok(Snapshot {
            schema: storage::parse_schema(state.meta.get(&format!("schema:{table}")).cloned())?,
            model_pin,
            segments: catalog::segments_of(state, table, world),
        })
    })
}

type CompiledFilter = (usize, bool, Typed);
type OpPlan = (usize, Vec<CompiledFilter>);
type Picked = (Vec<(Option<String>, Version)>, bool);

struct Scope {
    columns: Vec<Column>,
    all: Vec<Version>,
    read: Vec<bool>,
    versions: Option<Vec<Version>>,
    excluded: Vec<String>,
    at: Option<(String, u64)>,
    model: Option<String>,
    snapshot: ReadSnapshot,
}

impl Scope {
    fn open(
        engine: &Engine,
        tenant: &mut Tenant,
        source: &Source,
        model_pin: Option<&str>,
        history: bool,
    ) -> Outcome<Self> {
        match source {
            Source::Mirror {
                world,
                table,
                frontier,
                scope,
                excluded,
                model,
            } => {
                let snap = mirror_snapshot(tenant, world, table, *frontier, model_pin)?;
                let need = if history {
                    Need::History(*frontier)
                } else {
                    Need::Current(*frontier)
                };
                let versions =
                    storage::versions(engine, tenant, &snap.schema, &snap.segments, need)?;
                let all: Vec<Version> = versions
                    .iter()
                    .filter(|v| v.current_at(*frontier))
                    .cloned()
                    .collect();
                let excl: BTreeSet<&str> = excluded.iter().map(String::as_str).collect();
                // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup
                let read = all.iter().map(|r| !excl.contains(r.id.as_str())).collect();
                Ok(Self {
                    columns: snap.schema.columns,
                    all,
                    read,
                    versions: history.then_some(versions),
                    excluded: excluded.clone(),
                    at: Some((world.clone(), *frontier)),
                    model: model.clone(),
                    snapshot: ReadSnapshot::Mirror {
                        world: world.clone(),
                        table: table.clone(),
                        frontier: *frontier,
                        scope: scope.clone(),
                        model_pin: snap.model_pin,
                        schema_pin: snap.schema.pin,
                    },
                })
            }
            Source::Dataset { table, load } => {
                let ds = ingest::dataset(engine, tenant, table, load)?;
                // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup
                let read = ds.rows.iter().map(|r| !ds.held.contains(&r.row)).collect();
                let all = ds
                    .rows
                    .into_iter()
                    .map(|r| Version {
                        id: r.row.to_string(),
                        kind: String::new(),
                        v: 1,
                        from: 0,
                        to: None,
                        scope: String::new(),
                        bad: false,
                        model: String::new(),
                        cells: r.cells,
                    })
                    .collect();
                Ok(Self {
                    columns: ds.table.columns,
                    all,
                    read,
                    versions: None,
                    excluded: Vec::new(),
                    at: None,
                    model: None,
                    snapshot: ReadSnapshot::Dataset {
                        table: table.clone(),
                        load: load.clone(),
                    },
                })
            }
        }
    }

    fn population(&self) -> impl Iterator<Item = &Version> {
        self.all
            .iter()
            .zip(&self.read)
            .filter_map(|(r, keep)| keep.then_some(r))
    }

    fn provenance(&self, tenant: &TenantId) -> SnapshotProvenance {
        SnapshotProvenance {
            engine: super::ENGINE_ID,
            tenant: tenant.clone(),
            snapshot: self.snapshot.clone(),
            freshness: norn_cell::compute::Freshness::Exact,
        }
    }

    fn column(&self, id: &str) -> Outcome<(usize, &Column)> {
        self.columns
            .iter()
            .enumerate()
            .find(|(_, c)| c.id == id)
            .ok_or_else(|| refusal(UNSUPPORTED, format!("no column {id}")))
    }

    fn excluded_present(&self) -> Vec<String> {
        if self.excluded.is_empty() {
            return Vec::new();
        }
        let excl: BTreeSet<&str> = self.excluded.iter().map(String::as_str).collect();
        let mut present: Vec<String> = self
            .all
            .iter()
            // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup
            .filter(|r| excl.contains(r.id.as_str()))
            .map(|r| r.id.clone())
            .collect();
        present.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        present
    }

    fn verify_rows(&self, source: &Source, bad_refuses: bool) -> Outcome<()> {
        let Source::Mirror { scope, .. } = source else {
            return Ok(());
        };
        if self.all.iter().any(|r| r.scope != *scope) {
            return Err(refusal(STALE, "a row of another scope"));
        }
        if bad_refuses && self.all.iter().any(|r| r.bad) {
            return Err(refusal(UNSUPPORTED, "a stored value failed its check"));
        }
        if let Some(model) = &self.model
            && self.all.iter().any(|r| r.model != *model)
        {
            return Err(refusal(UNSUPPORTED, "a version of another model"));
        }
        Ok(())
    }
}

enum Typed {
    IsNull,
    Text(String),
    Bool(bool),
    Number(Dec),
    Instant(i64, i32),
    Never,
    RefusePresent,
}

fn type_filters(scope: &Scope, filters: &[Filter]) -> Outcome<Vec<CompiledFilter>> {
    filters
        .iter()
        .map(|f| {
            let (idx, col) = scope.column(&f.column)?;
            let test = match &f.test {
                Test::IsNull => Typed::IsNull,
                Test::Equals(lit) => match (lit, col.kind) {
                    (Literal::Text(t), ColumnKind::Text | ColumnKind::Date) => {
                        Typed::Text(t.clone())
                    }
                    (Literal::Bool(b), ColumnKind::Boolean) => Typed::Bool(*b),
                    (Literal::Number(t), ColumnKind::Integer) => Typed::Number(
                        Dec::cast(t, 0).ok_or_else(|| engine_error("literal out of range"))?,
                    ),
                    (Literal::Number(t), ColumnKind::Decimal { scale }) => Typed::Number(
                        Dec::cast(t, scale).ok_or_else(|| engine_error("literal out of range"))?,
                    ),
                    (Literal::Text(_) | Literal::Bool(_) | Literal::Number(_), _) => {
                        return Err(refusal(UNSUPPORTED, "a literal of another kind"));
                    }
                },
                Test::Instant { secs, nanos } => {
                    Typed::Instant(*secs, i32::try_from(*nanos).unwrap_or(i32::MAX))
                }
                Test::NeverPresent => Typed::Never,
                Test::RefusePresent => Typed::RefusePresent,
            };
            Ok((idx, f.negate, test))
        })
        .collect()
}

fn filters_hold(filters: &[CompiledFilter], cells: &[Cell]) -> (bool, bool) {
    let and = |a: Option<bool>, b: Option<bool>| match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        (None, None | Some(true)) | (Some(true), None) => None,
    };
    let or = |a: Option<bool>, b: Option<bool>| match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        (None, None | Some(false)) | (Some(false), None) => None,
    };
    let (mut holds, mut refuse) = (Some(true), Some(false));
    for (idx, negate, kind) in filters {
        let cell = cells.get(*idx).unwrap_or(&Cell::Null);
        let (res, refuses) = match kind {
            Typed::IsNull => (Some(!cell.is_present()), false),
            Typed::Text(t) => (Some(cell.as_str() == Some(t.as_str())), false),
            Typed::Bool(b) => (Some(matches!(cell, Cell::Bool(v) if v == b)), false),
            Typed::Number(b) => (
                Some(matches!(cell, Cell::Dec(d) if d.compare(*b).is_eq())),
                false,
            ),
            Typed::Instant(t, n) => match (cell.is_present(), cell.instant()) {
                (false, _) => (Some(false), false),
                (true, None) => (None, false),
                (true, Some(k)) => (Some(k == (*t, *n)), false),
            },
            Typed::Never => (Some(false), false),
            Typed::RefusePresent => (Some(false), cell.is_present()),
        };
        refuse = or(refuse, and(holds, Some(refuses)));
        holds = and(holds, res.map(|t| t != *negate));
    }
    (holds == Some(true), refuse == Some(true))
}

#[derive(Clone, Default)]
enum Linked {
    #[default]
    None,
    One(Cell),
    Many(Option<Cell>),
}
impl Linked {
    const fn time(&self) -> Option<&Cell> {
        match self {
            Self::None => None,
            Self::One(c) => Some(c),
            Self::Many(c) => c.as_ref(),
        }
    }
}

fn linked_times(
    engine: &Engine,
    tenant: &Tenant,
    scope: &Scope,
    link: &TimeLink,
) -> Outcome<BTreeMap<String, Linked>> {
    let Some((world, frontier)) = &scope.at else {
        return Err(refusal(UNSUPPORTED, "a linked time over a dataset"));
    };
    if !tenant
        .catalog
        .meta("links")
        .unwrap_or_default()
        .split('\n')
        .any(|n| n == link.link)
    {
        return Err(refusal(UNSUPPORTED, format!("no link table {}", link.link)));
    }
    let target = storage::schema_of(tenant, &format!("schema:{}", link.target))?;
    let idx = target
        .columns
        .iter()
        .position(|c| {
            c.id == link.column && matches!(c.kind, ColumnKind::Timestamp | ColumnKind::Date)
        })
        .ok_or_else(|| refusal(UNSUPPORTED, "a linked time that is not an instant"))?;
    let raw = storage::edges(tenant, &link.link, world);
    if raw.iter().any(|e| e.commit > *frontier) {
        return Err(refusal(STALE, "a link changed after the answer's frontier"));
    }
    let segs = tenant.catalog.segments(&link.target, world);
    let targets: BTreeMap<String, Cell> =
        storage::versions(engine, tenant, &target, &segs, Need::Current(*frontier))?
            .into_iter()
            .filter(|v| v.current_at(*frontier))
            .map(|v| (v.id, v.cells.get(idx).cloned().unwrap_or(Cell::Null)))
            .collect();
    let mut edges: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for edge in raw.into_iter().filter(|e| e.live) {
        let e = edges
            .entry(edge.source)
            .or_insert_with(|| (0, edge.target.clone()));
        e.0 = e.0.saturating_add(1);
        if edge.target.as_bytes() < e.1.as_bytes() {
            e.1 = edge.target;
        }
    }
    Ok(edges
        .into_iter()
        .map(|(src, (count, first))| {
            let found = targets.get(&first).cloned();
            let linked = if count > 1 {
                Linked::Many(found)
            } else if count == 1
                && let Some(c) = found
            {
                Linked::One(c)
            } else {
                Linked::None
            };
            (src, linked)
        })
        .collect())
}

fn as_of_versions(scope: &Scope, as_of: &AsOf) -> Outcome<Picked> {
    let versions = scope
        .versions
        .as_ref()
        .ok_or_else(|| refusal(UNSUPPORTED, "a snapshot over a dataset"))?;
    let (idx, col) = scope.column(&as_of.column)?;
    if !matches!(col.kind, ColumnKind::Timestamp | ColumnKind::Date) {
        return Err(refusal(UNSUPPORTED, "a snapshot's time is not an instant"));
    }
    if as_of.periods.is_empty() {
        return Err(refusal(UNSUPPORTED, "a snapshot without periods"));
    }
    let subjects: BTreeSet<&str> = scope.population().map(|r| r.id.as_str()).collect();
    let mut by_sub: BTreeMap<&str, Vec<&Version>> = BTreeMap::new();
    // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup
    for v in versions.iter().filter(|v| subjects.contains(v.id.as_str())) {
        by_sub.entry(v.id.as_str()).or_default().push(v);
    }
    let untimed = by_sub
        .values()
        .flatten()
        .any(|v| !v.cells.get(idx).is_some_and(Cell::is_present));
    let mut picked = Vec::new();
    for (label, (secs, nanos)) in &as_of.periods {
        let end = (*secs, i64::from(*nanos));
        for cands in by_sub.values() {
            if let Some((_, best)) = cands
                .iter()
                .filter_map(|v| {
                    let (t, n) = v.cells.get(idx)?.instant()?;
                    ((t, i64::from(n)) < end).then_some(((t, n, v.v), *v))
                })
                .max_by(|a, b| a.0.cmp(&b.0))
            {
                picked.push((label.clone(), best.clone()));
            }
        }
    }
    Ok((picked, untimed))
}

fn nfc(text: &str) -> String {
    if text.is_ascii() {
        return text.to_owned();
    }
    text.nfc().collect()
}

/// Pre-normalized sort key avoiding per-comparison NFC and Decimal allocations in `sort_by`.
enum SortKey {
    Null,
    Text(String),
    Number(Result<norn_ir::Decimal, String>),
    Bool(bool),
    Period(i64),
    Tuple(Vec<Self>),
}

impl SortKey {
    fn of(key: &GroupKey) -> Self {
        match key {
            GroupKey::Null => Self::Null,
            GroupKey::Text(s) => Self::Text(nfc(s)),
            GroupKey::Number(s) => Self::Number(norn_ir::Decimal::parse(s).map_err(|_e| s.clone())),
            GroupKey::Bool(b) => Self::Bool(*b),
            GroupKey::Period { day, .. } => Self::Period(*day),
            GroupKey::Tuple(items) => Self::Tuple(items.iter().map(Self::of).collect()),
        }
    }

    const fn tag(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Text(_) => 1,
            Self::Number(_) => 2,
            Self::Bool(_) => 3,
            Self::Period(_) => 4,
            Self::Tuple(_) => 5,
        }
    }

    fn cmp_key(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Null, _) => Ordering::Less,
            (_, Self::Null) => Ordering::Greater,
            (Self::Text(a), Self::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Self::Number(a), Self::Number(b)) => match (a, b) {
                (Ok(da), Ok(db)) => da.cmp(db),
                (Err(sa), Err(sb)) => sa.as_bytes().cmp(sb.as_bytes()),
                (Ok(da), Err(sb)) => da.canonical().as_bytes().cmp(sb.as_bytes()),
                (Err(sa), Ok(db)) => sa.as_bytes().cmp(db.canonical().as_bytes()),
            },
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Period(a), Self::Period(b)) => a.cmp(b),
            (Self::Tuple(a), Self::Tuple(b)) => a
                .iter()
                .zip(b)
                .map(|(x, y)| x.cmp_key(y))
                .find(|o| o.is_ne())
                .unwrap_or_else(|| a.len().cmp(&b.len())),
            (a, b) => a.tag().cmp(&b.tag()),
        }
    }
}

fn cmp_sort_keys(a: &[SortKey], b: &[SortKey]) -> Ordering {
    a.iter()
        .zip(b)
        .map(|(x, y)| x.cmp_key(y))
        .find(|o| o.is_ne())
        .unwrap_or_else(|| a.len().cmp(&b.len()))
}

enum Dim {
    Label,
    Period(Option<usize>, Grain),
    Text(usize, bool),
    Number(usize),
    Bool(usize),
}

struct Plan {
    filters: Vec<CompiledFilter>,
    window: Option<usize>,
    dims: Vec<Dim>,
    ops: Vec<OpPlan>,
    linked: bool,
    range: Option<((i64, u32), (i64, u32))>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowState {
    Accepted,
    Unlinked,
    Refused,
}

struct Projected {
    id: String,
    v: u64,
    keys: Vec<GroupKey>,
    amounts: Vec<Option<i64>>,
    nulls: Vec<bool>,
    state: RowState,
}
impl Projected {
    fn contributes(&self) -> bool {
        self.amounts
            .iter()
            .zip(&self.nulls)
            .any(|(a, n)| a.is_some() || *n)
    }
}

fn build_plan(scope: &Scope, query: &Lowered) -> Outcome<Plan> {
    let linked = query.time_link.is_some();
    let instant_col = |name: &str, msg: &str| -> Outcome<Option<usize>> {
        if linked && name == TIME_LINK_COLUMN {
            return Ok(None);
        }
        let (idx, col) = scope.column(name)?;
        matches!(col.kind, ColumnKind::Timestamp | ColumnKind::Date)
            .then_some(Some(idx))
            .ok_or_else(|| refusal(UNSUPPORTED, msg))
    };
    let window = instant_col(&query.window.column, "the window is not on an instant")?;
    let filters = type_filters(scope, &query.filters)?;
    let mut dims = Vec::new();
    for dim in &query.dimensions {
        dims.push(match dim {
            Dimension::Period { .. } if query.as_of.is_some() => Dim::Label,
            Dimension::Period { column, grain } => Dim::Period(
                instant_col(column, "a period of a value that is not an instant")?,
                *grain,
            ),
            Dimension::Column { column } => {
                let (idx, col) = scope.column(column)?;
                match col.kind {
                    ColumnKind::Text | ColumnKind::Timestamp | ColumnKind::Date => {
                        Dim::Text(idx, scope.model.is_some())
                    }
                    ColumnKind::Integer | ColumnKind::Decimal { .. } => Dim::Number(idx),
                    ColumnKind::Boolean => Dim::Bool(idx),
                    ColumnKind::Opaque => return Err(refusal(UNSUPPORTED, "an opaque bucket")),
                }
            }
        });
    }
    let ops = query
        .operands
        .iter()
        .map(|op| {
            let (idx, col) = scope.column(&op.column)?;
            if !matches!(col.kind, ColumnKind::Integer | ColumnKind::Decimal { .. }) {
                return Err(refusal(UNSUPPORTED, "a summed column that is not numeric"));
            }
            Ok((idx, type_filters(scope, &op.filters)?))
        })
        .collect::<Outcome<_>>()?;
    Ok(Plan {
        filters,
        window,
        dims,
        ops,
        linked,
        range: query
            .as_of
            .is_none()
            .then_some((query.window.start, query.window.end)),
    })
}

fn project_dim(
    dim: &Dim,
    row: &Version,
    label: Option<&String>,
    link: &Linked,
    reach: bool,
    refused: &mut bool,
) -> GroupKey {
    match dim {
        Dim::Label => label.map_or(GroupKey::Null, |l| GroupKey::Text(l.clone())),
        Dim::Period(i, grain) => {
            let c = i.map_or_else(
                || link.time().cloned().unwrap_or(Cell::Null),
                |idx| row.cells.get(idx).cloned().unwrap_or(Cell::Null),
            );
            *refused |= reach && !c.is_present();
            c.instant()
                .map_or(GroupKey::Null, |(t, _)| GroupKey::Period {
                    grain: *grain,
                    day: period_start(t, *grain),
                })
        }
        Dim::Text(i, norm) => row
            .cells
            .get(*i)
            .and_then(Cell::as_str)
            .map_or(GroupKey::Null, |t| {
                GroupKey::Text(if *norm { nfc(t) } else { t.to_owned() })
            }),
        Dim::Number(i) => match row.cells.get(*i) {
            Some(Cell::Dec(d)) => GroupKey::Number(d.canonical()),
            None | Some(Cell::Null | Cell::Text(_) | Cell::Bool(_) | Cell::Instant { .. }) => {
                GroupKey::Null
            }
        },
        Dim::Bool(i) => match row.cells.get(*i) {
            Some(Cell::Bool(b)) => GroupKey::Bool(*b),
            None | Some(Cell::Null | Cell::Text(_) | Cell::Dec(_) | Cell::Instant { .. }) => {
                GroupKey::Null
            }
        },
    }
}

fn project_row(plan: &Plan, row: &Version, label: Option<&String>, link: &Linked) -> Projected {
    let (q_ok, q_ref) = filters_hold(&plan.filters, &row.cells);
    let time = match plan.window {
        Some(i) => row.cells.get(i).cloned().unwrap_or(Cell::Null),
        None => link.time().cloned().unwrap_or(Cell::Null),
    };
    let cmp_ts = |k: Option<(i64, i32)>, (s, ns): (i64, u32), ge: bool| {
        k.is_some_and(|(t, n)| {
            let (n, ns) = (i64::from(n), i64::from(ns));
            if ge {
                t > s || (t == s && n >= ns)
            } else {
                t < s || (t == s && n < ns)
            }
        })
    };
    let (reach, mut refused) = match plan.range {
        None => (q_ok, q_ref),
        Some((start, end)) => {
            let r = q_ok
                && time.is_present()
                && cmp_ts(time.instant(), start, true)
                && cmp_ts(time.instant(), end, false);
            let w_ref = if plan.linked {
                match link {
                    Linked::One(_) => q_ok && !time.is_present(),
                    Linked::Many(_) => true,
                    Linked::None => false,
                }
            } else {
                q_ok && !time.is_present()
            };
            (r, q_ref || w_ref)
        }
    };
    let keys = plan
        .dims
        .iter()
        .map(|d| project_dim(d, row, label, link, reach, &mut refused))
        .collect();
    let (mut amounts, mut nulls, mut unlinked) = (Vec::new(), Vec::new(), false);
    for (idx, op_f) in &plan.ops {
        let (own, own_ref) = filters_hold(op_f, &row.cells);
        if plan.linked {
            let none = q_ok && matches!(link, Linked::None);
            refused |= none && own_ref;
            unlinked |= none && own;
        }
        let pass = reach && own;
        let cell = row.cells.get(*idx).unwrap_or(&Cell::Null);
        let coeff = match cell {
            Cell::Dec(d) => d.millionths(),
            Cell::Null | Cell::Text(_) | Cell::Bool(_) | Cell::Instant { .. } => None,
        };
        refused |= (reach && own_ref) || (pass && cell.is_present() && coeff.is_none());
        amounts.push(pass.then_some(coeff).flatten());
        nulls.push(pass && !cell.is_present());
    }
    let state = if refused {
        RowState::Refused
    } else if unlinked {
        RowState::Unlinked
    } else {
        RowState::Accepted
    };
    Projected {
        id: row.id.clone(),
        v: row.v,
        keys,
        amounts,
        nulls,
        state,
    }
}

fn projection(
    engine: &Engine,
    tenant: &Tenant,
    scope: &Scope,
    query: &Lowered,
) -> Outcome<(Vec<Projected>, usize)> {
    let links = match &query.time_link {
        Some(l) => linked_times(engine, tenant, scope, l)?,
        None => BTreeMap::new(),
    };
    let (plan, none) = (build_plan(scope, query)?, Linked::default());
    let rows: Vec<Projected> = if let Some(as_of) = &query.as_of {
        let (picked, untimed) = as_of_versions(scope, as_of)?;
        if untimed {
            return Err(refusal(
                UNSUPPORTED,
                "a snapshot version without its valid time",
            ));
        }
        picked
            .iter()
            .map(|(l, r)| project_row(&plan, r, l.as_ref(), &none))
            .collect()
    } else {
        scope
            .population()
            .map(|r| project_row(&plan, r, None, links.get(&r.id).unwrap_or(&none)))
            .collect()
    };
    if rows.iter().any(|r| r.state == RowState::Refused) {
        return Err(refusal(UNSUPPORTED, "a row is outside the bounded profile"));
    }
    Ok((rows, plan.dims.len()))
}

pub(super) fn evaluate(
    engine: &Engine,
    tenant: &mut Tenant,
    req: &EvaluateRequest,
) -> Outcome<EvaluateResponse> {
    let scope = Scope::open(
        engine,
        tenant,
        &req.source,
        Some(&req.model_pin),
        req.query.as_of.is_some(),
    )?;
    let population = u64::try_from(scope.all.len()).unwrap_or(u64::MAX);
    scope.verify_rows(&req.source, true)?;
    let excluded = scope.excluded_present();
    let (mut rows, _) = projection(engine, tenant, &scope, &req.query)?;
    let unlinked = u64::try_from(
        rows.iter()
            .filter(|r| r.state == RowState::Unlinked)
            .count(),
    )
    .unwrap_or(u64::MAX);
    let (arity, inline) = (req.query.operands.len(), population <= req.inline_members);
    rows.retain(Projected::contributes);
    let mut keyed: Vec<(Vec<SortKey>, Projected)> = rows
        .into_iter()
        .map(|row| {
            let sk: Vec<SortKey> = row.keys.iter().map(SortKey::of).collect();
            (sk, row)
        })
        .collect();
    keyed.sort_by(|(ka, a), (kb, b)| {
        cmp_sort_keys(ka, kb).then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
    });
    let (mut buckets, mut start) = (Vec::new(), 0_usize);
    while let Some((first_sk, first)) = keyed.get(start) {
        let end = keyed
            .iter()
            .skip(start)
            .position(|(sk, _)| cmp_sort_keys(sk, first_sk).is_ne())
            .map_or(keyed.len(), |o| start.saturating_add(o));
        let slice = keyed.get(start..end).unwrap_or_default();
        let members: Vec<MemberRow> = slice
            .iter()
            .map(|(_, r)| MemberRow {
                id: r.id.clone(),
                version: r.v,
                amounts: r.amounts.clone(),
            })
            .collect();
        let (mut totals, mut mag, mut nulls) =
            (vec![0_i128; arity], vec![0_i128; arity], vec![0_u64; arity]);
        for (_, r) in slice {
            for (k, (amt, null)) in r.amounts.iter().zip(&r.nulls).enumerate() {
                if let (Some(a), Some(t), Some(m)) = (amt, totals.get_mut(k), mag.get_mut(k)) {
                    *t = t
                        .checked_add(i128::from(*a))
                        .ok_or_else(|| engine_error("bucket total overflows"))?;
                    *m = m
                        .checked_add(i128::from(a.unsigned_abs()))
                        .ok_or_else(|| engine_error("bucket magnitude overflows"))?;
                }
                if let (true, Some(c)) = (*null, nulls.get_mut(k)) {
                    *c = c.saturating_add(1);
                }
            }
        }
        let group = match first.keys.as_slice() {
            [] => GroupKey::Null,
            [one] => one.clone(),
            many => GroupKey::Tuple(many.to_vec()),
        };
        buckets.push(BucketTotals {
            group,
            totals: totals.iter().map(ToString::to_string).collect(),
            magnitude: mag.iter().map(ToString::to_string).collect(),
            nulls,
            count: u64::try_from(members.len()).unwrap_or(u64::MAX),
            digest: MembershipDigest::of(&members),
            members: inline.then_some(members),
        });
        start = end;
    }
    Ok(EvaluateResponse {
        population,
        excluded,
        buckets,
        unlinked,
        provenance: scope.provenance(&req.tenant),
    })
}

pub(super) fn members(
    engine: &Engine,
    tenant: &mut Tenant,
    req: &MembersRequest,
) -> Outcome<MembersResponse> {
    let scope = Scope::open(
        engine,
        tenant,
        &req.source,
        req.model_pin.as_deref(),
        req.query.as_of.is_some(),
    )?;
    scope.verify_rows(&req.source, true)?;
    let (rows, dims) = projection(engine, tenant, &scope, &req.query)?;
    let raw: &[GroupKey] = match dims {
        0 => &[],
        1 => std::slice::from_ref(&req.group),
        n => match &req.group {
            GroupKey::Tuple(m) if m.len() == n => m.as_slice(),
            GroupKey::Tuple(_)
            | GroupKey::Null
            | GroupKey::Bool(_)
            | GroupKey::Number(_)
            | GroupKey::Text(_)
            | GroupKey::Period { .. } => {
                return Err(refusal(UNSUPPORTED, "a bucket of another shape"));
            }
        },
    };
    let wanted_sort: Vec<SortKey> = raw.iter().map(SortKey::of).collect();
    let mut out = Vec::new();
    for row in rows.into_iter().filter(Projected::contributes) {
        let mut matched = true;
        for ((wanted, wanted_sk), actual) in raw.iter().zip(&wanted_sort).zip(&row.keys) {
            let same_kind = matches!(
                (wanted, actual),
                (GroupKey::Null, _)
                    | (_, GroupKey::Null)
                    | (GroupKey::Bool(_), GroupKey::Bool(_))
                    | (GroupKey::Number(_), GroupKey::Number(_))
                    | (GroupKey::Text(_), GroupKey::Text(_))
                    | (GroupKey::Period { .. }, GroupKey::Period { .. })
            );
            if !same_kind {
                return Err(refusal(UNSUPPORTED, "a bucket of another kind"));
            }
            matched &= wanted_sk.cmp_key(&SortKey::of(actual)).is_eq();
        }
        if matched
            && req
                .after
                .as_ref()
                .is_none_or(|a| row.id.as_bytes() > a.as_bytes())
        {
            out.push(MemberRow {
                id: row.id,
                version: row.v,
                amounts: row.amounts,
            });
        }
    }
    out.sort_by(|a, b| a.id.as_bytes().cmp(b.id.as_bytes()));
    out.truncate(usize::try_from(req.limit.min(10_000)).unwrap_or(0));
    Ok(MembersResponse { members: out })
}

pub(super) fn profile(
    engine: &Engine,
    tenant: &mut Tenant,
    req: &ProfileRequest,
) -> Outcome<ProfileResponse> {
    let scope = Scope::open(engine, tenant, &req.source, Some(&req.model_pin), false)?;
    scope.verify_rows(&req.source, false)?;
    let pop: Vec<&Version> = scope.population().collect();
    let rows = u64::try_from(pop.len()).unwrap_or(u64::MAX);
    let columns = req
        .columns
        .iter()
        .map(|id| profile_column(&scope, &pop, id, rows))
        .collect::<Outcome<_>>()?;
    Ok(ProfileResponse {
        rows,
        quarantined: u64::try_from(scope.excluded_present().len()).unwrap_or(u64::MAX),
        columns,
        provenance: scope.provenance(&req.tenant),
    })
}

fn profile_order(a: &Cell, b: &Cell) -> Ordering {
    match (a, b) {
        (Cell::Instant { text: x, .. }, Cell::Instant { text: y, .. })
        | (Cell::Instant { text: x, .. }, Cell::Text(y))
        | (Cell::Text(x), Cell::Instant { text: y, .. }) => x.as_bytes().cmp(y.as_bytes()),
        (l, r) => l.order(r),
    }
}

fn profile_column(scope: &Scope, pop: &[&Version], id: &str, rows: u64) -> Outcome<ColumnProfile> {
    let (idx, found) = scope.column(id)?;
    let kind = found.kind;
    let mut present: Vec<(&Version, &Cell)> = pop
        .iter()
        .filter_map(|r| r.cells.get(idx).filter(|c| c.is_present()).map(|c| (*r, c)))
        .collect();
    let count = u64::try_from(present.len()).unwrap_or(u64::MAX);
    present.sort_by(|(_, a), (_, b)| profile_order(a, b));
    let distinct = if present.is_empty() {
        0
    } else {
        u64::try_from(
            present
                .windows(2)
                .filter(|w| matches!(w, [(_, a), (_, b)] if !profile_order(a, b).is_eq()))
                .count(),
        )
        .unwrap_or(u64::MAX)
        .saturating_add(1)
    };
    let mut ranks = BTreeMap::new();
    let (temporal, numeric) = (
        matches!(kind, ColumnKind::Timestamp | ColumnKind::Date),
        matches!(kind, ColumnKind::Integer | ColumnKind::Decimal { .. }),
    );
    if (numeric || temporal) && count > 0 {
        for rank in profile_ranks(count) {
            if let Some(v) = present
                .get(usize::try_from(rank.saturating_sub(1)).unwrap_or(usize::MAX))
                .and_then(|(_, c)| c.present(kind))
            {
                ranks.insert(rank, v);
            }
        }
    }
    let labels = (temporal && count > 0).then(|| {
        let bin = |w: usize| -> Vec<(String, u64)> {
            let mut map: BTreeMap<Vec<u8>, (String, u64)> = BTreeMap::new();
            for (_, c) in &present {
                let lbl: String = c.as_str().unwrap_or_default().chars().take(w).collect();
                let e = map.entry(lbl.as_bytes().to_vec()).or_insert((lbl, 0));
                e.1 = e.1.saturating_add(1);
            }
            map.into_values().collect()
        };
        let days = bin(10);
        if days.len() <= PROFILE_DAY_BINS {
            ("day".to_owned(), days)
        } else {
            ("month".to_owned(), bin(7))
        }
    });
    let outliers = match kind {
        ColumnKind::Integer if count > 0 => profile_outliers(&present, 0, &ranks, count),
        ColumnKind::Decimal { scale } if count > 0 => {
            profile_outliers(&present, scale, &ranks, count)
        }
        ColumnKind::Integer
        | ColumnKind::Decimal { .. }
        | ColumnKind::Text
        | ColumnKind::Boolean
        | ColumnKind::Timestamp
        | ColumnKind::Date
        | ColumnKind::Opaque => None,
    };
    Ok(ColumnProfile {
        column: id.to_owned(),
        count,
        nulls: rows.saturating_sub(count),
        distinct,
        ranks,
        labels,
        outliers,
    })
}

fn profile_outliers(
    present: &[(&Version, &Cell)],
    scale: u32,
    ranks: &BTreeMap<u64, Value>,
    count: u64,
) -> Option<OutlierSummary> {
    let q = |pct| match ranks.get(&nearest_rank(pct, count)) {
        Some(Value::Number(t)) => norn_ir::Decimal::parse(t).ok(),
        Some(
            Value::Null | Value::Bool(_) | Value::Text(_) | Value::Json(_) | Value::Instant { .. },
        )
        | None => None,
    };
    let (q1, q3) = (q(25)?, q(75)?);
    let iqr = q3.checked_sub(q1)?;
    let span = (1..PROFILE_OUTLIER_K).try_fold(iqr, |acc, _| acc.checked_add(iqr))?;
    let (low_d, high_d) = (q1.checked_sub(span)?, q3.checked_add(span)?);
    if low_d.scale() > scale || high_d.scale() > scale {
        return None;
    }
    let (lower, upper) = (low_d.canonical(), high_d.canonical());
    let (low, high) = (Dec::cast(&lower, scale)?, Dec::cast(&upper, scale)?);
    let dist = |fence: Dec, val: Dec| Some(fence.rescale(scale)?.m.abs_diff(val.rescale(scale)?.m));
    let mut far: Vec<(u128, &Version, Dec)> = present
        .iter()
        .filter_map(|(r, c)| match c {
            Cell::Dec(v) if v.compare(low).is_lt() => Some((dist(low, *v)?, *r, *v)),
            Cell::Dec(v) if v.compare(high).is_gt() => Some((dist(high, *v)?, *r, *v)),
            Cell::Dec(_) | Cell::Null | Cell::Text(_) | Cell::Bool(_) | Cell::Instant { .. } => {
                None
            }
        })
        .collect();
    let total = u64::try_from(far.len()).unwrap_or(u64::MAX);
    far.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.id.as_bytes().cmp(b.1.id.as_bytes()))
    });
    let examples = far
        .into_iter()
        .take(usize::try_from(PROFILE_OUTLIER_EXAMPLES).unwrap_or(0))
        .map(|(_, r, v)| (r.id.clone(), v.canonical()))
        .collect();
    Some(OutlierSummary {
        lower,
        upper,
        count: total,
        examples,
    })
}
