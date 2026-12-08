//! A seeded generator of well-typed core programs and their inputs, covering
//! every operation: branches that narrow divisors and options, match tables,
//! folds, optional reads and link hops through declared and undeclared aliases.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::Value;
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, Op, Param, ReadPath, UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, TableId, ValueId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{DecimalLiteral, LinkId, PropertyId, Rounding};

pub struct Src(u64);

impl Src {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn pick(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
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

const KINDS: [Kind; 6] = [
    Kind::Bool,
    Kind::Int,
    Kind::Dec,
    Kind::OptInt,
    Kind::List,
    Kind::Date,
];

pub fn int(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

pub fn dec(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
    CoreType::Decimal(Box::new(DecimalTy {
        scale,
        lo: DecimalLiteral(lo.into()),
        hi: DecimalLiteral(hi.into()),
        rounding,
    }))
}

pub fn opt(inner: CoreType) -> CoreType {
    CoreType::Option {
        inner: Box::new(inner),
    }
}

pub fn path(alias: &str, hops: &[&str], property: &str) -> ReadPath {
    ReadPath {
        alias: alias.into(),
        hops: hops.iter().map(|hop| LinkId((*hop).into())).collect(),
        property: PropertyId(property.into()),
    }
}

pub fn bind(id: u32, ty: CoreType, op: Op) -> Let {
    Let {
        id: ValueId::from_raw(id),
        ty,
        op,
    }
}

pub fn v(id: u32) -> ValueId {
    ValueId::from_raw(id)
}

const WIDE_DEC: &str = "792281625142643375935439503.35";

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
            src: Src::new(seed),
            next: 0,
            params: IdxVec::new(),
            tables: IdxVec::new(),
            reads: BTreeMap::new(),
            exists: BTreeSet::new(),
        }
    }

    fn fresh(&mut self) -> ValueId {
        self.next += 1;
        ValueId::from_raw(self.next - 1)
    }

    fn int_ty(&mut self) -> CoreType {
        self.src.choose(&[
            int(i64::MIN, i64::MAX),
            int(-1000, 1000),
            int(0, 100),
            int(-3, 3),
        ])
    }

    fn dec_ty(&mut self) -> CoreType {
        let rounding = self.src.choose(&[
            None,
            Some(Rounding::HalfEven),
            Some(Rounding::Floor),
            Some(Rounding::TowardZero),
            Some(Rounding::HalfAwayFromZero),
        ]);
        if self.src.flip() {
            dec(2, &format!("-{WIDE_DEC}"), WIDE_DEC, rounding)
        } else {
            dec(2, "-10000.00", "10000.00", rounding)
        }
    }

    fn list_ty(&mut self) -> CoreType {
        CoreType::List {
            elem: Box::new(int(-50, 50)),
            max_len: self.src.choose(&[1, 3, 4]),
        }
    }

    fn ty(&mut self, kind: Kind) -> CoreType {
        match kind {
            Kind::Bool => CoreType::Bool,
            Kind::Int => self.int_ty(),
            Kind::Dec => self.dec_ty(),
            Kind::OptInt => opt(self.int_ty()),
            Kind::List => self.list_ty(),
            Kind::Date => CoreType::Date,
        }
    }

    pub fn program(&mut self) -> CoreProgram {
        let types = [
            (Kind::Int, self.int_ty()),
            (Kind::Int, int(-5, 5)),
            (Kind::Dec, dec(2, "-1000000.00", "1000000.00", None)),
            (Kind::OptInt, opt(int(-20, 20))),
            (
                Kind::List,
                CoreType::List {
                    elem: Box::new(int(-50, 50)),
                    max_len: 4,
                },
            ),
            (Kind::Date, CoreType::Date),
            (Kind::Bool, CoreType::Bool),
        ];
        let mut lets = Vec::new();
        let mut scope = Scope::new();
        for (index, (kind, ty)) in types.into_iter().enumerate() {
            let param = self
                .params
                .push(Param {
                    name: format!("p{index}"),
                    ty: ty.clone(),
                })
                .unwrap();
            let id = self.fresh();
            lets.push(Let {
                id,
                ty,
                op: Op::Param { param },
            });
            scope.push((id, kind));
        }
        let want = self.src.choose(&KINDS);
        let body = self.block(&scope, 3, want);
        lets.extend(body.lets);
        CoreProgram {
            params: self.params.clone(),
            tables: std::mem::take(&mut self.tables),
            body: Block {
                lets,
                result: body.result,
            },
        }
    }

    fn block(&mut self, outer: &Scope, depth: u8, want: Kind) -> Block {
        let mut scope = outer.clone();
        let mut lets = Vec::new();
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
        let found: Vec<ValueId> = scope
            .iter()
            .filter(|(_, k)| *k == kind)
            .map(|(id, _)| *id)
            .collect();
        (!found.is_empty()).then(|| self.src.choose(&found))
    }

    fn konst(&mut self, kind: Kind) -> Let {
        let id = self.fresh();
        let ty = self.ty(kind);
        let value = match kind {
            Kind::Bool => Literal::Bool(self.src.flip()),
            Kind::Int => {
                Literal::Int(
                    self.src
                        .choose(&[0, 1, -1, 2, 7, -100, 1000, i64::MAX, i64::MIN]),
                )
            }
            Kind::Dec => Literal::Decimal(DecimalLiteral(
                self.src
                    .choose(&["0", "12.5", "-3.25", "0.01", "9999.99"])
                    .into(),
            )),
            Kind::OptInt => Literal::None,
            Kind::List => {
                return self.read(kind);
            }
            Kind::Date => Literal::Date(
                self.src
                    .choose(&["2024-01-31", "2023-01-31", "2024-02-29", "9999-12-31"])
                    .into(),
            ),
        };
        Let {
            id,
            ty,
            op: Op::Const { value },
        }
    }

    fn read(&mut self, kind: Kind) -> Let {
        let id = self.fresh();
        let (path, ty) = match kind {
            Kind::OptInt => (path("row", &["owner"], "credit"), opt(int(-100, 100))),
            Kind::List => (
                path("row", &[], "lines"),
                CoreType::List {
                    elem: Box::new(int(-50, 50)),
                    max_len: 3,
                },
            ),
            Kind::Bool | Kind::Int | Kind::Dec | Kind::Date if self.src.flip() => {
                (path("row", &[], "qty"), int(-1000, 1000))
            }
            Kind::Bool | Kind::Int | Kind::Dec | Kind::Date => {
                (path("ghost", &["a", "b"], "x"), int(0, 9))
            }
        };
        self.reads.insert(path.clone(), ty.clone());
        Let {
            id,
            ty,
            op: Op::Read { path },
        }
    }

    fn binding(&mut self, scope: &Scope, depth: u8, kind: Kind) -> Vec<Let> {
        let choice = self.src.pick(8);
        let made = match kind {
            Kind::Int => self.int_binding(scope, depth, choice),
            Kind::Bool => self.bool_binding(scope, choice),
            Kind::Dec => self.dec_binding(scope, choice),
            Kind::OptInt => self.opt_binding(scope, depth, choice),
            Kind::List => self.list_binding(scope, depth, choice),
            Kind::Date => self.date_binding(scope, choice),
        };
        made.unwrap_or_else(|| vec![self.konst(kind)])
    }

    fn int_binding(&mut self, scope: &Scope, depth: u8, choice: usize) -> Option<Vec<Let>> {
        let ty = self.int_ty();
        let x = self.var(scope, Kind::Int)?;
        let y = self.var(scope, Kind::Int)?;
        let op = match choice {
            0 => Op::Un {
                fun: self.src.choose(&[UnOp::Neg, UnOp::Abs]),
                arg: x,
            },
            1 | 2 => Op::Bin {
                fun: self
                    .src
                    .choose(&[BinOp::Add, BinOp::Sub, BinOp::Mul, BinOp::Min, BinOp::Max]),
                lhs: x,
                rhs: y,
            },
            3 => return Some(self.guarded_div(x, y, ty)),
            4 if depth > 0 => return self.matching(scope, depth, x, ty),
            5 if depth > 0 => return self.fold(scope, depth, ty),
            6 => Op::Unwrap {
                value: self.var(scope, Kind::OptInt)?,
            },
            7 => Op::Un {
                fun: UnOp::Len,
                arg: self.var(scope, Kind::List)?,
            },
            _ if depth > 0 => return self.branch(scope, depth, Kind::Int),
            _ => return Some(vec![self.read(Kind::Int)]),
        };
        Some(vec![Let {
            id: self.fresh(),
            ty,
            op,
        }])
    }

    fn guarded_div(&mut self, num: ValueId, den: ValueId, ty: CoreType) -> Vec<Let> {
        let rounding = self.src.choose(&[
            Rounding::Refuse,
            Rounding::TowardZero,
            Rounding::HalfEven,
            Rounding::HalfAwayFromZero,
            Rounding::Floor,
        ]);
        let div = Op::Div {
            num,
            den,
            rounding,
            scale: 0,
        };
        if self.src.flip() {
            return vec![Let {
                id: self.fresh(),
                ty,
                op: div,
            }];
        }
        let zero = self.fresh();
        let cond = self.fresh();
        let (inner, fallback, out) = (self.fresh(), self.fresh(), self.fresh());
        vec![
            Let {
                id: zero,
                ty: int(0, 0),
                op: Op::Const {
                    value: Literal::Int(0),
                },
            },
            Let {
                id: cond,
                ty: CoreType::Bool,
                op: Op::Bin {
                    fun: self.src.choose(&[BinOp::Ne, BinOp::Gt, BinOp::Lt]),
                    lhs: den,
                    rhs: zero,
                },
            },
            Let {
                id: out,
                ty: ty.clone(),
                op: Op::If {
                    cond,
                    then: Block {
                        lets: vec![Let {
                            id: inner,
                            ty: ty.clone(),
                            op: div,
                        }],
                        result: inner,
                    },
                    otherwise: Block {
                        lets: vec![Let {
                            id: fallback,
                            ty,
                            op: Op::Const {
                                value: Literal::Int(0),
                            },
                        }],
                        result: fallback,
                    },
                },
            },
        ]
    }

    fn matching(&mut self, scope: &Scope, depth: u8, x: ValueId, ty: CoreType) -> Option<Vec<Let>> {
        let mut arms = IdxVec::new();
        let ranges = [(-5, 0), (1, 1), (2, 100), (i64::MIN, -6), (101, i64::MAX)];
        for _ in 0..=self.src.pick(3) {
            let (lo, hi) = self.src.choose(&ranges);
            let guard = (self.src.pick(4) == 0).then(|| self.block(scope, depth - 1, Kind::Bool));
            let body = self.block(scope, depth - 1, Kind::Int);
            arms.push(Arm {
                pats: vec![Pat::IntRange(IntRange { lo, hi })],
                guard,
                body,
            })
            .ok()?;
        }
        if self.src.flip() {
            let body = self.block(scope, depth - 1, Kind::Int);
            arms.push(Arm {
                pats: vec![Pat::Wild],
                guard: None,
                body,
            })
            .ok()?;
        }
        let collect = self.src.pick(3) == 0;
        let table = self
            .tables
            .push(MatchTable {
                hit_policy: if collect {
                    HitPolicyV3::Collect
                } else {
                    HitPolicyV3::First
                },
                columns: vec![int(i64::MIN, i64::MAX)],
                arms,
            })
            .ok()?;
        let op = Op::Match {
            table,
            scrutinees: vec![x],
        };
        if collect {
            let list = self.fresh();
            let len = self.fresh();
            return Some(vec![
                Let {
                    id: list,
                    ty: CoreType::List {
                        elem: Box::new(int(i64::MIN, i64::MAX)),
                        max_len: self.src.choose(&[1, 5]),
                    },
                    op,
                },
                Let {
                    id: len,
                    ty,
                    op: Op::Un {
                        fun: UnOp::Len,
                        arg: list,
                    },
                },
            ]);
        }
        Some(vec![Let {
            id: self.fresh(),
            ty,
            op,
        }])
    }

    fn fold(&mut self, scope: &Scope, depth: u8, ty: CoreType) -> Option<Vec<Let>> {
        let list = self.var(scope, Kind::List)?;
        let init = self.var(scope, Kind::Int)?;
        let (acc, elem) = (self.fresh(), self.fresh());
        let mut inner = scope.clone();
        inner.push((acc, Kind::Int));
        inner.push((elem, Kind::Int));
        let mut step = self.block(&inner, depth - 1, Kind::Bool);
        let sum = self.fresh();
        step.lets.push(Let {
            id: sum,
            ty: int(i64::MIN, i64::MAX),
            op: Op::Bin {
                fun: self.src.choose(&[BinOp::Add, BinOp::Mul, BinOp::Max]),
                lhs: acc,
                rhs: elem,
            },
        });
        step.result = sum;
        Some(vec![Let {
            id: self.fresh(),
            ty,
            op: Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            },
        }])
    }

    fn branch(&mut self, scope: &Scope, depth: u8, kind: Kind) -> Option<Vec<Let>> {
        let cond = self.var(scope, Kind::Bool)?;
        let then = self.block(scope, depth - 1, kind);
        let otherwise = self.block(scope, depth - 1, kind);
        Some(vec![Let {
            id: self.fresh(),
            ty: self.ty(kind),
            op: Op::If {
                cond,
                then,
                otherwise,
            },
        }])
    }

    fn bool_binding(&mut self, scope: &Scope, choice: usize) -> Option<Vec<Let>> {
        let op = match choice {
            0 | 1 => {
                let kind = self.src.choose(&[Kind::Int, Kind::Dec, Kind::Date]);
                Op::Bin {
                    fun: self.src.choose(&[
                        BinOp::Eq,
                        BinOp::Ne,
                        BinOp::Lt,
                        BinOp::Le,
                        BinOp::Gt,
                        BinOp::Ge,
                    ]),
                    lhs: self.var(scope, kind)?,
                    rhs: self.var(scope, kind)?,
                }
            }
            2 => Op::Bin {
                fun: self.src.choose(&[BinOp::And, BinOp::Or]),
                lhs: self.var(scope, Kind::Bool)?,
                rhs: self.var(scope, Kind::Bool)?,
            },
            3 => Op::Un {
                fun: UnOp::Not,
                arg: self.var(scope, Kind::Bool)?,
            },
            4 => Op::Un {
                fun: UnOp::IsSome,
                arg: self.var(scope, Kind::OptInt)?,
            },
            5 => {
                let path = path("row", &["owner"], "flag");
                self.exists.insert(path.clone());
                Op::Exists { path }
            }
            _ => return None,
        };
        Some(vec![Let {
            id: self.fresh(),
            ty: CoreType::Bool,
            op,
        }])
    }

    fn dec_binding(&mut self, scope: &Scope, choice: usize) -> Option<Vec<Let>> {
        let ty = self.dec_ty();
        let x = self.var(scope, Kind::Dec)?;
        let other = self.src.choose(&[Kind::Dec, Kind::Int]);
        let y = self.var(scope, other)?;
        let op = match choice {
            0..=2 => Op::Bin {
                fun: self
                    .src
                    .choose(&[BinOp::Add, BinOp::Sub, BinOp::Mul, BinOp::Min, BinOp::Max]),
                lhs: x,
                rhs: y,
            },
            3 | 4 => Op::Div {
                num: x,
                den: y,
                rounding: self
                    .src
                    .choose(&[Rounding::Refuse, Rounding::HalfEven, Rounding::Floor]),
                scale: self.src.choose(&[0, 2, 4]),
            },
            5 => Op::Un {
                fun: self.src.choose(&[UnOp::Neg, UnOp::Abs]),
                arg: x,
            },
            _ => return None,
        };
        Some(vec![Let {
            id: self.fresh(),
            ty,
            op,
        }])
    }

    fn opt_binding(&mut self, scope: &Scope, depth: u8, choice: usize) -> Option<Vec<Let>> {
        match choice {
            0 | 1 => Some(vec![self.read(Kind::OptInt)]),
            2 | 3 if depth > 0 => self.branch(scope, depth, Kind::OptInt),
            _ => None,
        }
    }

    fn list_binding(&mut self, scope: &Scope, depth: u8, choice: usize) -> Option<Vec<Let>> {
        match choice {
            0 | 1 => Some(vec![self.read(Kind::List)]),
            2 if depth > 0 => self.branch(scope, depth, Kind::List),
            _ => None,
        }
    }

    fn date_binding(&mut self, scope: &Scope, choice: usize) -> Option<Vec<Let>> {
        let mode = self
            .src
            .choose(&[DateOverflowMode::Clamp, DateOverflowMode::Reject]);
        let op = match choice {
            0..=3 => Op::DateAddMonths {
                date: self.var(scope, Kind::Date)?,
                months: self.var(scope, Kind::Int)?,
                mode,
            },
            4 => Op::Bin {
                fun: self.src.choose(&[BinOp::Min, BinOp::Max]),
                lhs: self.var(scope, Kind::Date)?,
                rhs: self.var(scope, Kind::Date)?,
            },
            _ => return None,
        };
        Some(vec![Let {
            id: self.fresh(),
            ty: CoreType::Date,
            op,
        }])
    }
}

/// A value of `ty`, biased to its bounds.
pub fn value_of(src: &mut Src, ty: &CoreType) -> Value {
    match ty {
        CoreType::Bool => Value::Bool(src.flip()),
        CoreType::Int(range) => {
            let span = (i128::from(range.hi) - i128::from(range.lo) + 1) as u128;
            let pick = match src.pick(4) {
                0 => i128::from(range.lo),
                1 => i128::from(range.hi),
                2 => 0_i128.clamp(i128::from(range.lo), i128::from(range.hi)),
                _ => i128::from(range.lo) + (u128::from(src.next()) % span) as i128,
            };
            Value::Int(i64::try_from(pick).unwrap())
        }
        CoreType::Decimal(dec) => {
            let lo = norn_core::Dec::parse(dec.lo.as_str()).unwrap().mantissa();
            let hi = norn_core::Dec::parse(dec.hi.as_str()).unwrap().mantissa();
            let m = match src.pick(3) {
                0 => lo,
                1 => hi,
                _ => lo + (u128::from(src.next()) % ((hi - lo + 1) as u128)) as i128,
            };
            Value::Dec(norn_core::Dec::new(m, dec.scale).unwrap())
        }
        CoreType::Option { inner } => {
            if src.flip() {
                Value::None
            } else {
                Value::Some(Box::new(value_of(src, inner)))
            }
        }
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
