//! The typed A-normal-form core program a v2 rule or action body lowers to,
//! with its read paths, totality report and read footprint.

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

/// `ruleVersion` of a v2 core-program rule (RuleIR v3).
pub const RULE_IR_V3_VERSION: &str = "3";

/// Maximum Unicode scalar count statically admitted for [`Op::Take`].
pub const MAX_TAKE_SCALARS: u32 = 16_384;

/// Maximum token count statically admitted for [`Op::Tokens`].
pub const MAX_TOKEN_COUNT: u32 = 256;

/// Maximum per-token UTF-8 byte length statically admitted for [`Op::Tokens`].
pub const MAX_TOKEN_BYTES: u32 = 256;

/// Maximum decimal scale statically admitted for [`Op::ScaledBinary`].
pub const MAX_SCALED_SCALE: u8 = 18;

/// Fixed decimal scale of [`Op::SecondsBetween`] results (nanoseconds).
pub const SECONDS_BETWEEN_SCALE: u8 = 9;

/// The only `ruleVersion` literal of a [`RulePayloadV3`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum RuleVersionV3 {
    #[default]
    #[serde(rename = "3")]
    V3,
}

/// A RuleIR v3 payload: named, canonical source of one core program.
///
/// The required structured program is the sole executable representation.
/// Source expressions are lowered before this payload is constructed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RulePayloadV3 {
    pub rule_id: String,
    pub rule_version: RuleVersionV3,
    /// Named, typed inputs in canonical key order.
    pub params: BTreeMap<String, CoreType>,
    pub output: CoreType,
    /// Bounded object reads the body may name through [`ReadPath::alias`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceDeclaration>,
    /// The required canonical structured program, with its match tables.
    pub program: CoreProgram,
    /// The range every integer result must lie in; `norn check` proves it,
    /// refutes it with a replayed counterexample, or refuses it as unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound: Option<DerivationBound>,
    /// Explicit handling of incomplete evidence for write laws. Omission defaults to refusal.
    #[serde(
        default,
        skip_serializing_if = "super::closure::LawPolicy::is_implicit"
    )]
    pub on_unknown: super::closure::LawPolicy,
}

/// An author-declared range of a pure integer derivation's result, tagged by `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DerivationBound {
    /// Every result lies in `lo..=hi`.
    Bounded {
        #[serde(with = "crate::integer_text::exact")]
        #[schemars(with = "crate::integer_text::exact::CoreInteger")]
        lo: i64,
        #[serde(with = "crate::integer_text::exact")]
        #[schemars(with = "crate::integer_text::exact::CoreInteger")]
        hi: i64,
    },
    /// Every result is at least zero.
    NonNegative,
}

impl DerivationBound {
    /// The inclusive interval the bound admits.
    #[must_use]
    pub const fn interval(self) -> (i64, i64) {
        match self {
            Self::Bounded { lo, hi } => (lo, hi),
            Self::NonNegative => (0, i64::MAX),
        }
    }
}

/// The domain separator of an [`ElisionCertificate`] seal.
const ELISION_DOMAIN: &[u8] = b"norn.elision-certificate.v1\0";

/// The integer binding sites of one admitted core program whose declared
/// range check admission proved can never fail, sealed to the program's
/// digest. Runtime checks stay on by default: an evaluator may skip a site
/// only when the certificate verifies against the very program it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElisionCertificate {
    /// Lowercase hex Norn1 digest of the admitted program.
    pub program_digest: String,
    /// The check sites proven elidable.
    pub proven_elidable: BTreeSet<ValueId>,
    /// Lowercase hex seal over `programDigest` and `provenElidable`.
    pub digest: String,
}

impl ElisionCertificate {
    /// Seal `proven_elidable` to the program with Norn1 digest `program`.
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

    /// Whether the seal matches the program digest and sites it carries.
    #[must_use]
    pub fn sealed(&self) -> bool {
        Self::seal_of(&self.program_digest, &self.proven_elidable)
            .is_some_and(|digest| digest == self.digest)
    }

    fn seal_of(program_digest: &str, sites: &BTreeSet<ValueId>) -> Option<String> {
        norn_canonical::domain_hash_hex(ELISION_DOMAIN, &(program_digest, sites)).ok()
    }
}

/// Why a JSON value is not a RuleIR v3 payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleV3DecodeError {
    /// The value does not have the payload's shape.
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
    /// Whether `value` declares `ruleVersion: "3"`, so it must decode as a
    /// v3 payload and never as a v1 or v2 rule root.
    #[must_use]
    pub fn declared(value: &serde_json::Value) -> bool {
        value.get("ruleVersion").and_then(serde_json::Value::as_str) == Some(RULE_IR_V3_VERSION)
    }

    /// Decode a v3 payload with its required typed program. Unknown fields,
    /// including the retired source `body`, are rejected by the wire type.
    ///
    /// # Errors
    /// [`RuleV3DecodeError::Shape`] for a missing program, retired body field,
    /// or malformed payload.
    pub fn decode(value: serde_json::Value) -> Result<Self, RuleV3DecodeError> {
        let rule: Self = serde_json::from_value(value)
            .map_err(|error| RuleV3DecodeError::Shape(error.to_string()))?;
        rule.check_params()?;
        Ok(rule)
    }

    /// The program addresses inputs by dense position, while consumers bind
    /// them by name. Both must use the same canonical parameter sequence.
    ///
    /// # Errors
    /// Returns a shape error for missing, extra, reordered, renamed or
    /// differently typed parameters, including duplicate program names.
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

/// A typed core program: parameters, match tables and one body block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoreProgram {
    pub params: IdxVec<ParamId, Param>,
    #[serde(default, skip_serializing_if = "IdxVec::is_empty")]
    pub tables: IdxVec<TableId, MatchTable>,
    pub body: Block,
}

impl CoreProgram {
    /// Read one field directly from a named input without traversing links.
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

    /// Whether a single snapshot supplies every input, including in dormant
    /// branches. Presence, settings and policy transforms require other hosts.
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
                Op::Fold { step, .. } => allowed(step),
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

    /// Every read or presence-check path named by this program, including
    /// nested conditional, fold and match blocks.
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
                    Op::Fold { step, .. } => visit(step, out),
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

/// A named, typed program input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Param {
    pub name: String,
    pub ty: CoreType,
}

/// A sequence of bindings and the value it yields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Block {
    pub lets: Vec<Let>,
    pub result: ValueId,
}

/// One binding: `id: ty = op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Let {
    pub id: ValueId,
    pub ty: CoreType,
    pub op: Op,
}

/// An exact constant.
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
    /// An ISO 8601 calendar date (`YYYY-MM-DD`).
    Date(String),
    None,
}

/// A unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum UnOp {
    Not,
    Neg,
    Abs,
    IsSome,
    Len,
    /// Strip leading and trailing Unicode whitespace from a text value.
    Trim,
}

/// A binary operator; arithmetic is checked and traps instead of wrapping.
/// `Add` also concatenates two text operands, with the result checked against
/// its declared UTF-8 byte limit and charged in proportion to its bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    /// Exact decimal product, returning None on mantissa overflow.
    TryMul,
    /// All representable nearest quotients at the common decimal scale,
    /// in ascending order. Zero divisor and out-of-range results give [].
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

/// What [`Op::DateAddMonths`] does when the day does not exist in the target month.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DateOverflowMode {
    /// Clamp to the month's last day.
    Clamp,
    /// Trap with [`TrapKind::DateOverflow`].
    Reject,
}

/// Fixed-scale checked arithmetic operator for [`Op::ScaledBinary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ScaledOp {
    Add,
    Subtract,
    Multiply,
    Divide,
}

/// One operation over earlier values, tagged by `kind`.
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
    /// Exact division quantized to `scale` digits by `rounding`.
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
    /// Half-open Allen interval overlap over four instants `[a_start, a_end)` and
    /// `[b_start, b_end)`. Validates `a_start < a_end` and `b_start < b_end`
    /// before checking `a_start < b_end && b_start < a_end`; zero-length or
    /// reversed endpoints on either side trap with [`TrapKind::InvalidInterval`].
    IntervalsOverlap {
        a_start: ValueId,
        a_end: ValueId,
        b_start: ValueId,
        b_end: ValueId,
    },
    /// Whether `text` begins with `prefix`.
    StartsWith {
        text: ValueId,
        prefix: ValueId,
    },
    /// The first `count` Unicode scalar values of `text`, where `count` is
    /// statically bounded by [`MAX_TAKE_SCALARS`].
    Take {
        text: ValueId,
        count: u32,
    },
    /// The maximal runs of ASCII letters and digits in `text`, in order: at
    /// most `max_count` runs, each truncated to its first `max_bytes` bytes,
    /// as a `List<Text>`. Both caps are statically bounded by
    /// [`MAX_TOKEN_COUNT`] and [`MAX_TOKEN_BYTES`]; either at zero yields an
    /// empty list.
    Tokens {
        text: ValueId,
        max_count: u32,
        max_bytes: u32,
    },
    /// Signed calendar-day difference `to - from` between two dates.
    DaysBetween {
        from: ValueId,
        to: ValueId,
    },
    /// Exact signed elapsed seconds `to - from` between two instants, as a
    /// `Decimal` at [`SECONDS_BETWEEN_SCALE`] whose mantissa is the nanosecond
    /// difference; traps with [`TrapKind::Overflow`] when that difference
    /// exceeds the 96-bit decimal mantissa.
    SecondsBetween {
        from: ValueId,
        to: ValueId,
    },
    /// Add signed `days` to `date`, trapping with [`TrapKind::DateOverflow`]
    /// when the result leaves years `0001..=9999`.
    AddDays {
        date: ValueId,
        days: ValueId,
    },
    /// Add signed `seconds` to `instant`, trapping with
    /// [`TrapKind::DateOverflow`] on range overflow.
    AddSeconds {
        instant: ValueId,
        seconds: ValueId,
    },
    /// Resolve offset-free local wall-clock timestamp `local` in IANA timezone
    /// `zone` under DST policy `policy` (`"reject"`, `"earlier"`, or `"later"`)
    /// using the pinned `2025b` IANA timezone database.
    ResolveLocalTimestamp {
        local: ValueId,
        zone: ValueId,
        policy: ValueId,
    },
    /// Concatenate two bounded lists of compatible element type in order.
    /// Traps with [`TrapKind::ListTooLong`] if the combined item count or
    /// canonical JSON byte size exceeds the declared or hard collection limit.
    ListConcat {
        lhs: ValueId,
        rhs: ValueId,
    },
    /// Checked fixed-scale arithmetic (`0..=18` fraction digits) over checked
    /// `i128` intermediates with a 96-bit signed mantissa result at `scale`,
    /// quantized by `rounding`.
    ScaledBinary {
        fun: ScaledOp,
        lhs: ValueId,
        rhs: ValueId,
        scale: u8,
        rounding: Rounding,
    },
    /// Exact aggregate over bounded `list`, restricted to items admitted by
    /// `filter`. Terms are compared at one shared scale without rounding or
    /// intermediate narrowing. [`TallyMeasure::Count`] yields `Int`;
    /// [`TallyMeasure::SumCompare`] yields `Bool`.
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
    /// The first (or every, per the table's hit policy) arm of `table` whose
    /// patterns match `scrutinees`.
    Match {
        table: TableId,
        scrutinees: Vec<ValueId>,
    },
    /// A left fold over a bounded list; `acc` and `elem` are bound in `step`.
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
    /// Construct a closed record from earlier bindings. Keys must exactly
    /// match the declared members. No implicit reads or computed keys.
    Record {
        #[serde(deserialize_with = "super::ty::record_members")]
        fields: BTreeMap<String, ValueId>,
    },
    /// Construct a bounded list in declared order, including repeated values.
    List {
        items: Vec<ValueId>,
    },
    Field {
        record: ValueId,
        field: String,
    },
    /// Lower `value`'s label under the named declassification rule.
    Declassify {
        value: ValueId,
        rule: String,
    },
    /// Raise `value`'s integrity to trusted under the named
    /// `"<boundary>/<justification>"` endorsement rule; the value is unchanged.
    Endorse {
        value: ValueId,
        rule: String,
    },
    /// The reviewed, effective-dated version of setting `key` active on the
    /// date `as_of`, or on the evaluation's own date when `as_of` is absent.
    /// A non-optional binding traps with [`TrapKind::SettingMissing`] when no
    /// version is active.
    ReadSetting {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        as_of: Option<ValueId>,
    },
}

/// Admits an item of a record list when its scalar `field` compares `cmp`
/// against outer scalar `rhs`, exactly at one shared scale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TallyFilter {
    pub field: String,
    pub cmp: RowComparison,
    pub rhs: ValueId,
}

/// What [`Op::Tally`] computes over the admitted items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TallyMeasure {
    /// The admitted item count, as `Int`.
    Count {},
    /// Whether the exact sum of admitted terms compares `cmp` against outer
    /// scalar `rhs`, as `Bool`. Each term is record field `field`, or the item
    /// itself when `field` is absent and the list holds numeric scalars.
    SumCompare {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<String>,
        cmp: RowComparison,
        rhs: ValueId,
    },
}

/// A stored property reached from a slice alias through zero or more link hops.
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

/// Why an operation can fail at run time.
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
    /// An interval has zero length or reversed endpoints (`start >= end`).
    InvalidInterval,
    /// A local wall-clock timestamp is malformed or outside years `0001..=9999`.
    InvalidLocalTimestamp,
    /// An IANA timezone identifier is absent from the pinned `2025b` database.
    InvalidTimezone,
    /// A local wall-clock time falls in a DST spring-forward gap.
    NonexistentLocalTime,
    /// A local wall-clock time falls in a DST fall-back fold under `"reject"`.
    AmbiguousLocalTime,
    ListTooLong,
    TextTooLong,
    /// No version of a read setting is active on the date it is read at.
    SettingMissing,
}

/// One operation that can trap, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrapSite {
    pub at: ValueId,
    pub kind: TrapKind,
}

/// Every reachable trap of a program and a bound on its evaluation steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TotalityReport {
    pub traps: Vec<TrapSite>,
    pub cost_bound: u64,
}

/// Where a read value comes from.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum ReadSource {
    /// The call's own input.
    Input,
    /// Committed state at the snapshot the commit reads.
    Snapshot,
    /// A write of the same commit, read back before it lands.
    Pending,
}

/// The paths one source contributes: values read and presence checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Footprint {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub reads: BTreeSet<ReadPath>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exists: BTreeSet<ReadPath>,
}

/// A program's read footprint, per source.
pub type FootprintMap = BTreeMap<ReadSource, Footprint>;
