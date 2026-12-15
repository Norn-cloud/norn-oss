use norn_skeleton_guard::Violation;

pub(super) fn rules_of(violations: &[Violation]) -> Vec<&'static str> {
    violations.iter().map(|v| v.rule).collect()
}
