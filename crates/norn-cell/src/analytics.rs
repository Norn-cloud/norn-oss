use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

pub mod backend;
mod lower;
mod predicate;
mod rule_check;
pub mod store_body;

pub use backend::{
    AnalyticalEngine, AnalyticalEngineId, EngineCapabilities, EngineOutcome, ReadSnapshot,
    SnapshotProvenance, StoreBody,
};
pub use lower::table_schema;
pub use rule_check::{RuleCheck, RuleDisposition, RuleExpectation};

macro_rules! camel_dto {
    ($(
        $(#[derive($($extra:path),*)])?
        pub struct $name:ident {
            $(
                $(#[$fmeta:meta])*
                pub $field:ident : $ty:ty
            ),* $(,)?
        }
    )*) => {
        $(
            #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize $(, $($extra),*)?)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            pub struct $name {
                $(
                    $(#[$fmeta])*
                    pub $field: $ty,
                )*
            }
        )*
    };
}

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ColumnarFormat {
    #[default]
    Parquet,
    Vortex,
}

impl ColumnarFormat {
    #[must_use]
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if passes a reference"
    )]
    pub const fn is_parquet(&self) -> bool {
        matches!(self, Self::Parquet)
    }
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parquet => "parquet",
            Self::Vortex => "vortex",
        }
    }
}

impl std::fmt::Display for ColumnarFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[must_use]
pub fn dataset_cache_id_for_format(
    table: &TableSchema,
    data_sha256: &str,
    held_sha256: &str,
    format: ColumnarFormat,
) -> String {
    let key = match format {
        ColumnarFormat::Parquet => format!(
            "{}\n{}\n{data_sha256}\n{held_sha256}",
            table.name, table.pin
        ),
        ColumnarFormat::Vortex => format!(
            "{}\n{}\n{data_sha256}\n{held_sha256}\n{}",
            table.name,
            table.pin,
            format.as_str()
        ),
    };
    format!("l{}", hex(&Sha256::digest(key.as_bytes())))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TenantId(String);

impl TenantId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for TenantId {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(value))
        } else {
            Err("a tenant is 64 lowercase hex digits".to_owned())
        }
    }
}

impl From<TenantId> for String {
    fn from(value: TenantId) -> Self {
        value.0
    }
}

#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(
        String::with_capacity(bytes.len().saturating_mul(2)),
        |mut out, b| {
            let _infallible = write!(out, "{b:02x}");
            out
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum ColumnKind {
    Text,
    Integer,
    Decimal { scale: u32 },
    Boolean,
    Timestamp,
    Date,
    Opaque,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "law", content = "v")]
pub enum PointLaw {
    OneOf(Vec<String>),
    Min(String),
    Max(String),
    MinLength(u64),
    MaxLength(u64),
    Unchecked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Column {
    pub id: String,
    #[serde(flatten)]
    pub kind: ColumnKind,
    pub nullable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub laws: Vec<PointLaw>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t", content = "v")]
pub enum Value {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Instant { text: String, secs: i64, nanos: u32 },
    Json(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum Source {
    Mirror {
        world: String,
        table: String,
        frontier: u64,
        scope: String,
        #[serde(default)]
        excluded: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Dataset {
        table: String,
        load: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t", content = "v")]
pub enum Literal {
    Bool(bool),
    Number(String),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t", content = "v")]
pub enum Test {
    IsNull,
    Equals(Literal),
    Instant { secs: i64, nanos: u32 },
    NeverPresent,
    RefusePresent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grain {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum Dimension {
    Column { column: String },
    Period { column: String, grain: Grain },
}

pub const TIME_LINK_COLUMN: &str = ":link";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t", content = "v")]
pub enum GroupKey {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Period { grain: Grain, day: i64 },
    Tuple(Vec<GroupKey>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileFormat {
    Csv,
    Parquet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "op", content = "args")]
pub enum RowPredicate {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Column(String),
    Not(Box<RowPredicate>),
    Negate(Box<RowPredicate>),
    Add(Box<RowPredicate>, Box<RowPredicate>),
    Subtract(Box<RowPredicate>, Box<RowPredicate>),
    Multiply(Box<RowPredicate>, Box<RowPredicate>),
    Equal(Box<RowPredicate>, Box<RowPredicate>),
    NotEqual(Box<RowPredicate>, Box<RowPredicate>),
    Less(Box<RowPredicate>, Box<RowPredicate>),
    LessOrEqual(Box<RowPredicate>, Box<RowPredicate>),
    Greater(Box<RowPredicate>, Box<RowPredicate>),
    GreaterOrEqual(Box<RowPredicate>, Box<RowPredicate>),
    And(Box<RowPredicate>, Box<RowPredicate>),
    Or(Box<RowPredicate>, Box<RowPredicate>),
    Conditional(Box<RowPredicate>, Box<RowPredicate>, Box<RowPredicate>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredicateKind {
    Null,
    Bool,
    Text,
    Number(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Parquet,
    Vortex,
    Jsonl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageOp {
    Eq,
    Ne,
    In,
    Contains,
    Prefix,
    Lt,
    Lte,
    Gt,
    Gte,
    Between,
    Empty,
    Present,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "t", content = "v")]
pub enum PageOperand {
    Text(String),
    Number(String),
    Bool(bool),
    Instant { secs: i64, nanos: u32 },
}

camel_dto! {
    pub struct TableSchema { pub name: String, pub columns: Vec<Column>, pub pin: String }
    pub struct MirrorRow {
        pub table: String, pub object_type: String, pub id: String, pub version: u64,
        pub commit_seq: u64, pub scope: String, pub values: Option<Vec<Value>>,
        #[serde(default)] pub model: String, pub bad: bool,
    }
    pub struct FrontierRequest {
        pub tenant: TenantId, pub world: String, pub tables: Vec<TableSchema>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub links: Vec<String>,
        pub model_pin: String,
    }
    #[derive(Copy)]
    pub struct FrontierResponse { pub frontier: u64 }
    pub struct SyncRequest {
        pub tenant: TenantId, pub world: String, pub after: u64, pub through: u64,
        pub rows: Vec<MirrorRow>, pub model_pin: String, pub schema_pins: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub links: Vec<LinkEdge>,
    }
    pub struct LinkEdge { pub table: String, pub source: String, pub target: String, pub live: bool, pub commit_seq: u64 }
    pub struct FileSource { pub url: String, pub uri: String, pub sha256: String, pub format: FileFormat }
    pub struct StoredObject { pub uri: String, #[serde(default)] pub url: String }
    pub struct PageKey { pub column: String, pub descending: bool }
    pub struct Filter { pub column: String, pub negate: bool, pub test: Test }
    pub struct Window { pub column: String, pub start: (i64, u32), pub end: (i64, u32) }
    pub struct Operand { pub column: String, pub filters: Vec<Filter> }
    pub struct AsOf { pub column: String, pub periods: Vec<(Option<String>, (i64, u32))> }
    pub struct Lowered {
        pub filters: Vec<Filter>, pub window: Window, pub dimensions: Vec<Dimension>,
        pub operands: Vec<Operand>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub as_of: Option<AsOf>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub time_link: Option<TimeLink>,
    }
    pub struct TimeLink { pub link: String, pub target: String, pub column: String }
    pub struct EvaluateRequest { pub tenant: TenantId, pub source: Source, pub query: Lowered, pub inline_members: u64, pub model_pin: String }
    pub struct MemberRow { pub id: String, pub version: u64, pub amounts: Vec<Option<i64>> }
    pub struct BucketTotals {
        pub group: GroupKey, pub totals: Vec<String>, pub magnitude: Vec<String>,
        pub nulls: Vec<u64>, pub count: u64, pub digest: String, pub members: Option<Vec<MemberRow>>,
    }
    pub struct EvaluateResponse {
        pub population: u64, pub excluded: Vec<String>, pub buckets: Vec<BucketTotals>,
        #[serde(default)] pub unlinked: u64, pub provenance: SnapshotProvenance,
    }
    pub struct MembersRequest {
        pub tenant: TenantId, pub source: Source, pub query: Lowered, pub group: GroupKey,
        pub after: Option<String>, pub limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub model_pin: Option<String>,
    }
    pub struct MembersResponse { pub members: Vec<MemberRow> }
    pub struct LoadRequest {
        pub tenant: TenantId, pub table: TableSchema, pub load: String, pub file: FileSource,
        #[serde(default)] pub headers: BTreeMap<String, String>,
    }
    pub struct LoadResponse { pub load: String, pub rows: u64, pub rejected: u64, pub reasons: BTreeMap<String, u64>, pub bytes: u64, pub millis: u64 }
    #[derive(PartialOrd, Ord)]
    pub struct RowFinding { pub row: u64, pub rule: String, pub label: String, pub holds: bool }
    pub struct ResidueRow { pub row: u64, pub values: BTreeMap<String, Value>, pub rules: Vec<String> }
    pub struct RuleCount { pub label: String, pub rows: u64, pub holds: bool }
    pub struct SettleRequest { pub land: LandRequest, pub through: u64, pub findings: Vec<RowFinding> }
    pub struct LineageRequest { pub tenant: TenantId, pub table: String, pub load: String, pub row: u64 }
    pub struct LineageResponse {
        pub admitted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub refused: Option<String>,
        pub findings: Vec<RowFinding>,
    }
    pub struct LandRequest {
        pub load: LoadRequest, pub pins: crate::dataset_manifest::ManifestPins,
        #[serde(default)] pub landing: String, #[serde(default)] pub attempt: String,
        #[serde(default)] pub checks: Vec<RuleCheck>, pub residue_page: u32,
    }
    pub struct StoreRequest { pub land: LandRequest, pub landed: LandResponse, pub data: StoredObject, pub held: StoredObject }
    pub struct LandedFile { pub sha256: String, pub rows: u64, pub bytes: u64 }
    pub struct ValidRange { pub column: String, pub from: String, pub to: String }
    pub struct LandResponse {
        pub landing: String, pub attempt: String, pub load: LoadResponse,
        pub data: Option<LandedFile>, pub held: Option<LandedFile>, pub valid_time: Vec<ValidRange>,
        pub findings: BTreeMap<String, RuleCount>, pub held_by_rules: u64,
        pub residue_total: u64, pub residue: Vec<ResidueRow>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub stored: Option<String>,
    }
    pub struct ProfileRequest { pub tenant: TenantId, pub source: Source, pub columns: Vec<String>, pub model_pin: String, pub cell_revision: String }
    pub struct OutlierSummary { pub lower: String, pub upper: String, pub count: u64, pub examples: Vec<(String, String)> }
    pub struct ColumnProfile {
        pub column: String, pub count: u64, pub nulls: u64, pub distinct: u64,
        pub ranks: BTreeMap<u64, Value>, pub labels: Option<(String, Vec<(String, u64)>)>,
        pub outliers: Option<OutlierSummary>,
    }
    pub struct ProfileResponse { pub rows: u64, pub quarantined: u64, pub columns: Vec<ColumnProfile>, pub provenance: SnapshotProvenance }
    pub struct PageClause { pub column: String, pub op: PageOp, pub operands: Vec<PageOperand> }
    pub struct PageRequest {
        pub tenant: TenantId, pub source: Source, pub filters: Vec<PageClause>, pub sort: Vec<PageKey>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub ids: Vec<String>,
        pub offset: u64, pub limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub model_pin: Option<String>,
    }
    pub struct PageRow { pub id: String, pub version: u64, pub values: BTreeMap<String, Value> }
    pub struct PageResponse { pub total: u64, pub rows: Vec<PageRow> }
    pub struct ExportRequest {
        pub tenant: TenantId, pub source: Source, pub columns: Vec<String>, pub format: ExportFormat,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub model_pin: Option<String>,
    }
    pub struct EngineRefusal { pub code: String, pub detail: String }
}

#[must_use]
pub fn row_fuel() -> u64 {
    norn_ir::ResourceLimitProfile::norn_limits_v1()
        .decide
        .fuel_units
}
pub const MAX_PREDICATE_SCALE: u32 = 28;
pub const MAX_ENGINE_STEPS: u32 = 64;
pub const MAX_RESIDUE_PAGES: u32 = MAX_ENGINE_STEPS - 2;
pub const RESIDUE_PAGE_ROWS: u32 = 2_000;
pub const RESIDUE_PAGE_BYTES: usize = 4 << 20;
pub const RESIDUE_EXCEEDED: &str = "bulk.residue_exceeded";
pub const PROFILE_QUANTILES: [u32; 5] = [0, 25, 50, 75, 100];
pub const PROFILE_BINS: u64 = 10;
pub const PROFILE_DAY_BINS: usize = 62;
pub const PROFILE_OUTLIER_K: u8 = 3;
pub const PROFILE_OUTLIER_EXAMPLES: u64 = 20;

#[must_use]
pub fn nearest_rank(percent: u32, n: u64) -> u64 {
    u64::from(percent).saturating_mul(n).div_ceil(100).max(1)
}

#[must_use]
pub fn bin_ranks(n: u64) -> Vec<(u64, u64)> {
    (0..PROFILE_BINS)
        .filter_map(|bin| {
            let start = bin.saturating_mul(n) / PROFILE_BINS;
            let end = bin.saturating_add(1).saturating_mul(n) / PROFILE_BINS;
            (end > start).then(|| (start.saturating_add(1), end))
        })
        .collect()
}

#[must_use]
pub fn profile_ranks(n: u64) -> std::collections::BTreeSet<u64> {
    let mut ranks: std::collections::BTreeSet<u64> = PROFILE_QUANTILES
        .iter()
        .map(|p| nearest_rank(*p, n))
        .collect();
    for (first, last) in bin_ranks(n) {
        ranks.insert(first);
        ranks.insert(last);
    }
    ranks
}

#[derive(Clone, Default)]
pub struct MembershipDigest(Sha256);

impl MembershipDigest {
    pub fn push(&mut self, member: &MemberRow) {
        let mut line = format!("{}:{},{}", member.id.len(), member.id, member.version);
        for amount in &member.amounts {
            line.push(',');
            if let Some(n) = amount {
                line.push_str(&n.to_string());
            }
        }
        line.push(';');
        self.0.update(line.as_bytes());
    }
    #[must_use]
    pub fn finish(self) -> String {
        hex(&self.0.finalize())
    }
    #[must_use]
    pub fn of(members: &[MemberRow]) -> String {
        let mut digest = Self::default();
        for member in members {
            digest.push(member);
        }
        digest.finish()
    }
}

#[doc = " The runtime value of a stored analytical value."]
pub fn runtime_value(value: &Value) -> Result<RuntimeValue, norn_ir::RuntimeValueError> {
    Ok(match value {
        Value::Null => RuntimeValue::Null,
        Value::Bool(flag) => RuntimeValue::Bool(*flag),
        Value::Number(text) => RuntimeValue::Number(norn_ir::Decimal::parse(text)?),
        Value::Text(text) | Value::Instant { text, .. } => RuntimeValue::String(text.clone()),
        Value::Json(text) => RuntimeValue::from_json_text(text)?,
    })
}
