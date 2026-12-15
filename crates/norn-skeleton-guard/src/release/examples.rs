use super::Primitive;

type Example = (Primitive, &'static str, Option<&'static str>, &'static str);

#[rustfmt::skip]
pub(super) const EXAMPLES: &[Example] = &[
    (Primitive::Values, "norn-ir", Some("suites"), "runtime_values::golden_decimals_are_exact_and_canonical"),
];
