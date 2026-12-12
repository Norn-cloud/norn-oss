//! The checker ABI: the one JSON-in/JSON-out surface the
//! TypeScript extractor, jdm-editor, the playground, and SDKs call instead of
//! linking checker internals.
//!
//! Every function takes JSON text and returns JSON text, so no `serde`,
//! `norn-ir`, or `zen-*` type crosses the boundary. The functions here are
//! plain Rust; on `wasm32` the `wasm` module exports each one to
//! JavaScript under its camel-case name (`checkArtifactSet`,
//! `lifecycleDiagrams`, `checkExpression`, `checkAgent`, `version`, and so
//! on). A native C ABI over the
//! same functions is follow-up work (see the crate README).
//!
//! Output is byte-identical natively and on `wasm32`: diagnostics are
//! [`norn_checker::diagnostics_to_json`] (`norn-checker/diagnostics@1`), the
//! receipt is the checker's Norn1 canonical receipt, and the whole document
//! is compact `serde_json` text (sorted keys). The CI job `checker-wasm`
//! asserts the equality on the fixture cases in `tests/parity/cases.json`.
//!
//! Invalid *input* (text that is not JSON, a wrong shape, an unknown expected
//! type) is an [`AbiError`] (a thrown `Error` in JavaScript). Invalid
//! *artifacts* are findings in the output, never an error.

//!
//! Without its default `checker` feature the crate is the ZEN engine alone: only
//! [`evaluate_expression_json`] (`evaluateExpression`), the same function the full package
//! exports, over `norn-expr` (one evaluator). Page machines load that build
//! (`crates/norn-checker-wasm/scripts/build-pkg.sh` with `NORN_WASM_ENGINE=1`); `tests/parity/engine-parity.mjs` holds the
//! two builds to the same answers.

#[cfg(feature = "checker")]
mod analysis;
#[cfg(feature = "checker")]
pub use analysis::{
    analyze_anchoring_json, analyze_cardinality_json, analyze_ontology_lint_json,
    analyze_red_team_json, analyze_red_team_with_context_json, analyze_structural_json,
    analyze_structural_with_context_json, compare_client_json, compare_clients_json,
    compare_completeness_json, data_path_delta_json, data_path_lock_json, explain_code_json,
    law_honesty_json, law_honesty_with_context_json, ripple_effects_json,
};
#[cfg(feature = "checker")]
mod checker;
#[cfg(feature = "checker")]
mod grades;
#[cfg(feature = "checker")]
pub use checker::*;
#[cfg(feature = "checker")]
pub use grades::{
    grades_sidecar_json, grades_sidecar_with_context_json, rule_grades_json,
    rule_grades_with_context_json,
};
#[cfg(feature = "checker")]
mod obligations;
#[cfg(feature = "checker")]
pub use norn_projections::optimization;
#[cfg(feature = "checker")]
pub use obligations::{OBLIGATIONS_SUMMARY_FORMAT, analyze_obligations_json};
#[cfg(feature = "checker")]
mod profile;
#[cfg(feature = "checker")]
pub use profile::profile_pin_json;
#[cfg(feature = "checker")]
mod ui;
#[cfg(feature = "checker")]
pub use ui::renderer_capabilities_json;

mod evaluate;
pub use evaluate::{EVALUATION_FORMAT, evaluate_expression_json};

#[cfg(target_arch = "wasm32")]
pub mod wasm;

#[cfg(feature = "checker")]
pub mod optimize;
