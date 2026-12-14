//! Pure row operations shared by typed lowering and relational engines.
//! Exact numeric literals retain decimal precision without a host VM.

/// An arithmetic operator another engine computes exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowArithmetic {
    /// `+`.
    Add,
    /// `-`.
    Subtract,
    /// `*`.
    Multiply,
}

/// A comparison operator.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum RowComparison {
    /// `==`.
    Equal,
    /// `!=`.
    NotEqual,
    /// `<`.
    Less,
    /// `<=`.
    LessOrEqual,
    /// `>`.
    Greater,
    /// `>=`.
    GreaterOrEqual,
}

/// One node of the lowerable row-expression subset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowExpr {
    /// `null`.
    Null,
    /// A Boolean literal.
    Bool(bool),
    /// An exact number literal.
    Number(crate::Decimal),
    /// A string literal.
    Text(String),
    /// `root.<column>`.
    Column(String),
    /// `not x`.
    Not(Box<RowExpr>),
    /// `-x`.
    Negate(Box<RowExpr>),
    /// `x op y`.
    Arithmetic(RowArithmetic, Box<RowExpr>, Box<RowExpr>),
    /// `x op y`.
    Compare(RowComparison, Box<RowExpr>, Box<RowExpr>),
    /// `x and y`.
    And(Box<RowExpr>, Box<RowExpr>),
    /// `x or y`.
    Or(Box<RowExpr>, Box<RowExpr>),
    /// `x ?? y`.
    Coalesce(Box<RowExpr>, Box<RowExpr>),
    /// `c ? x : y`.
    Conditional(Box<RowExpr>, Box<RowExpr>, Box<RowExpr>),
}
