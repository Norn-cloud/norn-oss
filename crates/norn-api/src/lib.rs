//! Core IR and checker wire schemas, projected by the existing `OpenAPI` generator.
/// Retained action admission and the kernel's action model types.
pub mod action_admission;
/// ACTION-CATALOG-1: the retained actions an actor may call, by the call's own gate.
pub mod action_catalog;
/// HOST-ACTION-1: the one governed action service shared by transports.
pub mod actions;
/// Questions, loads and exports on the tenant analytics engine.
pub mod analytics_routes;
/// Typed-question answer documents.
pub mod answers;
/// The `approval` retained-definition kind (APPROVAL-1).
pub mod approval_definitions;
/// AUTH-INDEPENDENT-PERSON: accountable-person separation on approval decisions.
pub(crate) mod approval_identity;
/// APPROVAL-1: a call of an approval-gated action parks as a decision.
pub mod approvals;
/// Default-deny server authorization for host operations and kernel action requests.
pub mod authz;
/// The `automation` retained-definition kind (`AUTOMATION-1`).
pub mod automation_definitions;
pub mod clock;
/// Governed multi-view SQL post-processing (`POST /v1/questions:compose`).
pub mod compose_routes;
pub mod contracts;
pub(crate) mod decision_refusal;
pub mod decisions;
/// Shared declared entity read-policy compiler and evaluator.
pub mod declared_reads;
/// Governed Ring-0 Fellegi-Sunter entity resolution (`POST /v1/entities:resolve`).
pub mod entity_routes;
/// Deterministic ontology intelligence compilers (`POST /v1/intelligence/{compiler}`).
pub mod intelligence_routes;
/// Bounded conservation candidate discovery (`POST /v1/mining:discover`).
pub mod mining_routes;
pub mod olap_credential;
pub mod openapi;
/// Governed Ring-0 optimization and asymmetric decision-economics (`POST /v1/optimize`).
pub mod optimize_routes;
pub mod principal_member;
/// Stable host refusal wire contract.
pub mod refusal;
/// Single static route metadata table shared across transports.
pub mod route_table;
/// Ring-0 data science, lifecycle, and lineage routes (`POST /v1/science/{op}`).
pub mod science_routes;
/// Explicit cell and request scope perimeter.
pub mod scope;
/// TOOL-MANIFEST-1: the tools the server offers over its own routes.
pub mod tool_catalog;

pub use clock::{Clock, ManualClock};

/// The `binding` retained-definition kind (CONNECT's tool bindings).
pub mod binding_definitions;
/// Studio's built-in page documents, served beside the installed definitions.
pub mod builtin_pages;
/// HOST-INSTALL-1: plan and apply a running cell's kernel definitions.
pub mod cell_definitions;
/// Native operator backup, restore, diagnosis, and transparency proof verification.
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod cell_restore;
/// Governed cell classification and read-only multi-cell combined management views.
pub mod cell_views;
/// Retained (non-kernel) definitions: admit, install, retire, list, get.
pub mod definition_routes;
/// Governed multi-part artifact staging and atomic activation.
pub mod definition_staging;
#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
pub mod explore;
/// The `flow` retained-definition kind (automations lowered by `lowerFlow`).
pub mod flow_definitions;
pub mod flow_driver;
/// QUESTION-STEP-1: read-only evaluation of parked `norn.question@1` flow steps.
pub mod flow_question;
/// Shared cell and definition epoch.
pub mod host;
/// INBOX-1: what needs the caller's attention, one bounded work queue.
pub mod inbox;
/// RFC 8785 JSON canonicalization for connector manifest digests.
pub mod jcs;
/// Admission of a cell's full kernel artifact set.
pub mod kernel_set;
/// Resolved layered label catalog read route (`GET /v1/labels?locale=<bcp47>`, `LEXICON-1`).
pub mod label_routes;
/// Governed Lake & Apache Iceberg v2 federation routes.
pub mod lake_routes;
/// UI-LIVE-1: the typed frames of the live-read protocol (`norn.live.v1`).
pub mod live;
/// Embedded native local cell runtime for CLI scenario testing and local dev serving.
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod local_cell;
/// Generic MCP catalog and dispatch boundary.
pub mod mcp;
/// NET-ADDR-1: the shared internal-address rules for every outbound call.
pub mod net;
/// NORNFS-1: a caller-scoped tree of typed tool stubs and skills for codemode agents.
pub mod nornfs;
/// HOST-READ-7: exact value counts of a concept's categorical properties.
pub mod object_facets;
/// HOST-READ-4: an object's link neighbourhood and its source lineage.
pub mod object_links;
pub mod object_profile;
/// HOST-READ-3: the object grid query grammar and its evaluation.
pub mod object_query;
/// HOST-READ-6: an object's quality findings and version history.
pub mod object_review;
/// HOST-READ-2: authorized typed object pages and objects.
pub mod object_routes;
/// Typed object, link and source-lineage reads for the Data Explorer.
pub mod objects;
/// Exact transitive ripple-effect DTOs for `POST /v1/cell/definitions:plan`.
pub mod plan_ripples;
/// PRIVACY-1/2: server-side projection of marked properties and governed reveals.
pub mod privacy;
/// PRIVACY-GUARD-1: every model call's prompt is tokenized; replies restore through the PDP.
pub mod privacy_guard;
/// Governed OCEL 2.0 trace discovery and counterfactual replay comparison
/// (`POST /v1/intelligence/ocel/discover`, `POST /v1/intelligence/replay/diff`).
pub mod process_mining_routes;
/// The generic sans-IO pull engine for declared HTTP sources (`norn.pull/1`).
pub mod pull;
mod pull_feed;
/// Authorized exact question answers and numeric traces.
pub mod question_routes;
/// Authorized read services shared by transports.
pub mod routes;
/// Start, read and list runs of installed flows (RUN-ROUTES-1).
pub mod run_routes;
pub mod scenarios;
/// Runtime `MappedSourceACL ∩ NornOntologyAuthz` read enforcement (#413).
pub mod source_acl;
/// In-cell source sync over the pull engine: claims, steps and run reports.
pub mod sources;
/// STEP-PIN-1 (D2): target-definition pinning for parked `norn.action@1` flow steps.
pub mod step_pin;
/// TIMER-ALARM-1: the cell's due work (expiries, flow timers, decision deadlines), run from the host's clock.
pub mod timers;
/// Native numeric trace schema projections.
pub mod trace_contract;
/// Typed transform reads (`ViewIR` v1): rows, row lineage and the admitted plan.
pub mod transform_routes;
/// RFC 6962 receipt-stream transparency proof routes.
pub mod transparency_routes;
/// File uploads: signed storage URLs, CSV profiling, generated definitions and row loads.
pub mod uploads;
/// The `view` retained-definition kind (VIEW-DEF-1).
pub mod view_definitions;
/// `GET /v1/views/{viewId}`: a `Norn.view` executed live under the caller's clearance.
pub mod view_routes;
/// The preinstalled, optional governed `norn_web_fetch` tool: allowlist, SSRF and cap
/// policy, text extraction and the untrusted SHA-256 evidence receipt.
pub mod web_fetch;

/// The trusted transport's identity seam: verified host tokens to Norn principals.
pub mod principal;
/// HOST-PROVISION-1: the host-neutral tenant provisioning contract.
pub mod provision;
/// Scoped PDP authority for complete refusal diagnostics.
pub mod refusal_disclosure;

#[cfg(all(test, not(target_arch = "wasm32")))]
extern crate self as norn_api;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/support/action_cell.rs"]
mod action_cell;
#[cfg(test)]
mod test_disclosure;
#[cfg(all(test, not(target_arch = "wasm32")))]
fn hegel_cases(cases: u64) -> hegel::Settings {
    use hegel::{Database::Disabled, HealthCheck::TooSlow};
    let settings = hegel::Settings::new().test_cases(cases).database(Disabled);
    settings.suppress_health_check([TooSlow])
}
#[cfg(all(test, not(target_arch = "wasm32")))]
fn ints<T: hegel::generators::Integer>(lo: T, hi: T) -> hegel::generators::IntegerGenerator<T> {
    hegel::generators::integers().min_value(lo).max_value(hi)
}

#[cfg(feature = "native")]
pub use norn_cell::{
    SqliteColumn, SqliteForeignKey, SqliteSample, SqliteTable, inspect_sqlite, sample_sqlite,
};
