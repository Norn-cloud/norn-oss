//! Typed straight-line programs for generated inputs and contract mutations.

use norn_kernel::pack_mbt_support::{
    BinOp, Block, CoreProgram, CoreType, Idx, IdxVec, IntRange, Let, LinkId, Literal, Op,
    PropertyId, ReadPath, RowComparison, TallyMeasure, UnOp, ValueId,
};

/// Full signed storage range.
pub const INT: CoreType = CoreType::Int(IntRange {
    lo: i64::MIN,
    hi: i64::MAX,
});

/// A signed integer input to a generated law comparison.
#[derive(Clone, Copy)]
pub enum Operand<'a> {
    Field(&'a [&'a str], &'a str),
    Count(&'a str),
    Number(i64),
}

/// Allocates each operand before its consumer.
#[derive(Default)]
pub struct Program(Vec<Let>);

impl Program {
    #[must_use]
    pub fn build(expression: impl FnOnce(&mut Self) -> ValueId) -> CoreProgram {
        let mut p = Self::default();
        let result = expression(&mut p);
        p.finish(result)
    }

    pub fn bind(&mut self, ty: CoreType, op: Op) -> ValueId {
        let id = ValueId::from_raw(u32::try_from(self.0.len()).unwrap_or(u32::MAX));
        self.0.push(Let { id, ty, op });
        id
    }

    pub fn read(&mut self, ty: CoreType, alias: &str, hops: &[&str], property: &str) -> ValueId {
        let path = ReadPath {
            alias: alias.to_owned(),
            hops: hops.iter().map(|h| LinkId((*h).to_owned())).collect(),
            property: PropertyId(property.to_owned()),
        };
        self.bind(ty, Op::Read { path })
    }

    pub fn text(&mut self, value: &str) -> ValueId {
        let max_bytes = u32::try_from(value.len()).unwrap_or(u32::MAX);
        self.bind(
            CoreType::Text { max_bytes },
            Op::Const {
                value: Literal::Text(value.to_owned()),
            },
        )
    }

    pub fn exists(&mut self, name: &str) -> ValueId {
        let path = ReadPath {
            alias: "self".into(),
            hops: vec![],
            property: PropertyId(name.into()),
        };
        self.bind(CoreType::Bool, Op::Exists { path })
    }

    pub fn constant(&mut self, ty: CoreType, value: Literal) -> ValueId {
        self.bind(ty, Op::Const { value })
    }

    pub fn binary(&mut self, ty: CoreType, fun: BinOp, lhs: ValueId, rhs: ValueId) -> ValueId {
        self.bind(ty, Op::Bin { fun, lhs, rhs })
    }

    #[must_use]
    pub fn finish(self, result: ValueId) -> CoreProgram {
        CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: self.0,
                result,
            },
        }
    }

    fn collection(&mut self, role: &str, field: Option<&str>, max_len: u32) -> ValueId {
        let members = field.map(|s| (s.to_owned(), INT)).into_iter().collect();
        self.read(
            CoreType::List {
                elem: Box::new(CoreType::Record { members }),
                max_len,
            },
            "self",
            &[],
            role,
        )
    }

    pub fn integer(&mut self, operand: Operand<'_>) -> ValueId {
        match operand {
            Operand::Field(path, name) => self.read(INT, "self", path, name),
            Operand::Number(n) => self.constant(INT, Literal::Int(n)),
            Operand::Count(role) => {
                let arg = self.collection(role, None, 1000);
                self.bind(
                    INT,
                    Op::Un {
                        fun: UnOp::Len,
                        arg,
                    },
                )
            }
        }
    }

    #[must_use]
    pub fn compare(left: Operand<'_>, fun: BinOp, right: Operand<'_>) -> CoreProgram {
        Self::build(|p| {
            let (a, b) = (p.integer(left), p.integer(right));
            p.binary(CoreType::Bool, fun, a, b)
        })
    }

    #[must_use]
    pub fn sum_compare(
        role: &str,
        field: &str,
        max_len: u32,
        cmp: RowComparison,
        right: Operand<'_>,
    ) -> CoreProgram {
        Self::build(|p| {
            let list = p.collection(role, Some(field), max_len);
            let rhs = p.integer(right);
            let measure = TallyMeasure::SumCompare {
                field: Some(field.into()),
                cmp,
                rhs,
            };
            p.bind(
                CoreType::Bool,
                Op::Tally {
                    list,
                    filter: None,
                    measure,
                },
            )
        })
    }
}
