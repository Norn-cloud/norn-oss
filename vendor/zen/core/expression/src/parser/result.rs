#![expect(
    clippy::disallowed_types,
    reason = "these maps use BuildNoHashHasher (identity hashing), so iteration order is deterministic"
)]
use crate::parser::{Node, ParserError};
use nohash_hasher::BuildNoHashHasher;
use std::collections::HashMap;

#[derive(Debug)]
pub struct ParserResult<'a> {
    pub root: &'a Node<'a>,
    pub is_complete: bool,
    pub depth_exceeded: bool,
    pub metadata: Option<HashMap<usize, NodeMetadata, BuildNoHashHasher<usize>>>,
}

#[derive(Debug, Clone)]
pub struct NodeMetadata {
    pub span: (u32, u32),
}

impl<'a> ParserResult<'a> {
    pub fn error(&self) -> Result<(), ParserError> {
        if self.depth_exceeded {
            return Err(ParserError::DepthExceeded);
        }

        if !self.is_complete {
            return Err(ParserError::Incomplete);
        }

        match self.root.first_error() {
            None => Ok(()),
            Some(err) => Err(ParserError::NodeError(err.to_string())),
        }
    }
}
