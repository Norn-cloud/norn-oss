#![doc = " Surface Datalog lexer and recursive-descent parser."]

use crate::program::{
    ArithOp, Clause, CompareOp, Head, HeadAggregate, HeadTerm, SurfaceAtom, SurfaceError,
    SurfaceProgram, SurfaceQuery, SurfaceResult, SurfaceRule, SurfaceTerm, SurfaceValue,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Integer(i64),
    StringLit(String),
    Quoted(String),
    Underscore,
    Bang,
    NotEqual,
    Equal,
    Comma,
    Semicolon,
    Plus,
    Minus,
    Star,
    Slash,
    GreaterThan,
    GreaterThanOrEqual,
    LessThan,
    LessThanOrEqual,
    LeftParen,
    RightParen,
    Dot,
    Implies,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    kind: TokenKind,
    offset: usize,
}

#[doc = " Parse a surface Datalog program: facts (`edge(1, 2).`), rules (`reach(A, B) :- edge(A, B).`),"]
#[doc = " and optional semicolon-separated queries."]
pub fn parse_program(source: &str) -> SurfaceResult<SurfaceProgram> {
    let tokens = lex(source)?;
    let mut parser = Parser::new(tokens);
    parser.parse_program()
}

#[doc = " Parse a single surface Datalog query."]
pub fn parse_query(source: &str) -> SurfaceResult<SurfaceQuery> {
    let tokens = lex(source)?;
    let mut parser = Parser::new(tokens);
    parser.parse_single_query()
}

#[doc = " Parse one or more semicolon-separated surface Datalog queries."]
pub fn parse_queries(source: &str) -> SurfaceResult<Vec<SurfaceQuery>> {
    let tokens = lex(source)?;
    let mut parser = Parser::new(tokens);
    parser.parse_queries()
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, ':' | '_' | '-' | '?')
}

fn parse_error(offset: usize, message: impl Into<String>) -> SurfaceError {
    SurfaceError::Parse {
        message: message.into(),
        offset,
    }
}

fn lex(source: &str) -> SurfaceResult<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = source.char_indices().peekable();

    while let Some((offset, ch)) = chars.next() {
        if ch.is_whitespace() {
            continue;
        }
        if ch == '%' {
            for (_, next) in chars.by_ref() {
                if next == '\n' {
                    break;
                }
            }
            continue;
        }

        let kind = match ch {
            '!' => {
                if matches!(chars.peek(), Some(&(_, '='))) {
                    chars.next();
                    TokenKind::NotEqual
                } else {
                    TokenKind::Bang
                }
            }
            '=' => TokenKind::Equal,
            ',' => TokenKind::Comma,
            ';' => TokenKind::Semicolon,
            '+' => TokenKind::Plus,
            '*' => TokenKind::Star,
            '/' => TokenKind::Slash,
            '(' => TokenKind::LeftParen,
            ')' => TokenKind::RightParen,
            '.' => TokenKind::Dot,
            '_' => TokenKind::Underscore,
            '<' => {
                if matches!(chars.peek(), Some(&(_, '='))) {
                    chars.next();
                    TokenKind::LessThanOrEqual
                } else {
                    TokenKind::LessThan
                }
            }
            '>' => {
                if matches!(chars.peek(), Some(&(_, '='))) {
                    chars.next();
                    TokenKind::GreaterThanOrEqual
                } else {
                    TokenKind::GreaterThan
                }
            }
            ':' if matches!(chars.peek(), Some(&(_, '-'))) => {
                chars.next();
                TokenKind::Implies
            }
            '-' => {
                if chars.peek().is_some_and(|(_, next)| next.is_ascii_digit()) {
                    lex_integer(offset, '-', &mut chars)?
                } else {
                    TokenKind::Minus
                }
            }
            '0'..='9' => lex_integer(offset, ch, &mut chars)?,
            '"' => lex_string(offset, &mut chars)?,
            '\'' => lex_quoted(offset, &mut chars)?,
            other if is_ident_start(other) => {
                let mut text = String::from(other);
                while let Some(&(_, next)) = chars.peek() {
                    if !is_ident_continue(next) {
                        break;
                    }
                    chars.next();
                    text.push(next);
                }
                TokenKind::Ident(text)
            }
            other => {
                return Err(parse_error(
                    offset,
                    format!("unexpected character `{other}`"),
                ));
            }
        };
        tokens.push(Token { kind, offset });
    }
    Ok(tokens)
}

fn lex_integer(
    offset: usize,
    first: char,
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
) -> SurfaceResult<TokenKind> {
    let mut text = String::from(first);
    while let Some(&(_, next)) = chars.peek() {
        if !next.is_ascii_digit() {
            break;
        }
        chars.next();
        text.push(next);
    }
    text.parse::<i64>()
        .map(TokenKind::Integer)
        .map_err(|_err| parse_error(offset, format!("invalid integer literal `{text}`")))
}

fn lex_string(
    offset: usize,
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
) -> SurfaceResult<TokenKind> {
    let mut value = String::new();
    while let Some((_, next)) = chars.next() {
        if next == '\\' {
            match chars.peek().copied() {
                Some((_, '"')) => {
                    chars.next();
                    value.push('"');
                }
                Some((_, '\\')) => {
                    chars.next();
                    value.push('\\');
                }
                Some((_, 'n')) => {
                    chars.next();
                    value.push('\n');
                }
                Some((_, 't')) => {
                    chars.next();
                    value.push('\t');
                }
                _ => value.push('\\'),
            }
        } else if next == '"' {
            return Ok(TokenKind::StringLit(value));
        } else {
            value.push(next);
        }
    }
    Err(parse_error(offset, "unterminated string literal"))
}

fn lex_quoted(
    offset: usize,
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
) -> SurfaceResult<TokenKind> {
    let mut value = String::new();
    for (_, next) in chars.by_ref() {
        if next == '\'' {
            return Ok(TokenKind::Quoted(value));
        }
        value.push(next);
    }
    Err(parse_error(offset, "unterminated quoted identifier"))
}

fn is_named_builtin(name: &str) -> bool {
    matches!(
        name,
        "startsWith" | "notStartsWith" | "endsWith" | "notEndsWith" | "contains" | "notContains"
    )
}

fn negated_builtin(name: &str) -> Option<&'static str> {
    match name {
        "startsWith" => Some("notStartsWith"),
        "notStartsWith" => Some("startsWith"),
        "endsWith" => Some("notEndsWith"),
        "notEndsWith" => Some("endsWith"),
        "contains" => Some("notContains"),
        "notContains" => Some("contains"),
        _ => None,
    }
}

struct Parser {
    tokens: Vec<Token>,
    cursor: usize,
}

impl Parser {
    const fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, cursor: 0 }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.cursor)
    }

    fn peek_n(&self, offset: usize) -> Option<&Token> {
        self.cursor
            .checked_add(offset)
            .and_then(|idx| self.tokens.get(idx))
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.cursor).cloned()?;
        self.cursor = self.cursor.saturating_add(1);
        Some(token)
    }

    fn current_offset(&self) -> usize {
        self.peek().map_or(0, |token| token.offset)
    }

    fn eat(&mut self, check: impl FnOnce(&TokenKind) -> bool) -> Option<Token> {
        let matched = self.peek().is_some_and(|token| check(&token.kind));
        if matched { self.next() } else { None }
    }

    fn expect(
        &mut self,
        check: impl FnOnce(&TokenKind) -> bool,
        expected: &str,
    ) -> SurfaceResult<Token> {
        let Some(token) = self.next() else {
            return Err(parse_error(self.current_offset(), expected));
        };
        if check(&token.kind) {
            Ok(token)
        } else {
            Err(parse_error(token.offset, expected))
        }
    }

    fn parse_program(&mut self) -> SurfaceResult<SurfaceProgram> {
        let mut program = SurfaceProgram::default();
        while self.peek().is_some() {
            let start = self.cursor;
            let Ok(head) = self.parse_head() else {
                self.cursor = start;
                break;
            };
            if let Some(dot) = self.eat(|k| matches!(k, TokenKind::Dot)) {
                let fact = head
                    .into_fact()
                    .map_err(|message| parse_error(dot.offset, message))?;
                program.facts.push(fact);
            } else if self.eat(|k| matches!(k, TokenKind::Implies)).is_some() {
                let mut body = vec![self.parse_clause()?];
                while self.eat(|k| matches!(k, TokenKind::Comma)).is_some() {
                    body.push(self.parse_clause()?);
                }
                self.expect(
                    |k| matches!(k, TokenKind::Dot),
                    "expected `,` or `.` after a rule clause",
                )?;
                program.rules.push(SurfaceRule { head, body });
            } else {
                self.cursor = start;
                break;
            }
        }
        if self.peek().is_some() {
            program.queries = self.parse_queries()?;
        }
        Ok(program)
    }

    fn parse_single_query(&mut self) -> SurfaceResult<SurfaceQuery> {
        if self.tokens.is_empty() {
            return Err(parse_error(0, "expected a query, found end of input"));
        }
        let query = self.parse_query_body()?;
        if let Some(token) = self.peek() {
            return Err(parse_error(token.offset, "unexpected trailing input"));
        }
        Ok(query)
    }

    fn parse_queries(&mut self) -> SurfaceResult<Vec<SurfaceQuery>> {
        if self.tokens.is_empty() {
            return Err(parse_error(0, "expected a query, found end of input"));
        }
        let mut queries = Vec::new();
        loop {
            queries.push(self.parse_query_body()?);
            if self.eat(|k| matches!(k, TokenKind::Semicolon)).is_none() {
                break;
            }
            if self.peek().is_none() {
                break;
            }
        }
        if let Some(token) = self.peek() {
            return Err(parse_error(token.offset, "unexpected trailing input"));
        }
        Ok(queries)
    }

    fn parse_query_body(&mut self) -> SurfaceResult<SurfaceQuery> {
        if let Some(token) = self.peek()
            && matches!(token.kind, TokenKind::Semicolon)
        {
            return Err(parse_error(token.offset, "expected a query"));
        }
        let mut clauses = vec![self.parse_clause()?];
        while self.eat(|k| matches!(k, TokenKind::Comma)).is_some() {
            clauses.push(self.parse_clause()?);
        }
        if clauses.len() == 1 {
            match clauses.pop() {
                Some(Clause::Atom(atom)) => Ok(SurfaceQuery::single(atom)),
                Some(other) => SurfaceQuery::multi(vec![other]),
                None => Err(SurfaceError::EmptyQuery),
            }
        } else {
            SurfaceQuery::multi(clauses)
        }
    }

    fn parse_head(&mut self) -> SurfaceResult<Head> {
        let predicate = self.parse_predicate()?;
        self.expect(
            |k| matches!(k, TokenKind::LeftParen),
            "expected `(` after predicate",
        )?;
        let mut args = Vec::new();
        if self.eat(|k| matches!(k, TokenKind::RightParen)).is_none() {
            loop {
                args.push(self.parse_head_term()?);
                if self.eat(|k| matches!(k, TokenKind::RightParen)).is_some() {
                    break;
                }
                self.expect(
                    |k| matches!(k, TokenKind::Comma),
                    "expected `,` or `)` after head term",
                )?;
            }
        }
        if predicate.is_empty() {
            return Err(SurfaceError::EmptyPredicate);
        }
        Ok(Head { predicate, args })
    }

    fn parse_head_term(&mut self) -> SurfaceResult<HeadTerm> {
        let aggregate = match (
            self.peek().map(|t| &t.kind),
            self.peek_n(1).map(|t| &t.kind),
        ) {
            (Some(TokenKind::Ident(name)), Some(TokenKind::LeftParen)) => {
                HeadAggregate::named(name)
            }
            _ => None,
        };
        let Some(aggregate) = aggregate else {
            return Ok(HeadTerm::Term(self.parse_term()?));
        };
        let offset = self.current_offset();
        let _name = self.next();
        let _lparen = self.next();
        let inner = self.parse_term()?;
        let Some(variable) = inner.var_name().map(str::to_owned) else {
            return Err(parse_error(
                offset,
                format!("`{}` aggregates a variable", aggregate.as_str()),
            ));
        };
        self.expect(
            |k| matches!(k, TokenKind::RightParen),
            "expected `)` after aggregated variable",
        )?;
        Ok(HeadTerm::Aggregate {
            aggregate,
            variable,
        })
    }

    fn parse_clause(&mut self) -> SurfaceResult<Clause> {
        if let Some(bang) = self.eat(|k| matches!(k, TokenKind::Bang)) {
            let atom = self.parse_atom()?;
            if !is_named_builtin(&atom.predicate) {
                return Ok(Clause::negated(atom));
            }
            return match negated_builtin(&atom.predicate) {
                Some(name) => Ok(Clause::builtin(name, atom.args)),
                None => Err(parse_error(
                    bang.offset,
                    format!("`{}` cannot be negated", atom.predicate),
                )),
            };
        }
        if self.is_infix_compare_start() {
            return self.parse_infix_compare();
        }
        let atom = self.parse_atom()?;
        if is_named_builtin(&atom.predicate) {
            Ok(Clause::builtin(atom.predicate, atom.args))
        } else {
            Ok(Clause::atom(atom))
        }
    }

    fn is_infix_compare_start(&self) -> bool {
        let Some(first) = self.peek() else {
            return false;
        };
        if !matches!(
            first.kind,
            TokenKind::Ident(_)
                | TokenKind::Integer(_)
                | TokenKind::StringLit(_)
                | TokenKind::Quoted(_)
                | TokenKind::LeftParen
                | TokenKind::Underscore
        ) {
            return false;
        }
        let op_offset = if matches!(first.kind, TokenKind::LeftParen) {
            let mut depth = 0_usize;
            let mut offset = 0_usize;
            loop {
                let Some(token) = self.peek_n(offset) else {
                    return false;
                };
                match token.kind {
                    TokenKind::LeftParen => depth = depth.saturating_add(1),
                    TokenKind::RightParen => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break offset.saturating_add(1);
                        }
                    }
                    TokenKind::Ident(_)
                    | TokenKind::Integer(_)
                    | TokenKind::StringLit(_)
                    | TokenKind::Quoted(_)
                    | TokenKind::Underscore
                    | TokenKind::Bang
                    | TokenKind::NotEqual
                    | TokenKind::Equal
                    | TokenKind::Comma
                    | TokenKind::Semicolon
                    | TokenKind::Plus
                    | TokenKind::Minus
                    | TokenKind::Star
                    | TokenKind::Slash
                    | TokenKind::GreaterThan
                    | TokenKind::GreaterThanOrEqual
                    | TokenKind::LessThan
                    | TokenKind::LessThanOrEqual
                    | TokenKind::Dot
                    | TokenKind::Implies => {}
                }
                offset = offset.saturating_add(1);
            }
        } else {
            1
        };
        self.peek_n(op_offset).is_some_and(|token| {
            matches!(
                token.kind,
                TokenKind::Equal
                    | TokenKind::NotEqual
                    | TokenKind::LessThan
                    | TokenKind::LessThanOrEqual
                    | TokenKind::GreaterThan
                    | TokenKind::GreaterThanOrEqual
            )
        })
    }

    fn parse_infix_compare(&mut self) -> SurfaceResult<Clause> {
        let left = self.parse_term()?;
        let Some(op_token) = self.next() else {
            return Err(parse_error(
                self.current_offset(),
                "expected comparison operator",
            ));
        };
        let op = match op_token.kind {
            TokenKind::Equal => CompareOp::Eq,
            TokenKind::NotEqual => CompareOp::Ne,
            TokenKind::LessThan => CompareOp::Lt,
            TokenKind::LessThanOrEqual => CompareOp::Le,
            TokenKind::GreaterThan => CompareOp::Gt,
            TokenKind::GreaterThanOrEqual => CompareOp::Ge,
            TokenKind::Ident(_)
            | TokenKind::Integer(_)
            | TokenKind::StringLit(_)
            | TokenKind::Quoted(_)
            | TokenKind::Underscore
            | TokenKind::Bang
            | TokenKind::Comma
            | TokenKind::Semicolon
            | TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::LeftParen
            | TokenKind::RightParen
            | TokenKind::Dot
            | TokenKind::Implies => {
                return Err(parse_error(op_token.offset, "expected comparison operator"));
            }
        };
        let right = self.parse_term()?;
        Ok(Clause::compare(op, left, right))
    }

    fn parse_atom(&mut self) -> SurfaceResult<SurfaceAtom> {
        let predicate = self.parse_predicate()?;
        self.expect(
            |k| matches!(k, TokenKind::LeftParen),
            "expected `(` after predicate",
        )?;
        let mut args = Vec::new();
        if self.eat(|k| matches!(k, TokenKind::RightParen)).is_none() {
            loop {
                args.push(self.parse_term()?);
                if self.eat(|k| matches!(k, TokenKind::RightParen)).is_some() {
                    break;
                }
                self.expect(
                    |k| matches!(k, TokenKind::Comma),
                    "expected `,` or `)` after term",
                )?;
            }
        }
        SurfaceAtom::new(predicate, args)
    }

    fn parse_predicate(&mut self) -> SurfaceResult<String> {
        let Some(token) = self.next() else {
            return Err(parse_error(
                self.current_offset(),
                "expected predicate name",
            ));
        };
        match token.kind {
            TokenKind::Ident(name) | TokenKind::Quoted(name) => Ok(name),
            TokenKind::Integer(_)
            | TokenKind::StringLit(_)
            | TokenKind::Underscore
            | TokenKind::Bang
            | TokenKind::NotEqual
            | TokenKind::Equal
            | TokenKind::Comma
            | TokenKind::Semicolon
            | TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::GreaterThan
            | TokenKind::GreaterThanOrEqual
            | TokenKind::LessThan
            | TokenKind::LessThanOrEqual
            | TokenKind::LeftParen
            | TokenKind::RightParen
            | TokenKind::Dot
            | TokenKind::Implies => Err(parse_error(token.offset, "expected predicate name")),
        }
    }

    fn parse_term(&mut self) -> SurfaceResult<SurfaceTerm> {
        let Some(token) = self.next() else {
            return Err(parse_error(self.current_offset(), "expected a term"));
        };
        match token.kind {
            TokenKind::Underscore => Ok(SurfaceTerm::wildcard()),
            TokenKind::Integer(value) => Ok(SurfaceTerm::constant(SurfaceValue::integer(value))),
            TokenKind::StringLit(text) | TokenKind::Quoted(text) => {
                Ok(SurfaceTerm::constant(SurfaceValue::string(text)))
            }
            TokenKind::LeftParen => self.parse_parenthesized_term(),
            TokenKind::Ident(text) => {
                if text
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_uppercase())
                {
                    SurfaceTerm::variable(text)
                } else {
                    Ok(SurfaceTerm::constant(SurfaceValue::string(text)))
                }
            }
            TokenKind::Bang
            | TokenKind::NotEqual
            | TokenKind::Equal
            | TokenKind::Comma
            | TokenKind::Semicolon
            | TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::GreaterThan
            | TokenKind::GreaterThanOrEqual
            | TokenKind::LessThan
            | TokenKind::LessThanOrEqual
            | TokenKind::RightParen
            | TokenKind::Dot
            | TokenKind::Implies => Err(parse_error(token.offset, "expected a term")),
        }
    }

    fn parse_parenthesized_term(&mut self) -> SurfaceResult<SurfaceTerm> {
        let left = self.parse_term()?;
        if self.eat(|k| matches!(k, TokenKind::RightParen)).is_some() {
            return Ok(left);
        }
        let Some(op_token) = self.next() else {
            return Err(parse_error(
                self.current_offset(),
                "expected arithmetic operator inside `(...)`",
            ));
        };
        let op = match op_token.kind {
            TokenKind::Plus => ArithOp::Add,
            TokenKind::Minus => ArithOp::Sub,
            TokenKind::Star => ArithOp::Mul,
            TokenKind::Slash => ArithOp::Div,
            TokenKind::Ident(_)
            | TokenKind::Integer(_)
            | TokenKind::StringLit(_)
            | TokenKind::Quoted(_)
            | TokenKind::Underscore
            | TokenKind::Bang
            | TokenKind::NotEqual
            | TokenKind::Equal
            | TokenKind::Comma
            | TokenKind::Semicolon
            | TokenKind::GreaterThan
            | TokenKind::GreaterThanOrEqual
            | TokenKind::LessThan
            | TokenKind::LessThanOrEqual
            | TokenKind::LeftParen
            | TokenKind::RightParen
            | TokenKind::Dot
            | TokenKind::Implies => {
                return Err(parse_error(
                    op_token.offset,
                    "expected arithmetic operator (`+`, `-`, `*`, `/`)",
                ));
            }
        };
        let right = self.parse_term()?;
        self.expect(
            |k| matches!(k, TokenKind::RightParen),
            "expected `)` after arithmetic term",
        )?;
        Ok(SurfaceTerm::binary(op, left, right))
    }
}
