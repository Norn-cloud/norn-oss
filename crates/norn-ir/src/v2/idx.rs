//! Dense, program-local `u32` ids and a checked id-indexed vector.
//!
//! Ids index one in-memory program only. They never appear in canonical
//! artifact bytes or receipts, which keep names.

use std::fmt;
use std::marker::PhantomData;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A dense id: a `u32` position in one [`IdxVec`].
pub trait Idx: Copy + Ord {
    /// The id at position `raw`.
    fn from_raw(raw: u32) -> Self;
    /// This id's position.
    fn raw(self) -> u32;
}

macro_rules! dense_ids {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[derive(
                Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize,
                Deserialize, JsonSchema,
            )]
            #[serde(transparent)]
            pub struct $name(u32);

            impl Idx for $name {
                fn from_raw(raw: u32) -> Self {
                    Self(raw)
                }

                fn raw(self) -> u32 {
                    self.0
                }
            }
        )+
    };
}

dense_ids! {
    /// A let-bound value of a core program.
    ValueId,
    /// A parameter of a core program.
    ParamId,
    /// An arm of one match table.
    ArmId,
    /// A match table of a core program.
    TableId,
    /// A node of a rule or law dependency DAG.
    DagNodeId,
}

/// [`IdxVec::push`] would need an id past `u32::MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdxOverflow;

impl fmt::Display for IdxOverflow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("dense id space exhausted")
    }
}

impl std::error::Error for IdxOverflow {}

/// A vector addressed by one id type. Reads are checked: there is no `Index`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct IdxVec<I, T> {
    items: Vec<T>,
    #[serde(skip)]
    ids: PhantomData<fn(I) -> I>,
}

impl<I: Idx, T> IdxVec<I, T> {
    /// An empty vector.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            items: Vec::new(),
            ids: PhantomData,
        }
    }

    /// The element at `id`, if any.
    #[must_use]
    pub fn get(&self, id: I) -> Option<&T> {
        usize::try_from(id.raw())
            .ok()
            .and_then(|position| self.items.get(position))
    }

    /// Append `value` and return its id.
    ///
    /// # Errors
    ///
    /// [`IdxOverflow`] when the next position does not fit a `u32`.
    pub fn push(&mut self, value: T) -> Result<I, IdxOverflow> {
        let raw = u32::try_from(self.items.len()).map_err(|_error| IdxOverflow)?;
        self.items.push(value);
        Ok(I::from_raw(raw))
    }

    /// The number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether there are no elements.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The elements in id order.
    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    /// Mutate elements in id order without changing their positions.
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> {
        self.items.iter_mut()
    }
}

impl<I: Idx, T> Default for IdxVec<I, T> {
    fn default() -> Self {
        Self::new()
    }
}
