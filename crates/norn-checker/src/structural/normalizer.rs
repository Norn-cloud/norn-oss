//! Primitive 1: [`CanonicalNormalizer`] — name-independent canonical form for
//! ZEN boolean, comparison, and arithmetic expressions (`#46`).

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

mod typed;

const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum NormExpr {
    Bool(bool),
    Int(i128),
    Str(String),
    Null,
    Var(usize),
    Not(Box<Self>),
    Neg(Box<Self>),
    And(Vec<Self>),
    Or(Vec<Self>),
    Add(Vec<Self>),
    Mul(Vec<Self>),
    Eq(Box<Self>, Box<Self>),
    Ne(Box<Self>, Box<Self>),
    Lt(Box<Self>, Box<Self>),
    Le(Box<Self>, Box<Self>),
    Call(String, Vec<Self>),
    Raw(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedExpr {
    pub source: String,
    pub expr: NormExpr,
    pub canonical: String,
    pub digest: String,
    pub var_map: BTreeMap<String, usize>,
    pub thresholds: Vec<(usize, i128)>,
}

#[derive(Debug, Default)]
pub struct CanonicalNormalizer;

impl CanonicalNormalizer {
    #[must_use]
    pub fn normalize(source: &str) -> NormalizedExpr {
        let (mut var_map, trimmed) = (BTreeMap::new(), source.trim());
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
        Self::from_ast(trimmed, raw_ast, &mut var_map)
    }

    fn from_ast(
        trimmed: &str,
        raw_ast: RawAst,
        var_map: &mut BTreeMap<String, usize>,
    ) -> NormalizedExpr {
        let mut next = var_map.len();
        let alpha = alpha_rename(raw_ast, var_map, &mut next);
        Self::finish(trimmed, alpha, var_map)
    }

    fn finish(trimmed: &str, alpha: NormExpr, var_map: &BTreeMap<String, usize>) -> NormalizedExpr {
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

#[must_use]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    norn_canonical::hex::encode(&Sha256::digest(bytes))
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
    let (bytes, mut out, mut i) = (input.as_bytes(), Vec::new(), 0_usize);
    while let Some(&b) = bytes.get(i) {
        if b.is_ascii_whitespace() {
            i = i.saturating_add(1);
            continue;
        }
        if let Some((tok, step)) = match (b, bytes.get(i.saturating_add(1)).copied()) {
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
        } {
            out.push(tok);
            i = i.saturating_add(step);
        } else if b == b'"' || b == b'\'' {
            i = i.saturating_add(1);
            let start = i;
            while let Some(&cur) = bytes.get(i) {
                if cur == b {
                    break;
                }
                i = i.saturating_add(if cur == b'\\' { 2 } else { 1 });
            }
            out.push(Token::Str(
                input.get(start..i).unwrap_or_default().to_owned(),
            ));
            i = i.saturating_add(1);
        } else if b.is_ascii_digit() {
            let start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i = i.saturating_add(1);
            }
            let Ok(num) = input.get(start..i).unwrap_or_default().parse::<i128>() else {
                return Vec::new();
            };
            if bytes.get(i).copied() == Some(b'.') {
                return Vec::new();
            }
            out.push(Token::Int(num));
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while bytes
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.'))
            {
                i = i.saturating_add(1);
            }
            let ident = input.get(start..i).unwrap_or_default();
            out.push(match ident {
                "and" => Token::And,
                "or" => Token::Or,
                "not" => Token::Not,
                _ => Token::Ident(ident.to_owned()),
            });
        } else {
            return Vec::new();
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
enum Bin {
    And,
    Or,
    Add,
    Mul,
    Eq,
    Ne,
    Lt,
    Le,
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
    Bin(Bin, Box<Self>, Box<Self>),
    Call(String, Vec<Self>),
    Raw(String),
}

fn raw_bin(op: Bin, a: RawAst, b: RawAst) -> RawAst {
    RawAst::Bin(op, Box::new(a), Box::new(b))
}

fn raw_not(inner: RawAst, depth: usize) -> RawAst {
    if depth >= MAX_DEPTH {
        return RawAst::Not(Box::new(inner));
    }
    let next = depth.saturating_add(1);
    if let RawAst::Bool(b) = inner {
        RawAst::Bool(!b)
    } else if let RawAst::Not(x) = inner {
        *x
    } else if let RawAst::Bin(op, a, b) = inner {
        match op {
            Bin::And => raw_bin(Bin::Or, raw_not(*a, next), raw_not(*b, next)),
            Bin::Or => raw_bin(Bin::And, raw_not(*a, next), raw_not(*b, next)),
            Bin::Eq => RawAst::Bin(Bin::Ne, a, b),
            Bin::Ne => RawAst::Bin(Bin::Eq, a, b),
            Bin::Lt => RawAst::Bin(Bin::Le, b, a),
            Bin::Le => RawAst::Bin(Bin::Lt, b, a),
            Bin::Add | Bin::Mul => RawAst::Not(Box::new(RawAst::Bin(op, a, b))),
        }
    } else {
        RawAst::Not(Box::new(inner))
    }
}

fn raw_neg(inner: RawAst) -> RawAst {
    if let RawAst::Int(n) = inner {
        n.checked_neg()
            .map_or_else(|| RawAst::Neg(Box::new(RawAst::Int(n))), RawAst::Int)
    } else if let RawAst::Neg(x) = inner {
        *x
    } else {
        RawAst::Neg(Box::new(inner))
    }
}

fn cmp_op(tok: &Token) -> Option<(Bin, bool)> {
    if matches!(tok, Token::Eq) {
        Some((Bin::Eq, false))
    } else if matches!(tok, Token::Ne) {
        Some((Bin::Ne, false))
    } else if matches!(tok, Token::Lt) {
        Some((Bin::Lt, false))
    } else if matches!(tok, Token::Le) {
        Some((Bin::Le, false))
    } else if matches!(tok, Token::Gt) {
        Some((Bin::Lt, true))
    } else if matches!(tok, Token::Ge) {
        Some((Bin::Le, true))
    } else {
        None
    }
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

    fn parse_left(
        &mut self,
        tok: &Token,
        op: Bin,
        sub: fn(&mut Self) -> Option<RawAst>,
    ) -> Option<RawAst> {
        let (mut lhs, mut steps) = (sub(self)?, 0_usize);
        while self.peek() == Some(tok) {
            steps = steps.saturating_add(1);
            if steps >= MAX_DEPTH {
                return None;
            }
            self.bump();
            lhs = raw_bin(op, lhs, sub(self)?);
        }
        Some(lhs)
    }

    fn parse_or(&mut self) -> Option<RawAst> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth = self.depth.saturating_add(1);
        let res = self.parse_left(&Token::Or, Bin::Or, Self::parse_and);
        self.depth = self.depth.saturating_sub(1);
        res
    }

    fn parse_and(&mut self) -> Option<RawAst> {
        self.parse_left(&Token::And, Bin::And, Self::parse_cmp)
    }

    fn parse_cmp(&mut self) -> Option<RawAst> {
        let lhs = self.parse_add()?;
        let Some((op, flip)) = self.peek().and_then(cmp_op) else {
            return Some(lhs);
        };
        self.bump();
        let rhs = self.parse_add()?;
        Some(if flip {
            raw_bin(op, rhs, lhs)
        } else {
            raw_bin(op, lhs, rhs)
        })
    }

    fn parse_add(&mut self) -> Option<RawAst> {
        let (mut lhs, mut steps) = (self.parse_mul()?, 0_usize);
        while matches!(self.peek(), Some(Token::Plus | Token::Minus)) {
            steps = steps.saturating_add(1);
            if steps >= MAX_DEPTH {
                return None;
            }
            let minus = self.bump() == Some(&Token::Minus);
            let rhs = self.parse_mul()?;
            lhs = raw_bin(Bin::Add, lhs, if minus { raw_neg(rhs) } else { rhs });
        }
        Some(lhs)
    }

    fn parse_mul(&mut self) -> Option<RawAst> {
        self.parse_left(&Token::Star, Bin::Mul, Self::parse_unary)
    }

    fn parse_unary(&mut self) -> Option<RawAst> {
        let mut prefixes = Vec::new();
        while matches!(self.peek(), Some(Token::Not | Token::Minus)) {
            if prefixes.len() >= MAX_DEPTH {
                return None;
            }
            prefixes.push(self.bump() == Some(&Token::Not));
        }
        let mut expr = self.parse_primary()?;
        for is_not in prefixes.into_iter().rev() {
            expr = if is_not {
                raw_not(expr, 0)
            } else {
                raw_neg(expr)
            };
        }
        Some(expr)
    }

    fn parse_primary(&mut self) -> Option<RawAst> {
        let tok = self.bump()?.clone();
        if let Token::Int(n) = tok {
            Some(RawAst::Int(n))
        } else if let Token::Str(s) = tok {
            Some(RawAst::Str(s))
        } else if let Token::Ident(name) = tok {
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
                return (self.bump() == Some(&Token::RParen)).then_some(RawAst::Call(name, args));
            }
            Some(match name.as_str() {
                "true" => RawAst::Bool(true),
                "false" => RawAst::Bool(false),
                "null" => RawAst::Null,
                _ => RawAst::Ident(name),
            })
        } else if tok == Token::LParen {
            let inner = self.parse_or()?;
            (self.bump() == Some(&Token::RParen)).then_some(inner)
        } else {
            None
        }
    }
}

fn alpha_rename(ast: RawAst, map: &mut BTreeMap<String, usize>, next: &mut usize) -> NormExpr {
    match ast {
        RawAst::Bool(b) => NormExpr::Bool(b),
        RawAst::Int(n) => NormExpr::Int(n),
        RawAst::Str(s) => NormExpr::Str(s),
        RawAst::Null => NormExpr::Null,
        RawAst::Raw(raw) => NormExpr::Raw(raw),
        RawAst::Ident(name) => NormExpr::Var(*map.entry(name).or_insert_with(|| {
            let assigned = *next;
            *next = next.saturating_add(1);
            assigned
        })),
        RawAst::Not(x) => NormExpr::Not(Box::new(alpha_rename(*x, map, next))),
        RawAst::Neg(x) => NormExpr::Neg(Box::new(alpha_rename(*x, map, next))),
        RawAst::Bin(op, a, b) => {
            let (l, r) = (alpha_rename(*a, map, next), alpha_rename(*b, map, next));
            match op {
                Bin::And => NormExpr::And(vec![l, r]),
                Bin::Or => NormExpr::Or(vec![l, r]),
                Bin::Add => NormExpr::Add(vec![l, r]),
                Bin::Mul => NormExpr::Mul(vec![l, r]),
                Bin::Eq => NormExpr::Eq(Box::new(l), Box::new(r)),
                Bin::Ne => NormExpr::Ne(Box::new(l), Box::new(r)),
                Bin::Lt => NormExpr::Lt(Box::new(l), Box::new(r)),
                Bin::Le => NormExpr::Le(Box::new(l), Box::new(r)),
            }
        }
        RawAst::Call(name, args) => NormExpr::Call(
            name,
            args.into_iter()
                .map(|a| alpha_rename(a, map, next))
                .collect(),
        ),
    }
}

fn canonicalize(expr: NormExpr, depth: usize) -> NormExpr {
    if depth >= MAX_DEPTH {
        return expr;
    }
    let next = depth.saturating_add(1);
    match expr {
        NormExpr::And(xs) => canon_bool_op(xs, true, next),
        NormExpr::Or(xs) => canon_bool_op(xs, false, next),
        NormExpr::Add(xs) => canon_arith(xs, true, next),
        NormExpr::Mul(xs) => canon_arith(xs, false, next),
        NormExpr::Eq(a, b) => canon_eq(canonicalize(*a, next), canonicalize(*b, next), false),
        NormExpr::Ne(a, b) => canon_eq(canonicalize(*a, next), canonicalize(*b, next), true),
        NormExpr::Lt(a, b) => canon_ord(canonicalize(*a, next), canonicalize(*b, next), true),
        NormExpr::Le(a, b) => canon_ord(canonicalize(*a, next), canonicalize(*b, next), false),
        NormExpr::Not(x) => {
            let inner = canonicalize(*x, next);
            if let NormExpr::Bool(b) = inner {
                NormExpr::Bool(!b)
            } else if let NormExpr::Not(inner) = inner {
                *inner
            } else {
                NormExpr::Not(Box::new(inner))
            }
        }
        NormExpr::Neg(x) => {
            let inner = canonicalize(*x, next);
            if let NormExpr::Int(n) = inner {
                n.checked_neg()
                    .map_or_else(|| NormExpr::Neg(Box::new(NormExpr::Int(n))), NormExpr::Int)
            } else if let NormExpr::Neg(inner) = inner {
                *inner
            } else {
                NormExpr::Neg(Box::new(inner))
            }
        }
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
        match (is_and, canonicalize(item, depth)) {
            (true, NormExpr::And(sub)) | (false, NormExpr::Or(sub)) => flat.extend(sub),
            (true, NormExpr::Bool(true)) | (false, NormExpr::Bool(false)) => {}
            (true, NormExpr::Bool(false)) => return NormExpr::Bool(false),
            (false, NormExpr::Bool(true)) => return NormExpr::Bool(true),
            (_, other) => flat.push(other),
        }
    }
    flat.sort();
    flat.dedup();
    if flat
        .iter()
        .any(|i| matches!(i, NormExpr::Not(inner) if flat.binary_search(inner.as_ref()).is_ok()))
    {
        return NormExpr::Bool(!is_and);
    }
    match flat.len() {
        0 => NormExpr::Bool(is_and),
        1 => flat.into_iter().next().unwrap_or(NormExpr::Bool(is_and)),
        _ if is_and => NormExpr::And(flat),
        _ => NormExpr::Or(flat),
    }
}

fn canon_arith(items: Vec<NormExpr>, is_add: bool, depth: usize) -> NormExpr {
    let (id, mut flat) = (i128::from(!is_add), Vec::new());
    let mut acc = id;
    for item in items {
        let c = canonicalize(item, depth);
        if is_add && let NormExpr::Add(sub) = c {
            flat.extend(sub);
        } else if !is_add && let NormExpr::Mul(sub) = c {
            flat.extend(sub);
        } else if !is_add && matches!(c, NormExpr::Int(0)) {
            return NormExpr::Int(0);
        } else if let NormExpr::Int(n) = c {
            if let Some(v) = if is_add {
                acc.checked_add(n)
            } else {
                acc.checked_mul(n)
            } {
                acc = v;
            } else {
                flat.push(NormExpr::Int(n));
            }
        } else {
            flat.push(c);
        }
    }
    if acc != id || flat.is_empty() {
        flat.push(NormExpr::Int(acc));
    }
    flat.sort();
    match flat.len() {
        0 => NormExpr::Int(id),
        1 => flat.into_iter().next().unwrap_or(NormExpr::Int(id)),
        _ if is_add => NormExpr::Add(flat),
        _ => NormExpr::Mul(flat),
    }
}

fn canon_eq(a: NormExpr, b: NormExpr, negated: bool) -> NormExpr {
    if a == b {
        return NormExpr::Bool(!negated);
    }
    if matches!(
        (&a, &b),
        (NormExpr::Int(_), NormExpr::Int(_))
            | (NormExpr::Str(_), NormExpr::Str(_))
            | (NormExpr::Bool(_), NormExpr::Bool(_))
    ) {
        return NormExpr::Bool(negated);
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
    let join = |sep: &str, xs: &[NormExpr]| {
        format!("({})", xs.iter().map(render).collect::<Vec<_>>().join(sep))
    };
    match expr {
        NormExpr::Bool(b) => b.to_string(),
        NormExpr::Int(n) => n.to_string(),
        NormExpr::Str(s) => format!("{s:?}"),
        NormExpr::Null => "null".to_owned(),
        NormExpr::Var(i) => format!("v{i}"),
        NormExpr::Not(x) => format!("(!{})", render(x)),
        NormExpr::Neg(x) => format!("(-{})", render(x)),
        NormExpr::And(xs) => join(" && ", xs),
        NormExpr::Or(xs) => join(" || ", xs),
        NormExpr::Add(xs) => join(" + ", xs),
        NormExpr::Mul(xs) => join(" * ", xs),
        NormExpr::Eq(a, b) => format!("({} == {})", render(a), render(b)),
        NormExpr::Ne(a, b) => format!("({} != {})", render(a), render(b)),
        NormExpr::Lt(a, b) => format!("({} < {})", render(a), render(b)),
        NormExpr::Le(a, b) => format!("({} <= {})", render(a), render(b)),
        NormExpr::Call(n, args) => format!(
            "{n}({})",
            args.iter().map(render).collect::<Vec<_>>().join(", ")
        ),
        NormExpr::Raw(raw) => format!("raw({raw:?})"),
    }
}
