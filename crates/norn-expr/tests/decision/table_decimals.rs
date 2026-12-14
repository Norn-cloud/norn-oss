//! Exact decimal evaluation and admission checks for `decisionTableNode`.
use super::decision_support::check_typed;

#[test]
fn decision_table_exact_decimals_duplicate_cells_and_refusals() {
    crate::check_property([("/tables", 7)], |(pointer, expected)| {
        let mut failures = Vec::new();
        let checked = check_typed(pointer, &mut failures);
        assert!(failures.is_empty() && checked == expected, "{failures:?}");
    });
}
