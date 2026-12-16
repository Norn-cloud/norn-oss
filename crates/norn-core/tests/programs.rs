#![doc = " Seeded well-typed program generator, Core IR builders, and the typed vectors of"]
#![doc = " `core-vectors.json` (`@name` programs, `$key` case bindings, shorthand ops)."]
use norn_core::{CoreEnv, Dec as CoreDec, Value};
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, Op, Param, ReadPath, ReadSource,
    UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, TableId, ValueId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{DecimalLiteral, LinkId, PropertyId, Rounding};
use serde_json::{Value as Json, from_value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::str::FromStr;
use std::sync::OnceLock;
#[derive(Default)]
pub struct Src(u64);
impl Src {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut s = self.0;
        s = (s ^ (s >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        s = (s ^ (s >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        s ^ (s >> 31)
    }
    pub fn pick(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
    pub fn choose<T: Clone>(&mut self, items: &[T]) -> T {
        items[self.pick(items.len())].clone()
    }
    pub fn flip(&mut self) -> bool {
        self.pick(2) == 0
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Dec,
    OptInt,
    List,
    Date,
}
use BinOp::{Add, And, Eq, Ge, Gt, Le, Lt, Max, Min, Mul, Ne, Or, Sub};
use Kind::{Bool, Date, Dec, Int, List, OptInt};
use Rounding::{Floor, HalfAwayFromZero, HalfEven, Refuse, TowardZero};
const KINDS: [Kind; 6] = [Bool, Int, Dec, OptInt, List, Date];
const ARITH: [BinOp; 5] = [Add, Sub, Mul, Min, Max];
const CMPS: [BinOp; 6] = [Eq, Ne, Lt, Le, Gt, Ge];
const ROUNDINGS: [Rounding; 5] = [Refuse, TowardZero, HalfEven, HalfAwayFromZero, Floor];
const OPT_ROUNDINGS: [Option<Rounding>; 5] = [
    None,
    Some(HalfEven),
    Some(Floor),
    Some(TowardZero),
    Some(HalfAwayFromZero),
];
const WIDE_DEC: &str = "792281625142643375935439503.35";
pub fn list_of(elem: CoreType, max_len: u32) -> CoreType {
    CoreType::List {
        elem: Box::new(elem),
        max_len,
    }
}
pub fn int(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}
pub fn dec(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
    let ty = DecimalTy {
        scale,
        lo: DecimalLiteral(lo.into()),
        hi: DecimalLiteral(hi.into()),
        rounding,
    };
    CoreType::Decimal(Box::new(ty))
}
pub fn opt(inner: CoreType) -> CoreType {
    CoreType::Option {
        inner: Box::new(inner),
    }
}
pub fn path(alias: &str, hops: &[&str], property: &str) -> ReadPath {
    let hops = hops.iter().map(|h| LinkId((*h).into())).collect();
    ReadPath {
        alias: alias.into(),
        hops,
        property: PropertyId(property.into()),
    }
}
pub fn row(property: &str) -> ReadPath {
    path("row", &[], property)
}
pub fn v(id: u32) -> ValueId {
    ValueId::from_raw(id)
}
pub fn un(fun: UnOp, arg: ValueId) -> Op {
    Op::Un { fun, arg }
}
pub fn bin(fun: BinOp, lhs: ValueId, rhs: ValueId) -> Op {
    Op::Bin { fun, lhs, rhs }
}
pub fn ite(cond: ValueId, then: Block, otherwise: Block) -> Op {
    Op::If {
        cond,
        then,
        otherwise,
    }
}
pub fn div_op(num: ValueId, den: ValueId, rounding: Rounding, scale: u8) -> Op {
    Op::Div {
        num,
        den,
        rounding,
        scale,
    }
}
pub fn arm(pat: Pat, guard: Option<Block>, body: Block) -> Arm {
    Arm {
        pats: vec![pat],
        guard,
        body,
    }
}
pub fn env(budget: u64) -> CoreEnv {
    CoreEnv {
        aliases: BTreeMap::from([("row".into(), ReadSource::Snapshot)]),
        budget,
    }
}
fn leaf(item: Let) -> Block {
    Block {
        result: item.id,
        lets: vec![item],
    }
}
#[derive(Default)]
pub struct Gen {
    pub src: Src,
    next: u32,
    pub params: IdxVec<ParamId, Param>,
    tables: IdxVec<TableId, MatchTable>,
    pub reads: BTreeMap<ReadPath, CoreType>,
    pub exists: BTreeSet<ReadPath>,
}
type Scope = Vec<(ValueId, Kind)>;
impl Gen {
    pub fn new(seed: u64) -> Self {
        Self {
            src: Src(seed),
            ..Self::default()
        }
    }
    fn fresh(&mut self) -> ValueId {
        self.next += 1;
        v(self.next - 1)
    }
    fn make(&mut self, ty: CoreType, op: Op) -> Let {
        Let {
            id: self.fresh(),
            ty,
            op,
        }
    }
    fn one(&mut self, ty: CoreType, op: Op) -> Option<Vec<Let>> {
        Some(vec![self.make(ty, op)])
    }
    fn int_ty(&mut self) -> CoreType {
        let (lo, hi) = self
            .src
            .choose(&[(i64::MIN, i64::MAX), (-1000, 1000), (0, 100), (-3, 3)]);
        int(lo, hi)
    }
    fn dec_ty(&mut self) -> CoreType {
        let r = self.src.choose(&OPT_ROUNDINGS);
        if self.src.flip() {
            dec(2, &format!("-{WIDE_DEC}"), WIDE_DEC, r)
        } else {
            dec(2, "-10000.00", "10000.00", r)
        }
    }
    fn ty(&mut self, kind: Kind) -> CoreType {
        match kind {
            Bool => CoreType::Bool,
            Int => self.int_ty(),
            Dec => self.dec_ty(),
            OptInt => opt(self.int_ty()),
            List => list_of(int(-50, 50), self.src.choose(&[1, 3, 4])),
            Date => CoreType::Date,
        }
    }
    pub fn program(&mut self) -> CoreProgram {
        let types = [
            (Int, self.int_ty()),
            (Int, int(-5, 5)),
            (Dec, dec(2, "-1000000.00", "1000000.00", None)),
            (OptInt, opt(int(-20, 20))),
            (List, list_of(int(-50, 50), 4)),
            (Date, CoreType::Date),
            (Bool, CoreType::Bool),
        ];
        let (mut lets, mut scope) = (Vec::new(), Scope::new());
        for (idx, (kind, ty)) in types.into_iter().enumerate() {
            let p = Param {
                name: format!("p{idx}"),
                ty: ty.clone(),
            };
            let param = self.params.push(p).unwrap();
            let item = self.make(ty, Op::Param { param });
            scope.push((item.id, kind));
            lets.push(item);
        }
        let want = self.src.choose(&KINDS);
        let body = self.block(&scope, 3, want);
        lets.extend(body.lets);
        let result = body.result;
        CoreProgram {
            params: self.params.clone(),
            tables: std::mem::take(&mut self.tables),
            body: Block { lets, result },
        }
    }
    fn block(&mut self, outer: &Scope, depth: u8, want: Kind) -> Block {
        let (mut scope, mut lets) = (outer.clone(), Vec::new());
        for _ in 0..self.src.pick(4) {
            let kind = self.src.choose(&KINDS);
            let made = self.binding(&scope, depth, kind);
            scope.push((made.last().unwrap().id, kind));
            lets.extend(made);
        }
        let made = self.binding(&scope, depth, want);
        let result = made.last().unwrap().id;
        lets.extend(made);
        Block { lets, result }
    }
    fn var(&mut self, scope: &Scope, kind: Kind) -> Option<ValueId> {
        let found: Vec<_> = scope
            .iter()
            .filter_map(|&(id, k)| (k == kind).then_some(id))
            .collect();
        (!found.is_empty()).then(|| self.src.choose(&found))
    }
    fn konst(&mut self, kind: Kind) -> Let {
        const INTS: [i64; 9] = [0, 1, -1, 2, 7, -100, 1000, i64::MAX, i64::MIN];
        const DECS: [&str; 5] = ["0", "12.5", "-3.25", "0.01", "9999.99"];
        const DATES: [&str; 4] = ["2024-01-31", "2023-01-31", "2024-02-29", "9999-12-31"];
        let ty = self.ty(kind);
        let value = match kind {
            Bool => Literal::Bool(self.src.flip()),
            Int => Literal::Int(self.src.choose(&INTS)),
            Dec => Literal::Decimal(DecimalLiteral(self.src.choose(&DECS).into())),
            OptInt => Literal::None,
            List => return self.read(kind),
            Date => Literal::Date(self.src.choose(&DATES).into()),
        };
        self.make(ty, Op::Const { value })
    }
    fn read(&mut self, kind: Kind) -> Let {
        let (path, ty) = match kind {
            OptInt => (path("row", &["owner"], "credit"), opt(int(-100, 100))),
            List => (row("lines"), list_of(int(-50, 50), 3)),
            Bool | Int | Dec | Date if self.src.flip() => (row("qty"), int(-1000, 1000)),
            Bool | Int | Dec | Date => (path("ghost", &["a", "b"], "x"), int(0, 9)),
        };
        self.reads.insert(path.clone(), ty.clone());
        self.make(ty, Op::Read { path })
    }
    fn binding(&mut self, scope: &Scope, depth: u8, kind: Kind) -> Vec<Let> {
        let choice = self.src.pick(8);
        let made = match kind {
            Int => self.int_binding(scope, depth, choice),
            Bool => self.bool_binding(scope, choice),
            Dec => self.dec_binding(scope, choice),
            OptInt | List if choice <= 1 => Some(vec![self.read(kind)]),
            OptInt if choice <= 3 && depth > 0 => self.branch(scope, depth, kind),
            List if choice <= 2 && depth > 0 => self.branch(scope, depth, kind),
            OptInt | List => None,
            Date => self.date_binding(scope, choice),
        };
        made.unwrap_or_else(|| vec![self.konst(kind)])
    }
    fn int_binding(&mut self, scope: &Scope, depth: u8, choice: usize) -> Option<Vec<Let>> {
        let ty = self.int_ty();
        let (lhs, rhs) = (self.var(scope, Int)?, self.var(scope, Int)?);
        let op = match choice {
            0 => un(self.src.choose(&[UnOp::Neg, UnOp::Abs]), lhs),
            1 | 2 => bin(self.src.choose(&ARITH), lhs, rhs),
            3 => return Some(self.guarded_div(lhs, rhs, ty)),
            4 if depth > 0 => return self.matching(scope, depth, lhs, ty),
            5 if depth > 0 => return self.fold(scope, depth, ty),
            6 => Op::Unwrap {
                value: self.var(scope, OptInt)?,
            },
            7 => un(UnOp::Len, self.var(scope, List)?),
            _ if depth > 0 => return self.branch(scope, depth, Int),
            _ => return Some(vec![self.read(Int)]),
        };
        self.one(ty, op)
    }
    fn guarded_div(&mut self, num: ValueId, den: ValueId, ty: CoreType) -> Vec<Let> {
        let div = div_op(num, den, self.src.choose(&ROUNDINGS), 0);
        if self.src.flip() {
            return vec![self.make(ty, div)];
        }
        let zero_op = || Op::Const {
            value: Literal::Int(0),
        };
        let zero = self.make(int(0, 0), zero_op());
        let cmp = self.src.choose(&[Ne, Gt, Lt]);
        let cond = self.make(CoreType::Bool, bin(cmp, den, zero.id));
        let then = leaf(self.make(ty.clone(), div));
        let other = leaf(self.make(ty.clone(), zero_op()));
        let guarded = self.make(ty, ite(cond.id, then, other));
        vec![zero, cond, guarded]
    }
    fn matching(&mut self, scope: &Scope, depth: u8, x: ValueId, ty: CoreType) -> Option<Vec<Let>> {
        let mut arms = IdxVec::new();
        let ranges = [(-5, 0), (1, 1), (2, 100), (i64::MIN, -6), (101, i64::MAX)];
        for _ in 0..=self.src.pick(3) {
            let (lo, hi) = self.src.choose(&ranges);
            let guard = (self.src.pick(4) == 0).then(|| self.block(scope, depth - 1, Bool));
            let body = self.block(scope, depth - 1, Int);
            arms.push(arm(Pat::IntRange(IntRange { lo, hi }), guard, body))
                .ok()?;
        }
        if self.src.flip() {
            let body = self.block(scope, depth - 1, Int);
            arms.push(arm(Pat::Wild, None, body)).ok()?;
        }
        let collect = self.src.pick(3) == 0;
        let hit_policy = if collect {
            HitPolicyV3::Collect
        } else {
            HitPolicyV3::First
        };
        let wide = int(i64::MIN, i64::MAX);
        let tbl = MatchTable {
            hit_policy,
            columns: vec![wide.clone()],
            arms,
        };
        let table = self.tables.push(tbl).ok()?;
        let op = Op::Match {
            table,
            scrutinees: vec![x],
        };
        if collect {
            let max_len = self.src.choose(&[1, 5]);
            let list = self.make(list_of(wide, max_len), op);
            let len = self.make(ty, un(UnOp::Len, list.id));
            return Some(vec![list, len]);
        }
        self.one(ty, op)
    }
    fn fold(&mut self, scope: &Scope, depth: u8, ty: CoreType) -> Option<Vec<Let>> {
        let (list, init) = (self.var(scope, List)?, self.var(scope, Int)?);
        let (acc, elem) = (self.fresh(), self.fresh());
        let mut inner = scope.clone();
        inner.extend([(acc, Int), (elem, Int)]);
        let mut step = self.block(&inner, depth - 1, Bool);
        let fun = self.src.choose(&[Add, Mul, Max]);
        let sum = self.make(int(i64::MIN, i64::MAX), bin(fun, acc, elem));
        step.result = sum.id;
        step.lets.push(sum);
        self.one(
            ty,
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            },
        )
    }
    fn branch(&mut self, scope: &Scope, depth: u8, kind: Kind) -> Option<Vec<Let>> {
        let cond = self.var(scope, Bool)?;
        let (then, other) = (
            self.block(scope, depth - 1, kind),
            self.block(scope, depth - 1, kind),
        );
        let ty = self.ty(kind);
        self.one(ty, ite(cond, then, other))
    }
    fn bool_binding(&mut self, scope: &Scope, choice: usize) -> Option<Vec<Let>> {
        let op = match choice {
            0 | 1 => {
                let kind = self.src.choose(&[Int, Dec, Date]);
                let (lhs, rhs) = (self.var(scope, kind)?, self.var(scope, kind)?);
                bin(self.src.choose(&CMPS), lhs, rhs)
            }
            2 => {
                let (lhs, rhs) = (self.var(scope, Bool)?, self.var(scope, Bool)?);
                bin(self.src.choose(&[And, Or]), lhs, rhs)
            }
            3 => un(UnOp::Not, self.var(scope, Bool)?),
            4 => un(UnOp::IsSome, self.var(scope, OptInt)?),
            5 => {
                let target = path("row", &["owner"], "flag");
                self.exists.insert(target.clone());
                Op::Exists { path: target }
            }
            _ => return None,
        };
        self.one(CoreType::Bool, op)
    }
    fn dec_binding(&mut self, scope: &Scope, choice: usize) -> Option<Vec<Let>> {
        let (ty, lhs) = (self.dec_ty(), self.var(scope, Dec)?);
        let rhs_kind = self.src.choose(&[Dec, Int]);
        let rhs = self.var(scope, rhs_kind)?;
        let op = match choice {
            0..=2 => bin(self.src.choose(&ARITH), lhs, rhs),
            3 | 4 => {
                let rounding = self.src.choose(&[Refuse, HalfEven, Floor]);
                div_op(lhs, rhs, rounding, self.src.choose(&[0, 2, 4]))
            }
            5 => un(self.src.choose(&[UnOp::Neg, UnOp::Abs]), lhs),
            _ => return None,
        };
        self.one(ty, op)
    }
    fn date_binding(&mut self, scope: &Scope, choice: usize) -> Option<Vec<Let>> {
        let mode = self
            .src
            .choose(&[DateOverflowMode::Clamp, DateOverflowMode::Reject]);
        let op = match choice {
            0..=3 => Op::DateAddMonths {
                date: self.var(scope, Date)?,
                months: self.var(scope, Int)?,
                mode,
            },
            4 => {
                let (lhs, rhs) = (self.var(scope, Date)?, self.var(scope, Date)?);
                bin(self.src.choose(&[Min, Max]), lhs, rhs)
            }
            _ => return None,
        };
        self.one(CoreType::Date, op)
    }
}
fn pick_i128(src: &mut Src, lo: i128, hi: i128, with_zero: bool) -> i128 {
    match src.pick(if with_zero { 4 } else { 3 }) {
        0 => lo,
        1 => hi,
        2 if with_zero => 0_i128.clamp(lo, hi),
        _ => lo + (u128::from(src.next()) % (hi - lo + 1) as u128) as i128,
    }
}
#[doc = " A value of `ty`, biased to its bounds."]
pub fn value_of(src: &mut Src, ty: &CoreType) -> Value {
    match ty {
        CoreType::Bool => Value::Bool(src.flip()),
        CoreType::Int(r) => {
            let picked = pick_i128(src, i128::from(r.lo), i128::from(r.hi), true);
            Value::Int(i64::try_from(picked).unwrap())
        }
        CoreType::Decimal(d) => {
            let lo = CoreDec::parse(d.lo.as_str()).unwrap().mantissa();
            let hi = CoreDec::parse(d.hi.as_str()).unwrap().mantissa();
            Value::Dec(CoreDec::new(pick_i128(src, lo, hi, false), d.scale).unwrap())
        }
        CoreType::Option { inner } if src.flip() => Value::None,
        CoreType::Option { inner } => Value::Some(Box::new(value_of(src, inner))),
        CoreType::List { elem, max_len } => {
            let len = src.pick(*max_len as usize + 1);
            Value::List((0..len).map(|_| value_of(src, elem)).collect())
        }
        CoreType::Date => {
            let text = src.choose(&["2024-01-31", "2023-03-31", "0001-01-01", "9999-12-31"]);
            Value::Date(norn_core::Date::parse(text).unwrap())
        }
        other => panic!("no generator for {other:?}"),
    }
}
const CORE_VECTORS: &str = include_str!("../../../fixtures/v2_conformance/core-vectors.json");
pub fn root() -> &'static Json {
    static ROOT: OnceLock<Json> = OnceLock::new();
    ROOT.get_or_init(|| serde_json::from_str(CORE_VECTORS).unwrap())
}
pub fn rows(raw: &Json) -> &[Json] {
    raw.as_array().unwrap()
}
pub fn text(raw: &Json) -> &str {
    raw.as_str().unwrap()
}
#[doc = " A JSON number, or a decimal string for values past `f64`/`i64` precision."]
pub fn number<T: FromStr>(raw: &Json) -> T
where
    T::Err: Debug,
{
    let digits = raw.as_str().map_or_else(|| raw.to_string(), str::to_owned);
    digits.parse().unwrap()
}
#[doc = " A decimal string, or a `[mantissa, scale]` pair."]
pub fn dec_of(raw: &Json) -> CoreDec {
    raw.as_str().map_or_else(
        || CoreDec::new(number(&raw[0]), number(&raw[1])).unwrap(),
        |digits| CoreDec::parse(digits).unwrap(),
    )
}
fn expand(raw: &Json, bind: &Json) -> Json {
    if let Some(key) = raw.as_str().and_then(|s| s.strip_prefix('$')) {
        assert!(bind.get(key).is_some(), "unbound ${key}");
        return expand(&bind[key], bind);
    }
    if let Some(name) = raw.as_str().and_then(|s| s.strip_prefix('@')) {
        return expand(&root()["programs"][name], bind);
    }
    match raw {
        Json::Array(items) => items.iter().map(|item| expand(item, bind)).collect(),
        Json::Object(map) => map
            .iter()
            .map(|(k, item)| (k.clone(), expand(item, bind)))
            .collect(),
        other => other.clone(),
    }
}
pub fn program(raw: &Json, bind: &Json) -> CoreProgram {
    let prog = expand(raw, bind);
    if prog.get("body").is_some() {
        return from_value(prog).unwrap();
    }
    let types = rows(&prog["params"]);
    let mut params = Vec::new();
    let mut lets = Vec::new();
    for (idx, ty) in types.iter().enumerate() {
        params.push(json!({"name": format!("p{idx}"), "ty": ty}));
        lets.push(json!({"id": idx, "ty": ty, "op": {"kind": "param", "param": idx}}));
    }
    lets.push(json!({"id": types.len(), "ty": prog["ty"], "op": prog["op"]}));
    let body = json!({"lets": lets, "result": types.len()});
    from_value(json!({"params": params, "body": body})).unwrap()
}
