//! Parsed SQL function/aggregate call and window specification AST nodes.

use super::Ex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CallQualifier {
    Plain,
    Star,
    Distinct,
}

#[derive(Debug, Clone)]
pub(super) struct Call {
    pub(super) name: String,
    pub(super) args: Vec<Ex>,
    pub(super) qualifier: CallQualifier,
    pub(super) over: Option<Over>,
    pub(super) at: usize,
}

/// One call is the same expression wherever it is written: `DATE_TRUNC(…)`
/// in the select list matches the same call in GROUP BY.
impl PartialEq for Call {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.args == other.args
            && self.qualifier == other.qualifier
            && self.over == other.over
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Over {
    pub(super) partition: Vec<Ex>,
    pub(super) order: Vec<(Ex, bool)>,
}
