#[path = "../../norn-authoring/tests/suites.rs"]
mod norn_authoring;
#[path = "../../norn-testkit/tests/suites.rs"]
mod norn_testkit;

#[cfg(feature = "native")]
mod review_journey;

#[cfg(feature = "native")]
mod review_acceptance;

#[cfg(feature = "native")]
mod capacity_journey;

#[cfg(feature = "native")]
fn process_interface() -> serde_json::Result<norn_ir::ArtifactEnvelope> {
    serde_json::from_str(include_str!(
        "../../../registry/packs/rea/artifacts/core.Process.interface.json"
    ))
}

#[cfg(feature = "native")]
mod presentation;

#[cfg(feature = "native")]
mod temporal_views;

#[cfg(feature = "native")]
mod avg_views;

#[cfg(feature = "native")]
mod prose_edits;

#[cfg(feature = "native")]
mod used_parts;

#[cfg(feature = "native")]
mod anf_cse;

#[cfg(feature = "native")]
mod bounded_writes;
#[cfg(feature = "native")]
mod agg_rev_runtime;
mod marked_places;
