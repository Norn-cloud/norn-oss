#![doc = " Live execution of Tier-2 views ([`ViewIrV2`]) over the governed Arrow"]
#![doc = " snapshot bus."]
#![doc = ""]
#![doc = " [`ArrowSnapshotBus::query_view`] reads exactly the columns a view names"]
#![doc = " through the bus, so every row and column the caller's clearance does not"]
#![doc = " cover is withheld before the view sees it: a withheld row never reaches a"]
#![doc = " filter, a group or an aggregate, and a view that needs a withheld column is"]
#![doc = " refused instead of answering over fewer columns. The filter and computed"]
#![doc = " columns run on the `norn-core` evaluator, exactly as admitted; sums are"]
#![doc = " exact `i128` mantissa sums checked against the column's declared range,"]
#![doc = " and every output cell is checked against its column type."]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use datafusion::arrow::array::{ArrayRef, BooleanArray, Decimal128Array, Int64Array, StringArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;
use norn_core::{AdmittedCore, CoreEnv, Dec, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_ir::RuntimeObject;
use norn_ir::RuntimeValue;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Footprint, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, SortDirection, ViewIrV2, ViewPath, ViewValue};

use crate::arrow_conv::TypedArray;
use crate::snapshot_bus::{
    ArrowSnapshotBus, BusError, ColumnValues, SnapshotColumn, SnapshotTable,
};

#[path = "v2_view_ifc.rs"]
mod ifc;

#[doc = " The fuel one row's program may spend."]
const BUDGET: u64 = 1_000_000;
#[doc = " The precision of every decimal output column."]
const DECIMAL_PRECISION: u8 = 38;
#[doc = " Bounded size of the admitted-program cache for Tier-2 view rules."]
const MAX_PROGRAM_CACHE_ENTRIES: usize = 256;

#[doc = " The rows a view returned, the version they were read at, and the join"]
#[doc = " of the labels of every column and row they were computed from."]
#[derive(Debug, Clone)]
pub struct ViewRows {
    pub version: u64,
    pub batch: RecordBatch,
    pub label: LabelSet,
}

impl ViewRows {
    #[doc = " Every output row as a JSON object keyed by column name: decimals as"]
    #[doc = " exact strings, integers, booleans and text as themselves, an absent"]
    #[doc = " value as `null`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`ViewError::Column`] when a column has a type views do not return."]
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
                        let json = match cell_typed(name, typed, index)? {
                            Cell::Null => serde_json::Value::Null,
                            Cell::Bool(flag) => flag.into(),
                            Cell::Int(number) => number.into(),
                            Cell::Text(text) => text.into(),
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

#[doc = " The snapshot table of the object type `alias` over `rows`: one column per"]
#[doc = " `(property, type, label)` of `columns` a view can read (booleans,"]
#[doc = " integers, exact decimals, text-like values), an absent or `null` value"]
#[doc = " as a null cell."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`ViewError::Column`] when a stored value does not hold its declared type"]
#[doc = " exactly."]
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

#[doc = " Pack persisted [`RuntimeObject`] rows with per-row dynamic labels into a"]
#[doc = " [`SnapshotTable`] for `alias`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`ViewError::Column`] when a stored value does not fit its column's"]
#[doc = " declared type or decimal scale."]
pub fn view_table_labelled(
    alias: &str,
    row_labels: Vec<LabelSet>,
    columns: &[(String, CoreType, LabelSet)],
    rows: &[RuntimeObject],
) -> Result<SnapshotTable, ViewError> {
    let mut out = Vec::with_capacity(columns.len());
    for (property, ty, label) in columns {
        let (ty, _) = unwrap_option(ty);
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
            CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Currency
            | CoreType::Date
            | CoreType::Instant => ColumnValues::Text(pack_column(rows, property, |v| {
                v.as_str().map(str::to_owned)
            })?),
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

#[doc = " Why a view was refused."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewError {
    #[doc = " The asked limit is zero or above the view's `max_limit`."]
    Limit {
        asked: u32,
        max: u32,
    },
    #[doc = " The view reads no stored column, so the bus has no rows to give it."]
    NoColumns,
    #[doc = " A column the view reads is withheld from the caller."]
    Withheld(PropertyId),
    #[doc = " A path through a link, which the bus does not join yet."]
    HopUnsupported(ViewPath),
    #[doc = " A program does not admit."]
    Admit(String),
    #[doc = " A row does not satisfy a program's input contract."]
    Contract(String),
    #[doc = " A program trapped or ran out of fuel on a row."]
    Trap(String),
    #[doc = " A value does not fit its column's type or Arrow representation."]
    Column {
        column: String,
        detail: String,
    },
    Bus(BusError),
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

#[doc = " One cell: a decimal keeps its mantissa and scale."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Cell {
    Null,
    Bool(bool),
    Int(i64),
    Dec(i128, u8),
    Text(String),
}

type Row = BTreeMap<PropertyId, Cell>;

#[doc = " An admitted program and the snapshot paths it reads."]
struct Program {
    core: AdmittedCore,
    paths: BTreeSet<ReadPath>,
}

impl ArrowSnapshotBus {
    #[doc = " Execute `view` over the current snapshot for a caller holding"]
    #[doc = " `clearance`, returning at most `limit` rows (`view.default_limit`"]
    #[doc = " when `None`)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`ViewError`] when the limit is out of range, a program does not"]
    #[doc = " admit or traps, a column it reads is withheld or crosses a link, or"]
    #[doc = " a value does not fit its column."]
    pub fn query_view(
        &self,
        view: &ViewIrV2,
        clearance: &LabelSet,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        self.query_view_scoped(self.scope_key(), view, clearance, limit)
    }

    #[doc = " Execute `view` over the current snapshot for a caller holding raw"]
    #[doc = " `clearance` and authorized `declassify_rules` (mapping canonical"]
    #[doc = " `\"<marking>/<purpose>\"` rules to the down-closed [`LabelSet`] of"]
    #[doc = " `<marking>`), returning at most `limit` rows."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`ViewError`] when the limit is out of range, a program does not"]
    #[doc = " admit or traps, a column it reads is withheld or crosses a link, or"]
    #[doc = " a value does not fit its column."]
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

    #[doc = " Execute `view` for `scope_key`, refusing any request whose scope differs"]
    #[doc = " from the bus's bound scope before touching cached slices or row counts."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`ViewError`] for scope mismatch, invalid limits, withheld columns, or"]
    #[doc = " evaluation traps."]
    pub fn query_view_scoped(
        &self,
        scope_key: &str,
        view: &ViewIrV2,
        clearance: &LabelSet,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        self.query_view_scoped_with_declassify(scope_key, view, clearance, &BTreeMap::new(), limit)
    }

    #[doc = " Execute `view` for `scope_key` with explicit `declassify_rules`. A"]
    #[doc = " marked column above raw `clearance` is admitted only when every"]
    #[doc = " reference to it in the view's projections, filter, group-bys, and traps"]
    #[doc = " flows strictly through an authorized `Op::Declassify` rule covering its"]
    #[doc = " markings."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`ViewError`] for scope mismatch, invalid limits, withheld columns, or"]
    #[doc = " evaluation traps."]
    #[expect(
        clippy::too_many_lines,
        reason = "orchestrates cache lookup, IFC slice resolution, hoisted TypedArray decode, and view grouping"
    )]
    pub fn query_view_scoped_with_declassify(
        &self,
        scope_key: &str,
        view: &ViewIrV2,
        clearance: &LabelSet,
        declassify_rules: &BTreeMap<String, LabelSet>,
        limit: Option<u32>,
    ) -> Result<ViewRows, ViewError> {
        let limit = limit.unwrap_or(view.default_limit);
        if limit == 0 || limit > view.max_limit {
            return Err(ViewError::Limit {
                asked: limit,
                max: view.max_limit,
            });
        }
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
        let filter = view.filter.as_ref().map(cached_program).transpose()?;
        let mut computed: BTreeMap<usize, Arc<Program>> = BTreeMap::new();
        for (index, column) in view.select.iter().enumerate() {
            if let ViewValue::Computed { rule } = &column.value {
                computed.insert(index, cached_program(rule)?);
            }
        }
        let mut properties = BTreeSet::new();
        for (_, path) in view.paths() {
            if !path.hops.is_empty() {
                return Err(ViewError::HopUnsupported(path));
            }
            properties.insert(path.property);
        }
        for prog in filter.iter().chain(computed.values()) {
            properties.extend(prog.paths.iter().map(|path| path.property.clone()));
        }
        let table = view.from.0.as_str();
        let (version, label, kept) = if properties.is_empty() {
            let (version, row_count, label) = self.table_row_count(scope_key, table, clearance)?;
            let keep = match &filter {
                Some(filter) => {
                    if let Value::Bool(flag) = run(filter, &Row::new())? {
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
            let slice = self.read_scoped(scope_key, clearance, &footprint)?;
            let (version, label, batch) = if slice.withheld_columns.is_empty() {
                let batch = slice.table(table).ok_or(ViewError::NoColumns)?;
                (slice.version, slice.label.clone(), batch.clone())
            } else {
                ifc::resolve_declassified_slice(
                    self,
                    (scope_key, table, view, &footprint),
                    (&slice, clearance, declassify_rules),
                    (filter.as_deref(), &computed),
                )?
            };
            let cols: Vec<(&PropertyId, TypedArray<'_>)> = properties
                .iter()
                .map(|property| {
                    let array = batch
                        .column_by_name(property.as_str())
                        .ok_or_else(|| ViewError::Withheld(property.clone()))?;
                    let typed = TypedArray::from_array(array.as_ref())
                        .ok_or_else(|| mismatch(property.as_str(), "an unsupported Arrow type"))?;
                    Ok((property, typed))
                })
                .collect::<Result<Vec<_>, ViewError>>()?;
            let mut kept = Vec::new();
            for index in 0..batch.num_rows() {
                let mut row = Row::new();
                for &(property, typed) in &cols {
                    row.insert(
                        property.clone(),
                        cell_typed(property.as_str(), typed, index)?,
                    );
                }
                let keep = match &filter {
                    Some(filter) => {
                        if let Value::Bool(flag) = run(filter, &row)? {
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
        };
        let mut rows = grouped(view, &computed, &kept)?;
        order(view, &mut rows);
        rows.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        let result = ViewRows {
            version,
            batch: arrow(view, &rows)?,
            label,
        };
        if let Some((d_dig, v_dig)) = cache_digests {
            self.put_cached_view(table, clearance, d_dig, v_dig, limit, &result);
        }
        Ok(result)
    }
}

fn hash_json<T: serde::Serialize>(value: &T) -> [u8; 32] {
    norn_ir::canonical::digest_of(norn_ir::canonical::HashProfile::Norn1, value)
        .unwrap_or([0_u8; 32])
}

#[doc = " One output row per kept row, or per group (one group without `groupBy`"]
#[doc = " when every column aggregates, even over no rows)."]
fn grouped(
    view: &ViewIrV2,
    computed: &BTreeMap<usize, Arc<Program>>,
    kept: &[Row],
) -> Result<Vec<Vec<Cell>>, ViewError> {
    let aggregates = view
        .select
        .iter()
        .any(|column| matches!(column.value, ViewValue::Aggregate { .. }));
    if view.group_by.is_empty() && !aggregates {
        return kept
            .iter()
            .map(|row| output(view, computed, row, &[]))
            .collect();
    }
    let mut groups: BTreeMap<Vec<Cell>, Vec<&Row>> = BTreeMap::new();
    if view.group_by.is_empty() {
        groups.insert(Vec::new(), Vec::new());
    }
    for row in kept {
        let key = view
            .group_by
            .iter()
            .map(|property| row.get(property).cloned().unwrap_or(Cell::Null))
            .collect();
        groups.entry(key).or_default().push(row);
    }
    let empty = Row::new();
    groups
        .values()
        .map(|members| {
            let first = members.first().copied().unwrap_or(&empty);
            output(view, computed, first, members)
        })
        .collect()
}

#[doc = " Admit `rule`'s structured program over its one row alias, reusing a bounded"]
#[doc = " process-wide cache keyed by rule content digest so repeated queries skip"]
#[doc = " `admit_core`."]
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

#[doc = " Admit `rule`'s structured program over its one row alias."]
fn program(rule: &RulePayloadV3) -> Result<Program, ViewError> {
    let refused = |detail: String| ViewError::Admit(format!("{}: {detail}", rule.rule_id));
    let core = rule.program.clone();
    let env = CoreEnv {
        aliases: rule
            .slice
            .iter()
            .map(|entry| (entry.name.clone(), ReadSource::Snapshot))
            .collect(),
        budget: BUDGET,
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

#[doc = " Evaluate `program` on `row`."]
fn run(program: &Program, row: &Row) -> Result<Value, ViewError> {
    let reads = program
        .paths
        .iter()
        .filter_map(|path| {
            let value = value(row.get(&path.property)?)?;
            Some((path.clone(), value))
        })
        .collect();
    let inputs = ValidatedInputs::new(&program.core, Vec::new(), reads)
        .map_err(|error| ViewError::Contract(error.to_string()))?;
    let report =
        eval(&program.core, &inputs).map_err(|error| ViewError::Contract(error.to_string()))?;
    match report.exit {
        EvalExit::Value(value) => Ok(value),
        EvalExit::Trap(site) => Err(ViewError::Trap(format!("{:?}", site.kind))),
        EvalExit::OutOfFuel => Err(ViewError::Trap("out of fuel".to_owned())),
    }
}

#[doc = " The evaluator value of a present cell."]
fn value(cell: &Cell) -> Option<Value> {
    match cell {
        Cell::Null => None,
        Cell::Bool(flag) => Some(Value::Bool(*flag)),
        Cell::Int(number) => Some(Value::Int(*number)),
        Cell::Dec(mantissa, scale) => Dec::new(*mantissa, *scale).map(Value::Dec),
        Cell::Text(text) => Some(Value::Text(text.clone())),
    }
}

#[doc = " Cell `index` of an already-downcast `TypedArray`."]
fn cell_typed(column: &str, typed: TypedArray<'_>, index: usize) -> Result<Cell, ViewError> {
    if typed.is_null(index) {
        return Ok(Cell::Null);
    }
    match typed {
        TypedArray::Int64(values) => Ok(Cell::Int(values.value(index))),
        TypedArray::Decimal128(values) => {
            let scale =
                u8::try_from(values.scale()).map_err(|_negative| mismatch(column, "scale"))?;
            Ok(Cell::Dec(values.value(index), scale))
        }
        TypedArray::Utf8(values) => Ok(Cell::Text(values.value(index).to_owned())),
        TypedArray::Utf8View(values) => Ok(Cell::Text(values.value(index).to_owned())),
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

#[doc = " One output row: `row` supplies fields and computed columns (a group's"]
#[doc = " first row, whose keys every member shares), `members` the aggregates."]
fn output(
    view: &ViewIrV2,
    computed: &BTreeMap<usize, Arc<Program>>,
    row: &Row,
    members: &[&Row],
) -> Result<Vec<Cell>, ViewError> {
    let mut out = Vec::with_capacity(view.select.len());
    for (index, column) in view.select.iter().enumerate() {
        let raw = match &column.value {
            ViewValue::Field { path } => row.get(&path.property).cloned().unwrap_or(Cell::Null),
            ViewValue::Computed { .. } => {
                let program = computed
                    .get(&index)
                    .ok_or_else(|| mismatch(&column.name, "an unadmitted program"))?;
                from_value(run(program, row)?)
            }
            ViewValue::Aggregate { fun, path } => {
                let cells = members.iter().filter_map(|member| {
                    path.as_ref()
                        .and_then(|path| member.get(&path.property))
                        .filter(|cell| **cell != Cell::Null)
                });
                aggregate(*fun, members.len(), cells, &column.name)?
            }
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
        Value::None
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => Cell::Null,
    }
}

fn aggregate<'a>(
    fun: AggFn,
    rows: usize,
    cells: impl Iterator<Item = &'a Cell>,
    column: &str,
) -> Result<Cell, ViewError> {
    let overflow = || mismatch(column, "an exact sum past the representable range");
    match fun {
        AggFn::Count => i64::try_from(rows)
            .map(Cell::Int)
            .map_err(|_big| overflow()),
        AggFn::Min => Ok(cells.min().cloned().unwrap_or(Cell::Null)),
        AggFn::Max => Ok(cells.max().cloned().unwrap_or(Cell::Null)),
        AggFn::Sum => {
            let mut total: i128 = 0;
            let mut scale = None;
            for cell in cells {
                let (mantissa, cell_scale) = match cell {
                    Cell::Int(number) => (i128::from(*number), None),
                    Cell::Dec(mantissa, cell_scale) => (*mantissa, Some(*cell_scale)),
                    Cell::Null | Cell::Bool(_) | Cell::Text(_) => {
                        return Err(mismatch(column, "a sum over a non-numeric column"));
                    }
                };
                if scale.is_some() && scale != cell_scale {
                    return Err(mismatch(column, "a sum over mixed scales"));
                }
                scale = cell_scale;
                total = total.checked_add(mantissa).ok_or_else(overflow)?;
            }
            Ok(match scale {
                Some(scale) => Cell::Dec(total, scale),
                None => Cell::Int(i64::try_from(total).map_err(|_big| overflow())?),
            })
        }
    }
}

#[doc = " `cell` as a value of `ty`: a decimal rescaled exactly to the column's"]
#[doc = " scale, and every number inside the declared range."]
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
            Cell::Int(_) | Cell::Null | Cell::Bool(_) | Cell::Text(_) => {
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
        (Cell::Bool(_), CoreType::Bool)
        | (Cell::Text(_), CoreType::Text { .. } | CoreType::Enum { .. } | CoreType::Currency) => {
            true
        }
        (_, _) => false,
    };
    if fits { Ok(cell) } else { Err(refuse(&cell)) }
}

#[doc = " The decimal type of a decimal or quantity column."]
fn decimal_of(ty: &CoreType) -> Option<&norn_ir::v2::ty::DecimalTy> {
    if let CoreType::Decimal(decimal) = ty {
        return Some(decimal);
    }
    if let CoreType::Quantity(quantity) = ty {
        return Some(&quantity.amount);
    }
    None
}

#[doc = " `mantissa` at `from` digits as an exact mantissa at `to` digits."]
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

#[doc = " Sort `rows` by the view's ordering keys, stably."]
fn order(view: &ViewIrV2, rows: &mut [Vec<Cell>]) {
    let columns: BTreeMap<&str, usize> = view
        .select
        .iter()
        .enumerate()
        .map(|(index, column)| (column.name.as_str(), index))
        .collect();
    let keys: Vec<(usize, SortDirection)> = view
        .order_by
        .iter()
        .filter_map(|spec| Some((*columns.get(spec.column.as_str())?, spec.direction)))
        .collect();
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
}

#[doc = " The Arrow batch of `rows`, one typed column per selected column."]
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
            CoreType::Date
            | CoreType::Instant
            | CoreType::Duration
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

    fn text(&self) -> Option<&str> {
        if let Self::Text(text) = self {
            Some(text.as_str())
        } else {
            None
        }
    }
}
