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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Val {
    Int(i128),
    Bool(bool),
}

fn tokens(source: &str) -> Result<Vec<&str>, String> {
    if source.len() > 8192 {
        return Err("expression exceeds the explicit-state budget".into());
    }
    let lexer = regex_lite::Regex::new(r"^\s*([A-Za-z_][A-Za-z_0-9]*|[0-9]+|==|!=|<=|>=|[()+<>-])")
        .map_err(|_error| "explicit-state lexer")?;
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
        Node::Neg(inner) => numeric(inner).map(|()| Type::Int),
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

fn int(node: &Node, env: &[i128]) -> Result<i128, String> {
    match eval(node, env)? {
        Val::Int(value) => Ok(value),
        Val::Bool(_) => Err("expected a number".into()),
    }
}

pub(crate) fn eval(node: &Node, env: &[i128]) -> Result<Val, String> {
    let overflow = || "explicit-state arithmetic overflow".to_owned();
    Ok(match node {
        Node::Int(value) => Val::Int(*value),
        Node::Bool(flag) => Val::Bool(*flag),
        Node::Slot(slot) => Val::Int(env.get(*slot).copied().ok_or("unbound slot")?),
        Node::Neg(inner) => Val::Int(int(inner, env)?.checked_neg().ok_or_else(overflow)?),
        Node::Sum(left, right, subtract) => {
            let (left, right) = (int(left, env)?, int(right, env)?);
            let value = if *subtract {
                left.checked_sub(right)
            } else {
                left.checked_add(right)
            };
            Val::Int(value.ok_or_else(overflow)?)
        }
        Node::Not(inner) => Val::Bool(!truth(inner, env)?),
        Node::Compare(operator, left, right) => {
            let (left, right) = (eval(left, env)?, eval(right, env)?);
            Val::Bool(match (operator, left, right) {
                (Compare::Eq, left, right) => left == right,
                (Compare::Ne, left, right) => left != right,
                (Compare::Le, Val::Int(left), Val::Int(right)) => left <= right,
                (Compare::Ge, Val::Int(left), Val::Int(right)) => left >= right,
                (Compare::Lt, Val::Int(left), Val::Int(right)) => left < right,
                (Compare::Gt, Val::Int(left), Val::Int(right)) => left > right,
                (Compare::Le | Compare::Ge | Compare::Lt | Compare::Gt, _, _) => {
                    return Err("ordering of Booleans".into());
                }
            })
        }
        Node::Logic(conjunction, items) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                values.push(truth(item, env)?);
            }
            Val::Bool(if *conjunction {
                values.iter().all(|value| *value)
            } else {
                values.iter().any(|value| *value)
            })
        }
    })
}

pub(crate) fn truth(node: &Node, env: &[i128]) -> Result<bool, String> {
    match eval(node, env)? {
        Val::Bool(flag) => Ok(flag),
        Val::Int(_) => Err("expected a Boolean".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Type, Val, compile, eval};
    use std::collections::BTreeMap;

    fn symbols() -> BTreeMap<String, usize> {
        BTreeMap::from([("v0".to_owned(), 0), ("i1".to_owned(), 1)])
    }

    #[test]
    fn evaluates_the_normalized_fragment_exactly() {
        let table = symbols();
        let cases = [
            ("v0 == i1 + 1", Val::Bool(true)),
            ("not(v0 < 0) and i1 >= -2", Val::Bool(true)),
            ("(v0 - i1) - (0 - 3)", Val::Int(4)),
            ("v0 > 5 or i1 == 2", Val::Bool(true)),
            ("- - v0", Val::Int(3)),
        ];
        for (source, expected) in cases {
            let kind = match expected {
                Val::Int(_) => Type::Int,
                Val::Bool(_) => Type::Bool,
            };
            let node = compile(source, &table, kind).expect(source);
            assert_eq!(eval(&node, &[3, 2]).expect(source), expected, "{source}");
        }
    }

    #[test]
    fn refuses_ambiguous_or_ill_typed_text() {
        let table = symbols();
        for source in [
            "v0 > 1 and i1 > 1 or v0 > 2",
            "not v0 > 1",
            "v0 < i1 < 3",
            "v0 + true",
            "unknown == 1",
            "v0 == 1 )",
            "self.amount > 0",
        ] {
            assert!(compile(source, &table, Type::Bool).is_err(), "{source}");
        }
        assert!(compile("v0 + 1", &table, Type::Bool).is_err());
    }

    #[test]
    fn overflow_is_an_error_never_a_wrapped_value() {
        let table = symbols();
        let node = compile("v0 + i1", &table, Type::Int).expect("sum");
        assert!(eval(&node, &[i128::MAX, 1]).is_err());
    }
}
