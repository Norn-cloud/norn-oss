//! Bounded ZEN primitives used by decimal ledger amount lowering.

use super::{
    Checker, FunctionKind, InternalFunction as F, Node, T, codes, optional, unparenthesized,
};

/// Admit the decimal read and the fixed leading-zero pattern used by the
/// compiler. The numeric operand is a direct read, with no arithmetic to
/// execute outside the exact numeric profile.
pub(super) fn is_formatting_builtin(function: F, arguments: &[&Node<'_>]) -> bool {
    if let (F::String, [argument]) = (function, arguments) {
        return matches!(
            unparenthesized(argument),
            Node::FunctionCall { kind: FunctionKind::Internal(F::Trunc), arguments }
                if arguments.first().is_some_and(|operand| decimal_read(operand))
        );
    }
    matches!(
        (function, arguments),
        (F::Extract, [_, Node::String("^-?0*([0-9]+)$")])
    )
}

fn decimal_read(node: &Node<'_>) -> bool {
    let mut node = unparenthesized(node);
    while let Node::FunctionCall {
        kind: FunctionKind::Internal(F::Trunc),
        arguments,
    } = node
    {
        let Some(operand) = arguments.first() else {
            return false;
        };
        node = unparenthesized(operand);
    }
    crate::reads::literal_path(node).is_some()
}

impl Checker<'_> {
    pub(super) fn ledger_format(&mut self, function: F, operand: &Node<'_>) -> Option<T> {
        if function == F::Extract {
            return self
                .string(operand)
                .map(|()| T::List(Box::new(T::Str(None))));
        }
        let exact = self.exact;
        let formatted = self.numeric(operand).map(|_| T::Str(None));
        self.exact = exact;
        formatted
    }

    pub(super) fn bounded_text_index(
        &mut self,
        node: &Node<'_>,
        target: &Node<'_>,
        property: &Node<'_>,
        item: T,
    ) -> Option<T> {
        if let Node::FunctionCall {
            kind: FunctionKind::Internal(function),
            arguments,
        } = unparenthesized(target)
            && let Node::Number(index) = property
            && let Ok(index) = index.to_string().parse::<u16>()
        {
            let cap = if *function == F::Tokens
                && let Some(Node::Number(cap)) = arguments.get(2)
            {
                cap.to_string().parse().ok()
            } else if *function == F::Extract && is_formatting_builtin(*function, arguments) {
                Some(2)
            } else {
                None
            };
            if cap.is_some_and(|cap| index < cap) {
                return Some(optional(item));
            }
        }
        self.report(
            node,
            codes::INDEX,
            "expected an in-bounds literal index into a list or a bounded text result".to_owned(),
        )
    }
}
