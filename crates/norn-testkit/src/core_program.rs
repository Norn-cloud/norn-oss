//! Typed straight-line programs for generated inputs and contract mutations.
use norn_kernel::pack_mbt_support::{
    BinOp, Block, CoreProgram, CoreType, Idx, IdxVec, IntRange, Let, LinkId, Literal, Op,
    PropertyId, ReadPath, RowComparison, TallyMeasure, UnOp, ValueId,
};

/// Allocates each operand before its consumer.
#[derive(Default)]
pub struct Program(Vec<Let>);

impl Program {
    /// Build a program with one result expression.
    #[must_use]
    pub fn build(expression: impl FnOnce(&mut Self) -> ValueId) -> CoreProgram {
        let mut p = Self::default();
        let result = expression(&mut p);
        p.finish(result)
    }

    /// Append one binding to the current block.
    pub fn bind(&mut self, ty: CoreType, op: Op) -> ValueId {
        let id = ValueId::from_raw(u32::try_from(self.0.len()).unwrap_or(u32::MAX));
        self.0.push(Let { id, ty, op });
        id
    }

    /// Read a declared field through zero or more links.
    pub fn read(&mut self, ty: CoreType, alias: &str, hops: &[&str], property: &str) -> ValueId {
        let path = ReadPath {
            alias: alias.to_owned(),
            hops: hops.iter().map(|hop| LinkId((*hop).to_owned())).collect(),
            property: PropertyId(property.to_owned()),
        };
        self.bind(ty, Op::Read { path })
    }

    /// Bind a text literal at its exact byte width.
    pub fn text(&mut self, value: &str) -> ValueId {
        let max_bytes = u32::try_from(value.len()).unwrap_or(u32::MAX);
        self.bind(
            CoreType::Text { max_bytes },
            Op::Const {
                value: Literal::Text(value.to_owned()),
            },
        )
    }

    /// Read a property or link presence flag on the subject.
    pub fn exists(&mut self, name: &str) -> ValueId {
        let path = ReadPath {
            alias: "self".into(),
            hops: vec![],
            property: PropertyId(name.into()),
        };
        self.bind(CoreType::Bool, Op::Exists { path })
    }

    /// Append a typed constant.
    pub fn constant(&mut self, ty: CoreType, value: Literal) -> ValueId {
        self.bind(ty, Op::Const { value })
    }

    /// Append a binary operation to the block.
    pub fn binary(&mut self, ty: CoreType, fun: BinOp, lhs: ValueId, rhs: ValueId) -> ValueId {
        self.bind(ty, Op::Bin { fun, lhs, rhs })
    }

    /// Return the program with the selected output binding.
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
}

/// A signed integer input to a generated law comparison.
#[derive(Clone, Copy)]
pub enum Operand<'a> {
    /// Property read, optionally through a link.
    Field(&'a [&'a str], &'a str),
    /// Size of a bounded collection.
    Count(&'a str),
    /// Integer constant.
    Number(i64),
}
/// Full signed storage range.
pub const INT: CoreType = CoreType::Int(IntRange {
    lo: i64::MIN,
    hi: i64::MAX,
});
impl Program {
    fn collection(&mut self, role: &str, field: Option<&str>, max_len: u32) -> ValueId {
        let members = field.map(|s| (s.to_owned(), INT)).into_iter().collect();
        let elem = Box::new(CoreType::Record { members });
        self.read(CoreType::List { elem, max_len }, "self", &[], role)
    }
    /// Bind an integer operand, projecting only the fields needed.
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
    /// Build a binary comparison over two integer operands.
    #[must_use]
    pub fn compare(left: Operand<'_>, fun: BinOp, right: Operand<'_>) -> CoreProgram {
        Self::build(|p| {
            let (a, b) = (p.integer(left), p.integer(right));
            p.binary(CoreType::Bool, fun, a, b)
        })
    }
    /// Compare a bounded sum exactly, without narrowing intermediate totals.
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
            let op = Op::Tally {
                list,
                filter: None,
                measure,
            };
            p.bind(CoreType::Bool, op)
        })
    }
}
