//! Primitive 1: [`CanonicalNormalizer`] — name-independent canonical form for
//! ZEN boolean, comparison, and arithmetic expressions (`#46`).
//!
//! Performs alpha-renaming of variable/property paths (`v0`, `v1`, ...),
//! constant folding, De Morgan's laws, comparison orientation (`>` → `<`,
//! `>=` → `<=`), subtraction-to-negated-addition, associative flattening,
//! deduplication, and deterministic lexicographic operand ordering so two
//! semantically equivalent predicates with different field names normalize to
//! the exact same [`NormExpr`] and SHA-256 digest.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sha2::{Digest, Sha256};

/// Maximum AST recursion depth permitted during normalization (guaranteed termination).
const MAX_DEPTH: usize = 64;

/// Canonical, alpha-renamed expression AST.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum NormExpr {
    /// Boolean literal.
    Bool(bool),
    /// Exact integer literal.
    Int(i128),
    /// String literal.
    Str(String),
    /// Null literal.
    Null,
    /// Alpha-renamed variable slot (`v0`, `v1`, ...).
    Var(usize),
    /// Logical negation.
    Not(Box<Self>),
    /// Arithmetic negation.
    Neg(Box<Self>),
    /// Flattened, sorted, deduplicated logical conjunction.
    And(Vec<Self>),
    /// Flattened, sorted, deduplicated logical disjunction.
    Or(Vec<Self>),
    /// Flattened, sorted arithmetic sum (`a - b` is `Add([a, Neg(b)])`).
    Add(Vec<Self>),
    /// Flattened, sorted arithmetic product.
    Mul(Vec<Self>),
    /// Symmetric equality (`lhs <= rhs`).
    Eq(Box<Self>, Box<Self>),
    /// Symmetric inequality (`lhs <= rhs`).
    Ne(Box<Self>, Box<Self>),
    /// Strictly less than (`lhs < rhs`).
    Lt(Box<Self>, Box<Self>),
    /// Less than or equal (`lhs <= rhs`).
    Le(Box<Self>, Box<Self>),
    /// Pure function/builtin call with normalized arguments.
    Call(String, Vec<Self>),
    /// Opaque fallback for syntax outside the algebraic core.
    Raw(String),
}

/// Output of normalizing one source expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedExpr {
    /// Original source expression text.
    pub source: String,
    /// Canonical alpha-renamed AST.
    pub expr: NormExpr,
    /// Deterministic canonical printed representation.
    pub canonical: String,
    /// Lowercase hex SHA-256 digest of `canonical`.
    pub digest: String,
    /// Original variable path → alpha slot index.
    pub var_map: BTreeMap<String, usize>,
    /// Literal integer thresholds paired with the variable slot they constrain.
    pub thresholds: Vec<(usize, i128)>,
}

/// Pure, deterministic normalizer for ZEN expressions.
#[derive(Debug, Default)]
pub struct CanonicalNormalizer;

impl CanonicalNormalizer {
    /// Normalize a ZEN expression string into a canonical [`NormalizedExpr`].
    #[must_use]
    pub fn normalize(source: &str) -> NormalizedExpr {
        let mut var_map = BTreeMap::new();
        Self::normalize_with_var_map(source, &mut var_map)
    }

    /// Normalize `source` using a caller-supplied `var_map` so multiple
    /// same-scope predicates share identical slot indices for shared field paths.
    pub(crate) fn normalize_with_var_map(
        source: &str,
        var_map: &mut BTreeMap<String, usize>,
    ) -> NormalizedExpr {
        let trimmed = source.trim();
        let tokens = tokenize(trimmed);
        let mut parser = Parser {
            tokens: &tokens,
            pos: 0,
            depth: 0,
        };
        let raw_ast = match parser.parse_or() {
            Some(ast) if parser.pos == tokens.len() => ast,
            _ => RawAst::Raw(trimmed.to_owned()),
        };
        let simplified = simplify_raw(raw_ast, 0);
        let mut next_slot = var_map.len();
        let alpha = alpha_rename(simplified, var_map, &mut next_slot);
        let expr = canonicalize(alpha, 0);
        let mut thresholds = Vec::new();
        collect_thresholds(&expr, &mut thresholds);
        thresholds.sort_unstable();
        thresholds.dedup();
        let canonical = render(&expr);
        let digest = sha256_hex(canonical.as_bytes());
        NormalizedExpr {
            source: trimmed.to_owned(),
            expr,
            canonical,
            digest,
            var_map: var_map.clone(),
            thresholds,
        }
    }
}

/// Compute lowercase hex SHA-256 digest of bytes.
#[must_use]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible"
        )]
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Int(i128),
    Str(String),
    LParen,
    RParen,
    Comma,
    And,
    Or,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
}

fn tokenize(input: &str) -> Vec<Token> {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(&b) = bytes.get(i) else {
            break;
        };
        if b.is_ascii_whitespace() {
            i = i.saturating_add(1);
            continue;
        }
        let next = bytes.get(i.saturating_add(1)).copied();
        if let Some((tok, step)) = two_char_token(b, next) {
            out.push(tok);
            i = i.saturating_add(step);
            continue;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            i = i.saturating_add(1);
            let start = i;
            while i < bytes.len() && bytes.get(i).copied() != Some(quote) {
                if bytes.get(i).copied() == Some(b'\\') {
                    i = i.saturating_add(2);
                } else {
                    i = i.saturating_add(1);
                }
            }
            let text = input.get(start..i).unwrap_or_default().to_owned();
            out.push(Token::Str(text));
            i = i.saturating_add(1);
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i = i.saturating_add(1);
            }
            if bytes.get(i).copied() == Some(b'.') {
                return Vec::new();
            }
            let Ok(num) = input.get(start..i).unwrap_or_default().parse::<i128>() else {
                return Vec::new();
            };
            out.push(Token::Int(num));
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while bytes
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.')
            {
                i = i.saturating_add(1);
            }
            let ident = input.get(start..i).unwrap_or_default();
            match ident {
                "and" => out.push(Token::And),
                "or" => out.push(Token::Or),
                "not" => out.push(Token::Not),
                _ => out.push(Token::Ident(ident.to_owned())),
            }
            continue;
        }
        return Vec::new();
    }
    out
}

fn two_char_token(b: u8, next: Option<u8>) -> Option<(Token, usize)> {
    match (b, next) {
        (b'&', Some(b'&')) => Some((Token::And, 2)),
        (b'|', Some(b'|')) => Some((Token::Or, 2)),
        (b'=', Some(b'=')) => Some((Token::Eq, 2)),
        (b'!', Some(b'=')) => Some((Token::Ne, 2)),
        (b'<', Some(b'=')) => Some((Token::Le, 2)),
        (b'>', Some(b'=')) => Some((Token::Ge, 2)),
        (b'(', _) => Some((Token::LParen, 1)),
        (b')', _) => Some((Token::RParen, 1)),
        (b',', _) => Some((Token::Comma, 1)),
        (b'!', _) => Some((Token::Not, 1)),
        (b'<', _) => Some((Token::Lt, 1)),
        (b'>', _) => Some((Token::Gt, 1)),
        (b'+', _) => Some((Token::Plus, 1)),
        (b'-', _) => Some((Token::Minus, 1)),
        (b'*', _) => Some((Token::Star, 1)),
        _ => None,
    }
}

#[derive(Debug, Clone)]
enum RawAst {
    Bool(bool),
    Int(i128),
    Str(String),
    Null,
    Ident(String),
    Not(Box<Self>),
    Neg(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Add(Box<Self>, Box<Self>),
    Sub(Box<Self>, Box<Self>),
    Mul(Box<Self>, Box<Self>),
    Eq(Box<Self>, Box<Self>),
    Ne(Box<Self>, Box<Self>),
    Lt(Box<Self>, Box<Self>),
    Le(Box<Self>, Box<Self>),
    Gt(Box<Self>, Box<Self>),
    Ge(Box<Self>, Box<Self>),
    Call(String, Vec<Self>),
    Raw(String),
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos = self.pos.saturating_add(1);
        Some(tok)
    }

    fn parse_or(&mut self) -> Option<RawAst> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth = self.depth.saturating_add(1);
        let mut lhs = self.parse_and()?;
        let mut steps = 0usize;
        while self.peek() == Some(&Token::Or) {
            steps = steps.saturating_add(1);
            if steps >= MAX_DEPTH {
                self.depth = self.depth.saturating_sub(1);
                return None;
            }
            self.bump();
            let rhs = self.parse_and()?;
            lhs = RawAst::Or(Box::new(lhs), Box::new(rhs));
        }
        self.depth = self.depth.saturating_sub(1);
        Some(lhs)
    }

    fn parse_and(&mut self) -> Option<RawAst> {
        let mut lhs = self.parse_cmp()?;
        let mut steps = 0usize;
        while self.peek() == Some(&Token::And) {
            steps = steps.saturating_add(1);
            if steps >= MAX_DEPTH {
                return None;
            }
            self.bump();
            let rhs = self.parse_cmp()?;
            lhs = RawAst::And(Box::new(lhs), Box::new(rhs));
        }
        Some(lhs)
    }

    fn parse_cmp(&mut self) -> Option<RawAst> {
        let lhs = self.parse_add()?;
        let op = match self.peek() {
            Some(Token::Eq | Token::Ne | Token::Lt | Token::Le | Token::Gt | Token::Ge) => {
                self.bump().cloned()
            }
            _ => return Some(lhs),
        };
        let rhs = self.parse_add()?;
        match op {
            Some(Token::Eq) => Some(RawAst::Eq(Box::new(lhs), Box::new(rhs))),
            Some(Token::Ne) => Some(RawAst::Ne(Box::new(lhs), Box::new(rhs))),
            Some(Token::Lt) => Some(RawAst::Lt(Box::new(lhs), Box::new(rhs))),
            Some(Token::Le) => Some(RawAst::Le(Box::new(lhs), Box::new(rhs))),
            Some(Token::Gt) => Some(RawAst::Gt(Box::new(lhs), Box::new(rhs))),
            Some(Token::Ge) => Some(RawAst::Ge(Box::new(lhs), Box::new(rhs))),
            _ => None,
        }
    }

    fn parse_add(&mut self) -> Option<RawAst> {
        let mut lhs = self.parse_mul()?;
        let mut steps = 0usize;
        loop {
            match self.peek() {
                Some(Token::Plus) => {
                    steps = steps.saturating_add(1);
                    if steps >= MAX_DEPTH {
                        return None;
                    }
                    self.bump();
                    lhs = RawAst::Add(Box::new(lhs), Box::new(self.parse_mul()?));
                }
                Some(Token::Minus) => {
                    steps = steps.saturating_add(1);
                    if steps >= MAX_DEPTH {
                        return None;
                    }
                    self.bump();
                    lhs = RawAst::Sub(Box::new(lhs), Box::new(self.parse_mul()?));
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_mul(&mut self) -> Option<RawAst> {
        let mut lhs = self.parse_unary()?;
        let mut steps = 0usize;
        while self.peek() == Some(&Token::Star) {
            steps = steps.saturating_add(1);
            if steps >= MAX_DEPTH {
                return None;
            }
            self.bump();
            lhs = RawAst::Mul(Box::new(lhs), Box::new(self.parse_unary()?));
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<RawAst> {
        let mut prefixes = Vec::new();
        loop {
            match self.peek() {
                Some(Token::Not) => {
                    if prefixes.len() >= MAX_DEPTH {
                        return None;
                    }
                    self.bump();
                    prefixes.push(true);
                }
                Some(Token::Minus) => {
                    if prefixes.len() >= MAX_DEPTH {
                        return None;
                    }
                    self.bump();
                    prefixes.push(false);
                }
                _ => break,
            }
        }
        let mut expr = self.parse_primary()?;
        for is_not in prefixes.into_iter().rev() {
            expr = if is_not {
                RawAst::Not(Box::new(expr))
            } else {
                RawAst::Neg(Box::new(expr))
            };
        }
        Some(expr)
    }

    fn parse_primary(&mut self) -> Option<RawAst> {
        match self.bump()?.clone() {
            Token::Int(n) => Some(RawAst::Int(n)),
            Token::Str(s) => Some(RawAst::Str(s)),
            Token::Ident(name) => {
                if self.peek() == Some(&Token::LParen) {
                    self.bump();
                    let mut args = Vec::new();
                    if self.peek() != Some(&Token::RParen) {
                        loop {
                            args.push(self.parse_or()?);
                            if self.peek() == Some(&Token::Comma) {
                                self.bump();
                            } else {
                                break;
                            }
                        }
                    }
                    if self.bump() != Some(&Token::RParen) {
                        return None;
                    }
                    return Some(RawAst::Call(name, args));
                }
                match name.as_str() {
                    "true" => Some(RawAst::Bool(true)),
                    "false" => Some(RawAst::Bool(false)),
                    "null" => Some(RawAst::Null),
                    _ => Some(RawAst::Ident(name)),
                }
            }
            Token::LParen => {
                let inner = self.parse_or()?;
                if self.bump() != Some(&Token::RParen) {
                    return None;
                }
                Some(inner)
            }
            Token::RParen
            | Token::Comma
            | Token::And
            | Token::Or
            | Token::Not
            | Token::Eq
            | Token::Ne
            | Token::Lt
            | Token::Le
            | Token::Gt
            | Token::Ge
            | Token::Plus
            | Token::Minus
            | Token::Star => None,
        }
    }
}

/// First normalization pass before alpha-renaming: orient comparisons, push
/// negations inward, and turn subtraction into addition of negation so the
/// variable-encounter order is already comparison-orientation independent.
fn simplify_raw(ast: RawAst, depth: usize) -> RawAst {
    if depth >= MAX_DEPTH {
        return ast;
    }
    let next = depth.saturating_add(1);
    match ast {
        RawAst::Gt(a, b) => RawAst::Lt(
            Box::new(simplify_raw(*b, next)),
            Box::new(simplify_raw(*a, next)),
        ),
        RawAst::Ge(a, b) => RawAst::Le(
            Box::new(simplify_raw(*b, next)),
            Box::new(simplify_raw(*a, next)),
        ),
        RawAst::Sub(a, b) => RawAst::Add(
            Box::new(simplify_raw(*a, next)),
            Box::new(RawAst::Neg(Box::new(simplify_raw(*b, next)))),
        ),
        RawAst::Not(inner) => simplify_raw_not(*inner, next),
        RawAst::Neg(inner) => simplify_raw_neg(*inner, next),
        RawAst::And(a, b) => RawAst::And(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Or(a, b) => RawAst::Or(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Add(a, b) => RawAst::Add(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Mul(a, b) => RawAst::Mul(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Eq(a, b) => RawAst::Eq(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Ne(a, b) => RawAst::Ne(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Lt(a, b) => RawAst::Lt(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Le(a, b) => RawAst::Le(
            Box::new(simplify_raw(*a, next)),
            Box::new(simplify_raw(*b, next)),
        ),
        RawAst::Call(name, args) => RawAst::Call(
            name,
            args.into_iter().map(|a| simplify_raw(a, next)).collect(),
        ),
        leaf @ (RawAst::Bool(_)
        | RawAst::Int(_)
        | RawAst::Str(_)
        | RawAst::Null
        | RawAst::Ident(_)
        | RawAst::Raw(_)) => leaf,
    }
}

fn simplify_raw_not(inner: RawAst, next: usize) -> RawAst {
    match simplify_raw(inner, next) {
        RawAst::Bool(b) => RawAst::Bool(!b),
        RawAst::Not(x) => *x,
        RawAst::And(a, b) => RawAst::Or(
            Box::new(simplify_raw(RawAst::Not(a), next)),
            Box::new(simplify_raw(RawAst::Not(b), next)),
        ),
        RawAst::Or(a, b) => RawAst::And(
            Box::new(simplify_raw(RawAst::Not(a), next)),
            Box::new(simplify_raw(RawAst::Not(b), next)),
        ),
        RawAst::Eq(a, b) => RawAst::Ne(a, b),
        RawAst::Ne(a, b) => RawAst::Eq(a, b),
        RawAst::Lt(a, b) => RawAst::Le(b, a),
        RawAst::Le(a, b) => RawAst::Lt(b, a),
        other @ (RawAst::Int(_)
        | RawAst::Str(_)
        | RawAst::Null
        | RawAst::Ident(_)
        | RawAst::Neg(_)
        | RawAst::Add(..)
        | RawAst::Sub(..)
        | RawAst::Mul(..)
        | RawAst::Gt(..)
        | RawAst::Ge(..)
        | RawAst::Call(..)
        | RawAst::Raw(_)) => RawAst::Not(Box::new(other)),
    }
}

fn simplify_raw_neg(inner: RawAst, next: usize) -> RawAst {
    match simplify_raw(inner, next) {
        RawAst::Int(n) => n
            .checked_neg()
            .map_or_else(|| RawAst::Neg(Box::new(RawAst::Int(n))), RawAst::Int),
        RawAst::Neg(x) => *x,
        other @ (RawAst::Bool(_)
        | RawAst::Str(_)
        | RawAst::Null
        | RawAst::Ident(_)
        | RawAst::Not(_)
        | RawAst::And(..)
        | RawAst::Or(..)
        | RawAst::Add(..)
        | RawAst::Sub(..)
        | RawAst::Mul(..)
        | RawAst::Eq(..)
        | RawAst::Ne(..)
        | RawAst::Lt(..)
        | RawAst::Le(..)
        | RawAst::Gt(..)
        | RawAst::Ge(..)
        | RawAst::Call(..)
        | RawAst::Raw(_)) => RawAst::Neg(Box::new(other)),
    }
}

fn alpha_rename(ast: RawAst, map: &mut BTreeMap<String, usize>, next: &mut usize) -> NormExpr {
    match ast {
        RawAst::Bool(b) => NormExpr::Bool(b),
        RawAst::Int(n) => NormExpr::Int(n),
        RawAst::Str(s) => NormExpr::Str(s),
        RawAst::Null => NormExpr::Null,
        RawAst::Ident(name) => {
            let slot = *map.entry(name).or_insert_with(|| {
                let assigned = *next;
                *next = next.saturating_add(1);
                assigned
            });
            NormExpr::Var(slot)
        }
        RawAst::Not(x) => NormExpr::Not(Box::new(alpha_rename(*x, map, next))),
        RawAst::Neg(x) => NormExpr::Neg(Box::new(alpha_rename(*x, map, next))),
        RawAst::And(a, b) => NormExpr::And(vec![
            alpha_rename(*a, map, next),
            alpha_rename(*b, map, next),
        ]),
        RawAst::Or(a, b) => NormExpr::Or(vec![
            alpha_rename(*a, map, next),
            alpha_rename(*b, map, next),
        ]),
        RawAst::Add(a, b) => NormExpr::Add(vec![
            alpha_rename(*a, map, next),
            alpha_rename(*b, map, next),
        ]),
        RawAst::Sub(a, b) => NormExpr::Add(vec![
            alpha_rename(*a, map, next),
            NormExpr::Neg(Box::new(alpha_rename(*b, map, next))),
        ]),
        RawAst::Mul(a, b) => NormExpr::Mul(vec![
            alpha_rename(*a, map, next),
            alpha_rename(*b, map, next),
        ]),
        RawAst::Eq(a, b) => NormExpr::Eq(
            Box::new(alpha_rename(*a, map, next)),
            Box::new(alpha_rename(*b, map, next)),
        ),
        RawAst::Ne(a, b) => NormExpr::Ne(
            Box::new(alpha_rename(*a, map, next)),
            Box::new(alpha_rename(*b, map, next)),
        ),
        RawAst::Lt(a, b) | RawAst::Gt(b, a) => NormExpr::Lt(
            Box::new(alpha_rename(*a, map, next)),
            Box::new(alpha_rename(*b, map, next)),
        ),
        RawAst::Le(a, b) | RawAst::Ge(b, a) => NormExpr::Le(
            Box::new(alpha_rename(*a, map, next)),
            Box::new(alpha_rename(*b, map, next)),
        ),
        RawAst::Call(name, args) => NormExpr::Call(
            name,
            args.into_iter()
                .map(|a| alpha_rename(a, map, next))
                .collect(),
        ),
        RawAst::Raw(raw) => NormExpr::Raw(raw),
    }
}

fn canonicalize(expr: NormExpr, depth: usize) -> NormExpr {
    if depth >= MAX_DEPTH {
        return expr;
    }
    let next = depth.saturating_add(1);
    match expr {
        NormExpr::And(items) => canon_bool_op(items, true, next),
        NormExpr::Or(items) => canon_bool_op(items, false, next),
        NormExpr::Add(items) => canon_add(items, next),
        NormExpr::Mul(items) => canon_mul(items, next),
        NormExpr::Eq(a, b) => canon_eq(canonicalize(*a, next), canonicalize(*b, next), false),
        NormExpr::Ne(a, b) => canon_eq(canonicalize(*a, next), canonicalize(*b, next), true),
        NormExpr::Lt(a, b) => canon_ord(canonicalize(*a, next), canonicalize(*b, next), true),
        NormExpr::Le(a, b) => canon_ord(canonicalize(*a, next), canonicalize(*b, next), false),
        NormExpr::Not(x) => match canonicalize(*x, next) {
            NormExpr::Bool(b) => NormExpr::Bool(!b),
            NormExpr::Not(inner) => *inner,
            other @ (NormExpr::Int(_)
            | NormExpr::Str(_)
            | NormExpr::Null
            | NormExpr::Var(_)
            | NormExpr::Neg(_)
            | NormExpr::And(_)
            | NormExpr::Or(_)
            | NormExpr::Add(_)
            | NormExpr::Mul(_)
            | NormExpr::Eq(..)
            | NormExpr::Ne(..)
            | NormExpr::Lt(..)
            | NormExpr::Le(..)
            | NormExpr::Call(..)
            | NormExpr::Raw(_)) => NormExpr::Not(Box::new(other)),
        },
        NormExpr::Neg(x) => match canonicalize(*x, next) {
            NormExpr::Int(n) => n
                .checked_neg()
                .map_or_else(|| NormExpr::Neg(Box::new(NormExpr::Int(n))), NormExpr::Int),
            NormExpr::Neg(inner) => *inner,
            other @ (NormExpr::Bool(_)
            | NormExpr::Str(_)
            | NormExpr::Null
            | NormExpr::Var(_)
            | NormExpr::Not(_)
            | NormExpr::And(_)
            | NormExpr::Or(_)
            | NormExpr::Add(_)
            | NormExpr::Mul(_)
            | NormExpr::Eq(..)
            | NormExpr::Ne(..)
            | NormExpr::Lt(..)
            | NormExpr::Le(..)
            | NormExpr::Call(..)
            | NormExpr::Raw(_)) => NormExpr::Neg(Box::new(other)),
        },
        NormExpr::Call(name, args) => NormExpr::Call(
            name,
            args.into_iter().map(|a| canonicalize(a, next)).collect(),
        ),
        leaf @ (NormExpr::Bool(_)
        | NormExpr::Int(_)
        | NormExpr::Str(_)
        | NormExpr::Null
        | NormExpr::Var(_)
        | NormExpr::Raw(_)) => leaf,
    }
}

fn canon_bool_op(items: Vec<NormExpr>, is_and: bool, depth: usize) -> NormExpr {
    let mut flat = Vec::new();
    for item in items {
        let c = canonicalize(item, depth);
        match (is_and, c) {
            (true, NormExpr::And(sub)) | (false, NormExpr::Or(sub)) => flat.extend(sub),
            (true, NormExpr::Bool(true)) | (false, NormExpr::Bool(false)) => {}
            (true, NormExpr::Bool(false)) => return NormExpr::Bool(false),
            (false, NormExpr::Bool(true)) => return NormExpr::Bool(true),
            (_, other) => flat.push(other),
        }
    }
    flat.sort();
    flat.dedup();
    for item in &flat {
        if let NormExpr::Not(inner) = item
            && flat.binary_search(inner.as_ref()).is_ok()
        {
            return NormExpr::Bool(!is_and);
        }
    }
    match flat.len() {
        0 => NormExpr::Bool(is_and),
        1 => flat.into_iter().next().unwrap_or(NormExpr::Bool(is_and)),
        _ if is_and => NormExpr::And(flat),
        _ => NormExpr::Or(flat),
    }
}

fn canon_add(items: Vec<NormExpr>, depth: usize) -> NormExpr {
    let mut flat = Vec::new();
    let mut const_sum: i128 = 0;
    let mut overflowed = false;
    for item in items {
        let c = canonicalize(item, depth);
        match c {
            NormExpr::Add(sub) => flat.extend(sub),
            NormExpr::Int(n) => {
                if let Some(sum) = const_sum.checked_add(n) {
                    const_sum = sum;
                } else {
                    overflowed = true;
                    flat.push(NormExpr::Int(n));
                }
            }
            other @ (NormExpr::Bool(_)
            | NormExpr::Str(_)
            | NormExpr::Null
            | NormExpr::Var(_)
            | NormExpr::Not(_)
            | NormExpr::Neg(_)
            | NormExpr::And(_)
            | NormExpr::Or(_)
            | NormExpr::Mul(_)
            | NormExpr::Eq(..)
            | NormExpr::Ne(..)
            | NormExpr::Lt(..)
            | NormExpr::Le(..)
            | NormExpr::Call(..)
            | NormExpr::Raw(_)) => flat.push(other),
        }
    }
    if const_sum != 0 || (flat.is_empty() && !overflowed) {
        flat.push(NormExpr::Int(const_sum));
    }
    flat.sort();
    match flat.len() {
        0 => NormExpr::Int(0),
        1 => flat.into_iter().next().unwrap_or(NormExpr::Int(0)),
        _ => NormExpr::Add(flat),
    }
}

fn canon_mul(items: Vec<NormExpr>, depth: usize) -> NormExpr {
    let mut flat = Vec::new();
    let mut const_prod: i128 = 1;
    for item in items {
        let c = canonicalize(item, depth);
        match c {
            NormExpr::Mul(sub) => flat.extend(sub),
            NormExpr::Int(0) => return NormExpr::Int(0),
            NormExpr::Int(n) => {
                if let Some(prod) = const_prod.checked_mul(n) {
                    const_prod = prod;
                } else {
                    flat.push(NormExpr::Int(n));
                }
            }
            other @ (NormExpr::Bool(_)
            | NormExpr::Str(_)
            | NormExpr::Null
            | NormExpr::Var(_)
            | NormExpr::Not(_)
            | NormExpr::Neg(_)
            | NormExpr::And(_)
            | NormExpr::Or(_)
            | NormExpr::Add(_)
            | NormExpr::Eq(..)
            | NormExpr::Ne(..)
            | NormExpr::Lt(..)
            | NormExpr::Le(..)
            | NormExpr::Call(..)
            | NormExpr::Raw(_)) => flat.push(other),
        }
    }
    if const_prod != 1 || flat.is_empty() {
        flat.push(NormExpr::Int(const_prod));
    }
    flat.sort();
    match flat.len() {
        0 => NormExpr::Int(1),
        1 => flat.into_iter().next().unwrap_or(NormExpr::Int(1)),
        _ => NormExpr::Mul(flat),
    }
}

fn canon_eq(a: NormExpr, b: NormExpr, negated: bool) -> NormExpr {
    if a == b {
        return NormExpr::Bool(!negated);
    }
    if let (NormExpr::Int(x), NormExpr::Int(y)) = (&a, &b) {
        return NormExpr::Bool((x == y) ^ negated);
    }
    if let (NormExpr::Str(x), NormExpr::Str(y)) = (&a, &b) {
        return NormExpr::Bool((x == y) ^ negated);
    }
    if let (NormExpr::Bool(x), NormExpr::Bool(y)) = (&a, &b) {
        return NormExpr::Bool((x == y) ^ negated);
    }
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    if negated {
        NormExpr::Ne(Box::new(lo), Box::new(hi))
    } else {
        NormExpr::Eq(Box::new(lo), Box::new(hi))
    }
}

fn canon_ord(a: NormExpr, b: NormExpr, strict: bool) -> NormExpr {
    if a == b {
        return NormExpr::Bool(!strict);
    }
    if let (NormExpr::Int(x), NormExpr::Int(y)) = (&a, &b) {
        return NormExpr::Bool(if strict { x < y } else { x <= y });
    }
    if strict {
        NormExpr::Lt(Box::new(a), Box::new(b))
    } else {
        NormExpr::Le(Box::new(a), Box::new(b))
    }
}

fn collect_thresholds(expr: &NormExpr, out: &mut Vec<(usize, i128)>) {
    match expr {
        NormExpr::Lt(a, b) | NormExpr::Le(a, b) | NormExpr::Eq(a, b) | NormExpr::Ne(a, b) => {
            if let (NormExpr::Var(v), NormExpr::Int(n)) | (NormExpr::Int(n), NormExpr::Var(v)) =
                (a.as_ref(), b.as_ref())
            {
                out.push((*v, *n));
            }
            collect_thresholds(a, out);
            collect_thresholds(b, out);
        }
        NormExpr::Not(x) | NormExpr::Neg(x) => collect_thresholds(x, out),
        NormExpr::And(xs)
        | NormExpr::Or(xs)
        | NormExpr::Add(xs)
        | NormExpr::Mul(xs)
        | NormExpr::Call(_, xs) => {
            for x in xs {
                collect_thresholds(x, out);
            }
        }
        NormExpr::Bool(_)
        | NormExpr::Int(_)
        | NormExpr::Str(_)
        | NormExpr::Null
        | NormExpr::Var(_)
        | NormExpr::Raw(_) => {}
    }
}

fn render(expr: &NormExpr) -> String {
    match expr {
        NormExpr::Bool(b) => b.to_string(),
        NormExpr::Int(n) => n.to_string(),
        NormExpr::Str(s) => format!("{s:?}"),
        NormExpr::Null => "null".to_owned(),
        NormExpr::Var(i) => format!("v{i}"),
        NormExpr::Not(x) => format!("(!{})", render(x)),
        NormExpr::Neg(x) => format!("(-{})", render(x)),
        NormExpr::And(xs) => join_op(" && ", xs),
        NormExpr::Or(xs) => join_op(" || ", xs),
        NormExpr::Add(xs) => join_op(" + ", xs),
        NormExpr::Mul(xs) => join_op(" * ", xs),
        NormExpr::Eq(a, b) => format!("({} == {})", render(a), render(b)),
        NormExpr::Ne(a, b) => format!("({} != {})", render(a), render(b)),
        NormExpr::Lt(a, b) => format!("({} < {})", render(a), render(b)),
        NormExpr::Le(a, b) => format!("({} <= {})", render(a), render(b)),
        NormExpr::Call(name, args) => {
            let rendered: Vec<String> = args.iter().map(render).collect();
            format!("{name}({})", rendered.join(", "))
        }
        NormExpr::Raw(raw) => format!("raw({raw:?})"),
    }
}

fn join_op(sep: &str, xs: &[NormExpr]) -> String {
    let rendered: Vec<String> = xs.iter().map(render).collect();
    format!("({})", rendered.join(sep))
}
