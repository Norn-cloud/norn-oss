#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compare {
    Eq,
    Ne,
    Le,
    Ge,
    Lt,
    Gt,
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
