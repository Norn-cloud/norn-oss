use super::Primitive;

type Example = (Primitive, &'static str, Option<&'static str>, &'static str);

#[rustfmt::skip]
pub(super) const EXAMPLES: &[Example] = &[
    (Primitive::Values, "norn-ir", Some("suites"), "runtime_values::golden_decimals_are_exact_and_canonical"),
    (Primitive::Concepts, "norn-cell", Some("suites"), "cell_host::link_pins_and_deletes_use_concrete_endpoint_identity"),
    (Primitive::Query, "norn-cell", None, "suites::reactive_query::oversized_candidate_is_refused_before_decoding"),
    (Primitive::Laws, "norn-checker", Some("suites"), "law_ir::law_types_and_absent_bindings_fail_closed"),
    (Primitive::Composition, "norn-checker", Some("suites"), "ontology_pack::ontology_pack_rejects_floating_external_releases"),
    (Primitive::Worlds, "norn-cell", None, "suites::reactive_query::tombstones_in_another_world_do_not_hide_root_rows"),
];
