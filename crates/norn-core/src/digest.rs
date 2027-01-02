use norn_canonical::{CanonicalSink, HashProfile, NORN1_DOMAIN_TAG, Sha256Sink};
use norn_ir::Rounding;
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, Op, Param, ReadPath, UnOp,
};
use norn_ir::v2::idx::Idx;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};

const SAFE_EXACT_INT: i64 = 9_007_199_254_740_991;
const MAX_FAST_DEPTH: usize = 32;

pub(crate) fn program_digest(program: &CoreProgram) -> Result<[u8; 32], String> {
    if let Some(digest) = stream_program_digest(program) {
        norn_canonical::counters::bump(norn_canonical::counters::Counter::Hashes);
        return Ok(digest);
    }
    norn_canonical::digest_of(HashProfile::Norn1, program).map_err(|error| error.to_string())
}

fn stream_program_digest(program: &CoreProgram) -> Option<[u8; 32]> {
    if !program.tables.is_empty() {
        return None;
    }
    let mut sink = Sha256Sink::new(Some(NORN1_DOMAIN_TAG));
    sink.push_str("{\"body\":");
    write_block(&program.body, &mut sink, 1)?;
    sink.push_str(",\"params\":[");
    for (idx, param) in program.params.iter().enumerate() {
        if idx > 0 {
            sink.push_char(',');
        }
        write_param(param, &mut sink, 2)?;
    }
    sink.push_str("]}");
    Some(sink.finish())
}

fn is_plain_ascii(text: &str) -> bool {
    text.bytes()
        .all(|b| (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\')
}

fn write_plain_str(text: &str, sink: &mut Sha256Sink) -> Option<()> {
    if !is_plain_ascii(text) {
        return None;
    }
    sink.push_char('"');
    sink.push_str(text);
    sink.push_char('"');
    Some(())
}

const DIGIT_PAIRS: &[u8; 200] = b"00010203040506070809101112131415161718192021222324252627282930313233343536373839404142434445464748495051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899";

#[inline]
fn write_u64(mut value: u64, sink: &mut Sha256Sink) {
    if value < 10 {
        let d = b'0'.saturating_add(u8::try_from(value).unwrap_or(0));
        sink.push_char(char::from(d));
        return;
    }
    if value < 100 {
        let off = usize::try_from(value).unwrap_or(0).saturating_mul(2);
        if let Some(pair) = DIGIT_PAIRS.get(off..off.saturating_add(2))
            && let Ok(text) = std::str::from_utf8(pair)
        {
            sink.push_str(text);
        }
        return;
    }
    let mut buf = [0_u8; 20];
    let mut pos = buf.len();
    while value >= 100 {
        let rem = usize::try_from(value.checked_rem(100).unwrap_or(0))
            .unwrap_or(0)
            .saturating_mul(2);
        value = value.checked_div(100).unwrap_or(0);
        pos = pos.saturating_sub(2);
        if let (Some(dst), Some(src)) = (
            buf.get_mut(pos..pos.saturating_add(2)),
            DIGIT_PAIRS.get(rem..rem.saturating_add(2)),
        ) {
            dst.copy_from_slice(src);
        }
    }
    if value < 10 {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0'.saturating_add(u8::try_from(value).unwrap_or(0));
        }
    } else {
        let rem = usize::try_from(value).unwrap_or(0).saturating_mul(2);
        pos = pos.saturating_sub(2);
        if let (Some(dst), Some(src)) = (
            buf.get_mut(pos..pos.saturating_add(2)),
            DIGIT_PAIRS.get(rem..rem.saturating_add(2)),
        ) {
            dst.copy_from_slice(src);
        }
    }
    if let Some(bytes) = buf.get(pos..)
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        sink.push_str(text);
    }
}

fn write_i64_digits(value: i64, sink: &mut Sha256Sink) {
    if value < 0 {
        sink.push_char('-');
    }
    write_u64(value.unsigned_abs(), sink);
}

fn write_exact_i64(value: i64, sink: &mut Sha256Sink) {
    if (-SAFE_EXACT_INT..=SAFE_EXACT_INT).contains(&value) {
        write_i64_digits(value, sink);
    } else {
        sink.push_char('"');
        write_i64_digits(value, sink);
        sink.push_char('"');
    }
}

fn write_param(param: &Param, sink: &mut Sha256Sink, depth: usize) -> Option<()> {
    if depth > MAX_FAST_DEPTH {
        return None;
    }
    sink.push_str("{\"name\":");
    write_plain_str(&param.name, sink)?;
    sink.push_str(",\"ty\":");
    write_core_type(&param.ty, sink, depth.saturating_add(1))?;
    sink.push_char('}');
    Some(())
}

fn write_block(block: &Block, sink: &mut Sha256Sink, depth: usize) -> Option<()> {
    if depth > MAX_FAST_DEPTH {
        return None;
    }
    sink.push_str("{\"lets\":[");
    let next = depth.saturating_add(1);
    for (idx, binding) in block.lets.iter().enumerate() {
        if idx > 0 {
            sink.push_char(',');
        }
        write_let(binding, sink, next)?;
    }
    sink.push_str("],\"result\":");
    write_u64(u64::from(block.result.raw()), sink);
    sink.push_char('}');
    Some(())
}

fn write_let(binding: &Let, sink: &mut Sha256Sink, depth: usize) -> Option<()> {
    if depth > MAX_FAST_DEPTH {
        return None;
    }
    let next = depth.saturating_add(1);
    sink.push_str("{\"id\":");
    write_u64(u64::from(binding.id.raw()), sink);
    sink.push_str(",\"op\":");
    write_op(&binding.op, sink, next)?;
    sink.push_str(",\"ty\":");
    write_core_type(&binding.ty, sink, next)?;
    sink.push_char('}');
    Some(())
}

fn write_decimal_ty(dec: &DecimalTy, sink: &mut Sha256Sink) -> Option<()> {
    sink.push_str("{\"hi\":");
    write_plain_str(dec.hi.as_str(), sink)?;
    sink.push_str(",\"kind\":\"decimal\",\"lo\":");
    write_plain_str(dec.lo.as_str(), sink)?;
    if let Some(rounding) = dec.rounding {
        sink.push_str(",\"rounding\":\"");
        sink.push_str(rounding_name(rounding));
        sink.push_char('"');
    }
    sink.push_str(",\"scale\":");
    write_u64(u64::from(dec.scale), sink);
    sink.push_char('}');
    Some(())
}

fn write_core_type(ty: &CoreType, sink: &mut Sha256Sink, depth: usize) -> Option<()> {
    if depth > MAX_FAST_DEPTH {
        return None;
    }
    let next = depth.saturating_add(1);
    match ty {
        CoreType::Bool => sink.push_str("{\"kind\":\"bool\"}"),
        CoreType::Int(IntRange { lo, hi }) => {
            sink.push_str("{\"hi\":");
            write_exact_i64(*hi, sink);
            sink.push_str(",\"kind\":\"int\",\"lo\":");
            write_exact_i64(*lo, sink);
            sink.push_char('}');
        }
        CoreType::Decimal(dec) => write_decimal_ty(dec, sink)?,
        CoreType::Currency => sink.push_str("{\"kind\":\"currency\"}"),
        CoreType::Text { max_bytes } => {
            sink.push_str("{\"kind\":\"text\",\"maxBytes\":");
            write_u64(u64::from(*max_bytes), sink);
            sink.push_char('}');
        }
        CoreType::Instant => sink.push_str("{\"kind\":\"instant\"}"),
        CoreType::Date => sink.push_str("{\"kind\":\"date\"}"),
        CoreType::Duration => sink.push_str("{\"kind\":\"duration\"}"),
        CoreType::JsonExt => sink.push_str("{\"kind\":\"json-ext\"}"),
        CoreType::Option { inner } => {
            sink.push_str("{\"inner\":");
            write_core_type(inner, sink, next)?;
            sink.push_str(",\"kind\":\"option\"}");
        }
        CoreType::List { elem, max_len } => {
            sink.push_str("{\"elem\":");
            write_core_type(elem, sink, next)?;
            sink.push_str(",\"kind\":\"list\",\"maxLen\":");
            write_u64(u64::from(*max_len), sink);
            sink.push_char('}');
        }
        CoreType::Quantity(_) | CoreType::Enum { .. } | CoreType::Record { .. } => return None,
    }
    Some(())
}

fn write_literal(lit: &Literal, sink: &mut Sha256Sink) -> Option<()> {
    match lit {
        Literal::Bool(flag) => {
            sink.push_str(if *flag {
                "{\"kind\":\"bool\",\"value\":true}"
            } else {
                "{\"kind\":\"bool\",\"value\":false}"
            });
        }
        Literal::Int(value) => {
            sink.push_str("{\"kind\":\"int\",\"value\":");
            write_exact_i64(*value, sink);
            sink.push_char('}');
        }
        Literal::Decimal(text) => {
            sink.push_str("{\"kind\":\"decimal\",\"value\":");
            write_plain_str(text.as_str(), sink)?;
            sink.push_char('}');
        }
        Literal::Text(text) => {
            sink.push_str("{\"kind\":\"text\",\"value\":");
            write_plain_str(text, sink)?;
            sink.push_char('}');
        }
        Literal::Enum(text) => {
            sink.push_str("{\"kind\":\"enum\",\"value\":");
            write_plain_str(text, sink)?;
            sink.push_char('}');
        }
        Literal::Date(text) => {
            sink.push_str("{\"kind\":\"date\",\"value\":");
            write_plain_str(text, sink)?;
            sink.push_char('}');
        }
        Literal::None => sink.push_str("{\"kind\":\"none\"}"),
    }
    Some(())
}

fn write_read_path(path: &ReadPath, sink: &mut Sha256Sink) -> Option<()> {
    sink.push_str("{\"alias\":");
    write_plain_str(&path.alias, sink)?;
    if !path.hops.is_empty() {
        sink.push_str(",\"hops\":[");
        for (idx, hop) in path.hops.iter().enumerate() {
            if idx > 0 {
                sink.push_char(',');
            }
            write_plain_str(&hop.0, sink)?;
        }
        sink.push_char(']');
    }
    sink.push_str(",\"property\":");
    write_plain_str(&path.property.0, sink)?;
    sink.push_char('}');
    Some(())
}

const fn un_op_name(fun: UnOp) -> &'static str {
    match fun {
        UnOp::Not => "not",
        UnOp::Neg => "neg",
        UnOp::Abs => "abs",
        UnOp::IsSome => "is-some",
        UnOp::Len => "len",
        UnOp::Trim => "trim",
    }
}

const fn bin_op_name(fun: BinOp) -> &'static str {
    match fun {
        BinOp::Add => "add",
        BinOp::Sub => "sub",
        BinOp::Mul => "mul",
        BinOp::TryMul => "try-mul",
        BinOp::NearestQuotients => "nearest-quotients",
        BinOp::Min => "min",
        BinOp::Max => "max",
        BinOp::Eq => "eq",
        BinOp::Ne => "ne",
        BinOp::Lt => "lt",
        BinOp::Le => "le",
        BinOp::Gt => "gt",
        BinOp::Ge => "ge",
        BinOp::And => "and",
        BinOp::Or => "or",
    }
}

const fn rounding_name(rounding: Rounding) -> &'static str {
    match rounding {
        Rounding::Refuse => "refuse",
        Rounding::TowardZero => "toward_zero",
        Rounding::HalfEven => "half_even",
        Rounding::HalfAwayFromZero => "half_away_from_zero",
        Rounding::Floor => "floor",
    }
}

const fn date_mode_name(mode: DateOverflowMode) -> &'static str {
    match mode {
        DateOverflowMode::Clamp => "clamp",
        DateOverflowMode::Reject => "reject",
    }
}

fn write_op(op: &Op, sink: &mut Sha256Sink, depth: usize) -> Option<()> {
    if depth > MAX_FAST_DEPTH {
        return None;
    }
    match op {
        Op::Const { value } => {
            sink.push_str("{\"kind\":\"const\",\"value\":");
            write_literal(value, sink)?;
            sink.push_char('}');
            Some(())
        }
        Op::Param { param } => {
            sink.push_str("{\"kind\":\"param\",\"param\":");
            write_u64(u64::from(param.raw()), sink);
            sink.push_char('}');
            Some(())
        }
        Op::Read { path } => {
            sink.push_str("{\"kind\":\"read\",\"path\":");
            write_read_path(path, sink)?;
            sink.push_char('}');
            Some(())
        }
        Op::Exists { path } => {
            sink.push_str("{\"kind\":\"exists\",\"path\":");
            write_read_path(path, sink)?;
            sink.push_char('}');
            Some(())
        }
        Op::Un { fun, arg } => {
            sink.push_str("{\"arg\":");
            write_u64(u64::from(arg.raw()), sink);
            sink.push_str(",\"fun\":\"");
            sink.push_str(un_op_name(*fun));
            sink.push_str("\",\"kind\":\"un\"}");
            Some(())
        }
        Op::Bin { fun, lhs, rhs } => {
            sink.push_str("{\"fun\":\"");
            sink.push_str(bin_op_name(*fun));
            sink.push_str("\",\"kind\":\"bin\",\"lhs\":");
            write_u64(u64::from(lhs.raw()), sink);
            sink.push_str(",\"rhs\":");
            write_u64(u64::from(rhs.raw()), sink);
            sink.push_char('}');
            Some(())
        }
        Op::Div {
            num,
            den,
            rounding,
            scale,
        } => {
            sink.push_str("{\"den\":");
            write_u64(u64::from(den.raw()), sink);
            sink.push_str(",\"kind\":\"div\",\"num\":");
            write_u64(u64::from(num.raw()), sink);
            sink.push_str(",\"rounding\":\"");
            sink.push_str(rounding_name(*rounding));
            sink.push_str("\",\"scale\":");
            write_u64(u64::from(*scale), sink);
            sink.push_char('}');
            Some(())
        }
        Op::If { .. }
        | Op::Unwrap { .. }
        | Op::DateAddMonths { .. }
        | Op::Fold { .. }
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
        | Op::ListQuery { .. }
        | Op::AgreeBy { .. }
        | Op::Tally { .. }
        | Op::Match { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => write_nested_op(op, sink, depth.saturating_add(1)),
    }
}

fn write_nested_op(op: &Op, sink: &mut Sha256Sink, next: usize) -> Option<()> {
    match op {
        Op::If {
            cond,
            then,
            otherwise,
        } => {
            sink.push_str("{\"cond\":");
            write_u64(u64::from(cond.raw()), sink);
            sink.push_str(",\"kind\":\"if\",\"otherwise\":");
            write_block(otherwise, sink, next)?;
            sink.push_str(",\"then\":");
            write_block(then, sink, next)?;
            sink.push_char('}');
            Some(())
        }
        Op::Unwrap { value } => {
            sink.push_str("{\"kind\":\"unwrap\",\"value\":");
            write_u64(u64::from(value.raw()), sink);
            sink.push_char('}');
            Some(())
        }
        Op::DateAddMonths { date, months, mode } => {
            sink.push_str("{\"date\":");
            write_u64(u64::from(date.raw()), sink);
            sink.push_str(",\"kind\":\"date-add-months\",\"mode\":\"");
            sink.push_str(date_mode_name(*mode));
            sink.push_str("\",\"months\":");
            write_u64(u64::from(months.raw()), sink);
            sink.push_char('}');
            Some(())
        }
        Op::Fold {
            list,
            init,
            acc,
            elem,
            step,
        } => {
            sink.push_str("{\"acc\":");
            write_u64(u64::from(acc.raw()), sink);
            sink.push_str(",\"elem\":");
            write_u64(u64::from(elem.raw()), sink);
            sink.push_str(",\"init\":");
            write_u64(u64::from(init.raw()), sink);
            sink.push_str(",\"kind\":\"fold\",\"list\":");
            write_u64(u64::from(list.raw()), sink);
            sink.push_str(",\"step\":");
            write_block(step, sink, next)?;
            sink.push_char('}');
            Some(())
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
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
        | Op::ListQuery { .. }
        | Op::AgreeBy { .. }
        | Op::Tally { .. }
        | Op::Match { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use norn_canonical::HashProfile;
    use norn_ir::v2::core::{
        BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, Op, Param, ReadPath, UnOp,
    };
    use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
    use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
    use norn_ir::{DecimalLiteral, LinkId, PropertyId, Rounding};
    use norn_testkit::hegel::generators as gs;
    use norn_testkit::hegel::{Hegel, Settings};

    use super::{program_digest, stream_program_digest};

    fn round_of(idx: u8) -> Option<Rounding> {
        match idx.checked_rem(6).unwrap_or(0) {
            0 => None,
            1 => Some(Rounding::Refuse),
            2 => Some(Rounding::TowardZero),
            3 => Some(Rounding::HalfEven),
            4 => Some(Rounding::HalfAwayFromZero),
            _ => Some(Rounding::Floor),
        }
    }

    fn text_sample(idx: u8) -> String {
        match idx.checked_rem(5).unwrap_or(0) {
            0 => "plain_ascii".to_owned(),
            1 => "with \"quotes\" and \\slash".to_owned(),
            2 => "line\nbreak".to_owned(),
            3 => "utf8-\u{00e9}".to_owned(),
            _ => String::new(),
        }
    }

    fn sample_if(seed: u64, cond: ValueId, date: ValueId, months: ValueId) -> Op {
        let mode = if (seed & 2) == 0 {
            DateOverflowMode::Clamp
        } else {
            DateOverflowMode::Reject
        };
        Op::If {
            cond,
            then: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(5),
                    ty: CoreType::Date,
                    op: Op::DateAddMonths { date, months, mode },
                }],
                result: ValueId::from_raw(5),
            },
            otherwise: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(6),
                    ty: CoreType::Bool,
                    op: Op::Un {
                        fun: UnOp::Not,
                        arg: cond,
                    },
                }],
                result: ValueId::from_raw(6),
            },
        }
    }

    fn sample_program(seed: u64, tag: u8, n: i64) -> CoreProgram {
        let mut params = IdxVec::new();
        if params
            .push(Param {
                name: text_sample(tag),
                ty: CoreType::Decimal(Box::new(DecimalTy {
                    scale: 2,
                    lo: DecimalLiteral("-100.00".to_owned()),
                    hi: DecimalLiteral("100.00".to_owned()),
                    rounding: round_of(tag),
                })),
            })
            .is_err()
        {
            unreachable!("push param");
        }
        let hops = if (seed & 1) == 0 {
            Vec::new()
        } else {
            vec![LinkId("parent".to_owned()), LinkId("org".to_owned())]
        };
        let path = ReadPath {
            alias: "row".to_owned(),
            hops,
            property: PropertyId(text_sample(tag.wrapping_add(1))),
        };
        let (v0, v1, v2, v3, v4, v7) = (
            ValueId::from_raw(0),
            ValueId::from_raw(1),
            ValueId::from_raw(2),
            ValueId::from_raw(3),
            ValueId::from_raw(4),
            ValueId::from_raw(7),
        );
        let lets = vec![
            Let {
                id: v0,
                ty: CoreType::Int(IntRange {
                    lo: i64::MIN,
                    hi: n,
                }),
                op: Op::Const {
                    value: Literal::Int(n),
                },
            },
            Let {
                id: v1,
                ty: CoreType::Text { max_bytes: 64 },
                op: Op::Const {
                    value: Literal::Text(text_sample(tag.wrapping_add(2))),
                },
            },
            Let {
                id: v2,
                ty: CoreType::Option {
                    inner: Box::new(CoreType::Date),
                },
                op: Op::Read { path: path.clone() },
            },
            Let {
                id: v3,
                ty: CoreType::Bool,
                op: Op::Exists { path },
            },
            Let {
                id: v4,
                ty: CoreType::List {
                    elem: Box::new(CoreType::Bool),
                    max_len: 4,
                },
                op: sample_if(seed, v3, v2, v0),
            },
            Let {
                id: v7,
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: BinOp::Eq,
                    lhs: v0,
                    rhs: v0,
                },
            },
        ];
        CoreProgram {
            params,
            tables: IdxVec::new(),
            body: Block { lets, result: v7 },
        }
    }

    #[test]
    fn streamed_digest_matches_canonical_reference() {
        Hegel::new(|tc| {
            let seed = tc.draw(gs::integers::<u64>());
            let tag = tc.draw(gs::integers::<u8>());
            let n = tc.draw(gs::integers::<i64>());
            let prog = sample_program(seed, tag, n);
            let Ok(expected) = norn_canonical::digest_of(HashProfile::Norn1, &prog) else {
                unreachable!("canonical digest")
            };
            let Ok(actual) = program_digest(&prog) else {
                unreachable!("program_digest")
            };
            assert_eq!(actual, expected);
            if let Some(streamed) = stream_program_digest(&prog) {
                assert_eq!(streamed, expected);
            }
        })
        .settings(
            Settings::new()
                .test_cases(300)
                .derandomize(true)
                .database(None),
        )
        .run();
    }
}
