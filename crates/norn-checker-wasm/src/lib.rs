#[cfg(feature = "checker")]
fn abi_json(mut value: serde_json::Value) -> String {
    value.sort_all_objects();
    value.to_string()
}

#[cfg(feature = "checker")]
mod analysis;
#[cfg(feature = "checker")]
pub use analysis::{
    analyze_cardinality_json, analyze_red_team_json, analyze_red_team_with_context_json,
    check_answerable_json, explain_code_json, law_honesty_json, law_honesty_with_context_json,
    pack_ripple_json, ripple_effects_json,
};
#[cfg(feature = "checker")]
pub use norn_projections::mcp::{CHECK_ANSWERABLE_TOOL_NAME, check_answerable_tool};
#[cfg(feature = "checker")]
mod checker;
#[cfg(feature = "checker")]
mod grades;
#[cfg(all(feature = "checker", not(target_arch = "wasm32")))]
mod law_gaps;
#[cfg(feature = "checker")]
pub use checker::*;
#[cfg(feature = "checker")]
pub use grades::{
    grades_sidecar_json, grades_sidecar_with_context_json, rule_grades_json,
    rule_grades_with_context_json,
};
#[cfg(all(feature = "checker", not(target_arch = "wasm32")))]
pub use law_gaps::law_gaps_with_context_json;
#[cfg(feature = "checker")]
pub use norn_checker::v2_ext::{DEFAULT_LAW_GAPS_LIMIT, LAW_GAPS_FORMAT};
#[cfg(feature = "checker")]
pub use norn_checker::{FEATURE_REACHABILITY_FORMAT, grades::proof_policy};
#[cfg(feature = "checker")]
mod obligations;
#[cfg(feature = "checker")]
pub use obligations::{OBLIGATIONS_SUMMARY_FORMAT, analyze_obligations_json};

#[cfg(feature = "checker")]
mod core_program;
#[cfg(feature = "checker")]
pub use core_program::{
    CORE_EVALUATION_FORMAT, CORE_PROGRAM_FORMAT, check_core_program_json,
    evaluate_core_program_json,
};

#[cfg(target_arch = "wasm32")]
pub mod wasm;

#[cfg(feature = "checker")]
pub mod osi;
