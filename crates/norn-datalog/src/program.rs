#![doc = " Surface Datalog AST, stratification, safety checks, and fail-closed budgets."]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[doc = " A concrete constant value in surface Datalog facts, rules, and queries."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SurfaceValue {
    Integer(i64),
    String(#[serde(with = "arc_str_serde")] Arc<str>),
}

mod arc_str_serde {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        value: &Arc<str>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(value.as_ref())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<str>, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(Arc::from(text))
    }
}

impl SurfaceValue {
    #[must_use]
    pub const fn integer(value: i64) -> Self {
        Self::Integer(value)
    }

    #[must_use]
    pub fn string(value: impl Into<Arc<str>>) -> Self {
        Self::String(value.into())
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text.as_ref()),
            Self::Integer(_) => None,
        }
    }

    #[must_use]
    pub const fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            Self::String(_) => None,
        }
    }
}

impl From<i64> for SurfaceValue {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<i32> for SurfaceValue {
    fn from(value: i32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<String> for SurfaceValue {
    fn from(value: String) -> Self {
        Self::String(Arc::from(value))
    }
}

impl From<&str> for SurfaceValue {
    fn from(value: &str) -> Self {
        Self::String(Arc::from(value))
    }
}

impl From<Arc<str>> for SurfaceValue {
    fn from(value: Arc<str>) -> Self {
        Self::String(value)
    }
}

impl fmt::Display for SurfaceValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer(value) => write!(f, "{value}"),
            Self::String(value) => write!(f, "\"{value}\""),
        }
    }
}

#[doc = " Binary integer arithmetic operator inside parenthesized terms."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
}

impl ArithOp {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
        }
    }
}

#[doc = " One term in an atom, comparison, or expression."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SurfaceTerm {
    Var(String),
    Const(SurfaceValue),
    Wildcard,
    Binary {
        op: ArithOp,
        left: Box<Self>,
        right: Box<Self>,
    },
}

impl SurfaceTerm {
    pub fn variable(name: impl Into<String>) -> SurfaceResult<Self> {
        let name = name.into();
        if name.is_empty() {
            return Err(SurfaceError::InvalidProgram {
                message: "variable name cannot be empty".to_owned(),
            });
        }
        Ok(Self::Var(name))
    }

    #[must_use]
    pub const fn constant(value: SurfaceValue) -> Self {
        Self::Const(value)
    }

    #[must_use]
    pub const fn wildcard() -> Self {
        Self::Wildcard
    }

    #[must_use]
    pub fn binary(op: ArithOp, left: Self, right: Self) -> Self {
        Self::Binary {
            op,
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    #[must_use]
    pub const fn is_const(&self) -> bool {
        matches!(self, Self::Const(_))
    }

    #[must_use]
    pub fn var_name(&self) -> Option<&str> {
        match self {
            Self::Var(name) => Some(name.as_str()),
            Self::Const(_) | Self::Wildcard | Self::Binary { .. } => None,
        }
    }

    #[must_use]
    pub const fn const_value(&self) -> Option<&SurfaceValue> {
        match self {
            Self::Const(value) => Some(value),
            Self::Var(_) | Self::Wildcard | Self::Binary { .. } => None,
        }
    }

    pub fn collect_vars<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Self::Var(name) => out.push(name.as_str()),
            Self::Const(_) | Self::Wildcard => {}
            Self::Binary { left, right, .. } => {
                left.collect_vars(out);
                right.collect_vars(out);
            }
        }
    }

    #[must_use]
    pub fn variables(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.collect_vars(&mut out);
        out
    }
}

impl fmt::Display for SurfaceTerm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Var(name) => f.write_str(name),
            Self::Const(value) => write!(f, "{value}"),
            Self::Wildcard => f.write_str("_"),
            Self::Binary { op, left, right } => write!(f, "({left} {} {right})", op.as_str()),
        }
    }
}

#[doc = " A predicate applied to a sequence of terms."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SurfaceAtom {
    pub predicate: String,
    pub args: Vec<SurfaceTerm>,
}

impl SurfaceAtom {
    pub fn new(predicate: impl Into<String>, args: Vec<SurfaceTerm>) -> SurfaceResult<Self> {
        let predicate = predicate.into();
        if predicate.is_empty() {
            return Err(SurfaceError::EmptyPredicate);
        }
        Ok(Self { predicate, args })
    }

    #[must_use]
    pub fn is_ground(&self) -> bool {
        self.args.iter().all(SurfaceTerm::is_const)
    }

    #[must_use]
    pub fn variables(&self) -> Vec<&str> {
        let mut out = Vec::new();
        for arg in &self.args {
            arg.collect_vars(&mut out);
        }
        out
    }
}

impl fmt::Display for SurfaceAtom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(", self.predicate)?;
        for (index, arg) in self.args.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{arg}")?;
        }
        f.write_str(")")
    }
}

#[doc = " Comparison operator in a rule or query body."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CompareOp {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
        }
    }
}

#[doc = " One clause in a rule or query body."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Clause {
    Atom(SurfaceAtom),
    Negated(SurfaceAtom),
    Compare {
        op: CompareOp,
        left: SurfaceTerm,
        right: SurfaceTerm,
    },
    Builtin {
        name: String,
        args: Vec<SurfaceTerm>,
    },
}

impl Clause {
    #[must_use]
    pub const fn atom(atom: SurfaceAtom) -> Self {
        Self::Atom(atom)
    }

    #[must_use]
    pub const fn negated(atom: SurfaceAtom) -> Self {
        Self::Negated(atom)
    }

    #[must_use]
    pub const fn compare(op: CompareOp, left: SurfaceTerm, right: SurfaceTerm) -> Self {
        Self::Compare { op, left, right }
    }

    #[must_use]
    pub fn builtin(name: impl Into<String>, args: Vec<SurfaceTerm>) -> Self {
        Self::Builtin {
            name: name.into(),
            args,
        }
    }

    #[must_use]
    pub fn variables(&self) -> Vec<&str> {
        let mut out = Vec::new();
        match self {
            Self::Atom(atom) | Self::Negated(atom) => {
                for arg in &atom.args {
                    arg.collect_vars(&mut out);
                }
            }
            Self::Compare { left, right, .. } => {
                left.collect_vars(&mut out);
                right.collect_vars(&mut out);
            }
            Self::Builtin { args, .. } => {
                for arg in args {
                    arg.collect_vars(&mut out);
                }
            }
        }
        out
    }
}

#[doc = " Aggregation operator allowed in a rule head."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HeadAggregate {
    Count,
    Sum,
    Min,
    Max,
}

impl HeadAggregate {
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "count" => Some(Self::Count),
            "sum" => Some(Self::Sum),
            "min" => Some(Self::Min),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Sum => "sum",
            Self::Min => "min",
            Self::Max => "max",
        }
    }
}

#[doc = " A term in a rule head: either a plain term or an aggregate over a body variable."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HeadTerm {
    Term(SurfaceTerm),
    Aggregate {
        aggregate: HeadAggregate,
        variable: String,
    },
}

#[doc = " A rule head: predicate name and head terms."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Head {
    pub predicate: String,
    pub args: Vec<HeadTerm>,
}

impl Head {
    pub(crate) fn into_fact(self) -> Result<SurfaceAtom, String> {
        let mut args = Vec::with_capacity(self.args.len());
        for term in self.args {
            match term {
                HeadTerm::Term(term @ SurfaceTerm::Const(_)) => args.push(term),
                HeadTerm::Term(
                    SurfaceTerm::Var(_) | SurfaceTerm::Wildcard | SurfaceTerm::Binary { .. },
                )
                | HeadTerm::Aggregate { .. } => {
                    return Err(format!("a fact of `{}` must be ground", self.predicate));
                }
            }
        }
        SurfaceAtom::new(self.predicate, args).map_err(|err| err.to_string())
    }

    #[must_use]
    pub fn is_aggregate(&self) -> bool {
        self.args
            .iter()
            .any(|term| matches!(term, HeadTerm::Aggregate { .. }))
    }
}

#[doc = " A Datalog rule `head :- body.`"]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SurfaceRule {
    pub head: Head,
    pub body: Vec<Clause>,
}

#[doc = " Dependency polarity from a rule head to a body predicate."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DepKind {
    Positive,
    Strict,
}

impl SurfaceRule {
    pub(crate) fn positive_atoms(&self) -> impl Iterator<Item = &SurfaceAtom> {
        self.body.iter().filter_map(|clause| match clause {
            Clause::Atom(atom) => Some(atom),
            Clause::Negated(_) | Clause::Compare { .. } | Clause::Builtin { .. } => None,
        })
    }

    pub(crate) fn dependencies(&self) -> impl Iterator<Item = (&str, DepKind)> {
        self.body.iter().filter_map(|clause| match clause {
            Clause::Atom(atom) => Some((atom.predicate.as_str(), DepKind::Positive)),
            Clause::Negated(atom) => Some((atom.predicate.as_str(), DepKind::Strict)),
            Clause::Compare { .. } | Clause::Builtin { .. } => None,
        })
    }
}

#[doc = " A read-only Datalog query."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SurfaceQuery {
    Single(SurfaceAtom),
    Multi(Vec<Clause>),
}

impl SurfaceQuery {
    #[must_use]
    pub const fn single(atom: SurfaceAtom) -> Self {
        Self::Single(atom)
    }

    pub fn multi(clauses: Vec<Clause>) -> SurfaceResult<Self> {
        if clauses.is_empty() {
            return Err(SurfaceError::EmptyQuery);
        }
        Ok(Self::Multi(clauses))
    }

    #[must_use]
    pub fn clauses(&self) -> Vec<Clause> {
        match self {
            Self::Single(atom) => vec![Clause::Atom(atom.clone())],
            Self::Multi(clauses) => clauses.clone(),
        }
    }
}

#[doc = " A parsed surface Datalog program: inline facts, rules, and optional queries."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SurfaceProgram {
    pub facts: Vec<SurfaceAtom>,
    pub rules: Vec<SurfaceRule>,
    pub queries: Vec<SurfaceQuery>,
}

#[doc = " Which evaluation budget was exceeded."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetResource {
    InputFacts,
    DerivedFacts,
    Rounds,
    Steps,
}

#[doc = " Fail-closed execution bounds for surface Datalog evaluation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceBudget {
    pub max_input_facts: usize,
    pub max_derived_facts: usize,
    pub max_rounds: usize,
    pub max_steps: usize,
}

impl Default for SurfaceBudget {
    fn default() -> Self {
        Self {
            max_input_facts: 2_000_000,
            max_derived_facts: 4_000_000,
            max_rounds: 10_000,
            max_steps: 200_000_000,
        }
    }
}

impl SurfaceBudget {
    #[must_use]
    pub const fn new(
        max_input_facts: usize,
        max_derived_facts: usize,
        max_rounds: usize,
        max_steps: usize,
    ) -> Self {
        Self {
            max_input_facts,
            max_derived_facts,
            max_rounds,
            max_steps,
        }
    }
}

#[doc = " Errors produced while parsing, validating, stratifying, or evaluating a surface program."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceError {
    Parse {
        message: String,
        offset: usize,
    },
    EmptyPredicate,
    EmptyQuery,
    ArityMismatch {
        predicate: String,
        expected: usize,
        found: usize,
    },
    UnsafeRule {
        predicate: String,
        variable: String,
    },
    NotStratifiable {
        predicate: String,
        depends_on: String,
    },
    InvalidProgram {
        message: String,
    },
    BudgetExhausted {
        resource: BudgetResource,
        limit: usize,
    },
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse { message, offset } => write!(f, "parse error at byte {offset}: {message}"),
            Self::EmptyPredicate => f.write_str("predicate name cannot be empty"),
            Self::EmptyQuery => f.write_str("query must contain at least one clause"),
            Self::ArityMismatch {
                predicate,
                expected,
                found,
            } => write!(
                f,
                "predicate `{predicate}` used with arity {found}, expected {expected}"
            ),
            Self::UnsafeRule {
                predicate,
                variable,
            } => write!(
                f,
                "rule for `{predicate}` has unbound variable `{variable}`"
            ),
            Self::NotStratifiable {
                predicate,
                depends_on,
            } => write!(
                f,
                "program is not stratifiable: `{predicate}` depends strictly on `{depends_on}` in a cycle"
            ),
            Self::InvalidProgram { message } => f.write_str(message),
            Self::BudgetExhausted { resource, limit } => {
                write!(
                    f,
                    "datalog budget exhausted ({resource:?}, limit = {limit})"
                )
            }
        }
    }
}

impl std::error::Error for SurfaceError {}

pub type SurfaceResult<T> = Result<T, SurfaceError>;

impl SurfaceProgram {
    #[doc = " Every predicate defined by the program's inline facts or rule heads."]
    #[must_use]
    pub fn defined(&self) -> BTreeSet<&str> {
        self.facts
            .iter()
            .map(|fact| fact.predicate.as_str())
            .chain(self.rules.iter().map(|rule| rule.head.predicate.as_str()))
            .collect()
    }

    #[doc = " Every predicate read by the program's rules or queries."]
    #[must_use]
    pub fn used(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for rule in &self.rules {
            for (predicate, _) in rule.dependencies() {
                out.insert(predicate.to_owned());
            }
        }
        for query in &self.queries {
            for clause in query.clauses() {
                match clause {
                    Clause::Atom(atom) | Clause::Negated(atom) => {
                        out.insert(atom.predicate);
                    }
                    Clause::Compare { .. } | Clause::Builtin { .. } => {}
                }
            }
        }
        out
    }

    #[doc = " Appends `other`'s facts, rules, and queries to this program."]
    pub fn extend(&mut self, other: Self) {
        self.facts.extend(other.facts);
        self.rules.extend(other.rules);
        self.queries.extend(other.queries);
    }

    #[doc = " The consistent arity of every predicate referenced by the program."]
    pub fn arities(&self) -> SurfaceResult<BTreeMap<String, usize>> {
        let mut arities = BTreeMap::new();
        for fact in &self.facts {
            record_arity(&mut arities, &fact.predicate, fact.args.len())?;
        }
        for rule in &self.rules {
            record_arity(&mut arities, &rule.head.predicate, rule.head.args.len())?;
            for clause in &rule.body {
                if let Clause::Atom(atom) | Clause::Negated(atom) = clause {
                    record_arity(&mut arities, &atom.predicate, atom.args.len())?;
                }
            }
        }
        for query in &self.queries {
            for clause in query.clauses() {
                if let Clause::Atom(atom) | Clause::Negated(atom) = clause {
                    record_arity(&mut arities, &atom.predicate, atom.args.len())?;
                }
            }
        }
        Ok(arities)
    }

    #[doc = " Every predicate `wanted` transitively depends on, including `wanted` itself."]
    #[must_use]
    pub fn needed<'a>(&self, wanted: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
        let mut by_head: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for rule in &self.rules {
            let entry = by_head.entry(rule.head.predicate.as_str()).or_default();
            for (dep, _) in rule.dependencies() {
                entry.push(dep);
            }
        }
        let mut needed = BTreeSet::new();
        let mut stack: Vec<String> = wanted.into_iter().map(str::to_owned).collect();
        while let Some(predicate) = stack.pop() {
            if !needed.insert(predicate.clone()) {
                continue;
            }
            if let Some(deps) = by_head.get(predicate.as_str()) {
                for dep in deps {
                    if !BTreeSet::contains(&needed, *dep) {
                        stack.push((*dep).to_owned());
                    }
                }
            }
        }
        needed
    }

    #[doc = " Validates arities, rule safety, and stratification, returning strongly"]
    #[doc = " connected predicate groups ordered so every dependency precedes its dependents."]
    pub fn strata(&self) -> SurfaceResult<Vec<Vec<String>>> {
        crate::plan_program::compute_strata(self)
    }
}

fn record_arity(
    arities: &mut BTreeMap<String, usize>,
    predicate: &str,
    arity: usize,
) -> SurfaceResult<()> {
    match arities.get(predicate).copied() {
        Some(expected) if expected != arity => Err(SurfaceError::ArityMismatch {
            predicate: predicate.to_owned(),
            expected,
            found: arity,
        }),
        Some(_) => Ok(()),
        None => {
            arities.insert(predicate.to_owned(), arity);
            Ok(())
        }
    }
}
