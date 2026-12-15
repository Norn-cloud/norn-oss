use super::{Boundary, Surface};
use crate::Ring::{self, One, TestSupport, Tooling, Zero};

const fn b(
    name: &'static str,
    ring: Ring,
    allowed_norn: &'static [&'static str],
    dev_only_norn: &'static [&'static str],
    third_party: &'static [&'static str],
) -> Boundary {
    Boundary {
        name,
        ring,
        allowed_norn,
        dev_only_norn,
        third_party,
    }
}

#[rustfmt::skip]
pub(super) const CRATES: &[Boundary] = &[
    b("norn-api", One, &["norn-ir", "norn-cell", "norn-cell-wasm", "norn-olap-datafusion", "norn-checker", "norn-ui-checker", "norn-kernel"], &[], &[]),
    b("norn-authoring", One, &["norn-canonical", "norn-ir"], &[], &[]),
    b("norn-authz", Zero, &["norn-ir", "norn-projections"], &[], &["cedar-policy"]),
    b("norn-builtins", Zero, &["norn-ir", "norn-kernel"], &[], &["serde", "serde_json", "geo", "h3o"]),
    b("norn-canonical", Zero, &[], &[], &["serde", "serde_json", "sha2", "unicode-normalization"]),
    b("norn-cell-do", One, &["norn-api", "norn-cell", "norn-olap-datafusion", "norn-checker", "norn-ui-checker", "norn-ir", "norn-kernel", "norn-projections"], &["norn-cell-wasm"], &[]),
    b("norn-cell-rivet", One, &["norn-api", "norn-cell", "norn-cell-do", "norn-olap-datafusion"], &[], &[]),
    b("norn-cell-wasm", One, &["norn-authz", "norn-checker", "norn-core", "norn-ir", "norn-kernel"], &["norn-cell"], &[]),
    b("norn-cell", One, &["norn-kernel", "norn-builtins", "norn-checker", "norn-projections", "norn-ir"], &["norn-core"], &[]),
    b("norn-cert", Zero, &["norn-canonical", "norn-ir"], &[], &["serde", "sha2"]),
    b("norn-checker-wasm", One, &["norn-checker", "norn-ui-checker", "norn-projections", "norn-core", "norn-ir"], &[], &[]),
    b("norn-checker", Zero, &["norn-ir", "norn-expr", "norn-canonical", "norn-cert", "norn-core", "norn-datalog", "norn-mc"], &[], &["serde_json", "sha2", "regex-lite", "serde_path_to_error"]),
    b("norn-cli", One, &["norn-api", "norn-authoring", "norn-checker-wasm", "norn-ir", "norn-expr", "norn-formats", "norn-intake-gateway", "norn-workers"], &[], &[]),
    b("norn-core", Zero, &["norn-ir", "norn-canonical", "norn-match"], &[], &["jiff"]),
    b("norn-datalog", Zero, &["norn-canonical", "norn-ir"], &[], &["serde"]),
    b("norn-expr", Zero, &["norn-canonical", "norn-ir", "norn-core"], &[], &["jiff", "thiserror"]),
    b("norn-formats", One, &["norn-ir", "norn-expr"], &["norn-checker"], &[]),
    b("norn-intake-gateway", One, &["norn-authz", "norn-ir"], &[], &[]),
    b("norn-ir", Zero, &["norn-canonical"], &[], &["serde", "schemars", "rust_decimal", "serde_json"]),
    b("norn-kernel", Zero, &["norn-ir", "norn-core", "norn-expr", "norn-checker", "norn-authz"], &[], &["serde", "thiserror"]),
    b("norn-kpi-bench", One, &["norn-ir", "norn-core", "norn-match", "norn-cell", "norn-olap-datafusion", "norn-projections"], &[], &["serde", "serde_json"]),
    b("norn-match", Zero, &["norn-ir"], &[], &[]),
    b("norn-mc", Zero, &["norn-ir", "norn-core"], &[], &["serde", "serde_json"]),
    b("norn-olap-datafusion", One, &["norn-cell", "norn-checker", "norn-core", "norn-datalog", "norn-ir", "norn-kernel", "norn-projections"], &[], &[]),
    b("norn-projections", Zero, &["norn-ir"], &[], &["anofox-forecast", "jiff", "microlp", "nalgebra", "ndarray", "petgraph", "rapidfuzz", "serde", "statrs", "survival", "vpsearch"]),
    b("norn-skeleton-guard", Tooling, &[], &[], &[]),
    b("norn-testkit", TestSupport, &["norn-kernel"], &["norn-cell", "norn-core", "norn-ir"], &["hegeltest", "insta"]),
    b("norn-tests-core", TestSupport, &[], &["norn-builtins", "norn-checker", "norn-core", "norn-datalog", "norn-formats", "norn-ir", "norn-kernel", "norn-match", "norn-mc", "norn-projections"], &[]),
    b("norn-tests-runtime", TestSupport, &[], &["norn-authoring", "norn-authz", "norn-cell", "norn-checker", "norn-core", "norn-intake-gateway", "norn-ir", "norn-kernel", "norn-kpi-bench", "norn-olap-datafusion", "norn-workers"], &[]),
    b("norn-ui-checker", One, &["norn-checker", "norn-core", "norn-datalog", "norn-expr", "norn-ir"], &[], &[]),
    b("norn-workers", One, &["norn-canonical"], &[], &[]),
];

pub(super) const SURFACES: &[Surface] = &[Surface {
    path: "tools/norn-ts",
    imports: &["checker-wasm-abi", "effect@4.2.0", "tsrs@7.1.0-rc.3"],
    definitions_io: false,
    dependency_pins: "exact",
}];
