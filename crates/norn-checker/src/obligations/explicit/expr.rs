use std::collections::BTreeMap;

const MAX_DEPTH: usize = 64;
const MAX_TOKENS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compare {
    Eq,
    Ne,
    Le,
    Ge,
    Lt,
    Gt,
}

impl Compare {
    fn parse(token: &str) -> Option<Self> {
        match token {
            "==" => Some(Self::Eq),
            "!=" => Some(Self::Ne),
            "<=" => Some(Self::Le),
            ">=" => Some(Self::Ge),
            "<" => Some(Self::Lt),
            ">" => Some(Self::Gt),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Int(i128),
    Bool(bool),
    Slot(usize),
    Neg(Box<Node>),
    Scale(i128, Box<Node>),
    Not(Box<Node>),
    Sum(Box<Node>, Box<Node>, bool),
    Compare(Compare, Box<Node>, Box<Node>),
    Logic(bool, Vec<Node>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
    Int,
    Bool,
}

static EXPR_LEXER: std::sync::LazyLock<Option<regex_lite::Regex>> =
    std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(r"^\s*([A-Za-z_][A-Za-z_0-9]*|[0-9]+|==|!=|<=|>=|[()+<>-])").ok()
    });

fn tokens(source: &str) -> Result<Vec<&str>, String> {
    if source.len() > 8192 {
        return Err("expression exceeds the explicit-state budget".into());
    }
    let lexer = EXPR_LEXER.as_ref().ok_or("explicit-state lexer")?;
    let mut rest = source;
    let mut found = Vec::new();
    while !rest.trim().is_empty() {
        let token = lexer
            .captures(rest)
            .ok_or("unsupported explicit-state syntax")?;
        found.push(token.get(1).ok_or("token")?.as_str());
        if found.len() > MAX_TOKENS {
            return Err("expression token budget".into());
        }
        rest = rest
            .get(token.get(0).ok_or("token")?.end()..)
            .ok_or("token boundary")?;
    }
    Ok(found)
}

struct Parser<'a> {
    tokens: Vec<&'a str>,
    index: usize,
    symbols: &'a BTreeMap<String, usize>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.index).copied()
    }

    fn bump(&mut self) -> Result<&'a str, String> {
        let token = self.peek().ok_or("missing operand")?;
        self.index = self.index.checked_add(1).ok_or("token budget")?;
        Ok(token)
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        if self.bump()? == token {
            Ok(())
        } else {
            Err(format!("expected `{token}`"))
        }
    }

    fn deeper(depth: usize) -> Result<usize, String> {
        let next = depth.checked_add(1).ok_or("nesting budget")?;
        if next > MAX_DEPTH {
            return Err("nesting budget".into());
        }
        Ok(next)
    }

    fn logic(&mut self, depth: usize) -> Result<Node, String> {
        let mut items = vec![self.unary(depth)?];
        let mut operator: Option<&str> = None;
        while let Some(token @ ("and" | "or")) = self.peek() {
            if operator.is_some_and(|seen| seen != token) {
                return Err("`and` and `or` mix without parentheses".into());
            }
            operator = Some(token);
            self.bump()?;
            items.push(self.unary(depth)?);
        }
        match operator {
            None => items.pop().ok_or_else(|| "empty expression".into()),
            Some(token) => Ok(Node::Logic(token == "and", items)),
        }
    }

    fn unary(&mut self, depth: usize) -> Result<Node, String> {
        if self.peek() == Some("not") {
            self.bump()?;
            self.expect("(")?;
            let inner = self.logic(Self::deeper(depth)?)?;
            self.expect(")")?;
            return Ok(Node::Not(Box::new(inner)));
        }
        self.comparison(depth)
    }

    fn comparison(&mut self, depth: usize) -> Result<Node, String> {
        let left = self.sum(depth)?;
        let Some(operator) = self.peek().and_then(Compare::parse) else {
            return Ok(left);
        };
        self.bump()?;
        let right = self.sum(depth)?;
        if self.peek().and_then(Compare::parse).is_some() {
            return Err("chained comparison".into());
        }
        Ok(Node::Compare(operator, Box::new(left), Box::new(right)))
    }

    fn sum(&mut self, depth: usize) -> Result<Node, String> {
        let mut value = self.atom(depth)?;
        while let Some(token @ ("+" | "-")) = self.peek() {
            self.bump()?;
            let right = self.atom(depth)?;
            value = Node::Sum(Box::new(value), Box::new(right), token == "-");
        }
        Ok(value)
    }

    fn atom(&mut self, depth: usize) -> Result<Node, String> {
        let next = Self::deeper(depth)?;
        match self.bump()? {
            "-" => Ok(Node::Neg(Box::new(self.atom(next)?))),
            "+" => self.atom(next),
            "(" => {
                let inner = self.logic(next)?;
                self.expect(")")?;
                Ok(inner)
            }
            "true" => Ok(Node::Bool(true)),
            "false" => Ok(Node::Bool(false)),
            literal if literal.bytes().all(|byte| byte.is_ascii_digit()) => literal
                .parse()
                .map(Node::Int)
                .map_err(|_error| "integer literal overflow".into()),
            symbol => self
                .symbols
                .get(symbol)
                .copied()
                .map(Node::Slot)
                .ok_or_else(|| format!("unknown symbol `{symbol}`")),
        }
    }
}

pub(crate) fn compile(
    source: &str,
    symbols: &BTreeMap<String, usize>,
    expected: Type,
) -> Result<Node, String> {
    let mut parser = Parser {
        tokens: tokens(source)?,
        index: 0,
        symbols,
    };
    let node = parser.logic(0)?;
    if parser.index != parser.tokens.len() {
        return Err("trailing tokens".into());
    }
    if type_of(&node)? != expected {
        return Err("expression has the wrong type".into());
    }
    Ok(node)
}

fn type_of(node: &Node) -> Result<Type, String> {
    let numeric = |inner: &Node| -> Result<(), String> {
        if type_of(inner)? == Type::Int {
            Ok(())
        } else {
            Err("arithmetic on a Boolean".into())
        }
    };
    match node {
        Node::Int(_) | Node::Slot(_) => Ok(Type::Int),
        Node::Bool(_) => Ok(Type::Bool),
        Node::Neg(inner) | Node::Scale(_, inner) => numeric(inner).map(|()| Type::Int),
        Node::Sum(left, right, _) => {
            numeric(left)?;
            numeric(right)?;
            Ok(Type::Int)
        }
        Node::Not(inner) => {
            if type_of(inner)? == Type::Bool {
                Ok(Type::Bool)
            } else {
                Err("`not` of a number".into())
            }
        }
        Node::Compare(operator, left, right) => {
            let (left, right) = (type_of(left)?, type_of(right)?);
            let equality = matches!(operator, Compare::Eq | Compare::Ne);
            if left == right && (equality || left == Type::Int) {
                Ok(Type::Bool)
            } else {
                Err("ill-typed comparison".into())
            }
        }
        Node::Logic(_, items) => {
            for item in items {
                if type_of(item)? != Type::Bool {
                    return Err("connective of a number".into());
                }
            }
            Ok(Type::Bool)
        }
    }
}
