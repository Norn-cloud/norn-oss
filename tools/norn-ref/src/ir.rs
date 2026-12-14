use serde::Deserialize;
use serde_json::Value as Json;

use crate::decimal::Rounding;
use crate::value::Ty;

pub(crate) const MAX_TAKE_SCALARS: u32 = 16_384;
pub(crate) const MAX_SCALED_SCALE: u8 = 18;
pub(crate) const MAX_TOKENS_CAP: u32 = 256;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Program {
    pub params: Vec<Param>,
    #[serde(default)]
    pub tables: Vec<Table>,
    pub body: Block,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Param {
    pub name: String,
    pub ty: Ty,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Table {
    #[serde(rename = "hitPolicy")]
    pub policy: Policy,
    pub columns: Vec<Ty>,
    pub arms: Vec<Arm>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Policy {
    Unique,
    First,
    Collect,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Arm {
    pub pats: Vec<Pattern>,
    pub guard: Option<Block>,
    pub body: Block,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum Pattern {
    Wild,
    Bool {
        value: bool,
    },
    IntRange {
        #[serde(deserialize_with = "crate::value::core_integer")]
        lo: i64,
        #[serde(deserialize_with = "crate::value::core_integer")]
        hi: i64,
    },
    DecInterval {
        scale: u8,
        lo: String,
        hi: String,
    },
    EnumIn {
        values: Vec<String>,
    },
    TextIn {
        values: Vec<String>,
    },
    None,
    Some {
        inner: Box<Self>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Path {
    pub alias: String,
    #[serde(default)]
    pub hops: Vec<String>,
    pub property: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Block {
    pub lets: Vec<Binding>,
    pub result: u32,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Binding {
    pub id: u32,
    pub ty: Ty,
    pub op: Op,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub(crate) enum Literal {
    Bool(bool),
    Int(#[serde(deserialize_with = "crate::value::core_integer")] i64),
    Decimal(String),
    Enum(String),
    Text(String),
    Date(String),
    None,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Op {
    Const {
        value: Literal,
    },
    Param {
        param: usize,
    },
    Read {
        path: Path,
    },
    Exists {
        path: Path,
    },
    Un {
        fun: String,
        arg: u32,
    },
    Bin {
        fun: String,
        lhs: u32,
        rhs: u32,
    },
    Div {
        num: u32,
        den: u32,
        rounding: Rounding,
        scale: u8,
    },
    DateAddMonths {
        date: u32,
        months: u32,
        mode: DateMode,
    },
    IntervalsOverlap {
        a_start: u32,
        a_end: u32,
        b_start: u32,
        b_end: u32,
    },
    StartsWith {
        text: u32,
        prefix: u32,
    },
    Take {
        text: u32,
        count: u32,
    },
    Tokens {
        text: u32,
        max_count: u32,
        max_bytes: u32,
    },
    DaysBetween {
        from: u32,
        to: u32,
    },
    SecondsBetween {
        from: u32,
        to: u32,
    },
    AddDays {
        date: u32,
        days: u32,
    },
    AddSeconds {
        instant: u32,
        seconds: u32,
    },
    ResolveLocalTimestamp {
        local: u32,
        zone: u32,
        policy: u32,
    },
    If {
        cond: u32,
        then: Block,
        otherwise: Block,
    },
    Match {
        table: usize,
        scrutinees: Vec<u32>,
    },
    Fold {
        list: u32,
        init: u32,
        acc: u32,
        elem: u32,
        step: Block,
    },
    Unwrap {
        value: u32,
    },
    Record {
        fields: std::collections::BTreeMap<String, u32>,
    },
    List {
        items: Vec<u32>,
    },
    ListConcat {
        lhs: u32,
        rhs: u32,
    },
    ScaledBinary {
        fun: ScaledOp,
        lhs: u32,
        rhs: u32,
        scale: u8,
        rounding: Rounding,
    },
    Field {
        record: u32,
        field: String,
    },
    Declassify {
        value: u32,
        rule: String,
    },
    Endorse {
        value: u32,
        rule: String,
    },
    ReadSetting {
        key: String,
        as_of: Option<u32>,
    },
    Tally {
        list: u32,
        #[serde(default)]
        filter: Option<TallyFilter>,
        measure: TallyMeasure,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum RowComparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TallyFilter {
    pub field: String,
    pub cmp: RowComparison,
    pub rhs: u32,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum TallyMeasure {
    Count {},
    SumCompare {
        #[serde(default)]
        field: Option<String>,
        cmp: RowComparison,
        rhs: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ScaledOp {
    Add,
    Subtract,
    Multiply,
    Divide,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DateMode {
    Clamp,
    Reject,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Setting {
    pub key: String,
    pub effective_from: String,
    pub effective_to: Option<String>,
    #[serde(rename = "type")]
    pub ty: Ty,
    pub value: Json,
}
