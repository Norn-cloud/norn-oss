use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::idx::{IdxVec, ParamId, TableId, ValueId};
use super::matching::MatchTable;
use super::row::RowComparison;
use super::ty::CoreType;
use crate::Rounding;
use crate::entity_v2::link::LinkId;
use crate::entity_v2::object::PropertyId;
use crate::entity_v2::property::DecimalLiteral;
use crate::rule::SliceDeclaration;

pub const RULE_IR_V3_VERSION: &str = "3";

pub const MAX_TAKE_SCALARS: u32 = 16_384;

pub const MAX_TOKEN_COUNT: u32 = 256;

pub const MAX_TOKEN_BYTES: u32 = 256;

pub const MAX_SCALED_SCALE: u8 = 18;

pub const SECONDS_BETWEEN_SCALE: u8 = 9;

#[doc = " The only `ruleVersion` literal of a [`RulePayloadV3`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum RuleVersionV3 {
    #[default]
    #[serde(rename = "3")]
    V3,
}

#[doc = " A RuleIR v3 payload: named, canonical source of one core program."]
#[doc = ""]
#[doc = " The required structured program is the sole executable representation."]
#[doc = " Source expressions are lowered before this payload is constructed."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RulePayloadV3 {
    pub rule_id: String,
    pub rule_version: RuleVersionV3,
    #[doc = " Named, typed inputs in canonical key order."]
    pub params: BTreeMap<String, CoreType>,
    pub output: CoreType,
    #[doc = " Bounded object reads the body may name through [`ReadPath::alias`]."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceDeclaration>,
    #[doc = " The required canonical structured program, with its match tables."]
    pub program: CoreProgram,
    #[doc = " The range every integer result must lie in; `norn check` proves it,"]
    #[doc = " refutes it with a replayed counterexample, or refuses it as unknown."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound: Option<DerivationBound>,
    #[doc = " Explicit handling of incomplete evidence for write laws. Omission defaults to refusal."]
    #[serde(
        default,
        skip_serializing_if = "super::closure::LawPolicy::is_implicit"
    )]
    pub on_unknown: super::closure::LawPolicy,
}

#[doc = " An author-declared range of a pure integer derivation's result, tagged by `kind`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DerivationBound {
    #[doc = " Every result lies in `lo..=hi`."]
    Bounded {
        #[serde(with = "crate::integer_text::exact")]
        #[schemars(with = "crate::integer_text::exact::CoreInteger")]
        lo: i64,
        #[serde(with = "crate::integer_text::exact")]
        #[schemars(with = "crate::integer_text::exact::CoreInteger")]
        hi: i64,
    },
    #[doc = " Every result is at least zero."]
    NonNegative,
}

impl DerivationBound {
    #[must_use]
    pub const fn interval(self) -> (i64, i64) {
        match self {
            Self::Bounded { lo, hi } => (lo, hi),
            Self::NonNegative => (0, i64::MAX),
        }
    }
}

const ELISION_DOMAIN: &[u8] = b"norn.elision-certificate.v1\0";

#[doc = " The integer binding sites of one admitted core program whose declared"]
#[doc = " range check admission proved can never fail, sealed to the program's"]
#[doc = " digest. Runtime checks stay on by default: an evaluator may skip a site"]
#[doc = " only when the certificate verifies against the very program it runs."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElisionCertificate {
    #[doc = " Lowercase hex Norn1 digest of the admitted program."]
    pub program_digest: String,
    #[doc = " The check sites proven elidable."]
    pub proven_elidable: BTreeSet<ValueId>,
    #[doc = " Lowercase hex seal over `programDigest` and `provenElidable`."]
    pub digest: String,
}

impl ElisionCertificate {
    #[must_use]
    pub fn seal(program: &[u8; 32], proven_elidable: BTreeSet<ValueId>) -> Self {
        let program_digest = norn_canonical::hex::encode(program);
        let digest = Self::seal_of(&program_digest, &proven_elidable).unwrap_or_default();
        Self {
            program_digest,
            proven_elidable,
            digest,
        }
    }

    #[must_use]
    pub fn sealed(&self) -> bool {
        Self::seal_of(&self.program_digest, &self.proven_elidable)
            .is_some_and(|digest| digest == self.digest)
    }

    fn seal_of(program_digest: &str, sites: &BTreeSet<ValueId>) -> Option<String> {
        norn_canonical::domain_hash_hex(ELISION_DOMAIN, &(program_digest, sites)).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleV3DecodeError {
    Shape(String),
}

impl std::fmt::Display for RuleV3DecodeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shape(detail) => write!(formatter, "not a RuleIR v3 payload: {detail}"),
        }
    }
}

impl std::error::Error for RuleV3DecodeError {}

impl RulePayloadV3 {
    #[must_use]
    pub fn declared(value: &serde_json::Value) -> bool {
        value.get("ruleVersion").and_then(serde_json::Value::as_str) == Some(RULE_IR_V3_VERSION)
    }

    pub fn decode(value: serde_json::Value) -> Result<Self, RuleV3DecodeError> {
        let rule: Self = serde_json::from_value(value)
            .map_err(|error| RuleV3DecodeError::Shape(error.to_string()))?;
        rule.check_params()?;
        Ok(rule)
    }

    pub fn check_params(&self) -> Result<(), RuleV3DecodeError> {
        let slots = self.program.params.iter().map(|p| (&p.name, &p.ty));
        if self.params.iter().eq(slots) {
            Ok(())
        } else {
            Err(RuleV3DecodeError::Shape(format!(
                "{}: program.params must match params by name and type in canonical key order",
                self.rule_id
            )))
        }
    }
}

#[doc = " A typed core program: parameters, match tables and one body block."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoreProgram {
    pub params: IdxVec<ParamId, Param>,
    #[serde(default, skip_serializing_if = "IdxVec::is_empty")]
    pub tables: IdxVec<TableId, MatchTable>,
    pub body: Block,
}

impl CoreProgram {
    #[must_use]
    pub fn direct_read(alias: &str, property: &str, ty: CoreType) -> Self {
        use super::idx::Idx;
        let result = ValueId::from_raw(0);
        let path = ReadPath {
            alias: alias.to_owned(),
            hops: Vec::new(),
            property: PropertyId(property.to_owned()),
        };
        Self {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: result,
                    ty,
                    op: Op::Read { path },
                }],
                result,
            },
        }
    }

    #[must_use]
    pub fn is_snapshot_program(&self) -> bool {
        fn allowed(block: &Block) -> bool {
            block.lets.iter().all(|binding| match &binding.op {
                Op::Read { path } => path.alias == "self" && path.hops.is_empty(),
                Op::Exists { .. }
                | Op::ReadSetting { .. }
                | Op::Param { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. } => false,
                Op::If {
                    then, otherwise, ..
                } => allowed(then) && allowed(otherwise),
                Op::Fold { step, .. } | Op::AgreeBy { step, .. } => allowed(step),
                Op::Const { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
                | Op::DateAddMonths { .. }
                | Op::IntervalsOverlap { .. }
                | Op::StartsWith { .. }
                | Op::Take { .. }
                | Op::Tokens { .. }
                | Op::DaysBetween { .. }
                | Op::SecondsBetween { .. }
                | Op::AddDays { .. }
                | Op::AddSeconds { .. }
                | Op::ResolveLocalTimestamp { .. }
                | Op::ListConcat { .. }
                | Op::ScaledBinary { .. }
                | Op::Tally { .. }
                | Op::ListQuery { .. }
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. } => true,
            })
        }
        self.params.is_empty()
            && allowed(&self.body)
            && self.tables.iter().all(|table| {
                table
                    .arms
                    .iter()
                    .all(|arm| arm.guard.as_ref().is_none_or(allowed) && allowed(&arm.body))
            })
    }

    pub fn each_let<'a>(&'a self, visit: &mut impl FnMut(&'a Let)) {
        fn walk<'a>(block: &'a Block, visit: &mut impl FnMut(&'a Let)) {
            for binding in &block.lets {
                visit(binding);
                match &binding.op {
                    Op::If {
                        then, otherwise, ..
                    } => {
                        walk(then, visit);
                        walk(otherwise, visit);
                    }
                    Op::Fold { step, .. } | Op::AgreeBy { step, .. } => walk(step, visit),
                    Op::Const { .. }
                    | Op::Param { .. }
                    | Op::Read { .. }
                    | Op::Exists { .. }
                    | Op::Un { .. }
                    | Op::Bin { .. }
                    | Op::Div { .. }
                    | Op::ScaledBinary { .. }
                    | Op::DateAddMonths { .. }
                    | Op::IntervalsOverlap { .. }
                    | Op::StartsWith { .. }
                    | Op::Take { .. }
                    | Op::Tokens { .. }
                    | Op::DaysBetween { .. }
                    | Op::SecondsBetween { .. }
                    | Op::AddDays { .. }
                    | Op::AddSeconds { .. }
                    | Op::ResolveLocalTimestamp { .. }
                    | Op::Tally { .. }
                    | Op::ListQuery { .. }
                    | Op::Match { .. }
                    | Op::Unwrap { .. }
                    | Op::Record { .. }
                    | Op::List { .. }
                    | Op::ListConcat { .. }
                    | Op::Field { .. }
                    | Op::Declassify { .. }
                    | Op::Endorse { .. }
                    | Op::ReadSetting { .. } => {}
                }
            }
        }
        walk(&self.body, visit);
        for table in self.tables.iter() {
            for arm in table.arms.iter() {
                walk(&arm.body, visit);
                if let Some(guard) = &arm.guard {
                    walk(guard, visit);
                }
            }
        }
    }

    pub fn each_op<'a>(&'a self, visit: &mut impl FnMut(&'a Op)) {
        self.each_let(&mut |binding| visit(&binding.op));
    }

    #[must_use]
    pub fn used_params(&self) -> BTreeSet<&str> {
        let mut used = BTreeSet::new();
        self.each_op(&mut |op| {
            if let Op::Param { param } = op {
                used.extend(self.params.get(*param).map(|param| param.name.as_str()));
            }
        });
        used
    }

    #[must_use]
    pub fn read_paths(&self) -> BTreeSet<ReadPath> {
        fn visit(current: &Block, out: &mut BTreeSet<ReadPath>) {
            for binding in &current.lets {
                match &binding.op {
                    Op::Read { path } | Op::Exists { path } => {
                        out.insert(path.clone());
                    }
                    Op::If {
                        then, otherwise, ..
                    } => {
                        visit(then, out);
                        visit(otherwise, out);
                    }
                    Op::Fold { step, .. } | Op::AgreeBy { step, .. } => visit(step, out),
                    Op::Const { .. }
                    | Op::Param { .. }
                    | Op::Un { .. }
                    | Op::Bin { .. }
                    | Op::Div { .. }
                    | Op::DateAddMonths { .. }
                    | Op::IntervalsOverlap { .. }
                    | Op::StartsWith { .. }
                    | Op::Take { .. }
                    | Op::Tokens { .. }
                    | Op::DaysBetween { .. }
                    | Op::SecondsBetween { .. }
                    | Op::AddDays { .. }
                    | Op::AddSeconds { .. }
                    | Op::ResolveLocalTimestamp { .. }
                    | Op::ListConcat { .. }
                    | Op::ScaledBinary { .. }
                    | Op::Tally { .. }
                    | Op::ListQuery { .. }
                    | Op::Match { .. }
                    | Op::Unwrap { .. }
                    | Op::Record { .. }
                    | Op::List { .. }
                    | Op::Field { .. }
                    | Op::Declassify { .. }
                    | Op::Endorse { .. }
                    | Op::ReadSetting { .. } => {}
                }
            }
        }

        let mut out = BTreeSet::new();
        visit(&self.body, &mut out);
        for table in self.tables.iter() {
            for arm in table.arms.iter() {
                if let Some(guard) = &arm.guard {
                    visit(guard, &mut out);
                }
                visit(&arm.body, &mut out);
            }
        }
        out
    }
}

#[doc = " A named, typed program input."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Param {
    pub name: String,
    pub ty: CoreType,
}

#[doc = " A sequence of bindings and the value it yields."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Block {
    pub lets: Vec<Let>,
    pub result: ValueId,
}

#[doc = " One binding: `id: ty = op`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Let {
    pub id: ValueId,
    pub ty: CoreType,
    pub op: Op,
}

#[doc = " An exact constant."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub enum Literal {
    Bool(bool),
    Int(
        #[serde(with = "crate::integer_text::exact")]
        #[schemars(with = "crate::integer_text::exact::CoreInteger")]
        i64,
    ),
    Decimal(DecimalLiteral),
    Text(String),
    Enum(String),
    #[doc = " An ISO 8601 calendar date (`YYYY-MM-DD`)."]
    Date(String),
    None,
}

#[doc = " A unary operator."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum UnOp {
    Not,
    Neg,
    Abs,
    IsSome,
    Len,
    #[doc = " Strip leading and trailing Unicode whitespace from a text value."]
    Trim,
}

#[doc = " A binary operator; arithmetic is checked and traps instead of wrapping."]
#[doc = " `Add` also concatenates two text operands, with the result checked against"]
#[doc = " its declared UTF-8 byte limit and charged in proportion to its bound."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    #[doc = " Exact decimal product, returning None on mantissa overflow."]
    TryMul,
    #[doc = " All representable nearest quotients at the common decimal scale,"]
    #[doc = " in ascending order. Zero divisor and out-of-range results give []."]
    NearestQuotients,
    Min,
    Max,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[doc = " What [`Op::DateAddMonths`] does when the day does not exist in the target month."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DateOverflowMode {
    #[doc = " Clamp to the month's last day."]
    Clamp,
    #[doc = " Trap with [`TrapKind::DateOverflow`]."]
    Reject,
}

#[doc = " Fixed-scale checked arithmetic operator for [`Op::ScaledBinary`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ScaledOp {
    Add,
    Subtract,
    Multiply,
    Divide,
}

#[doc = " One operation over earlier values, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Op {
    Const {
        value: Literal,
    },
    Param {
        param: ParamId,
    },
    Read {
        path: ReadPath,
    },
    Exists {
        path: ReadPath,
    },
    Un {
        fun: UnOp,
        arg: ValueId,
    },
    Bin {
        fun: BinOp,
        lhs: ValueId,
        rhs: ValueId,
    },
    #[doc = " Exact division quantized to `scale` digits by `rounding`."]
    Div {
        num: ValueId,
        den: ValueId,
        rounding: Rounding,
        scale: u8,
    },
    DateAddMonths {
        date: ValueId,
        months: ValueId,
        mode: DateOverflowMode,
    },
    #[doc = " Half-open Allen interval overlap over four instants `[a_start, a_end)` and"]
    #[doc = " `[b_start, b_end)`. Validates `a_start < a_end` and `b_start < b_end`"]
    #[doc = " before checking `a_start < b_end && b_start < a_end`; zero-length or"]
    #[doc = " reversed endpoints on either side trap with [`TrapKind::InvalidInterval`]."]
    IntervalsOverlap {
        a_start: ValueId,
        a_end: ValueId,
        b_start: ValueId,
        b_end: ValueId,
    },
    #[doc = " Whether `text` begins with `prefix`."]
    StartsWith {
        text: ValueId,
        prefix: ValueId,
    },
    #[doc = " The first `count` Unicode scalar values of `text`, where `count` is"]
    #[doc = " statically bounded by [`MAX_TAKE_SCALARS`]."]
    Take {
        text: ValueId,
        count: u32,
    },
    #[doc = " The maximal runs of ASCII letters and digits in `text`, in order: at"]
    #[doc = " most `max_count` runs, each truncated to its first `max_bytes` bytes,"]
    #[doc = " as a `List<Text>`. Both caps are statically bounded by"]
    #[doc = " [`MAX_TOKEN_COUNT`] and [`MAX_TOKEN_BYTES`]; either at zero yields an"]
    #[doc = " empty list."]
    Tokens {
        text: ValueId,
        max_count: u32,
        max_bytes: u32,
    },
    #[doc = " Signed calendar-day difference `to - from` between two dates."]
    DaysBetween {
        from: ValueId,
        to: ValueId,
    },
    #[doc = " Exact signed elapsed seconds `to - from` between two instants, as a"]
    #[doc = " `Decimal` at [`SECONDS_BETWEEN_SCALE`] whose mantissa is the nanosecond"]
    #[doc = " difference; traps with [`TrapKind::Overflow`] when that difference"]
    #[doc = " exceeds the 96-bit decimal mantissa."]
    SecondsBetween {
        from: ValueId,
        to: ValueId,
    },
    #[doc = " Add signed `days` to `date`, trapping with [`TrapKind::DateOverflow`]"]
    #[doc = " when the result leaves years `0001..=9999`."]
    AddDays {
        date: ValueId,
        days: ValueId,
    },
    #[doc = " Add signed `seconds` to `instant`, trapping with"]
    #[doc = " [`TrapKind::DateOverflow`] on range overflow."]
    AddSeconds {
        instant: ValueId,
        seconds: ValueId,
    },
    #[doc = " Resolve offset-free local wall-clock timestamp `local` in IANA timezone"]
    #[doc = " `zone` under DST policy `policy` (`\"reject\"`, `\"earlier\"`, or `\"later\"`)"]
    #[doc = " using the pinned `2025b` IANA timezone database."]
    ResolveLocalTimestamp {
        local: ValueId,
        zone: ValueId,
        policy: ValueId,
    },
    #[doc = " Concatenate two bounded lists of compatible element type in order."]
    #[doc = " Traps with [`TrapKind::ListTooLong`] if the combined item count or"]
    #[doc = " canonical JSON byte size exceeds the declared or hard collection limit."]
    ListConcat {
        lhs: ValueId,
        rhs: ValueId,
    },
    #[doc = " Checked fixed-scale arithmetic (`0..=18` fraction digits) over checked"]
    #[doc = " `i128` intermediates with a 96-bit signed mantissa result at `scale`,"]
    #[doc = " quantized by `rounding`."]
    ScaledBinary {
        fun: ScaledOp,
        lhs: ValueId,
        rhs: ValueId,
        scale: u8,
        rounding: Rounding,
    },
    ListQuery {
        list: ValueId,
        query: ListQuery,
    },
    AgreeBy {
        list: ValueId,
        fields: Vec<String>,
        elem: ValueId,
        step: Block,
    },
    #[doc = " Exact aggregate over bounded `list`, restricted to items admitted by"]
    #[doc = " `filter`. Terms are compared at one shared scale without rounding or"]
    #[doc = " intermediate narrowing. [`TallyMeasure::Count`] yields `Int`;"]
    #[doc = " [`TallyMeasure::SumCompare`] yields `Bool`."]
    Tally {
        list: ValueId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<TallyFilter>,
        measure: TallyMeasure,
    },
    If {
        cond: ValueId,
        then: Block,
        otherwise: Block,
    },
    #[doc = " The first (or every, per the table's hit policy) arm of `table` whose"]
    #[doc = " patterns match `scrutinees`."]
    Match {
        table: TableId,
        scrutinees: Vec<ValueId>,
    },
    #[doc = " A left fold over a bounded list; `acc` and `elem` are bound in `step`."]
    Fold {
        list: ValueId,
        init: ValueId,
        acc: ValueId,
        elem: ValueId,
        step: Block,
    },
    Unwrap {
        value: ValueId,
    },
    #[doc = " Construct a closed record from earlier bindings. Keys must exactly"]
    #[doc = " match the declared members. No implicit reads or computed keys."]
    Record {
        #[serde(deserialize_with = "super::ty::record_members")]
        fields: BTreeMap<String, ValueId>,
    },
    #[doc = " Construct a bounded list in declared order, including repeated values."]
    List {
        items: Vec<ValueId>,
    },
    Field {
        record: ValueId,
        field: String,
    },
    #[doc = " Lower `value`'s label under the named declassification rule."]
    Declassify {
        value: ValueId,
        rule: String,
    },
    #[doc = " Raise `value`'s integrity to trusted under the named"]
    #[doc = " `\"<boundary>/<justification>\"` endorsement rule; the value is unchanged."]
    Endorse {
        value: ValueId,
        rule: String,
    },
    #[doc = " The reviewed, effective-dated version of setting `key` active on the"]
    #[doc = " date `as_of`, or on the evaluation's own date when `as_of` is absent."]
    #[doc = " A non-optional binding traps with [`TrapKind::SettingMissing`] when no"]
    #[doc = " version is active."]
    ReadSetting {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        as_of: Option<ValueId>,
    },
}

#[doc = " Admits an item of a record list when its scalar `field` compares `cmp`"]
#[doc = " against outer scalar `rhs`, exactly at one shared scale."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TallyFilter {
    pub field: String,
    pub cmp: RowComparison,
    pub rhs: ValueId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ListQuery {
    At { index: ValueId },
    HasKey { key: ValueId },
    Lookup { key: ValueId, select: Vec<String> },
    DistinctCount { fields: Vec<String> },
}

impl ListQuery {
    #[must_use]
    pub const fn operand(&self) -> Option<ValueId> {
        match self {
            Self::At { index } => Some(*index),
            Self::HasKey { key } | Self::Lookup { key, .. } => Some(*key),
            Self::DistinctCount { .. } => None,
        }
    }
}

#[doc = " What [`Op::Tally`] computes over the admitted items."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TallyMeasure {
    #[doc = " The admitted item count, as `Int`."]
    Count {},
    #[doc = " Whether the exact sum of admitted terms compares `cmp` against outer"]
    #[doc = " scalar `rhs`, as `Bool`. Each term is record field `field`, or the item"]
    #[doc = " itself when `field` is absent and the list holds numeric scalars."]
    SumCompare {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<String>,
        cmp: RowComparison,
        rhs: ValueId,
    },
}

#[doc = " A stored property reached from a slice alias through zero or more link hops."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadPath {
    pub alias: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<LinkId>,
    pub property: PropertyId,
}

#[doc = " Why an operation can fail at run time."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum TrapKind {
    Overflow,
    DivByZero,
    UnwrapNone,
    OutOfRange,
    RoundingRequired,
    DateOverflow,
    #[doc = " An interval has zero length or reversed endpoints (`start >= end`)."]
    InvalidInterval,
    #[doc = " A local wall-clock timestamp is malformed or outside years `0001..=9999`."]
    InvalidLocalTimestamp,
    #[doc = " An IANA timezone identifier is absent from the pinned `2025b` database."]
    InvalidTimezone,
    #[doc = " A local wall-clock time falls in a DST spring-forward gap."]
    NonexistentLocalTime,
    #[doc = " A local wall-clock time falls in a DST fall-back fold under `\"reject\"`."]
    AmbiguousLocalTime,
    ListTooLong,
    TextTooLong,
    #[doc = " No version of a read setting is active on the date it is read at."]
    SettingMissing,
}

#[doc = " One operation that can trap, and how."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrapSite {
    pub at: ValueId,
    pub kind: TrapKind,
}

#[doc = " Every reachable trap of a program and a bound on its evaluation steps."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TotalityReport {
    pub traps: Vec<TrapSite>,
    pub cost_bound: u64,
}

#[doc = " Where a read value comes from."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum ReadSource {
    #[doc = " The call's own input."]
    Input,
    #[doc = " Committed state at the snapshot the commit reads."]
    Snapshot,
    #[doc = " A write of the same commit, read back before it lands."]
    Pending,
}

#[doc = " The paths one source contributes: values read and presence checks."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Footprint {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub reads: BTreeSet<ReadPath>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exists: BTreeSet<ReadPath>,
}

pub type FootprintMap = BTreeMap<ReadSource, Footprint>;
