#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowArithmetic {
    Add,
    Subtract,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowExpr {
    Null,
    Bool(bool),
    Number(crate::Decimal),
    Text(String),
    Column(String),
    Not(Box<RowExpr>),
    Negate(Box<RowExpr>),
    Arithmetic(RowArithmetic, Box<RowExpr>, Box<RowExpr>),
    Compare(RowComparison, Box<RowExpr>, Box<RowExpr>),
    And(Box<RowExpr>, Box<RowExpr>),
    Or(Box<RowExpr>, Box<RowExpr>),
    Coalesce(Box<RowExpr>, Box<RowExpr>),
    Conditional(Box<RowExpr>, Box<RowExpr>, Box<RowExpr>),
}
