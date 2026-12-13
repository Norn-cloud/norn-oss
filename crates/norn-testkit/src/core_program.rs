//! Typed straight-line programs for generated inputs and contract mutations.
use norn_kernel::pack_mbt_support::{
    BinOp, Block, CoreProgram, CoreType, Idx, IdxVec, Let, LinkId, Literal, Op, PropertyId,
    ReadPath, ValueId,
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
