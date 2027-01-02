use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use arrow_array::{ArrayRef, BooleanArray, Decimal128Array, Int64Array, RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema};
use norn_checker::{AdmittedViewPlan, ViewPlanError, admit_view_plan};
use norn_core::persisted::parse_instant_nanos;
use norn_core::temporal::canonical_instant_nanos;
use norn_core::{
    AdmittedCore, CoreEnv, Date, Dec, EvalExit, EvalScratch, ValidatedInputs, Value, admit_core,
    eval_with_scratch,
};
use norn_ir::Keyed as _;
use norn_ir::RuntimeObject;
use norn_ir::RuntimeValue;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Footprint, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, SortDirection, ViewIrV2, ViewPath, ViewValue};

use crate::arrow_conv::TypedArray;
use crate::snapshot_bus::TEMPORAL_METADATA_KEY;
use crate::snapshot_bus::{
    ArrowSnapshotBus, BusError, ColumnValues, SnapshotColumn, SnapshotTable,
};

mod grouped;
#[path = "v2_view_ifc.rs"]
mod ifc;
pub use grouped::{KEPT_ROW, KeptTotal, PagedView, query_kept_view};
pub use ifc::{ClosedParts, closed_parts};

const DECIMAL_PRECISION: u8 = 38;
const MAX_PROGRAM_CACHE_ENTRIES: usize = 256;

#[derive(Debug, Clone)]
pub struct ViewRows {
    pub version: u64,
    pub batch: RecordBatch,
    pub label: LabelSet,
}

impl ViewRows {
    pub fn json_rows(&self) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, ViewError> {
        let schema = self.batch.schema();
        let cols: Vec<(&String, TypedArray<'_>)> = schema
            .fields()
            .iter()
            .zip(self.batch.columns())
            .map(|(field, array)| {
                let typed = TypedArray::from_array(array.as_ref())
                    .ok_or_else(|| mismatch(field.name(), "an unsupported Arrow type"))?;
                Ok((field.name(), typed))
            })
            .collect::<Result<Vec<_>, ViewError>>()?;
        (0..self.batch.num_rows())
            .map(|index| {
                cols.iter()
                    .map(|&(name, typed)| {
                        let json = match cell_typed(name, typed, index, None)? {
                            Cell::Null => serde_json::Value::Null,
                            Cell::Bool(flag) => flag.into(),
                            Cell::Int(number) => number.into(),
                            Cell::Text(text) => text.into(),
                            Cell::Date(date) => date.to_string().into(),
                            Cell::Instant(nanos) => canonical_instant_nanos(nanos)
                                .ok_or_else(|| mismatch(name, "instant"))?
                                .into(),
                            Cell::Dec(mantissa, scale) => Dec::new(mantissa, scale)
                                .ok_or_else(|| mismatch(name, "decimal"))?
                                .to_string()
                                .into(),
                        };
                        Ok((name.clone(), json))
                    })
                    .collect()
            })
            .collect()
    }
}

pub fn view_table(
    alias: &str,
    columns: &[(String, CoreType, LabelSet)],
    rows: &[RuntimeObject],
) -> Result<SnapshotTable, ViewError> {
    view_table_labelled(alias, Vec::new(), columns, rows)
}

fn unwrap_option(ty: &CoreType) -> (&CoreType, bool) {
    if let CoreType::Option { inner } = ty {
        (inner.as_ref(), true)
    } else {
        (ty, false)
    }
}

fn pack_column<T>(
    rows: &[RuntimeObject],
    property: &str,
    extract: impl Fn(&RuntimeValue) -> Option<T>,
) -> Result<Vec<Option<T>>, ViewError> {
    let wrong = || mismatch(property, "a stored value of another type");
    rows.iter()
        .map(|row| {
            row.get(property)
                .filter(|value| **value != RuntimeValue::Null)
                .map(|value| extract(value).ok_or_else(wrong))
                .transpose()
        })
        .collect()
}

pub fn view_table_labelled(
    alias: &str,
    row_labels: Vec<LabelSet>,
    columns: &[(String, CoreType, LabelSet)],
    rows: &[RuntimeObject],
) -> Result<SnapshotTable, ViewError> {
    let mut out = Vec::with_capacity(columns.len());
    for (property, ty, label) in columns {
        let (ty, _) = unwrap_option(ty);
        let strings = || pack_column(rows, property, |v| v.as_str().map(str::to_owned));
        let values = match ty {
            CoreType::Bool => {
                ColumnValues::Bool(pack_column(rows, property, RuntimeValue::as_bool)?)
            }
            CoreType::Int(_) => {
                ColumnValues::Int(pack_column(rows, property, RuntimeValue::as_i64)?)
            }
            CoreType::Decimal(_) | CoreType::Quantity(_) => {
                let scale = decimal_of(ty).map_or(0, |decimal| decimal.scale);
                ColumnValues::Decimal {
                    precision: DECIMAL_PRECISION,
                    scale: i8::try_from(scale).map_err(|_big| mismatch(property, "scale"))?,
                    values: pack_column(rows, property, |value| {
                        let dec = Dec::parse(&value.as_decimal()?.to_string())?;
                        rescale(dec.mantissa(), dec.scale(), scale)
                    })?,
                }
            }
            CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency => {
                ColumnValues::Text(strings()?)
            }
            CoreType::Date => ColumnValues::Date(strings()?),
            CoreType::Instant => ColumnValues::Instant(strings()?),
            CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => continue,
        };
        out.push(SnapshotColumn::new(property, label.clone(), values));
    }
    if out.is_empty() {
        out.push(SnapshotColumn::new(
            "__norn_row",
            LabelSet::default(),
            ColumnValues::Bool(vec![Some(true); rows.len()]),
        ));
    }
    Ok(SnapshotTable::new(alias, row_labels, out))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewError {
    Limit { asked: u32, max: u32 },
    NoColumns,
    GroupLimit,
    Withheld(PropertyId),
    HopUnsupported(ViewPath),
    Admit(String),
    Contract(String),
    Trap(String),
    Column { column: String, detail: String },
    Bus(BusError),
    Kept(&'static str),
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "view refused: {self:?}")
    }
}

impl std::error::Error for ViewError {}

impl From<BusError> for ViewError {
    fn from(error: BusError) -> Self {
        Self::Bus(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Dec(i128, u8),
    Text(String),
    Date(Date),
    Instant(i128),
}

type Row = BTreeMap<PropertyId, Cell>;

struct Program {
    core: AdmittedCore,
    paths: BTreeSet<ReadPath>,
}

impl ArrowSnapshotBus {
    pub fn query_view(
        &self,
        view: &ViewIrV2,
        clearance: &LabelSet,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        self.query_view_scoped(self.scope_key(), view, clearance, limit)
    }

    pub fn query_view_with_declassify(
        &self,
        view: &ViewIrV2,
        clearance: &LabelSet,
        declassify_rules: &BTreeMap<String, LabelSet>,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        self.query_view_scoped_with_declassify(
            self.scope_key(),
            view,
            clearance,
            declassify_rules,
            limit,
        )
    }

    pub fn query_view_scoped(
        &self,
        scope_key: &str,
        view: &ViewIrV2,
        clearance: &LabelSet,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        self.query_view_scoped_with_declassify(scope_key, view, clearance, &BTreeMap::new(), limit)
    }

    pub fn query_view_scoped_with_declassify(
        &self,
        scope_key: &str,
        view: &ViewIrV2,
        clearance: &LabelSet,
        declassify_rules: &BTreeMap<String, LabelSet>,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        let plan = cached_view_plan(view)?;
        self.query_admitted_view_scoped(scope_key, &plan, clearance, declassify_rules, limit)
    }

    pub fn query_admitted_view_scoped(
        &self,
        scope_key: &str,
        plan: &AdmittedViewPlan,
        clearance: &LabelSet,
        declassify_rules: &BTreeMap<String, LabelSet>,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        let view = plan.view();
        let limit = validate_limit(view, limit)?;
        let cache_digests = if self.has_cache() {
            let v_dig = hash_json(view);
            let d_dig = hash_json(declassify_rules);
            if let Some(cached) = self.get_cached_view(scope_key, clearance, d_dig, v_dig, limit)? {
                return Ok(cached);
            }
            Some((d_dig, v_dig))
        } else {
            None
        };
        let prepared = Prepared::from_plan(plan)?;
        let (version, label, kept) = prepared.rows(self, scope_key, clearance, declassify_rules)?;
        let rows = if plan.is_grouped() {
            let mut groups = grouped::Groups::new(view, kept.len().max(1))?;
            groups.extend(view, kept)?;
            groups.project(&prepared)?
        } else {
            let mut scratch = EvalScratch::new();
            kept.iter()
                .map(|row| output(view, &prepared.computed, row, None, &mut scratch))
                .collect::<Result<_, _>>()?
        };
        let result = finish(view, plan.order_keys(), rows, limit, version, label)?;
        if let Some((d_dig, v_dig)) = cache_digests {
            self.put_cached_view(&view.from.0, clearance, d_dig, v_dig, limit, &result);
        }
        Ok(result)
    }
}

fn view_plan_error(error: ViewPlanError) -> ViewError {
    match error {
        ViewPlanError::HopUnsupported(path) => ViewError::HopUnsupported(path),
        ViewPlanError::DeclaredJoinUnsupported(hops) => ViewError::HopUnsupported(ViewPath {
            hops,
            property: PropertyId(String::new()),
        }),
        ViewPlanError::UnknownOrderColumn { column } => ViewError::Column {
            column,
            detail: "orderBy references an undeclared output column".to_owned(),
        },
        ViewPlanError::UngroupedColumn { column } => ViewError::Column {
            column,
            detail: "grouped view reads a property outside groupBy".to_owned(),
        },
        ViewPlanError::ReadsOutsideRow(detail) | ViewPlanError::CoreAdmit(detail) => {
            ViewError::Admit(detail)
        }
    }
}

fn hash_json<T: serde::Serialize>(value: &T) -> [u8; 32] {
    norn_ir::canonical::digest_of(norn_ir::canonical::HashProfile::Norn1, value)
        .unwrap_or([0_u8; 32])
}

#[must_use]
pub fn grouped(view: &ViewIrV2) -> bool {
    !view.group_by.is_empty()
        || view
            .select
            .iter()
            .any(|column| matches!(column.value, ViewValue::Aggregate { .. }))
}

fn validate_limit(view: &ViewIrV2, limit: Option<u32>) -> Result<u32, ViewError> {
    let limit = limit.unwrap_or(view.default_limit);
    if limit == 0 || limit > view.max_limit {
        return Err(ViewError::Limit {
            asked: limit,
            max: view.max_limit,
        });
    }
    Ok(limit)
}

fn finish(
    view: &ViewIrV2,
    order_keys: &[(usize, SortDirection)],
    mut rows: Vec<Vec<Cell>>,
    limit: u32,
    version: u64,
    label: LabelSet,
) -> Result<ViewRows, ViewError> {
    retain_page(order_keys, &mut rows, limit);
    Ok(ViewRows {
        version,
        batch: arrow(view, &rows)?,
        label,
    })
}

struct Prepared<'a> {
    view: &'a ViewIrV2,
    filter: Option<Arc<Program>>,
    computed: BTreeMap<usize, Arc<Program>>,
    properties: BTreeSet<PropertyId>,
}
impl<'a> Prepared<'a> {
    fn from_plan(plan: &'a AdmittedViewPlan) -> Result<Self, ViewError> {
        Self::from_parts(plan.view(), plan.read_properties())
    }

    fn from_parts(view: &'a ViewIrV2, read_properties: &[PropertyId]) -> Result<Self, ViewError> {
        let filter = view.filter.as_ref().map(cached_program).transpose()?;
        let mut computed: BTreeMap<usize, Arc<Program>> = BTreeMap::new();
        for (index, column) in view.select.iter().enumerate() {
            match &column.value {
                ViewValue::Computed { rule } => {
                    computed.insert(index, cached_program(rule)?);
                }
                ViewValue::Aggregate {
                    fun: AggFn::Avg,
                    path,
                } => {
                    if path.is_none() {
                        return Err(mismatch(
                            &column.name,
                            "an average requires a stored property",
                        ));
                    }
                    grouped::avg_target_scale(&column.ty, &column.name)?;
                }
                ViewValue::Field { .. }
                | ViewValue::Aggregate {
                    fun: AggFn::Count | AggFn::Sum | AggFn::Min | AggFn::Max,
                    ..
                } => {}
            }
        }
        let properties: BTreeSet<PropertyId> = read_properties.iter().cloned().collect();

        Ok(Self {
            view,
            filter,
            computed,
            properties,
        })
    }
    fn rows(
        &self,
        bus: &ArrowSnapshotBus,
        scope_key: &str,
        clearance: &LabelSet,
        declassify_rules: &BTreeMap<String, LabelSet>,
    ) -> Result<(u64, LabelSet, Vec<Row>), ViewError> {
        let Self {
            view,
            filter,
            computed,
            properties,
        } = self;
        let table = view.from.0.as_str();
        let mut scratch = EvalScratch::new();
        Ok(if properties.is_empty() {
            let (version, row_count, label) = bus.table_row_count(scope_key, table, clearance)?;
            let keep = match filter {
                Some(filter) => {
                    if let Value::Bool(flag) = run(filter, &Row::new(), &mut scratch)? {
                        flag
                    } else {
                        return Err(mismatch("filter", "a boolean"));
                    }
                }
                None => true,
            };
            let kept = if keep {
                vec![Row::new(); row_count]
            } else {
                Vec::new()
            };
            (version, label, kept)
        } else {
            let footprint = Footprint {
                reads: properties
                    .iter()
                    .map(|property| ReadPath {
                        alias: table.to_owned(),
                        hops: Vec::new(),
                        property: property.clone(),
                    })
                    .collect(),
                exists: BTreeSet::new(),
            };
            let slice = bus.read_scoped(scope_key, clearance, &footprint)?;
            let (version, label, batch) = if slice.withheld_columns.is_empty() {
                let batch = slice.table(table).ok_or(ViewError::NoColumns)?;
                (slice.version, slice.label.clone(), batch.clone())
            } else {
                ifc::resolve_declassified_slice(
                    bus,
                    (scope_key, table, view, &footprint),
                    (&slice, clearance, declassify_rules),
                    (filter.as_deref(), computed),
                )?
            };
            let cols = properties
                .iter()
                .map(|property| {
                    let array = batch
                        .column_by_name(property.as_str())
                        .ok_or_else(|| ViewError::Withheld(property.clone()))?;
                    let typed = TypedArray::from_array(array.as_ref())
                        .ok_or_else(|| mismatch(property.as_str(), "an unsupported Arrow type"))?;
                    let field = batch
                        .schema_ref()
                        .field_with_name(property.as_str())
                        .map_err(|_missing| ViewError::Withheld(property.clone()))?;
                    Ok((
                        property,
                        typed,
                        field
                            .metadata()
                            .get(TEMPORAL_METADATA_KEY)
                            .map(String::as_str),
                    ))
                })
                .collect::<Result<Vec<_>, ViewError>>()?;
            let mut kept = Vec::new();
            for index in 0..batch.num_rows() {
                let mut row = Row::new();
                for &(property, typed, temporal) in &cols {
                    row.insert(
                        property.clone(),
                        cell_typed(property.as_str(), typed, index, temporal)?,
                    );
                }
                let keep = match filter {
                    Some(filter) => {
                        if let Value::Bool(flag) = run(filter, &row, &mut scratch)? {
                            flag
                        } else {
                            return Err(mismatch("filter", "a boolean"));
                        }
                    }
                    None => true,
                };
                if keep {
                    kept.push(row);
                }
            }
            (version, label, kept)
        })
    }
}
pub(super) fn cached_view_plan(view: &ViewIrV2) -> Result<Arc<AdmittedViewPlan>, ViewError> {
    static CACHE: OnceLock<Mutex<HashMap<[u8; 32], Arc<AdmittedViewPlan>>>> = OnceLock::new();
    let Ok(key) = norn_ir::canonical::digest_of(norn_ir::canonical::HashProfile::Norn1, view)
    else {
        return Ok(Arc::new(admit_view_plan(view).map_err(view_plan_error)?));
    };
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Ok(Arc::clone(hit));
    }
    let admitted = Arc::new(admit_view_plan(view).map_err(view_plan_error)?);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_PROGRAM_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&admitted));
    }
    Ok(admitted)
}

fn cached_program(rule: &RulePayloadV3) -> Result<Arc<Program>, ViewError> {
    static CACHE: OnceLock<Mutex<HashMap<[u8; 32], Arc<Program>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = hash_json(rule);
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Ok(Arc::clone(hit));
    }
    let admitted = Arc::new(program(rule)?);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_PROGRAM_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&admitted));
    }
    Ok(admitted)
}

fn program(rule: &RulePayloadV3) -> Result<Program, ViewError> {
    let refused = |detail: String| ViewError::Admit(format!("{}: {detail}", rule.rule_id));
    let core = rule.program.clone();
    let env = CoreEnv {
        aliases: rule
            .slice
            .iter()
            .map(|entry| (entry.name.clone(), ReadSource::Snapshot))
            .keyed(),
        budget: norn_core::fuel::V2_VIEW_FUEL,
    };
    let core = admit_core(core, &env).map_err(|error| refused(format!("{error:?}")))?;
    let read = &core.footprints().prefetch;
    if !read.whole_aliases.is_empty() || !read.link_hops.is_empty() {
        return Err(refused("reads outside its row".to_owned()));
    }
    let mut paths = BTreeSet::new();
    for footprint in read.by_source.values() {
        for path in footprint.reads.iter().chain(&footprint.exists) {
            if !path.hops.is_empty() {
                return Err(ViewError::HopUnsupported(ViewPath {
                    hops: path.hops.clone(),
                    property: path.property.clone(),
                }));
            }
            paths.insert(path.clone());
        }
    }
    Ok(Program { core, paths })
}

fn evaluate_row(
    program: &Program,
    row: &Row,
    scratch: &mut EvalScratch,
) -> Result<norn_core::EvalReport, norn_core::ContractError> {
    let reads = program
        .paths
        .iter()
        .filter_map(|path| {
            let value = value(row.get(&path.property)?)?;
            Some((path.clone(), value))
        })
        .collect();
    let inputs = ValidatedInputs::new(&program.core, Vec::new(), reads)?;
    eval_with_scratch(&program.core, &inputs, scratch)
}

fn run(program: &Program, row: &Row, scratch: &mut EvalScratch) -> Result<Value, ViewError> {
    let report = evaluate_row(program, row, scratch)
        .map_err(|error| ViewError::Contract(error.to_string()))?;
    match report.exit {
        EvalExit::Value(value) => Ok(value),
        EvalExit::Trap(site) => Err(ViewError::Trap(format!("{:?}", site.kind))),
        EvalExit::OutOfFuel => Err(ViewError::Trap("out of fuel".to_owned())),
    }
}

#[test]
fn reused_row_scratch_matches_scalar_reports_and_read_errors()
-> Result<(), Box<dyn std::error::Error>> {
    let mut scratch = EvalScratch::new();
    for field in ["active", "ready"] {
        let path = ReadPath {
            alias: "self".into(),
            hops: Vec::new(),
            property: PropertyId(field.into()),
        };
        let core = admit_core(
            norn_ir::v2::core::CoreProgram::direct_read("self", field, CoreType::Bool),
            &CoreEnv {
                aliases: BTreeMap::from([("self".into(), ReadSource::Snapshot)]),
                budget: norn_core::fuel::V2_VIEW_FUEL,
            },
        )?;
        let program = Program {
            core,
            paths: BTreeSet::from([path.clone()]),
        };
        for cell in [
            Cell::Bool(true),
            Cell::Null,
            Cell::Bool(false),
            Cell::Int(1),
            Cell::Bool(true),
        ] {
            let reads = value(&cell)
                .map(|v| (path.clone(), v))
                .into_iter()
                .collect();
            let expected = ValidatedInputs::new(&program.core, Vec::new(), reads)
                .and_then(|inputs| norn_core::eval(&program.core, &inputs));
            let row = Row::from([(path.property.clone(), cell)]);
            assert_eq!(evaluate_row(&program, &row, &mut scratch), expected);
        }
    }
    Ok(())
}

#[test]
fn reused_branch_scratch_matches_scalar_traps_reads_and_fuel()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_ir::v2::core::{CoreProgram, TrapKind};
    use serde_json::json;
    let amount = json!({"kind":"decimal","scale":2,"lo":"0.00","hi":"100.00"});
    let source: CoreProgram = serde_json::from_value(json!({
        "params": [],
        "body": {"lets": [
            {"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"split"}}},
            {"id":1,"ty":amount,"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},
            {"id":4,"ty":amount,"op":{"kind":"if","cond":0,
                "then":{"lets":[
                    {"id":2,"ty":{"kind":"int","lo":0,"hi":5},"op":{"kind":"read","path":{"alias":"self","property":"count"}}},
                    {"id":3,"ty":amount,"op":{"kind":"div","num":1,"den":2,"rounding":"half_even","scale":2}}
                ],"result":3},
                "otherwise":{"lets":[],"result":1}
            }}
        ],"result":4}
    }))?;
    let paths = source.read_paths();
    let core = admit_core(
        source,
        &CoreEnv {
            aliases: BTreeMap::from([("self".into(), ReadSource::Snapshot)]),
            budget: norn_core::fuel::V2_VIEW_FUEL,
        },
    )?;
    let program = Program { core, paths };
    let mut scratch = EvalScratch::new();
    for (split, count, cents, result) in [
        (true, 0, 500, None),
        (true, 2, 600, Some(300)),
        (false, 0, 701, Some(701)),
    ] {
        let row = Row::from([
            (PropertyId("split".into()), Cell::Bool(split)),
            (PropertyId("amount".into()), Cell::Dec(cents, 2)),
            (PropertyId("count".into()), Cell::Int(count)),
        ]);
        let reads = program
            .paths
            .iter()
            .filter_map(|path| Some((path.clone(), value(row.get(&path.property)?)?)))
            .collect();
        let inputs = ValidatedInputs::new(&program.core, Vec::new(), reads)?;
        let expected = norn_core::eval(&program.core, &inputs)?;
        let actual = evaluate_row(&program, &row, &mut scratch)?;
        assert_eq!(actual, expected);
        if let Some(total) = result {
            assert_eq!(
                actual.exit,
                EvalExit::Value(Value::Dec(Dec::new(total, 2).ok_or("invalid decimal")?))
            );
        } else {
            assert!(
                matches!(actual.exit, EvalExit::Trap(site) if site.kind == TrapKind::DivByZero)
            );
        }
    }
    Ok(())
}

fn value(cell: &Cell) -> Option<Value> {
    match cell {
        Cell::Null => None,
        Cell::Bool(flag) => Some(Value::Bool(*flag)),
        Cell::Int(number) => Some(Value::Int(*number)),
        Cell::Dec(mantissa, scale) => Dec::new(*mantissa, *scale).map(Value::Dec),
        Cell::Text(text) => Some(Value::Text(text.clone())),
        Cell::Date(date) => Some(Value::Date(*date)),
        Cell::Instant(nanos) => Some(Value::Instant(*nanos)),
    }
}

fn cell_typed(
    column: &str,
    typed: TypedArray<'_>,
    index: usize,
    temporal: Option<&str>,
) -> Result<Cell, ViewError> {
    if typed.is_null(index) {
        return Ok(Cell::Null);
    }
    let text = |raw: &str| match temporal {
        None => Ok(Cell::Text(raw.to_owned())),
        Some("date") => Date::parse(raw)
            .map(Cell::Date)
            .ok_or_else(|| mismatch(column, "invalid calendar date")),
        Some("instant") => parse_instant_nanos(raw)
            .filter(|value| {
                (norn_core::INSTANT_MIN_NANOS..=norn_core::INSTANT_MAX_NANOS).contains(value)
            })
            .map(Cell::Instant)
            .ok_or_else(|| mismatch(column, "invalid instant")),
        Some(_) => Err(mismatch(column, "unsupported temporal type")),
    };
    match typed {
        TypedArray::Int64(values) => Ok(Cell::Int(values.value(index))),
        TypedArray::Decimal128(values) => {
            let scale =
                u8::try_from(values.scale()).map_err(|_negative| mismatch(column, "scale"))?;
            Ok(Cell::Dec(values.value(index), scale))
        }
        TypedArray::Utf8(values) => text(values.value(index)),
        TypedArray::Utf8View(values) => text(values.value(index)),
        TypedArray::Bool(values) => Ok(Cell::Bool(values.value(index))),
        TypedArray::Int8(_)
        | TypedArray::Int16(_)
        | TypedArray::Int32(_)
        | TypedArray::UInt8(_)
        | TypedArray::UInt16(_)
        | TypedArray::UInt32(_)
        | TypedArray::UInt64(_)
        | TypedArray::Float32(_)
        | TypedArray::Float64(_)
        | TypedArray::LargeUtf8(_)
        | TypedArray::Date32(_) => Err(mismatch(column, "an unsupported Arrow type")),
    }
}

fn mismatch(column: &str, detail: &str) -> ViewError {
    ViewError::Column {
        column: column.to_owned(),
        detail: detail.to_owned(),
    }
}

fn output(
    view: &ViewIrV2,
    computed: &BTreeMap<usize, Arc<Program>>,
    row: &Row,
    group: Option<&grouped::Group>,
    scratch: &mut EvalScratch,
) -> Result<Vec<Cell>, ViewError> {
    let mut out = Vec::with_capacity(view.select.len());
    for (index, column) in view.select.iter().enumerate() {
        let raw = match &column.value {
            ViewValue::Field { path } => row.get(&path.property).cloned().unwrap_or(Cell::Null),
            ViewValue::Computed { .. } => {
                let program = computed
                    .get(&index)
                    .ok_or_else(|| mismatch(&column.name, "an unadmitted program"))?;
                from_value(run(program, row, scratch)?)
            }
            ViewValue::Aggregate { .. } => group
                .ok_or_else(|| mismatch(&column.name, "missing group"))?
                .result(index, &column.name)?,
        };
        let allow_zero_int = matches!(
            column.value,
            ViewValue::Aggregate {
                fun: AggFn::Sum,
                ..
            }
        );
        out.push(conform(&column.name, &column.ty, raw, allow_zero_int)?);
    }
    Ok(out)
}

fn from_value(value: Value) -> Cell {
    match value {
        Value::Bool(flag) => Cell::Bool(flag),
        Value::Int(number) => Cell::Int(number),
        Value::Dec(dec) => Cell::Dec(dec.mantissa(), dec.scale()),
        Value::Text(text) => Cell::Text(text),
        Value::Some(inner) => from_value(*inner),
        Value::Date(date) => Cell::Date(date),
        Value::Instant(nanos) => Cell::Instant(nanos),
        Value::None | Value::Duration(_) | Value::List(_) | Value::Record(_) | Value::Json(_) => {
            Cell::Null
        }
    }
}

fn conform(
    column: &str,
    ty: &CoreType,
    cell: Cell,
    allow_zero_int: bool,
) -> Result<Cell, ViewError> {
    let refuse =
        |cell: &Cell| mismatch(column, &format!("{cell:?} does not fit its declared type"));
    if let CoreType::Option { inner } = ty {
        return if cell == Cell::Null {
            Ok(cell)
        } else {
            conform(column, inner, cell, allow_zero_int)
        };
    }
    if let Some(decimal) = decimal_of(ty) {
        let (mantissa, scale) = match &cell {
            Cell::Dec(mantissa, scale) => (*mantissa, *scale),
            Cell::Int(0) if allow_zero_int => (0, 0),
            Cell::Int(_)
            | Cell::Null
            | Cell::Bool(_)
            | Cell::Text(_)
            | Cell::Date(_)
            | Cell::Instant(_) => {
                return Err(refuse(&cell));
            }
        };
        let bound = |literal: &norn_ir::DecimalLiteral| {
            Dec::parse(literal.as_str())
                .and_then(|dec| rescale(dec.mantissa(), dec.scale(), decimal.scale))
        };
        let value = rescale(mantissa, scale, decimal.scale);
        return match (value, bound(&decimal.lo), bound(&decimal.hi)) {
            (Some(value), Some(lo), Some(hi)) if (lo..=hi).contains(&value) => {
                Ok(Cell::Dec(value, decimal.scale))
            }
            (_, _, _) => Err(refuse(&cell)),
        };
    }
    let fits = match (&cell, ty) {
        (Cell::Int(number), CoreType::Int(range)) => (range.lo..=range.hi).contains(number),
        (Cell::Instant(nanos), CoreType::Instant) => {
            (norn_core::INSTANT_MIN_NANOS..=norn_core::INSTANT_MAX_NANOS).contains(nanos)
        }
        (Cell::Bool(_), CoreType::Bool)
        | (Cell::Date(_), CoreType::Date)
        | (Cell::Text(_), CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency) => {
            true
        }
        (_, _) => false,
    };
    if fits { Ok(cell) } else { Err(refuse(&cell)) }
}

fn decimal_of(ty: &CoreType) -> Option<&norn_ir::v2::ty::DecimalTy> {
    if let CoreType::Decimal(decimal) = ty {
        return Some(decimal);
    }
    if let CoreType::Quantity(quantity) = ty {
        return Some(&quantity.amount);
    }
    None
}

fn rescale(mantissa: i128, from: u8, to: u8) -> Option<i128> {
    match from.cmp(&to) {
        Ordering::Equal => Some(mantissa),
        Ordering::Less => 10_i128
            .checked_pow(u32::from(to.saturating_sub(from)))
            .and_then(|factor| mantissa.checked_mul(factor)),
        Ordering::Greater => {
            let factor = 10_i128.checked_pow(u32::from(from.saturating_sub(to)))?;
            if mantissa.checked_rem(factor)? != 0 {
                return None;
            }
            mantissa.checked_div(factor)
        }
    }
}

fn retain_page(keys: &[(usize, SortDirection)], rows: &mut Vec<Vec<Cell>>, limit: u32) {
    rows.sort_by(|left, right| {
        keys.iter()
            .map(|(index, direction)| {
                let ordering = left.get(*index).cmp(&right.get(*index));
                match direction {
                    SortDirection::Asc => ordering,
                    SortDirection::Desc => ordering.reverse(),
                }
            })
            .find(|ordering| *ordering != Ordering::Equal)
            .unwrap_or(Ordering::Equal)
    });
    rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
}

fn arrow(view: &ViewIrV2, rows: &[Vec<Cell>]) -> Result<RecordBatch, ViewError> {
    let mut fields = Vec::with_capacity(view.select.len());
    let mut columns: Vec<ArrayRef> = Vec::with_capacity(view.select.len());
    for (index, column) in view.select.iter().enumerate() {
        let (ty, nullable) = unwrap_option(&column.ty);
        let cells = rows.iter().map(|row| row.get(index).unwrap_or(&Cell::Null));
        let (data_type, array): (DataType, ArrayRef) = match ty {
            CoreType::Bool => (
                DataType::Boolean,
                Arc::new(cells.map(Cell::flag).collect::<BooleanArray>()),
            ),
            CoreType::Int(_) => (
                DataType::Int64,
                Arc::new(cells.map(Cell::int).collect::<Int64Array>()),
            ),
            CoreType::Decimal(_) | CoreType::Quantity(_) => {
                let scale = decimal_of(ty).map_or(0, |decimal| decimal.scale);
                let arrow_scale =
                    i8::try_from(scale).map_err(|_big| mismatch(&column.name, "scale"))?;
                let values = cells
                    .map(Cell::mantissa)
                    .collect::<Decimal128Array>()
                    .with_precision_and_scale(DECIMAL_PRECISION, arrow_scale)
                    .map_err(|error| mismatch(&column.name, &error.to_string()))?;
                (
                    DataType::Decimal128(DECIMAL_PRECISION, arrow_scale),
                    Arc::new(values),
                )
            }
            CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency => (
                DataType::Utf8,
                Arc::new(cells.map(Cell::text).collect::<StringArray>()),
            ),
            CoreType::Date | CoreType::Instant => (
                DataType::Utf8,
                Arc::new(cells.map(Cell::temporal).collect::<StringArray>()),
            ),
            CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => {
                return Err(mismatch(&column.name, "a type views do not return yet"));
            }
        };
        fields.push(Field::new(column.name.as_str(), data_type, nullable));
        columns.push(array);
    }
    RecordBatch::try_new(Arc::new(Schema::new(fields)), columns)
        .map_err(|error| mismatch(&view.view_id, &error.to_string()))
}

impl Cell {
    fn flag(&self) -> Option<bool> {
        if let Self::Bool(flag) = self {
            Some(*flag)
        } else {
            None
        }
    }

    fn int(&self) -> Option<i64> {
        if let Self::Int(number) = self {
            Some(*number)
        } else {
            None
        }
    }

    fn mantissa(&self) -> Option<i128> {
        if let Self::Dec(mantissa, _) = self {
            Some(*mantissa)
        } else {
            None
        }
    }

    fn temporal(&self) -> Option<String> {
        if let Self::Date(date) = self {
            Some(date.to_string())
        } else if let Self::Instant(nanos) = self {
            canonical_instant_nanos(*nanos)
        } else {
            None
        }
    }

    fn text(&self) -> Option<&str> {
        if let Self::Text(text) = self {
            Some(text.as_str())
        } else {
            None
        }
    }
}
