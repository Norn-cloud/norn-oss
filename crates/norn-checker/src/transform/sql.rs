//! VIEW-SQL-1: a restricted SQL dialect as an authoring surface for `ViewIR`
//! v1. SQL never runs: it is parsed here, every name is resolved against the
//! effective catalog, and it lowers to the closed operator plan the checker
//! then types like any other transform. Anything without a typed operator
//! refuses `derived.validation.sql_unsupported` and is never passed through.
//!
//! The dialect: `SELECT … FROM type [AS a] [[LEFT|INNER] JOIN type [AS b] ON …]
//! [WHERE …] [GROUP BY …]`, joined by `UNION ALL`. A join's `ON` names a
//! declared link (`a.customer = b.id`) or a declared key of the joined type
//! (`l.email = c.email`). Aggregates are `SUM`, `COUNT`, `COUNT(DISTINCT …)`,
//! `MIN` and `MAX`; `DATE_TRUNC('week', col)` buckets a group key; windows are
//! `ROW_NUMBER`, `RANK`, `DENSE_RANK`, `LAG`, `LEAD` and a running `SUM … OVER`.
//! Expressions are comparisons, `AND`/`OR`/`NOT`, `+ - *`, `IS [NOT] NULL`,
//! `COALESCE` and `CASE WHEN … THEN … ELSE … END`. Rows have no SQL order: a
//! transform's rows are ordered by their grain, so `ORDER BY` and `LIMIT`
//! outside a window refuse.
//!
//! Nothing is guessed. A construct whose SQL meaning the plan would not keep
//! refuses rather than lowering to something close: division (SQL truncates
//! integers), a comparison with a `NULL` literal (never true in SQL), a
//! constant or position as a group or window key (`GROUP BY 1`), and a column
//! or alias that is not a plain identifier (it becomes a ZEN path).

mod call;
use scope::property_core_type;

use std::collections::BTreeMap;

use self::call::{Call, CallQualifier, Over};

use serde_json::{Map, Value, json};

use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use std::collections::BTreeSet;

use crate::entity_instance::EffectiveCatalog;
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

mod scope;
mod window;

/// The refusal of anything this dialect does not lower to a typed operator.
pub const SQL_UNSUPPORTED: &str = "derived.validation.sql_unsupported";

/// The longest SQL source the dialect reads, in bytes: the expression
/// profile's source bound, checked before tokenizing.
const MAX_SOURCE_BYTES: usize = 16_384;

/// The most levels an expression nests: a parenthesis, `NOT`, unary minus,
/// a call argument, a `CASE` branch or a window key opens one, and the parser
/// recurses through every precedence level for each, so this bounds the
/// parser's stack.
///
/// With [`MAX_HEIGHT`], measured over parse, lowering and admission of the
/// worst shapes at the bounds (nested calls, `CASE` branches, window keys,
/// chains under parentheses), the wasm32 release build peaks under 100 KiB of
/// its 1 MiB stack and a native release build at about 175 KiB; the bound
/// tests (`tests/transform_sql.rs`) hold every shape on a 1 MiB thread in the
/// dev profile, whose frames are about five times larger.
const MAX_NESTING: usize = 24;

/// The tallest expression tree the parser builds: a node is one taller than
/// its tallest operand, and a `COALESCE` as many taller as it has values
/// (ZEN nests them pairwise). Parentheses add nesting but no height; a
/// chained operator adds height but no nesting. This bounds the stack of
/// every walk over the tree after the parse (the lowering, printing,
/// dropping), however the source mixes nesting and chains. Every node emits
/// at least two levels of ZEN (an operator in parentheses), whose own bound
/// is 128, so a taller tree could not be admitted anyway.
const MAX_HEIGHT: usize = 64;

/// A lowered SQL transform: its inputs and the relational plan.
#[derive(Debug, Clone, PartialEq)]
pub struct SqlPlan {
    /// Input alias → object type name, in `FROM`/`JOIN` order.
    pub inputs: Vec<(String, String)>,
    /// `calc.nodes` of the relational plan.
    pub nodes: Value,
    /// `calc.output`.
    pub output: String,
}

/// Why and where the dialect refuses; a diagnostic only at the boundary.
#[derive(Debug)]
struct Refusal {
    message: String,
    at: usize,
}

impl Refusal {
    fn into_diagnostic(self) -> Diagnostic {
        Diagnostic {
            code: DiagnosticCode::new(SQL_UNSUPPORTED),
            severity: DiagnosticSeverity::Error,
            message: self.message,
            span: Some(Span::pointer(format!("/sql/{}", self.at))),
            artifact_id: None,
            remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            witness: None,
        }
    }
}

fn refusal(message: impl Into<String>, at: usize) -> Refusal {
    Refusal {
        message: message.into(),
        at,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Quoted(String),
    Number(String),
    Text(String),
    Symbol(&'static str),
}

/// Tokens with their byte offsets.
fn tokenize(source: &str) -> Result<Vec<(Token, usize)>, Refusal> {
    const SYMBOLS: [&str; 15] = [
        "<>", "!=", "<=", ">=", "=", "<", ">", "+", "-", "*", "/", "(", ")", ",", ".",
    ];
    let mut out = Vec::new();
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        let at = source.len().saturating_sub(rest.len());
        if c.is_whitespace() {
            rest = rest.get(c.len_utf8()..).unwrap_or_default();
        } else if rest.starts_with("--") {
            rest = rest
                .find('\n')
                .and_then(|end| rest.get(end..))
                .unwrap_or_default();
        } else if c == ';' && rest.get(1..).unwrap_or_default().trim().is_empty() {
            rest = "";
        } else if c.is_ascii_alphabetic() || c == '_' {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            out.push((
                Token::Word(rest.get(..end).unwrap_or_default().to_owned()),
                at,
            ));
            rest = rest.get(end..).unwrap_or_default();
        } else if c.is_ascii_digit() {
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            let number = rest.get(..end).unwrap_or_default();
            let glued = rest
                .get(end..)
                .and_then(|after| after.chars().next())
                .is_some_and(|next| next.is_ascii_alphanumeric() || next == '_');
            if number.ends_with('.') || number.matches('.').count() > 1 || glued {
                return Err(refusal(
                    "a number is digits with an optional fraction (no exponent, radix or suffix)",
                    at,
                ));
            }
            out.push((Token::Number(number.to_owned()), at));
            rest = rest.get(end..).unwrap_or_default();
        } else if c == '\'' || c == '"' {
            let mut text = String::new();
            let mut chars = rest.char_indices().skip(1).peekable();
            let mut closed = None;
            while let Some((index, d)) = chars.next() {
                if d == c {
                    if chars.peek().is_some_and(|(_, e)| *e == c) {
                        chars.next();
                        text.push(c);
                        continue;
                    }
                    closed = Some(index);
                    break;
                }
                text.push(d);
            }
            let end = closed.ok_or_else(|| refusal("an unterminated quote", at))?;
            out.push((
                if c == '\'' {
                    Token::Text(text)
                } else {
                    Token::Quoted(text)
                },
                at,
            ));
            rest = rest.get(end.saturating_add(1)..).unwrap_or_default();
        } else if let Some(symbol) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) {
            out.push((Token::Symbol(symbol), at));
            rest = rest.get(symbol.len()..).unwrap_or_default();
        } else {
            return Err(refusal(format!("{c:?} is not part of the dialect"), at));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
enum Ex {
    Column(Option<String>, String),
    Number(String),
    Text(String),
    Bool(bool),
    Null,
    Not(Box<Ex>),
    Negate(Box<Ex>),
    Binary(&'static str, Box<Ex>, Box<Ex>),
    IsNull(Box<Ex>, bool),
    Case(Box<Ex>, Box<Ex>, Box<Ex>),
    Coalesce(Vec<Ex>),
    Call(Call),
}

#[derive(Debug, Clone, PartialEq)]
struct Item {
    ex: Ex,
    alias: Option<String>,
    star: bool,
    at: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct Source {
    name: String,
    alias: String,
}

#[derive(Debug, Clone, PartialEq)]
struct JoinClause {
    source: Source,
    left: bool,
    on: Ex,
    at: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct Select {
    items: Vec<Item>,
    from: Source,
    joins: Vec<JoinClause>,
    filter: Option<Ex>,
    group_by: Vec<(Ex, usize)>,
}

struct Parser {
    tokens: Vec<(Token, usize)>,
    position: usize,
    end: usize,
    /// The nesting at the current position; see [`MAX_NESTING`].
    nesting: usize,
}

/// A parsed expression and the height of its tree; see [`MAX_HEIGHT`].
type Tall = (Ex, usize);

/// The height of a node `by` taller than its tallest operand (of
/// `heights`), refused past [`MAX_HEIGHT`].
fn taller(
    heights: impl IntoIterator<Item = usize>,
    by: usize,
    at: usize,
) -> Result<usize, Refusal> {
    let height = heights.into_iter().max().unwrap_or(0).saturating_add(by);
    if height > MAX_HEIGHT {
        return Err(refusal(
            format!(
                "the expression is built too deeply: at most {MAX_HEIGHT} operators stack along one path"
            ),
            at,
        ));
    }
    Ok(height)
}

impl Parser {
    /// Parse one nested level with `inner`, refused past [`MAX_NESTING`].
    fn nested<T>(
        &mut self,
        inner: impl FnOnce(&mut Self) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        if self.nesting >= MAX_NESTING {
            return Err(refusal(
                format!("the expression is nested too deeply: at most {MAX_NESTING} levels nest"),
                self.at(),
            ));
        }
        let outer = self.nesting;
        self.nesting = outer.saturating_add(1);
        let parsed = inner(self);
        self.nesting = outer;
        parsed
    }

    fn at(&self) -> usize {
        self.tokens
            .get(self.position)
            .map_or(self.end, |(_, at)| *at)
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position).map(|(token, _)| token)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self
            .tokens
            .get(self.position)
            .map(|(token, _)| token.clone());
        if token.is_some() {
            self.position = self.position.saturating_add(1);
        }
        token
    }

    fn keyword(&self, word: &str) -> bool {
        matches!(self.peek(), Some(Token::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn eat_keyword(&mut self, word: &str) -> bool {
        let found = self.keyword(word);
        if found {
            self.next();
        }
        found
    }

    fn expect_keyword(&mut self, word: &str) -> Result<(), Refusal> {
        if self.eat_keyword(word) {
            Ok(())
        } else {
            Err(refusal(format!("expected {word}"), self.at()))
        }
    }

    fn symbol(&self, symbol: &str) -> bool {
        matches!(self.peek(), Some(Token::Symbol(s)) if *s == symbol)
    }

    fn eat_symbol(&mut self, symbol: &str) -> bool {
        let found = self.symbol(symbol);
        if found {
            self.next();
        }
        found
    }

    fn expect_symbol(&mut self, symbol: &str) -> Result<(), Refusal> {
        if self.eat_symbol(symbol) {
            Ok(())
        } else {
            Err(refusal(format!("expected `{symbol}`"), self.at()))
        }
    }

    fn identifier(&mut self) -> Result<String, Refusal> {
        let at = self.at();
        match self.next() {
            Some(Token::Word(word)) if !reserved(&word) => Ok(word),
            Some(Token::Word(word)) => Err(refusal(
                format!("{} is not a name here", word.to_ascii_uppercase()),
                at,
            )),
            Some(Token::Quoted(name)) => Ok(name),
            Some(Token::Number(_) | Token::Text(_) | Token::Symbol(_)) | None => {
                Err(refusal("expected a name", at))
            }
        }
    }

    /// A column or alias name. It becomes part of a ZEN path, so it is a
    /// plain identifier, quoted or not.
    fn name(&mut self) -> Result<String, Refusal> {
        let at = self.at();
        let name = self.identifier()?;
        plain(&name, at)?;
        Ok(name)
    }

    fn query(&mut self) -> Result<Vec<Select>, Refusal> {
        let mut selects = vec![self.select()?];
        while self.eat_keyword("union") {
            if !self.eat_keyword("all") {
                return Err(refusal(
                    "UNION without ALL removes duplicates, which has no typed operator; write UNION ALL and dedupe by a key",
                    self.at(),
                ));
            }
            selects.push(self.select()?);
        }
        if self.keyword("order") || self.keyword("limit") {
            return Err(refusal(
                "a transform's rows are ordered by their grain; ORDER BY and LIMIT belong to the read, not the definition",
                self.at(),
            ));
        }
        if self.peek().is_some() {
            return Err(refusal("unexpected text after the query", self.at()));
        }
        Ok(selects)
    }

    fn source(&mut self) -> Result<Source, Refusal> {
        let name = self.identifier()?;
        let name = if self.eat_symbol(".") {
            format!("{name}.{}", self.identifier()?)
        } else {
            name
        };
        self.eat_keyword("as");
        let alias = if matches!(self.peek(), Some(Token::Word(w)) if !reserved(w))
            || matches!(self.peek(), Some(Token::Quoted(_)))
        {
            self.name()?
        } else {
            let alias = name
                .rsplit('.')
                .next()
                .unwrap_or(&name)
                .to_ascii_lowercase();
            if plain(&alias, self.at()).is_err() {
                return Err(refusal(
                    format!("name the source {name:?} with AS"),
                    self.at(),
                ));
            }
            alias
        };
        Ok(Source { name, alias })
    }

    fn select(&mut self) -> Result<Select, Refusal> {
        self.expect_keyword("select")?;
        if self.keyword("distinct") {
            return Err(refusal(
                "SELECT DISTINCT has no typed operator; dedupe by a key",
                self.at(),
            ));
        }
        let mut items = Vec::new();
        loop {
            let at = self.at();
            if self.eat_symbol("*") {
                items.push(Item {
                    ex: Ex::Null,
                    alias: None,
                    star: true,
                    at,
                });
            } else {
                let ex = self.expression()?;
                let alias = if self.eat_keyword("as") {
                    Some(self.name()?)
                } else {
                    None
                };
                items.push(Item {
                    ex,
                    alias,
                    star: false,
                    at,
                });
            }
            if !self.eat_symbol(",") {
                break;
            }
        }
        self.expect_keyword("from")?;
        let from = self.source()?;
        let mut joins = Vec::new();
        loop {
            let at = self.at();
            let left = if self.eat_keyword("left") {
                self.eat_keyword("outer");
                true
            } else {
                self.eat_keyword("inner");
                false
            };
            if !self.eat_keyword("join") {
                if left {
                    return Err(refusal("expected JOIN", self.at()));
                }
                break;
            }
            let source = self.source()?;
            self.expect_keyword("on")?;
            let on = self.expression()?;
            joins.push(JoinClause {
                source,
                left,
                on,
                at,
            });
        }
        let filter = if self.eat_keyword("where") {
            Some(self.expression()?)
        } else {
            None
        };
        let mut group_by = Vec::new();
        if self.eat_keyword("group") {
            self.expect_keyword("by")?;
            loop {
                let at = self.at();
                let key = self.expression()?;
                if constant(&key) {
                    return Err(refusal(
                        "GROUP BY names a column or an expression; a position or a constant is not a key",
                        at,
                    ));
                }
                group_by.push((key, at));
                if !self.eat_symbol(",") {
                    break;
                }
            }
        }
        if self.keyword("having") {
            return Err(refusal(
                "HAVING: filter the grouped rows in a second transform",
                self.at(),
            ));
        }
        Ok(Select {
            items,
            from,
            joins,
            filter,
            group_by,
        })
    }

    fn expression(&mut self) -> Result<Ex, Refusal> {
        Ok(self.tall_expression()?.0)
    }

    /// One nested level: an expression and its height.
    fn tall_expression(&mut self) -> Result<Tall, Refusal> {
        self.nested(|parser| {
            let (mut left, mut height) = parser.conjunction()?;
            while parser.eat_keyword("or") {
                let at = parser.at();
                let (right, right_height) = parser.conjunction()?;
                height = taller([height, right_height], 1, at)?;
                left = Ex::Binary("or", Box::new(left), Box::new(right));
            }
            Ok((left, height))
        })
    }

    fn conjunction(&mut self) -> Result<Tall, Refusal> {
        let (mut left, mut height) = self.negation()?;
        while self.eat_keyword("and") {
            let at = self.at();
            let (right, right_height) = self.negation()?;
            height = taller([height, right_height], 1, at)?;
            left = Ex::Binary("and", Box::new(left), Box::new(right));
        }
        Ok((left, height))
    }

    fn negation(&mut self) -> Result<Tall, Refusal> {
        if self.eat_keyword("not") {
            let at = self.at();
            let (inner, height) = self.nested(Self::negation)?;
            return Ok((Ex::Not(Box::new(inner)), taller([height], 1, at)?));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> Result<Tall, Refusal> {
        let at = self.at();
        let (left, left_height) = self.sum()?;
        if self.eat_keyword("is") {
            let negated = self.eat_keyword("not");
            self.expect_keyword("null")?;
            let height = taller([left_height], 1, at)?;
            return Ok((Ex::IsNull(Box::new(left), negated), height));
        }
        for (symbol, zen) in [
            ("=", "=="),
            ("<>", "!="),
            ("!=", "!="),
            ("<=", "<="),
            (">=", ">="),
            ("<", "<"),
            (">", ">"),
        ] {
            if self.eat_symbol(symbol) {
                let (right, right_height) = self.sum()?;
                if matches!(left, Ex::Null) || matches!(right, Ex::Null) {
                    return Err(refusal(
                        "a comparison with NULL is never true in SQL; write IS [NOT] NULL",
                        at,
                    ));
                }
                let height = taller([left_height, right_height], 1, at)?;
                return Ok((Ex::Binary(zen, Box::new(left), Box::new(right)), height));
            }
        }
        if self.keyword("in") || self.keyword("like") || self.keyword("between") {
            return Err(refusal(
                "IN, LIKE and BETWEEN are not in the dialect yet; compare explicitly",
                self.at(),
            ));
        }
        Ok((left, left_height))
    }

    fn sum(&mut self) -> Result<Tall, Refusal> {
        let (mut left, mut height) = self.product()?;
        loop {
            let op = if self.eat_symbol("+") {
                "+"
            } else if self.eat_symbol("-") {
                "-"
            } else {
                return Ok((left, height));
            };
            let at = self.at();
            let (right, right_height) = self.product()?;
            height = taller([height, right_height], 1, at)?;
            left = Ex::Binary(op, Box::new(left), Box::new(right));
        }
    }

    fn product(&mut self) -> Result<Tall, Refusal> {
        let (mut left, mut height) = self.unary()?;
        loop {
            if self.eat_symbol("*") {
                let at = self.at();
                let (right, right_height) = self.unary()?;
                height = taller([height, right_height], 1, at)?;
                left = Ex::Binary("*", Box::new(left), Box::new(right));
            } else if self.symbol("/") {
                return Err(refusal(
                    "division has no typed operator in the dialect: SQL truncates integer division and its scale is the engine's",
                    self.at(),
                ));
            } else {
                return Ok((left, height));
            }
        }
    }

    fn unary(&mut self) -> Result<Tall, Refusal> {
        if self.eat_symbol("-") {
            let at = self.at();
            let (inner, height) = self.nested(Self::unary)?;
            return Ok((Ex::Negate(Box::new(inner)), taller([height], 1, at)?));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Tall, Refusal> {
        let at = self.at();
        if self.eat_symbol("(") {
            let inner = self.tall_expression()?;
            self.expect_symbol(")")?;
            return Ok(inner);
        }
        let leaf = match self.peek().cloned() {
            Some(Token::Number(number)) => Ex::Number(number),
            Some(Token::Text(text)) => Ex::Text(text),
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("true") => Ex::Bool(true),
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("false") => Ex::Bool(false),
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("null") => Ex::Null,
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("case") => {
                self.next();
                return self.case(at);
            }
            Some(Token::Word(_) | Token::Quoted(_)) => {
                let first = self.name()?;
                if self.eat_symbol("(") {
                    return self.call(&first, at);
                }
                if self.eat_symbol(".") {
                    let column = self.name()?;
                    return Ok((Ex::Column(Some(first), column), 1));
                }
                return Ok((Ex::Column(None, first), 1));
            }
            Some(Token::Symbol(_)) | None => return Err(refusal("expected an expression", at)),
        };
        self.next();
        Ok((leaf, 1))
    }

    /// `CASE WHEN … THEN … ELSE … END`, after `CASE`.
    fn case(&mut self, at: usize) -> Result<Tall, Refusal> {
        self.expect_keyword("when")?;
        let (condition, condition_height) = self.tall_expression()?;
        self.expect_keyword("then")?;
        let (then, then_height) = self.tall_expression()?;
        if self.keyword("when") {
            return Err(refusal(
                "one WHEN per CASE; nest a CASE in the ELSE",
                self.at(),
            ));
        }
        self.expect_keyword("else")?;
        let (otherwise, otherwise_height) = self.tall_expression()?;
        self.expect_keyword("end")?;
        let height = taller([condition_height, then_height, otherwise_height], 1, at)?;
        Ok((
            Ex::Case(Box::new(condition), Box::new(then), Box::new(otherwise)),
            height,
        ))
    }

    fn call(&mut self, name: &str, at: usize) -> Result<Tall, Refusal> {
        let lower = name.to_ascii_lowercase();
        let mut call = Call {
            name: lower.clone(),
            args: Vec::new(),
            qualifier: CallQualifier::Plain,
            over: None,
            at,
        };
        let mut tallest = 0;
        if self.eat_symbol("*") {
            call.qualifier = CallQualifier::Star;
        } else if !self.symbol(")") {
            if self.eat_keyword("distinct") {
                call.qualifier = CallQualifier::Distinct;
            }
            loop {
                let (arg, height) = self.tall_expression()?;
                tallest = tallest.max(height);
                call.args.push(arg);
                if !self.eat_symbol(",") {
                    break;
                }
            }
        }
        self.expect_symbol(")")?;
        if lower == "coalesce" {
            if call.qualifier != CallQualifier::Plain || self.keyword("over") {
                return Err(refusal("COALESCE takes plain values", at));
            }
            let height = taller([tallest], call.args.len().max(1), at)?;
            return Ok((Ex::Coalesce(call.args), height));
        }
        if self.eat_keyword("over") {
            self.expect_symbol("(")?;
            let mut over = Over {
                partition: Vec::new(),
                order: Vec::new(),
            };
            if self.eat_keyword("partition") {
                self.expect_keyword("by")?;
                loop {
                    let at = self.at();
                    let (key, height) = self.tall_expression()?;
                    if constant(&key) {
                        return Err(refusal("a window key names a column, not a constant", at));
                    }
                    tallest = tallest.max(height);
                    over.partition.push(key);
                    if !self.eat_symbol(",") {
                        break;
                    }
                }
            }
            if self.eat_keyword("order") {
                self.expect_keyword("by")?;
                loop {
                    let at = self.at();
                    let (key, height) = self.tall_expression()?;
                    if constant(&key) {
                        return Err(refusal("a window key names a column, not a constant", at));
                    }
                    tallest = tallest.max(height);
                    let descending = if self.eat_keyword("desc") {
                        true
                    } else {
                        self.eat_keyword("asc");
                        false
                    };
                    over.order.push((key, descending));
                    if !self.eat_symbol(",") {
                        break;
                    }
                }
            }
            if self.keyword("rows") || self.keyword("range") {
                return Err(refusal(
                    "window frames are fixed: a running SUM reads from the partition start to the row",
                    self.at(),
                ));
            }
            self.expect_symbol(")")?;
            call.over = Some(over);
        }
        let height = taller([tallest], 1, at)?;
        Ok((Ex::Call(call), height))
    }
}

/// Words that are never a name: the dialect's keywords and the SQL
/// keywords it refuses, so `FROM t FULL JOIN …` cannot read `FULL` as an alias.
const RESERVED: &[&str] = &[
    "select",
    "from",
    "where",
    "group",
    "by",
    "join",
    "left",
    "inner",
    "outer",
    "on",
    "as",
    "and",
    "or",
    "not",
    "union",
    "all",
    "order",
    "limit",
    "having",
    "is",
    "null",
    "case",
    "when",
    "then",
    "else",
    "end",
    "over",
    "partition",
    "true",
    "false",
    "distinct",
    "right",
    "full",
    "cross",
    "natural",
    "lateral",
    "using",
    "with",
    "recursive",
    "window",
    "qualify",
    "offset",
    "fetch",
    "top",
    "into",
    "values",
    "exists",
    "in",
    "like",
    "ilike",
    "between",
    "similar",
    "escape",
    "interval",
    "cast",
    "extract",
    "rows",
    "range",
    "groups",
    "filter",
    "within",
    "intersect",
    "except",
    "nulls",
    "asc",
    "desc",
    "current_date",
    "current_time",
    "current_timestamp",
    "localtime",
    "localtimestamp",
    "grouping",
    "rollup",
    "cube",
    "insert",
    "update",
    "delete",
    "drop",
    "create",
    "alter",
    "copy",
    "attach",
    "pragma",
    "install",
    "load",
    "explain",
];

fn reserved(word: &str) -> bool {
    RESERVED.iter().any(|r| r.eq_ignore_ascii_case(word))
}

/// A column or alias name is a plain identifier: it is spliced into a ZEN path.
fn plain(name: &str, at: usize) -> Result<(), Refusal> {
    let mut chars = name.chars();
    let ok = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(refusal(
            format!("{name:?} is not a plain name (letters, digits and _)"),
            at,
        ))
    }
}

/// A literal, possibly negated: never a group or window key.
fn constant(ex: &Ex) -> bool {
    if let Ex::Negate(inner) = ex {
        return constant(inner);
    }
    matches!(ex, Ex::Number(_) | Ex::Text(_) | Ex::Bool(_) | Ex::Null)
}

/// The dialect's syntax tree of one query: its `UNION ALL` branches.
fn parse(source: &str) -> Result<Vec<Select>, Refusal> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(refusal(
            format!(
                "the SQL is {} bytes, more than {MAX_SOURCE_BYTES}",
                source.len()
            ),
            0,
        ));
    }
    Parser {
        tokens: tokenize(source)?,
        position: 0,
        end: source.len(),
        nesting: 0,
    }
    .query()
}

/// Parse and lower one SQL query against `catalog`.
///
/// # Errors
/// `derived.validation.sql_unsupported` at the first construct without a
/// typed operator, an unknown type, alias or column, or an undeclared join.
pub fn lower_sql(source: &str, catalog: &EffectiveCatalog) -> Result<SqlPlan, Vec<Diagnostic>> {
    let selects = parse(source).map_err(|refused| vec![refused.into_diagnostic()])?;
    let mut lowering = Lowering {
        catalog,
        nodes: Map::new(),
        inputs: Vec::new(),
        counter: 0,
    };
    let mut outputs = Vec::new();
    for select in &selects {
        outputs.push(
            lowering
                .select(select)
                .map_err(|refused| vec![refused.into_diagnostic()])?,
        );
    }
    let output = if let [only] = outputs.as_slice() {
        only.clone()
    } else {
        let id = lowering.fresh("unioned");
        lowering.nodes.insert(
            id.clone(),
            json!({"op": "union", "inputs": outputs, "branch": "branch"}),
        );
        id
    };
    Ok(SqlPlan {
        inputs: lowering.inputs,
        nodes: Value::Object(lowering.nodes),
        output,
    })
}

struct Scope {
    /// Alias → (object type, column prefix in the joined row).
    aliases: BTreeMap<String, (String, String)>,
    base: String,
    /// Alias → the columns its scan reads: `id` and its stored properties.
    columns: BTreeMap<String, BTreeSet<String>>,
    /// Flat row column name → `CoreType` used when lowering `input.<column>` reads.
    column_types: BTreeMap<String, norn_ir::v2::ty::CoreType>,
}

struct Lowering<'c> {
    catalog: &'c EffectiveCatalog,
    nodes: Map<String, Value>,
    inputs: Vec<(String, String)>,
    counter: usize,
}

impl Lowering<'_> {
    fn fresh(&mut self, stem: &str) -> String {
        self.counter = self.counter.saturating_add(1);
        format!("{stem}_{}", self.counter)
    }

    /// The columns a scan of `object_type` reads: `id` and stored properties.
    fn columns(&self, object_type: &str) -> BTreeSet<String> {
        let object = self
            .catalog
            .object_type_named(object_type)
            .and_then(Result::ok);
        let stored = object.into_iter().flat_map(|object| {
            let properties = object
                .properties
                .iter()
                .filter(|property| !property.is_computed());
            properties.map(|property| property.id.as_str().to_owned())
        });
        std::iter::once("id".to_owned()).chain(stored).collect()
    }

    fn column_types_for(
        &self,
        object_type: &str,
        prefix: &str,
        optional: bool,
    ) -> BTreeMap<String, norn_ir::v2::ty::CoreType> {
        use norn_ir::v2::ty::CoreType;
        let wrap = |ty: CoreType| {
            if optional && !matches!(ty, CoreType::Option { .. }) {
                CoreType::Option {
                    inner: Box::new(ty),
                }
            } else {
                ty
            }
        };
        let mut out = BTreeMap::new();
        out.insert(
            format!("{prefix}id"),
            wrap(CoreType::Text { max_bytes: 4096 }),
        );
        if let Some(Ok(object)) = self.catalog.object_type_named(object_type) {
            for prop in object.properties.iter().filter(|p| !p.is_computed()) {
                out.insert(
                    format!("{prefix}{}", prop.id.as_str()),
                    wrap(property_core_type(prop)),
                );
            }
        }
        out
    }

    fn scan(&mut self, source: &Source, at: usize) -> Result<String, Refusal> {
        if !matches!(self.catalog.object_type_named(&source.name), Some(Ok(_))) {
            return Err(refusal(
                format!("no object type is named {:?}", source.name),
                at,
            ));
        }
        if self.inputs.iter().any(|(alias, _)| *alias == source.alias) {
            return Err(refusal(
                format!(
                    "alias {:?} is used twice; name each source once",
                    source.alias
                ),
                at,
            ));
        }
        self.inputs
            .push((source.alias.clone(), source.name.clone()));
        let id = format!("scan_{}", source.alias);
        self.nodes
            .insert(id.clone(), json!({"op": "scan", "input": source.alias}));
        Ok(id)
    }

    fn join(
        &mut self,
        left_node: &str,
        scope: &mut Scope,
        join: &JoinClause,
    ) -> Result<String, Refusal> {
        let right_node = self.scan(&join.source, join.at)?;
        let alias = join.source.alias.clone();
        let prefix = format!("{alias}_");
        let Ex::Binary("==", lhs, rhs) = &join.on else {
            return Err(refusal(
                "ON is one equality between a source and the joined type",
                join.at,
            ));
        };
        let (Ex::Column(Some(la), lc), Ex::Column(Some(ra), rc)) = (lhs.as_ref(), rhs.as_ref())
        else {
            return Err(refusal(
                "ON compares two qualified columns (a.x = b.y)",
                join.at,
            ));
        };
        let ((outer, outer_column), joined_column) = if *ra == alias {
            ((la.clone(), lc.clone()), rc.clone())
        } else if *la == alias {
            ((ra.clone(), rc.clone()), lc.clone())
        } else {
            return Err(refusal(
                format!("ON must name the joined source {alias:?}"),
                join.at,
            ));
        };
        let (outer_type, _) = scope
            .aliases
            .get(&outer)
            .cloned()
            .ok_or_else(|| refusal(format!("no source is named {outer:?}"), join.at))?;
        let is_link = self
            .catalog
            .links_for_object_type(&outer_type)
            .is_some_and(|links| links.iter().any(|link| link.id.as_str() == outer_column));
        let on = if is_link && joined_column == "id" {
            json!({"link": {"column": scope.column(Some(&outer), "id", join.at)?, "link": outer_column}})
        } else {
            let key = if joined_column == "id" {
                "id".to_owned()
            } else {
                let Some(Ok(object)) = self.catalog.object_type_named(&join.source.name) else {
                    return Err(refusal(
                        format!("no object type is named {:?}", join.source.name),
                        join.at,
                    ));
                };
                let key = object
                    .keys
                    .iter()
                    .find(|key| key.components.len() == 1 && key.components.iter().any(|c| c.as_str() == joined_column))
                    .map(|key| key.name.as_str().to_owned())
                    .ok_or_else(|| {
                        refusal(
                            format!(
                                "{}.{joined_column} is neither the id nor a declared key, and {outer}.{outer_column} is not a declared link: joins are declared, never ad hoc",
                                join.source.name
                            ),
                            join.at,
                        )
                    })?;
                if key == "id" {
                    return Err(refusal(
                        format!(
                            "{}'s key on {joined_column} is named \"id\", which a plan reads as the row id",
                            join.source.name
                        ),
                        join.at,
                    ));
                }
                key
            };
            json!({"key": {"left": [scope.column(Some(&outer), &outer_column, join.at)?], "right": key}})
        };
        let columns = self.columns(&join.source.name);
        scope.columns.insert(alias.clone(), columns);
        scope
            .column_types
            .extend(self.column_types_for(&join.source.name, &prefix, join.left));
        scope
            .aliases
            .insert(alias, (join.source.name.clone(), prefix.clone()));
        let id = self.fresh("join");
        self.nodes.insert(
            id.clone(),
            json!({"op": "join", "left": left_node, "right": right_node, "on": on,
                "kind": if join.left { "left" } else { "inner" }, "prefix": prefix}),
        );
        Ok(id)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one SELECT lowering, read top to bottom"
    )]
    fn select(&mut self, select: &Select) -> Result<String, Refusal> {
        let mut node = self.scan(&select.from, 0)?;
        let mut scope = Scope {
            aliases: BTreeMap::from([(
                select.from.alias.clone(),
                (select.from.name.clone(), String::new()),
            )]),
            base: select.from.alias.clone(),
            columns: BTreeMap::from([(select.from.alias.clone(), self.columns(&select.from.name))]),
            column_types: self.column_types_for(&select.from.name, "", false),
        };
        for join in &select.joins {
            node = self.join(&node, &mut scope, join)?;
        }
        if let Some(filter) = &select.filter {
            let id = self.fresh("filter");
            let (predicate, _) = scope.core_json(filter, 0)?;
            self.nodes.insert(
                id.clone(),
                json!({"op": "filter", "input": node, "predicate": predicate}),
            );
            node = id;
        }
        if select.items.iter().any(|item| item.star) {
            if select.items.len() != 1 || !select.group_by.is_empty() {
                return Err(refusal("`*` stands alone, without GROUP BY", 0));
            }
            return Ok(node);
        }
        let aggregate = |ex: &Ex| matches!(ex, Ex::Call(call) if call.over.is_none() && ["sum", "count", "min", "max"].contains(&call.name.as_str()));
        let windowed = |ex: &Ex| matches!(ex, Ex::Call(call) if call.over.is_some());
        let grouped =
            !select.group_by.is_empty() || select.items.iter().any(|item| aggregate(&item.ex));
        let name_of = |item: &Item, index: usize| -> String {
            item.alias.clone().unwrap_or_else(|| {
                if let Ex::Column(_, column) = &item.ex {
                    return column.clone();
                }
                let Ex::Call(call) = &item.ex else {
                    return format!("column_{index}");
                };
                if let Some(Ex::Column(_, column)) = call.args.first() {
                    format!("{}_{column}", call.name)
                } else {
                    call.name.clone()
                }
            })
        };
        let mut selected = BTreeSet::new();
        for (index, item) in select.items.iter().enumerate() {
            let name = name_of(item, index);
            if !selected.insert(name.clone()) {
                return Err(refusal(format!("{name:?} is selected twice"), item.at));
            }
        }
        let mut prepared: Vec<(String, Value, String, usize)> = Vec::new();
        let grain_columns: Vec<String> = std::iter::once(select.from.alias.clone())
            .chain(select.joins.iter().map(|join| join.source.alias.clone()))
            .map(|alias| scope.column(Some(&alias), "id", 0))
            .collect::<Result<_, _>>()?;
        if grouped {
            let mut group_by = Vec::new();
            let mut measures = Vec::new();
            let mut keys: Vec<(Ex, String)> = Vec::new();
            let mut carried: Vec<(String, String)> = Vec::new();
            for (ex, at) in &select.group_by {
                let (value, grain_unit) = if let Ex::Call(call) = ex
                    && call.name == "date_trunc"
                {
                    let ([Ex::Text(unit), value], None, CallQualifier::Plain) =
                        (call.args.as_slice(), &call.over, call.qualifier)
                    else {
                        return Err(refusal("DATE_TRUNC('week', column)", call.at));
                    };
                    (value.clone(), Some(unit.to_ascii_lowercase()))
                } else {
                    (ex.clone(), None)
                };
                let name = select
                    .items
                    .iter()
                    .enumerate()
                    .find(|(_, item)| item.ex == *ex)
                    .map_or_else(
                        || {
                            if let Ex::Column(_, column) = &value {
                                column.clone()
                            } else {
                                format!("key_{}", keys.len())
                            }
                        },
                        |(index, item)| name_of(item, index),
                    );
                let (expr_val, expr_key) = scope.core_json(&value, *at)?;
                prepared.push((name.clone(), expr_val, expr_key.clone(), *at));
                if let Some(unit) = &grain_unit {
                    if !["day", "week", "month", "quarter", "year"].contains(&unit.as_str()) {
                        return Err(refusal(
                            format!("DATE_TRUNC unit {unit:?}: day, week, month, quarter or year"),
                            *at,
                        ));
                    }
                    group_by.push(json!({"column": name, "grain": unit}));
                } else {
                    carried.push((expr_key, name.clone()));
                    group_by.push(json!({"column": name}));
                }
                keys.push((ex.clone(), name));
            }
            let mut windows = Vec::new();
            for (index, item) in select.items.iter().enumerate() {
                let name = name_of(item, index);
                if let Some((_, key)) = keys.iter().find(|(ex, _)| *ex == item.ex) {
                    if *key != name {
                        return Err(refusal(
                            format!(
                                "group key {key:?} is selected again as {name:?}; select it once"
                            ),
                            item.at,
                        ));
                    }
                    continue;
                }
                if windowed(&item.ex) {
                    windows.push((name, item.ex.clone(), item.at));
                    continue;
                }
                let (Ex::Call(call), true) = (&item.ex, aggregate(&item.ex)) else {
                    return Err(refusal(
                        "in a grouped query every column is a group key or an aggregate",
                        item.at,
                    ));
                };
                let function = match (call.name.as_str(), call.qualifier) {
                    ("count", CallQualifier::Distinct) => "count_distinct",
                    ("count", CallQualifier::Plain | CallQualifier::Star) => "count",
                    ("sum", CallQualifier::Plain | CallQualifier::Star) => "sum",
                    ("min", CallQualifier::Plain | CallQualifier::Star) => "min",
                    ("max", CallQualifier::Plain | CallQualifier::Star) => "max",
                    _ => {
                        return Err(refusal(
                            format!(
                                "{}(DISTINCT …) has no typed operator",
                                call.name.to_uppercase()
                            ),
                            call.at,
                        ));
                    }
                };
                if call.qualifier == CallQualifier::Star {
                    measures.push(json!({"name": name, "fn": function}));
                } else {
                    let [arg] = call.args.as_slice() else {
                        return Err(refusal("an aggregate takes one column", call.at));
                    };
                    let value_column = format!("{name}_value");
                    let (arg_val, arg_key) = scope.core_json(arg, call.at)?;
                    prepared.push((value_column.clone(), arg_val, arg_key, call.at));
                    measures.push(json!({"name": name, "fn": function, "column": value_column}));
                }
            }
            let projected = self.fresh("prepared");
            let mut columns: Vec<Value> = Vec::new();
            let mut value_of: BTreeMap<String, String> = BTreeMap::new();
            let ids = grain_columns.iter().map(|id| {
                let (expr_val, expr_key) = scope.direct_column_json(id);
                (id.clone(), expr_val, expr_key, 0)
            });
            for (name, expression, expr_key, at) in ids.chain(prepared) {
                match value_of.insert(name.clone(), expr_key.clone()) {
                    None => columns.push(json!({"name": name, "expression": expression})),
                    Some(earlier) if earlier == expr_key => {}
                    Some(_) => {
                        return Err(refusal(
                            format!("{name:?} names two columns before grouping; alias it apart"),
                            at,
                        ));
                    }
                }
            }
            self.nodes.insert(
                projected.clone(),
                json!({"op": "project", "input": node, "columns": columns}),
            );
            let id = self.fresh("grouped");
            self.nodes.insert(
                id.clone(),
                json!({"op": "aggregate", "input": projected, "groupBy": group_by, "measures": measures}),
            );
            node = id;
            if !windows.is_empty() {
                let names: Vec<(Ex, String)> = select
                    .items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| (item.ex.clone(), name_of(item, index)))
                    .collect();
                node = self.window(&node, &windows, &names, &scope, &carried)?;
            }
            return Ok(node);
        }
        let mut columns: Vec<Value> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut carried: Vec<(String, String)> = Vec::new();
        let mut windows = Vec::new();
        for (index, item) in select.items.iter().enumerate() {
            let name = name_of(item, index);
            if windowed(&item.ex) {
                windows.push((name, item.ex.clone(), item.at));
                continue;
            }
            seen.insert(name.clone());
            let (expression, expr_key) = scope.core_json(&item.ex, item.at)?;
            carried.push((expr_key, name.clone()));
            columns.push(json!({"name": name, "expression": expression}));
        }
        for column in &grain_columns {
            if !seen.contains(column) {
                let (expression, expr_key) = scope.direct_column_json(column);
                carried.push((expr_key, column.clone()));
                columns.insert(0, json!({"name": column, "expression": expression}));
            }
        }
        let id = self.fresh("selected");
        self.nodes.insert(
            id.clone(),
            json!({"op": "project", "input": node, "columns": columns}),
        );
        node = id;
        if !windows.is_empty() {
            let names: Vec<(Ex, String)> = select
                .items
                .iter()
                .enumerate()
                .map(|(index, item)| (item.ex.clone(), name_of(item, index)))
                .collect();
            node = self.window(&node, &windows, &names, &scope, &carried)?;
        }
        Ok(node)
    }
}

/// Who a SQL transform is: its id, title, version and the scope it is authored in.
#[derive(Debug, Clone)]
pub struct SqlMeta<'m> {
    /// The transform id (`shop.revenue_by_region`).
    pub id: &'m str,
    /// Its title.
    pub title: &'m str,
    /// Its version.
    pub version: &'m str,
    /// The artifact scope (`{"orgId": …, "environmentId": …}`).
    pub scope: Value,
}

/// VIEW-SQL-1: the `derived` artifact a SQL query declares, pinned to the
/// entity artifacts of `pool` that declare its types, and admitted against
/// `pool` like any authored transform.
///
/// # Errors
/// `derived.validation.sql_unsupported` for the dialect, then every
/// admission finding of the lowered plan.
pub fn sql_artifact(
    source: &str,
    meta: &SqlMeta<'_>,
    pool: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<Value, Vec<Diagnostic>> {
    let catalog = EffectiveCatalog::from_artifacts_with_registry(pool, registry);
    let plan = lower_sql(source, &catalog)?;
    let mut inputs = Vec::new();
    let mut dependencies = Vec::new();
    for (alias, object_type) in &plan.inputs {
        let artifact = catalog
            .artifact_of(object_type)
            .and_then(|id| pool.iter().find(|a| a.artifact_id == id))
            .ok_or_else(|| {
                vec![
                    refusal(format!("no installed artifact declares {object_type:?}"), 0)
                        .into_diagnostic(),
                ]
            })?;
        inputs.push(json!({"artifactId": artifact.artifact_id, "kind": "entity", "version": artifact.version, "alias": alias}));
        let pin = json!({"artifactId": artifact.artifact_id, "kind": "entity", "version": artifact.version, "required": true});
        if !dependencies.contains(&pin) {
            dependencies.push(pin);
        }
    }
    let artifact = json!({
        "irVersion": "0.1",
        "artifactId": meta.id,
        "kind": "derived",
        "namespace": meta.id.split('.').next().unwrap_or(meta.id),
        "name": meta.title,
        "version": meta.version,
        "lifecycle": "draft",
        "scope": meta.scope,
        "dependencies": dependencies,
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "viewVersion": "0.1",
            "viewId": meta.id,
            "inputs": inputs,
            "calc": {"kind": "relational", "nodes": plan.nodes, "output": plan.output},
            "outputSchema": {},
            "maintenance": "recompute_on_read"
        }
    });
    let envelope: ArtifactEnvelope = serde_json::from_value(artifact.clone()).map_err(|error| {
        vec![refusal(format!("the lowered artifact does not decode: {error}"), 0).into_diagnostic()]
    })?;
    let mut admitted_pool = pool.to_vec();
    admitted_pool.push(envelope.clone());
    super::admit(&envelope, &admitted_pool, registry)?;
    Ok(artifact)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "property tests: a failed setup is a failed test; one generator reads top to bottom"
)]
mod properties {
    //! The bar for a hand-written dialect: a printed query parses back
    //! to itself, every query the parser accepts is admitted or refused with a
    //! registered code, and no input panics.

    use std::collections::BTreeSet;

    use norn_ir::{ArtifactEnvelope, Decimal};
    use proptest::collection::vec;
    use proptest::option;
    use proptest::prelude::*;
    use proptest::sample::select;
    use serde_json::{Value, json};

    use norn_ir::v2::row::{RowArithmetic, RowComparison, RowExpr};

    use super::{
        Call, CallQualifier, Ex, Item, JoinClause, Over, RESERVED, Scope, Select, Source, SqlMeta,
        constant, lower_sql, parse, sql_artifact,
    };
    use crate::entity_instance::EffectiveCatalog;
    use crate::{Diagnostic, codes};

    fn print_query(selects: &[Select]) -> String {
        selects
            .iter()
            .map(print_select)
            .collect::<Vec<_>>()
            .join(" UNION ALL ")
    }

    fn print_select(select: &Select) -> String {
        let items = select
            .items
            .iter()
            .map(|item| match (&item.alias, item.star) {
                (_, true) => "*".to_owned(),
                (Some(alias), false) => format!("{} AS {alias}", print_ex(&item.ex)),
                (None, false) => print_ex(&item.ex),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut parts = vec![format!(
            "SELECT {items} FROM {}",
            print_source(&select.from)
        )];
        parts.extend(select.joins.iter().map(|join| {
            format!(
                "{}JOIN {} ON {}",
                if join.left { "LEFT " } else { "" },
                print_source(&join.source),
                print_ex(&join.on)
            )
        }));
        if let Some(filter) = &select.filter {
            parts.push(format!("WHERE {}", print_ex(filter)));
        }
        if !select.group_by.is_empty() {
            let keys = select
                .group_by
                .iter()
                .map(|(key, _)| print_ex(key))
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("GROUP BY {keys}"));
        }
        parts.join(" ")
    }

    fn print_source(source: &Source) -> String {
        format!(
            "\"{}\" AS {}",
            source.name.replace('"', "\"\""),
            source.alias
        )
    }

    fn print_list(items: &[Ex]) -> String {
        items.iter().map(print_ex).collect::<Vec<_>>().join(", ")
    }

    fn print_ex(ex: &Ex) -> String {
        print_ex_with(ex, false)
    }

    /// `quoted`: every column name double-quoted, so a name the dialect
    /// reserves (`null`, `in`) is still a column.
    fn print_ex_with(ex: &Ex, quoted: bool) -> String {
        let print_ex = |inner: &Ex| print_ex_with(inner, quoted);
        let print_list = |items: &[Ex]| items.iter().map(print_ex).collect::<Vec<_>>().join(", ");
        match ex {
            Ex::Column(Some(alias), column) if quoted => format!("{alias}.\"{column}\""),
            Ex::Column(None, column) if quoted => format!("\"{column}\""),
            Ex::Column(Some(alias), column) => format!("{alias}.{column}"),
            Ex::Column(None, column) | Ex::Number(column) => column.clone(),
            Ex::Text(text) => format!("'{}'", text.replace('\'', "''")),
            Ex::Bool(flag) => String::from(if *flag { "TRUE" } else { "FALSE" }),
            Ex::Null => "NULL".to_owned(),
            Ex::Not(inner) => format!("(NOT {})", print_ex(inner)),
            Ex::Negate(inner) => format!("(-{})", print_ex(inner)),
            Ex::Binary(op, left, right) => {
                let op = match *op {
                    "==" => "=",
                    "!=" => "<>",
                    "and" => "AND",
                    "or" => "OR",
                    other => other,
                };
                format!("({} {op} {})", print_ex(left), print_ex(right))
            }
            Ex::IsNull(inner, negated) => format!(
                "({} IS {}NULL)",
                print_ex(inner),
                if *negated { "NOT " } else { "" }
            ),
            Ex::Case(condition, then, otherwise) => format!(
                "CASE WHEN {} THEN {} ELSE {} END",
                print_ex(condition),
                print_ex(then),
                print_ex(otherwise)
            ),
            Ex::Coalesce(args) => format!("COALESCE({})", print_list(args)),
            Ex::Call(call) => print_call(call),
        }
    }

    /// The tree the ZEN that `zen()` emits for `ex` must parse to: `ex` node
    /// for node, its columns as `scope` names them. `None` for a call, which
    /// is not a row expression.
    fn expected(ex: &Ex, scope: &Scope) -> Option<RowExpr> {
        let boxed = |inner: &Ex| expected(inner, scope).map(Box::new);
        Some(match ex {
            Ex::Column(alias, column) => {
                RowExpr::Column(scope.column(alias.as_deref(), column, 0).ok()?)
            }
            Ex::Number(text) => {
                RowExpr::Number(Decimal::parse_wire(&super::scope::zen_number(text)).ok()?)
            }
            Ex::Text(text) => RowExpr::Text(text.clone()),
            Ex::Bool(flag) => RowExpr::Bool(*flag),
            Ex::Null => RowExpr::Null,
            Ex::Not(inner) => RowExpr::Not(boxed(inner)?),
            Ex::Negate(inner) => RowExpr::Negate(boxed(inner)?),
            Ex::Binary(op, left, right) => {
                let (left, right) = (boxed(left)?, boxed(right)?);
                let compare =
                    |comparison| RowExpr::Compare(comparison, left.clone(), right.clone());
                match *op {
                    "+" => RowExpr::Arithmetic(RowArithmetic::Add, left, right),
                    "-" => RowExpr::Arithmetic(RowArithmetic::Subtract, left, right),
                    "*" => RowExpr::Arithmetic(RowArithmetic::Multiply, left, right),
                    "==" => compare(RowComparison::Equal),
                    "!=" => compare(RowComparison::NotEqual),
                    "<" => compare(RowComparison::Less),
                    "<=" => compare(RowComparison::LessOrEqual),
                    ">" => compare(RowComparison::Greater),
                    ">=" => compare(RowComparison::GreaterOrEqual),
                    "and" => RowExpr::And(left, right),
                    "or" => RowExpr::Or(left, right),
                    _ => return None,
                }
            }
            Ex::IsNull(inner, negated) => RowExpr::Compare(
                if *negated {
                    RowComparison::NotEqual
                } else {
                    RowComparison::Equal
                },
                boxed(inner)?,
                Box::new(RowExpr::Null),
            ),
            Ex::Case(condition, then, otherwise) => {
                RowExpr::Conditional(boxed(condition)?, boxed(then)?, boxed(otherwise)?)
            }
            Ex::Coalesce(args) => {
                let mut args = args.iter();
                let first = expected(args.next()?, scope)?;
                args.try_fold(first, |left, arg| {
                    Some(RowExpr::Coalesce(
                        Box::new(left),
                        Box::new(expected(arg, scope)?),
                    ))
                })?
            }
            Ex::Call(_) => return None,
        })
    }

    fn print_call(call: &Call) -> String {
        let args = match call.qualifier {
            CallQualifier::Star => "*".to_owned(),
            CallQualifier::Distinct => format!("DISTINCT {}", print_list(&call.args)),
            CallQualifier::Plain => print_list(&call.args),
        };
        let head = format!("{}({args})", call.name.to_ascii_uppercase());
        let Some(over) = &call.over else {
            return head;
        };
        let mut parts = Vec::new();
        if !over.partition.is_empty() {
            parts.push(format!("PARTITION BY {}", print_list(&over.partition)));
        }
        if !over.order.is_empty() {
            let keys = over
                .order
                .iter()
                .map(|(key, descending)| {
                    format!(
                        "{}{}",
                        print_ex(key),
                        if *descending { " DESC" } else { "" }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("ORDER BY {keys}"));
        }
        format!("{head} OVER ({})", parts.join(" "))
    }

    const COMPARISONS: [&str; 6] = ["==", "!=", "<", "<=", ">", ">="];
    const OPERATORS: [&str; 11] = ["==", "!=", "<", "<=", ">", ">=", "+", "-", "*", "and", "or"];
    const FUNCTIONS: [&str; 10] = [
        "sum",
        "count",
        "min",
        "max",
        "date_trunc",
        "row_number",
        "rank",
        "lag",
        "lead",
        "upper",
    ];

    fn word() -> BoxedStrategy<String> {
        "[a-z_][a-z0-9_]{0,5}"
            .prop_filter("a keyword is not a name", |word| {
                !RESERVED.contains(&word.as_str())
            })
            .boxed()
    }

    fn call(name: &str, args: Vec<Ex>, distinct: bool, over: Option<Over>) -> Ex {
        let qualifier = [CallQualifier::Plain, CallQualifier::Distinct][usize::from(distinct)];
        Ex::Call(Call {
            name: name.to_owned(),
            args,
            qualifier,
            over,
            at: 0,
        })
    }

    fn key(ex: BoxedStrategy<Ex>) -> BoxedStrategy<Ex> {
        ex.prop_filter("a key is not a constant", |ex| !constant(ex))
            .boxed()
    }

    fn over(ex: BoxedStrategy<Ex>) -> impl Strategy<Value = Over> {
        (
            vec(key(ex.clone()), 0..2),
            vec((key(ex), any::<bool>()), 0..2),
        )
            .prop_map(|(partition, order)| Over { partition, order })
    }

    /// Row expressions over `columns`, up to three levels deep.
    fn expression(columns: BoxedStrategy<Ex>) -> BoxedStrategy<Ex> {
        let leaf = prop_oneof![
            4 => columns,
            1 => "[0-9]{1,4}(\\.[0-9]{1,2})?".prop_map(Ex::Number),
            1 => "[a-z '%-]{0,6}".prop_map(Ex::Text),
            1 => any::<bool>().prop_map(Ex::Bool),
            1 => Just(Ex::Null),
        ];
        leaf.prop_recursive(3, 16, 3, |inner| {
            prop_oneof![
                inner.clone().prop_map(|ex| Ex::Not(Box::new(ex))),
                inner.clone().prop_map(|ex| Ex::Negate(Box::new(ex))),
                (select(&OPERATORS[..]), inner.clone(), inner.clone())
                    .prop_filter(
                        "a comparison with a NULL literal refuses",
                        |(op, left, right)| {
                            !(COMPARISONS.contains(op)
                                && (matches!(left, Ex::Null) || matches!(right, Ex::Null)))
                        }
                    )
                    .prop_map(|(op, left, right)| Ex::Binary(op, Box::new(left), Box::new(right))),
                (inner.clone(), any::<bool>())
                    .prop_map(|(ex, negated)| Ex::IsNull(Box::new(ex), negated)),
                (inner.clone(), inner.clone(), inner.clone()).prop_map(|(c, t, e)| Ex::Case(
                    Box::new(c),
                    Box::new(t),
                    Box::new(e)
                )),
                vec(inner.clone(), 2..4).prop_map(Ex::Coalesce),
                (
                    select(&FUNCTIONS[..]),
                    vec(inner.clone(), 0..3),
                    0u8..3,
                    option::of(over(inner)),
                )
                    .prop_map(|(name, args, raw, over)| {
                        let qualifier = match (raw, args.is_empty()) {
                            (1, true) => CallQualifier::Star,
                            (2, false) => CallQualifier::Distinct,
                            _ => CallQualifier::Plain,
                        };
                        Ex::Call(Call {
                            name: name.to_owned(),
                            args,
                            qualifier,
                            over,
                            at: 0,
                        })
                    }),
            ]
        })
        .boxed()
    }

    fn any_select() -> impl Strategy<Value = Select> {
        let column = (option::of(word()), word())
            .prop_map(|(alias, column)| Ex::Column(alias, column))
            .boxed();
        let ex = expression(column);
        let item = prop_oneof![
            1 => Just(Item { ex: Ex::Null, alias: None, star: true, at: 0 }),
            6 => (ex.clone(), option::of(word()))
                .prop_map(|(ex, alias)| Item { ex, alias, star: false, at: 0 }),
        ];
        let source =
            ("[A-Za-z][A-Za-z0-9_.]{0,8}", word()).prop_map(|(name, alias)| Source { name, alias });
        let join =
            (source.clone(), any::<bool>(), ex.clone()).prop_map(|(source, left, on)| JoinClause {
                source,
                left,
                on,
                at: 0,
            });
        (
            vec(item, 1..4),
            source,
            vec(join, 0..3),
            option::of(ex.clone()),
            vec(key(ex), 0..3),
        )
            .prop_map(|(items, from, joins, filter, keys)| Select {
                items,
                from,
                joins,
                filter,
                group_by: keys.into_iter().map(|key| (key, 0)).collect(),
            })
    }

    fn column(alias: &str, name: &str) -> Ex {
        Ex::Column(Some(alias.to_owned()), name.to_owned())
    }

    fn aliased(index: usize, ex: Ex) -> Item {
        Item {
            ex,
            alias: Some(format!("a{index}")),
            star: false,
            at: 0,
        }
    }

    /// In-dialect queries over the shop catalog: a projection, a grouped
    /// query or a window, with up to two declared joins and an optional filter.
    fn shop_query() -> impl Strategy<Value = Vec<Select>> {
        (0..3_usize, any::<bool>()).prop_flat_map(|(joins, left)| {
            let mut names = vec![
                ("o", "id"),
                ("o", "amount"),
                ("o", "rate"),
                ("o", "note"),
                ("o", "placed_at"),
            ];
            let mut clauses = Vec::new();
            if joins >= 1 {
                names.extend([("c", "id"), ("c", "email"), ("c", "region")]);
                clauses.push(JoinClause {
                    source: Source {
                        name: "shop.Customer".to_owned(),
                        alias: "c".to_owned(),
                    },
                    left,
                    on: Ex::Binary(
                        "==",
                        Box::new(column("o", "customer")),
                        Box::new(column("c", "id")),
                    ),
                    at: 0,
                });
            }
            if joins >= 2 {
                names.extend([("l", "id"), ("l", "email"), ("l", "source")]);
                clauses.push(JoinClause {
                    source: Source {
                        name: "shop.Lead".to_owned(),
                        alias: "l".to_owned(),
                    },
                    left: false,
                    on: Ex::Binary(
                        "==",
                        Box::new(column("l", "email")),
                        Box::new(column("c", "email")),
                    ),
                    at: 0,
                });
            }
            let columns = select(names)
                .prop_map(|(alias, name)| column(alias, name))
                .boxed();
            let ex = expression(columns.clone());
            let week = call(
                "date_trunc",
                vec![Ex::Text("week".to_owned()), column("o", "placed_at")],
                false,
                None,
            );
            let projection = vec(ex.clone(), 1..4)
                .prop_map(|items| -> (Vec<Item>, Vec<Ex>) {
                    (
                        items
                            .into_iter()
                            .enumerate()
                            .map(|(i, ex)| aliased(i, ex))
                            .collect(),
                        Vec::new(),
                    )
                })
                .boxed();
            let grouped = (
                vec(prop_oneof![3 => columns.clone(), 1 => Just(week)], 1..3),
                vec(
                    (
                        select(&["sum", "count", "min", "max"][..]),
                        columns.clone(),
                        any::<bool>(),
                    ),
                    0..3,
                ),
            )
                .prop_map(|(keys, measures)| -> (Vec<Item>, Vec<Ex>) {
                    let mut items: Vec<Item> = keys
                        .iter()
                        .cloned()
                        .enumerate()
                        .map(|(i, key)| aliased(i, key))
                        .collect();
                    for (function, measured, distinct) in measures {
                        let distinct = distinct && function == "count";
                        items.push(aliased(
                            items.len(),
                            call(function, vec![measured], distinct, None),
                        ));
                    }
                    (items, keys)
                })
                .boxed();
            let windowed = (
                vec(columns.clone(), 1..3),
                select(&["row_number", "rank", "lag", "sum"][..]),
                columns.clone(),
                columns,
            )
                .prop_map(
                    |(plain, function, partition, value)| -> (Vec<Item>, Vec<Ex>) {
                        let args = if matches!(function, "lag" | "sum") {
                            vec![value]
                        } else {
                            Vec::new()
                        };
                        let over = Over {
                            partition: vec![partition],
                            order: vec![(column("o", "id"), false)],
                        };
                        let mut items: Vec<Item> = plain
                            .into_iter()
                            .enumerate()
                            .map(|(i, ex)| aliased(i, ex))
                            .collect();
                        items.push(aliased(
                            items.len(),
                            call(function, args, false, Some(over)),
                        ));
                        (items, Vec::new())
                    },
                )
                .boxed();
            (prop_oneof![projection, grouped, windowed], option::of(ex)).prop_map(
                move |((items, keys), filter): ((Vec<Item>, Vec<Ex>), Option<Ex>)| {
                    vec![Select {
                        items,
                        from: Source {
                            name: "shop.Order".to_owned(),
                            alias: "o".to_owned(),
                        },
                        joins: clauses.clone(),
                        filter,
                        group_by: keys.into_iter().map(|key| (key, 0)).collect(),
                    }]
                },
            )
        })
    }

    fn entity(name: &str, object_type: Value) -> ArtifactEnvelope {
        let mut object_type = object_type;
        object_type["name"] = json!(name);
        serde_json::from_value(json!({
            "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
            "namespace": "shop", "name": name, "version": "0.1.0", "lifecycle": "draft",
            "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {"entityVersion": "2.0", "objectType": object_type}
        }))
        .expect("entity")
    }

    fn pool() -> Vec<ArtifactEnvelope> {
        vec![
            entity(
                "shop.Customer",
                json!({
                    "properties": [
                        {"id": "email", "type": {"kind": "text"}},
                        {"id": "region", "type": {"kind": "text"}}
                    ],
                    "identity": [{"name": "email", "properties": ["email"]}]
                }),
            ),
            entity(
                "shop.Order",
                json!({
                    "properties": [
                        {"id": "placed_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                        {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}},
                        {"id": "rate", "type": {"kind": "decimal", "scale": 4}},
                        {"id": "note", "constraints": {"nullable": true}, "type": {"kind": "text"}}
                    ],
                    "links": [{"id": "customer", "target": "shop.Customer",
                        "cardinality": {"to": "one", "from": "many"}}]
                }),
            ),
            entity(
                "shop.Lead",
                json!({
                    "properties": [
                        {"id": "email", "type": {"kind": "text"}},
                        {"id": "source", "type": {"kind": "text"}}
                    ]
                }),
            ),
        ]
    }

    fn compile(text: &str) -> Result<Value, Vec<Diagnostic>> {
        sql_artifact(
            text,
            &SqlMeta {
                id: "shop.sql_view",
                title: "SQL view",
                version: "0.1.0",
                scope: json!({"orgId": "org_demo", "environmentId": "dev"}),
            },
            &pool(),
            &BTreeSet::new(),
        )
    }

    fn registered(found: &[Diagnostic]) -> Result<(), TestCaseError> {
        prop_assert!(!found.is_empty(), "a refusal names at least one code");
        for diagnostic in found {
            prop_assert!(
                codes::lookup(diagnostic.code.as_str()).is_some(),
                "unregistered code {}",
                diagnostic.code.as_str()
            );
        }
        Ok(())
    }

    const SOUP: [&str; 48] = [
        "SELECT",
        "FROM",
        "\"shop.Order\"",
        "\"shop.Customer\"",
        "o",
        "c",
        "AS",
        "o.amount",
        "o.note",
        "o.placed_at",
        "o.customer",
        "c.id",
        "c.region",
        ",",
        "(",
        ")",
        "=",
        "<>",
        "<",
        ">=",
        "+",
        "-",
        "*",
        "/",
        "AND",
        "OR",
        "NOT",
        "IS",
        "NULL",
        "JOIN",
        "LEFT",
        "ON",
        "WHERE",
        "GROUP",
        "BY",
        "SUM",
        "COUNT",
        "DATE_TRUNC",
        "'week'",
        "OVER",
        "PARTITION",
        "ORDER",
        "UNION",
        "ALL",
        "CASE",
        "WHEN",
        "1",
        ";",
    ];

    /// `ex` reads a column that cannot be resolved in `scope`.
    fn pathless(ex: &Ex, scope: &Scope) -> bool {
        match ex {
            Ex::Column(alias, column) => scope.column(alias.as_deref(), column, 0).is_err(),
            Ex::Not(inner) | Ex::Negate(inner) | Ex::IsNull(inner, _) => pathless(inner, scope),
            Ex::Binary(_, left, right) => pathless(left, scope) || pathless(right, scope),
            Ex::Case(condition, then, otherwise) => {
                pathless(condition, scope) || pathless(then, scope) || pathless(otherwise, scope)
            }
            Ex::Coalesce(args) => args.iter().any(|arg| pathless(arg, scope)),
            Ex::Call(call) => call.args.iter().any(|arg| pathless(arg, scope)),
            Ex::Text(_) | Ex::Number(_) | Ex::Bool(_) | Ex::Null => false,
        }
    }

    /// `ex` holds a text with both quote kinds, which no ZEN literal holds.
    fn unquotable(ex: &Ex) -> bool {
        match ex {
            Ex::Text(text) => text.contains('"') && text.contains('\''),
            Ex::Not(inner) | Ex::Negate(inner) | Ex::IsNull(inner, _) => unquotable(inner),
            Ex::Binary(_, left, right) => unquotable(left) || unquotable(right),
            Ex::Case(condition, then, otherwise) => {
                unquotable(condition) || unquotable(then) || unquotable(otherwise)
            }
            Ex::Coalesce(args) => args.iter().any(unquotable),
            Ex::Call(call) => call.args.iter().any(unquotable),
            Ex::Column(..) | Ex::Number(_) | Ex::Bool(_) | Ex::Null => false,
        }
    }

    /// Column names that are plain SQL identifiers but name ZEN keywords,
    /// builtins and the row root.
    const TRICKY: [&str; 20] = [
        "amount",
        "input",
        "null",
        "true",
        "false",
        "and",
        "or",
        "not",
        "in",
        "len",
        "map",
        "some",
        "none",
        "all",
        "date",
        "d",
        "_",
        "__proto__",
        "Amount",
        "x1",
    ];

    /// Row expressions over adversarial names and text: ZEN keywords as
    /// (quoted) column names, and text with quotes, backslashes, template
    /// markers, control characters and non-ASCII.
    fn adversarial_expression() -> BoxedStrategy<Ex> {
        let columns = (option::of(Just("o".to_owned())), select(&TRICKY[..]))
            .prop_map(|(alias, column)| Ex::Column(alias, column.to_owned()))
            .boxed();
        let leaf = prop_oneof![
            3 => columns,
            1 => "[0-9]{1,4}(\\.[0-9]{1,2})?".prop_map(Ex::Number),
            2 => "[a-z\"\\\\'`$}{\n\t é漢😀-]{0,8}".prop_map(Ex::Text),
            1 => any::<bool>().prop_map(Ex::Bool),
            1 => Just(Ex::Null),
        ];
        leaf.prop_recursive(3, 16, 3, |inner| {
            prop_oneof![
                inner.clone().prop_map(|ex| Ex::Not(Box::new(ex))),
                inner.clone().prop_map(|ex| Ex::Negate(Box::new(ex))),
                (select(&OPERATORS[..]), inner.clone(), inner.clone())
                    .prop_filter(
                        "a comparison with a NULL literal refuses",
                        |(op, left, right)| {
                            !(COMPARISONS.contains(op)
                                && (matches!(left, Ex::Null) || matches!(right, Ex::Null)))
                        }
                    )
                    .prop_map(|(op, left, right)| Ex::Binary(op, Box::new(left), Box::new(right))),
                (inner.clone(), any::<bool>())
                    .prop_map(|(ex, negated)| Ex::IsNull(Box::new(ex), negated)),
                (inner.clone(), inner.clone(), inner.clone()).prop_map(|(c, t, e)| Ex::Case(
                    Box::new(c),
                    Box::new(t),
                    Box::new(e)
                )),
                vec(inner, 2..4).prop_map(Ex::Coalesce),
            ]
        })
        .boxed()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// `zen()` builds ZEN text; this proves the text means the SQL. A
        /// query filtering and projecting adversarial expressions is lowered,
        /// and each emitted ZEN expression, parsed by the engine's own ZEN
        /// parser, equals the parsed SQL expression node for node: the same
        /// operators, column references, literals and null handling.
        #[test]
        fn emitted_zen_parses_to_the_sql_tree(
            filter in adversarial_expression(),
            value in adversarial_expression(),
        ) {
            let sql = format!(
                "SELECT {} AS v FROM \"shop.Order\" AS o WHERE {}",
                print_ex_with(&value, true),
                print_ex_with(&filter, true)
            );
            let parsed = parse(&sql).map_err(|refused| {
                TestCaseError::fail(format!("{sql}: {} at {}", refused.message, refused.at))
            })?;
            let select = parsed.first().expect("one select");
            let scope = Scope {
                aliases: std::collections::BTreeMap::from([(
                    "o".to_owned(),
                    ("shop.Order".to_owned(), String::new()),
                )]),
                base: "o".to_owned(),
                columns: std::collections::BTreeMap::new(),
                column_types: std::collections::BTreeMap::new(),
            };
            let catalog = EffectiveCatalog::from_artifacts_with_registry(&pool(), &BTreeSet::new());
            let plan = match lower_sql(&sql, &catalog) {
                Ok(plan) => plan,
                Err(found) => {
                    prop_assert!(
                        unquotable(&filter)
                            || unquotable(&value)
                            || pathless(&filter, &scope)
                            || pathless(&value, &scope),
                        "{}: {:?}",
                        sql,
                        found
                    );
                    prop_assert!(found.iter().all(|d| d.code.as_str() == super::SQL_UNSUPPORTED));
                    return Ok(());
                }
            };
            let nodes = plan.nodes.as_object().expect("nodes");
            let predicate: norn_ir::v2::core::CoreProgram = serde_json::from_value(
                nodes
                    .values()
                    .find(|node| node["op"] == "filter")
                    .and_then(|node| node.get("predicate"))
                    .expect("a filter node")
                    .clone(),
            )
            .expect("filter CoreProgram");
            let projected: norn_ir::v2::core::CoreProgram = serde_json::from_value(
                nodes
                    .values()
                    .filter(|node| node["op"] == "project")
                    .flat_map(|node| node["columns"].as_array().into_iter().flatten())
                    .find(|column| column["name"] == "v")
                    .and_then(|column| column.get("expression"))
                    .expect("the projected value")
                    .clone(),
            )
            .expect("projected CoreProgram");
            for (program, ex) in [(&predicate, select.filter.as_ref().expect("filter")), (&projected, &select.items[0].ex)] {
                let tree = norn_expr::row_expression(program, "input");
                prop_assert_eq!(tree, expected(ex, &scope), "SQL {} lowered to {:?}", sql, program);
            }
        }

        /// print → parse → print is the identity: the parser reads every
        /// construct of the dialect as written, with nothing dropped.
        #[test]
        fn a_printed_query_parses_back_to_itself(query in vec(any_select(), 1..3)) {
            let text = print_query(&query);
            let parsed = parse(&text).map_err(|refused| {
                TestCaseError::fail(format!("{text}: {} at {}", refused.message, refused.at))
            })?;
            prop_assert_eq!(print_query(&parsed), text);
        }

        /// Every query the parser accepts lowers to a plan that the checker
        /// admits or refuses with a registered code.
        #[test]
        fn an_accepted_query_is_admitted_or_refused_with_a_registered_code(query in shop_query()) {
            let text = print_query(&query);
            prop_assert!(parse(&text).is_ok(), "the parser refused its own print: {}", text);
            match compile(&text) {
                Ok(artifact) => {
                    prop_assert_eq!(artifact["payload"]["calc"]["kind"].as_str(), Some("relational"));
                }
                Err(found) => registered(&found)?,
            }
        }

        /// No text panics the dialect or the checker behind it; anything
        /// refused is refused with a registered code.
        #[test]
        fn no_text_panics_and_every_refusal_is_registered(
            text in prop_oneof![
                "\\PC{0,80}",
                vec(select(&SOUP[..]), 0..30).prop_map(|tokens| tokens.join(" ")),
            ]
        ) {
            if let Err(found) = compile(&text) {
                registered(&found)?;
            }
        }
    }
}
