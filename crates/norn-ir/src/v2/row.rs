#![doc = " Pure row operations shared by typed lowering and relational engines."]
#![doc = " Exact numeric literals retain decimal precision without a host VM."]

#[doc = " An arithmetic operator another engine computes exactly."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowArithmetic {
    #[doc = " `+`."]
    Add,
    #[doc = " `-`."]
    Subtract,
    #[doc = " `*`."]
    Multiply,
}

#[doc = " A comparison operator."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum RowComparison {
    #[doc = " `==`."]
    Equal,
    #[doc = " `!=`."]
    NotEqual,
    #[doc = " `<`."]
    Less,
    #[doc = " `<=`."]
    LessOrEqual,
    #[doc = " `>`."]
    Greater,
    #[doc = " `>=`."]
    GreaterOrEqual,
}

#[doc = " One node of the lowerable row-expression subset."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowExpr {
    #[doc = " `null`."]
    Null,
    #[doc = " A Boolean literal."]
    Bool(bool),
    #[doc = " An exact number literal."]
    Number(crate::Decimal),
    #[doc = " A string literal."]
    Text(String),
    #[doc = " `root.<column>`."]
    Column(String),
    #[doc = " `not x`."]
    Not(Box<RowExpr>),
    #[doc = " `-x`."]
    Negate(Box<RowExpr>),
    #[doc = " `x op y`."]
    Arithmetic(RowArithmetic, Box<RowExpr>, Box<RowExpr>),
    #[doc = " `x op y`."]
    Compare(RowComparison, Box<RowExpr>, Box<RowExpr>),
    #[doc = " `x and y`."]
    And(Box<RowExpr>, Box<RowExpr>),
    #[doc = " `x or y`."]
    Or(Box<RowExpr>, Box<RowExpr>),
    #[doc = " `x ?? y`."]
    Coalesce(Box<RowExpr>, Box<RowExpr>),
    #[doc = " `c ? x : y`."]
    Conditional(Box<RowExpr>, Box<RowExpr>, Box<RowExpr>),
}
