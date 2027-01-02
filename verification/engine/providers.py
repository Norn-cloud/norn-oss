import re
from pathlib import Path

from controls import BRIDGES


PROVIDERS = [
    {
        "id": "COMMIT-SOURCE-REVISIONS",
        "bridge": "versions",
        "link": "commit->durable",
        "assumption": "one fixed catalog supplies each declared parent and SQL answers each resolved address from one snapshot",
        "claim": "Prove the captured and staged keys resolve to the checked storage counters throughout the transaction.",
        "producers": [
            {"domain": "commit", "path": "crates/norn-kernel/src/action_commit/v2_publication.rs", "symbol": "Publication::capture"},
            {"domain": "commit", "path": "crates/norn-kernel/src/action_commit/v2_publication.rs", "symbol": "Publication::check"},
            {"domain": "commit", "path": "crates/norn-kernel/src/action_commit/v2_witness.rs", "symbol": "V2Admitted::check_publication"},
            {"domain": "commit", "path": "crates/norn-kernel/src/decision_commit.rs", "symbol": "TypeCatalog::from_indexed_types"},
            {"domain": "commit", "path": "crates/norn-kernel/src/decision_commit/object_index.rs", "symbol": "ObjectTypeIndex::get"},
            {"domain": "commit", "path": "crates/norn-kernel/src/decision_commit.rs", "symbol": "TypeCatalog::project_ancestry"},
            {"domain": "commit", "path": "crates/norn-kernel/src/decision_commit.rs", "symbol": "TypeCatalog::counter_path"},
            {"domain": "commit", "path": "crates/norn-kernel/src/decision_commit.rs", "symbol": "TypeCatalog::storage_chain"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "type_chains"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::build"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::chain"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::type_catalog"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::action_catalog"},
            {"domain": "commit", "path": "crates/norn-kernel/src/commit/mod.rs", "symbol": "CommitModel::canonical"},
            {"domain": "commit", "path": "crates/norn-kernel/src/commit/mod.rs", "symbol": "check_commit"},
            {"domain": "commit", "path": "crates/norn-kernel/src/commit/mod.rs", "symbol": "check_fact_version"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/objects.rs", "symbol": "HostReader::root_type"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/objects.rs", "symbol": "HostReader::high_water"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/objects.rs", "symbol": "HostReader::version"},
            {"domain": "durable", "path": "crates/norn-cell/src/host.rs", "symbol": "GuardView::version"},
            {"domain": "durable", "path": "crates/norn-cell/src/host.rs", "symbol": "version_of"},
        ],
        "consumer": {"domain": "durable", "path": "crates/norn-cell/src/host.rs", "symbol": "SqliteCell::commit_admitted"},
        "model": {"path": "verification/engine/version_handoff.rs", "symbol": "source_versions_permit_commit"},
        "open": "The path decision is checked over supplied definitions. Extraction from the installed catalog, complete staging, SQL snapshot isolation and durable application of all effects remain open.",
    },
    {
        "id": "COMMIT-STAGED-EXPECTATIONS",
        "bridge": "versions",
        "link": "commit->durable",
        "assumption": "each optional expectation is the result of looking up that source's exact type and ID in the staged map for the commit world",
        "claim": "Prove publication defers only to a matching exact key and that commit checks every staged key against its storage counter.",
        "producers": [
            {"domain": "commit", "path": "crates/norn-kernel/src/action_commit/v2_publication.rs", "symbol": "Publication::check"},
            {"domain": "commit", "path": "crates/norn-kernel/src/commit/mod.rs", "symbol": "CommitModel::canonical"},
            {"domain": "commit", "path": "crates/norn-kernel/src/commit/mod.rs", "symbol": "check_commit"},
        ],
        "consumer": {"domain": "durable", "path": "crates/norn-cell/src/host.rs", "symbol": "SqliteCell::commit_admitted"},
        "model": {"path": "verification/engine/version_handoff.rs", "symbol": "read_for_publication"},
        "open": "Matching one supplied expectation is checked. Map construction, duplicate rejection and checks on other staged keys remain open.",
    },
    {
        "id": "GRID-CLASSIFICATION-REVISION",
        "bridge": "grid",
        "link": "durable->authority",
        "assumption": "the slots and count describe this object and revision",
        "claim": "Target claim remains open. Prove marking classification matches the requested object revision.",
        "producers": [
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "HostReader::classified_records"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "classified_record"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "HostReader::decode_current_marking_group"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "HostReader::effective_markings_for_record"},
            {"domain": "durable", "path": "crates/norn-cell/src/history.rs", "symbol": "HostReader::current_record_matches"},
            {"domain": "durable", "path": "crates/norn-cell/src/history.rs", "symbol": "HostReader::current_snapshot_hash"},
            {"domain": "durable", "path": "crates/norn-cell/src/history.rs", "symbol": "HostReader::proven_snapshot"},
            {"domain": "durable", "path": "crates/norn-cell/src/migration.rs", "symbol": "installed_column_default"},
            {"domain": "durable", "path": "crates/norn-cell/src/write.rs", "symbol": "Writer::capture_value_commitment"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "HostReader::observation_is_quarantined_for"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "HostReader::observation_type_is_quarantined_for"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "HostReader::review_subjects"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::chain"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::interface_aliases"},
            {"domain": "durable", "path": "crates/norn-cell/src/review_subjects.rs", "symbol": "quarantined_for_subjects"},
        ],
        "consumer": {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "held_marked_disclosed"},
        "model": {"path": "verification/engine/marking_to_grid.rs", "symbol": "exact_grid_observations"},
        "open": "The live projection is checked against a stored commitment at runtime. SQL, canonical encoding, receipt integrity, the marking contents and schema evolution remain open.",
    },
    {
        "id": "GRID-CURRENT-AUTHORITY",
        "bridge": "grid",
        "link": "durable->authority",
        "assumption": "the supplied permissions, review subjects and type hierarchy are current",
        "claim": "Target claim remains open. Prove disclosure uses the current caller authority and quarantine state.",
        "producers": [
            {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "permitted"},
            {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "mapped"},
            {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "RowVisibilityCache::decide"},
            {"domain": "authority", "path": "crates/norn-api/src/host.rs", "symbol": "DevHost::read_permitted"},
            {"domain": "authority", "path": "crates/norn-api/src/authz.rs", "symbol": "ReadRequest::matches_physical_scope"},
            {"domain": "authority", "path": "crates/norn-api/src/authz.rs", "symbol": "DevHost::read_unconditional"},
            {"domain": "authority", "path": "crates/norn-api/src/policy.rs", "symbol": "current_actor"},
            {"domain": "authority", "path": "crates/norn-api/src/policy.rs", "symbol": "PolicyEngine::evaluate_read"},
            {"domain": "authority", "path": "crates/norn-api/src/policy.rs", "symbol": "PolicyObjectAccess::access"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/read_binding.rs", "symbol": "mapped_read_matches"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/read_binding.rs", "symbol": "scoped_read_matches"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/read_binding.rs", "symbol": "policy_read_matches"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/row_visibility.rs", "symbol": "disclose_matching_rows"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "actor_clearance"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "issue_authority"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "disclosed_batch"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "HostStore::classified_for_read"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::permits_identity"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::permitted_markings"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::deciding_markings"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::permits"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "CallerAuthority::permits_label"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLabel::flows_to"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLevel::rank"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLabel::join"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "flows"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "covers"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/row_visibility.rs", "symbol": "decide"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "HostReader::observation_is_quarantined_for"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "HostReader::observation_type_is_quarantined_for"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "HostReader::quarantined_object_types"},
            {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "quarantine_count_within"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "HostReader::review_subjects"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::chain"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::interface_aliases"},
            {"domain": "durable", "path": "crates/norn-cell/src/review_subjects.rs", "symbol": "quarantined_for_subjects"},
        ],
        "consumer": {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "held_marked_disclosed"},
        "model": {"path": "verification/engine/marking_to_grid.rs", "symbol": "exact_grid_observations"},
        "open": "Runtime checks bind the actor and the same classified record. The policy decision, clearance derivation, catalog contents, completeness of the held subtype scan and active policy epoch still need implementation proofs.",
    },
    {
        "id": "GRID-DISCLOSURE-INPUTS",
        "bridge": "grid",
        "link": "durable->authority",
        "assumption": "the supplied exact reveal grants, clearance and required label sequences match the active catalog, identity properties, normalization and read role for this row",
        "claim": "Target claim remains open. Prove disclosure inputs faithfully extract occurrence, identity-property and action-call labels and issue normalized read clearance against the active catalog.",
        "producers": [
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "actor_clearance"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "issue_authority"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "disclosed_batch"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "catalog"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "GovernedReadView::may_count"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::project_classified"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "CallerAuthority::check"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "CallerAuthority::permits_scope"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::permits_identity"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::permitted_markings"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::deciding_markings"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "Projection::permits"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "CallerAuthority::permits_label"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLabel::new"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLabel::from_marking"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLabel::join"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLabel::flows_to"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "ClassificationLevel::rank"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "has_ancestor"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "flows"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "covers"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "Model::identity_properties"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/objects.rs", "symbol": "HostReader::identity_properties"},
            {"domain": "durable", "path": "crates/norn-cell/src/review_subjects.rs", "symbol": "contains_exact"},
        ],
        "consumer": {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "HostStore::classified_for_read"},
        "model": {"path": "verification/engine/marking_to_grid.rs", "symbol": "occurrence_permitted"},
        "open": "Extraction of occurrence, identity-property and action-call required labels, actor clearance issuance, compartment ancestor normalization, disclosure role enforcement (Read vs Export/Mirror) and completeness of the active marking catalog and declared identity properties remain open.",
    },
    {
        "id": "GRID-FIELD-POLICIES",
        "bridge": "fields",
        "link": "durable->authority",
        "assumption": "the pending fields and mask policies describe the same classified row, caller and revision supplied to grid disclosure",
        "claim": "Prove the current policy and grants for every property are applied to exactly the selected row.",
        "producers": [
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "HostReader::classified_records"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "HostStore::classified_for_read"},
            {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "held_marked_disclosed"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/disclosure.rs", "symbol": "project_listed_row"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy.rs", "symbol": "resolve_markings"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy.rs", "symbol": "mask_kind"},
            {"domain": "authority", "path": "crates/norn-api/src/host.rs", "symbol": "DevHost::reveals"},
            {"domain": "authority", "path": "crates/norn-api/src/host.rs", "symbol": "DevHost::pseudonym_key"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/projection_core.rs", "symbol": "project_fields"},
        ],
        "consumer": {"domain": "authority", "path": "crates/norn-api/src/privacy.rs", "symbol": "project"},
        "model": {"path": "verification/engine/grid_to_fields.rs", "symbol": "exact_grid_field_release"},
        "open": "Row and property iteration, the active catalog, key and grant provenance, formatting and wire assembly still require correspondence proofs.",
    },
    {
        "id": "EVOLUTION-SOURCE-DIGESTS",
        "bridge": "evolution_source",
        "link": "evolution->source",
        "assumption": "supplied digests are collision-free SHA-256 hashes of canonical active artifacts, pack lock entries and limit profiles",
        "claim": "Target claim remains open. Prove canonical SHA-256 digest computation and receipt binding match active artifacts, pack lock entries and limit profiles.",
        "producers": [
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits_core.rs", "symbol": "order_engine_storage"},
            {"domain": "source", "path": "crates/norn-ir/src/v2/integrity.rs", "symbol": "integrity_flows_to"},
            {"domain": "source", "path": "crates/norn-ir/src/v2/integrity.rs", "symbol": "integrity_join"},
        ],
        "consumer": {"domain": "source", "path": "crates/norn-api/src/provision.rs", "symbol": "admit_submission"},
        "model": {"path": "verification/engine/evolution_to_source.rs", "symbol": "admit_source_bundle"},
        "open": "Source receipt compatibility (check_source_evidence_compatibility) is currently proved only in the Verus harness and has no shipped host caller yet. Canonical SHA-256 computation, JSON parsing and host-level receipt loading remain open.",
    },
    {
        "id": "EVOLUTION-SOURCE-WINDOW",
        "bridge": "evolution_source",
        "link": "evolution->source",
        "assumption": "caller supplies the running engine window and active schema version from the live host configuration",
        "claim": "Target claim remains open. Prove every host entry point supplies the true running engine release window and active schema version.",
        "producers": [
            {"domain": "evolution", "path": "crates/norn-cell/src/engine_release.rs", "symbol": "admit"},
            {"domain": "evolution", "path": "crates/norn-cell/src/engine_release.rs", "symbol": "order"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits.rs", "symbol": "AdmittedEngineRelease::admit"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits.rs", "symbol": "AdmittedEngineRelease::order"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits_core.rs", "symbol": "admit_engine_release"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits_core.rs", "symbol": "order_engine_storage"},
        ],
        "consumer": {"domain": "source", "path": "crates/norn-api/src/provision.rs", "symbol": "admit_submission"},
        "model": {"path": "verification/engine/evolution_to_source.rs", "symbol": "revalidate_source_bundle_after_upgrade"},
        "open": "Store-open release window checks are wired through norn-cell/src/engine_release.rs to AdmittedEngineRelease and limits_core. Wiring host startup source-schema receipts across every entry point remains open.",
    },
    {
        "id": "EVOLUTION-EXECUTION-BOUNDS",
        "bridge": "evolution_execution",
        "link": "evolution->execution",
        "assumption": "host maps ResourceLimitProfile fields faithfully into ExecutionBounds and supplies the running binary's true EngineWindow",
        "claim": "Target claim remains open. Prove runtime execution bounds match the admitted ResourceLimitProfile and binary engine release window.",
        "producers": [
            {"domain": "evolution", "path": "crates/norn-cell/src/engine_release.rs", "symbol": "admit"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits.rs", "symbol": "AdmittedEngineRelease::admit"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits.rs", "symbol": "SliceMeter::admit_record"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits.rs", "symbol": "check_envelope_bytes"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits_core.rs", "symbol": "admit_engine_release"},
            {"domain": "evolution", "path": "crates/norn-kernel/src/limits_core.rs", "symbol": "check_envelope_bound"},
        ],
        "consumer": {"domain": "execution", "path": "crates/norn-core/src/scaled.rs", "symbol": "rounded_quotient"},
        "model": {"path": "verification/engine/evolution_to_execution.rs", "symbol": "open_execution_turn"},
        "open": "Store-open engine compatibility (engine_release.rs) and SliceMeter (host.rs) are wired to limits_core. check_envelope_bytes is exported without a host serialization caller yet, and profile non-loosening (admit_execution_bounds), physical memory/CPU ceilings and host serialization remain open.",
    },
    {
        "id": "EVOLUTION-EXECUTION-FUEL",
        "bridge": "evolution_execution",
        "link": "evolution->execution",
        "assumption": "runtime TurnFuel shares the same monotonic non-reusable exhaustion semantics as the metered fuel counter",
        "claim": "Target claim remains open. Prove TurnFuel directly refines the metered fuel counter in the execution trace handoff.",
        "producers": [
            {"domain": "execution", "path": "crates/norn-core/src/fuel.rs", "symbol": "TurnFuel::charge"},
            {"domain": "execution", "path": "crates/norn-core/src/scaled.rs", "symbol": "rounded_quotient"},
        ],
        "consumer": {"domain": "execution", "path": "crates/norn-core/src/eval.rs", "symbol": "eval_with_budget"},
        "model": {"path": "verification/engine/evolution_to_execution.rs", "symbol": "run_execution_trace"},
        "open": "Direct Verus composition with FuelState in fuel_core.rs (whose wf and admits specs are module-private) and host evaluator wiring remain open.",
    },
    {
        "id": "SEARCH-CURRENT-DISCLOSURE",
        "bridge": "search",
        "link": "authority->derived",
        "assumption": "the supplied row and field evidence is current",
        "claim": "Target claim remains open. Prove governed search binds the current cell projection to its indexed candidate.",
        "producers": [
            {"domain": "authority", "path": "crates/norn-api/src/runtime.rs", "symbol": "CellRuntime::project_batch_within"},
            {"domain": "authority", "path": "crates/norn-api/src/object_routes/named_rows.rs", "symbol": "get_named_rows"},
            {"domain": "authority", "path": "crates/norn-cell-rivet/src/access.rs", "symbol": "projection_request"},
            {"domain": "authority", "path": "crates/norn-cell-rivet/src/access.rs", "symbol": "search_disclosures"},
            {"domain": "authority", "path": "crates/norn-cell-rivet/src/access.rs", "symbol": "matches_projection"},
            {"domain": "authority", "path": "crates/norn-cell-rivet/src/access.rs", "symbol": "search_disclosure"},
            {"domain": "derived", "path": "crates/norn-cell-rivet/src/search_actor.rs", "symbol": "SearchActorService::index_segment"},
            {"domain": "authority", "path": "crates/norn-cell-rivet/src/access.rs", "symbol": "SearchDisclosure::bind"},
            {"domain": "derived", "path": "crates/norn-cell/src/search/types.rs", "symbol": "VisibilitySet::bind_projection"},
            {"domain": "derived", "path": "crates/norn-cell/src/search/types.rs", "symbol": "VisibilitySet::bound_document"},
            {"domain": "derived", "path": "crates/norn-cell/src/search/scoring.rs", "symbol": "resolve_latest_authorized"},
            {"domain": "derived", "path": "crates/norn-cell/src/search/store.rs", "symbol": "resolve_live_doc_refs"},
            {"domain": "derived", "path": "crates/norn-cell/src/search/revision_core.rs", "symbol": "selects_live_revision"},
            {"domain": "derived", "path": "crates/norn-cell/src/search/visibility_core.rs", "symbol": "include_bound_document"},
        ],
        "consumer": {"domain": "derived", "path": "crates/norn-cell-rivet/src/search_actor.rs", "symbol": "SearchActorService::governed_query"},
        "model": {"path": "verification/engine/marking_to_search.rs", "symbol": "include_row"},
        "open": "The cell projection, indexed document, evidence tuple and query candidate have not been proved to retain one identity and revision through binding.",
    },
    {
        "id": "SEARCH-QUERY-ELIGIBILITY",
        "bridge": "search",
        "link": "authority->derived",
        "assumption": "the predicate and restricted-field flags match the query",
        "claim": "Target claim remains open. Prove search eligibility matches the caller predicate and selected corpus.",
        "producers": [
            {"domain": "derived", "path": "crates/norn-cell-rivet/src/search_actor.rs", "symbol": "SearchActorService::governed_query"},
        ],
        "consumer": {"domain": "derived", "path": "crates/norn-cell/src/search/governed.rs", "symbol": "SearchSnapshot::answer"},
        "model": {"path": "verification/engine/marking_to_search.rs", "symbol": "include_row"},
        "open": "The model predicates, field restrictions, selected corpus, ranking, pagination and returned hits have not been proved equivalent for every query.",
    },
]

REQUIRED_PRODUCERS = {
    "COMMIT-SOURCE-REVISIONS": {
        ("commit", "crates/norn-kernel/src/action_commit/v2_publication.rs", "Publication::capture"),
        ("commit", "crates/norn-kernel/src/action_commit/v2_publication.rs", "Publication::check"),
        ("commit", "crates/norn-kernel/src/action_commit/v2_witness.rs", "V2Admitted::check_publication"),
        ("commit", "crates/norn-kernel/src/decision_commit.rs", "TypeCatalog::from_indexed_types"),
        ("commit", "crates/norn-kernel/src/decision_commit/object_index.rs", "ObjectTypeIndex::get"),
        ("commit", "crates/norn-kernel/src/decision_commit.rs", "TypeCatalog::project_ancestry"),
        ("commit", "crates/norn-kernel/src/decision_commit.rs", "TypeCatalog::counter_path"),
        ("commit", "crates/norn-kernel/src/decision_commit.rs", "TypeCatalog::storage_chain"),
        ("durable", "crates/norn-cell/src/model.rs", "type_chains"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::build"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::chain"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::type_catalog"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::action_catalog"),
        ("commit", "crates/norn-kernel/src/commit/mod.rs", "CommitModel::canonical"),
        ("commit", "crates/norn-kernel/src/commit/mod.rs", "check_commit"),
        ("commit", "crates/norn-kernel/src/commit/mod.rs", "check_fact_version"),
        ("durable", "crates/norn-cell/src/read/objects.rs", "HostReader::root_type"),
        ("durable", "crates/norn-cell/src/read/objects.rs", "HostReader::high_water"),
        ("durable", "crates/norn-cell/src/read/objects.rs", "HostReader::version"),
        ("durable", "crates/norn-cell/src/host.rs", "GuardView::version"),
        ("durable", "crates/norn-cell/src/host.rs", "version_of"),
    },
    "COMMIT-STAGED-EXPECTATIONS": {
        ("commit", "crates/norn-kernel/src/action_commit/v2_publication.rs", "Publication::check"),
        ("commit", "crates/norn-kernel/src/commit/mod.rs", "CommitModel::canonical"),
        ("commit", "crates/norn-kernel/src/commit/mod.rs", "check_commit"),
    },
    "GRID-CLASSIFICATION-REVISION": {
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "HostReader::classified_records"),
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "classified_record"),
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "HostReader::decode_current_marking_group"),
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "HostReader::effective_markings_for_record"),
        ("durable", "crates/norn-cell/src/history.rs", "HostReader::current_record_matches"),
        ("durable", "crates/norn-cell/src/history.rs", "HostReader::current_snapshot_hash"),
        ("durable", "crates/norn-cell/src/history.rs", "HostReader::proven_snapshot"),
        ("durable", "crates/norn-cell/src/migration.rs", "installed_column_default"),
        ("durable", "crates/norn-cell/src/write.rs", "Writer::capture_value_commitment"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "HostReader::observation_is_quarantined_for"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "HostReader::observation_type_is_quarantined_for"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "HostReader::review_subjects"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::chain"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::interface_aliases"),
        ("durable", "crates/norn-cell/src/review_subjects.rs", "quarantined_for_subjects"),
    },
    "GRID-CURRENT-AUTHORITY": {
        ("authority", "crates/norn-api/src/object_routes.rs", "permitted"),
        ("authority", "crates/norn-api/src/object_routes.rs", "mapped"),
        ("authority", "crates/norn-api/src/object_routes.rs", "RowVisibilityCache::decide"),
        ("authority", "crates/norn-api/src/host.rs", "DevHost::read_permitted"),
        ("authority", "crates/norn-api/src/authz.rs", "ReadRequest::matches_physical_scope"),
        ("authority", "crates/norn-api/src/authz.rs", "DevHost::read_unconditional"),
        ("authority", "crates/norn-api/src/policy.rs", "current_actor"),
        ("authority", "crates/norn-api/src/policy.rs", "PolicyEngine::evaluate_read"),
        ("authority", "crates/norn-api/src/policy.rs", "PolicyObjectAccess::access"),
        ("authority", "crates/norn-api/src/privacy/read_binding.rs", "mapped_read_matches"),
        ("authority", "crates/norn-api/src/privacy/read_binding.rs", "scoped_read_matches"),
        ("authority", "crates/norn-api/src/privacy/read_binding.rs", "policy_read_matches"),
        ("authority", "crates/norn-api/src/privacy/row_visibility.rs", "disclose_matching_rows"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "actor_clearance"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "issue_authority"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "disclosed_batch"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "HostStore::classified_for_read"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::permits_identity"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::permitted_markings"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::deciding_markings"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::permits"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "CallerAuthority::permits_label"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLabel::flows_to"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLevel::rank"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLabel::join"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "flows"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "covers"),
        ("authority", "crates/norn-api/src/privacy/row_visibility.rs", "decide"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "HostReader::observation_is_quarantined_for"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "HostReader::observation_type_is_quarantined_for"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "HostReader::quarantined_object_types"),
        ("authority", "crates/norn-api/src/object_routes.rs", "quarantine_count_within"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "HostReader::review_subjects"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::chain"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::interface_aliases"),
        ("durable", "crates/norn-cell/src/review_subjects.rs", "quarantined_for_subjects"),
    },
    "GRID-DISCLOSURE-INPUTS": {
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "actor_clearance"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "issue_authority"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "disclosed_batch"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "catalog"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "GovernedReadView::may_count"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::project_classified"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "CallerAuthority::check"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "CallerAuthority::permits_scope"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::permits_identity"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::permitted_markings"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::deciding_markings"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "Projection::permits"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "CallerAuthority::permits_label"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLabel::new"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLabel::from_marking"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLabel::join"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLabel::flows_to"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "ClassificationLevel::rank"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "has_ancestor"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "flows"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "covers"),
        ("durable", "crates/norn-cell/src/model.rs", "Model::identity_properties"),
        ("durable", "crates/norn-cell/src/read/objects.rs", "HostReader::identity_properties"),
        ("durable", "crates/norn-cell/src/review_subjects.rs", "contains_exact"),
    },
    "GRID-FIELD-POLICIES": {
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "HostReader::classified_records"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "HostStore::classified_for_read"),
        ("authority", "crates/norn-api/src/object_routes.rs", "held_marked_disclosed"),
        ("authority", "crates/norn-api/src/privacy/disclosure.rs", "project_listed_row"),
        ("authority", "crates/norn-api/src/privacy.rs", "resolve_markings"),
        ("authority", "crates/norn-api/src/privacy.rs", "mask_kind"),
        ("authority", "crates/norn-api/src/host.rs", "DevHost::reveals"),
        ("authority", "crates/norn-api/src/host.rs", "DevHost::pseudonym_key"),
        ("authority", "crates/norn-api/src/privacy/projection_core.rs", "project_fields"),
    },
    "EVOLUTION-SOURCE-DIGESTS": {
        ("evolution", "crates/norn-kernel/src/limits_core.rs", "order_engine_storage"),
        ("source", "crates/norn-ir/src/v2/integrity.rs", "integrity_flows_to"),
        ("source", "crates/norn-ir/src/v2/integrity.rs", "integrity_join"),
    },
    "EVOLUTION-SOURCE-WINDOW": {
        ("evolution", "crates/norn-cell/src/engine_release.rs", "admit"),
        ("evolution", "crates/norn-cell/src/engine_release.rs", "order"),
        ("evolution", "crates/norn-kernel/src/limits.rs", "AdmittedEngineRelease::admit"),
        ("evolution", "crates/norn-kernel/src/limits.rs", "AdmittedEngineRelease::order"),
        ("evolution", "crates/norn-kernel/src/limits_core.rs", "admit_engine_release"),
        ("evolution", "crates/norn-kernel/src/limits_core.rs", "order_engine_storage"),
    },
    "EVOLUTION-EXECUTION-BOUNDS": {
        ("evolution", "crates/norn-cell/src/engine_release.rs", "admit"),
        ("evolution", "crates/norn-kernel/src/limits.rs", "AdmittedEngineRelease::admit"),
        ("evolution", "crates/norn-kernel/src/limits.rs", "SliceMeter::admit_record"),
        ("evolution", "crates/norn-kernel/src/limits.rs", "check_envelope_bytes"),
        ("evolution", "crates/norn-kernel/src/limits_core.rs", "admit_engine_release"),
        ("evolution", "crates/norn-kernel/src/limits_core.rs", "check_envelope_bound"),
    },
    "EVOLUTION-EXECUTION-FUEL": {
        ("execution", "crates/norn-core/src/fuel.rs", "TurnFuel::charge"),
        ("execution", "crates/norn-core/src/scaled.rs", "rounded_quotient"),
    },
    "SEARCH-CURRENT-DISCLOSURE": {
        ("authority", "crates/norn-api/src/runtime.rs", "CellRuntime::project_batch_within"),
        ("authority", "crates/norn-api/src/object_routes/named_rows.rs", "get_named_rows"),
        ("authority", "crates/norn-cell-rivet/src/access.rs", "projection_request"),
        ("authority", "crates/norn-cell-rivet/src/access.rs", "search_disclosures"),
        ("authority", "crates/norn-cell-rivet/src/access.rs", "matches_projection"),
        ("authority", "crates/norn-cell-rivet/src/access.rs", "search_disclosure"),
        ("derived", "crates/norn-cell-rivet/src/search_actor.rs", "SearchActorService::index_segment"),
        ("authority", "crates/norn-cell-rivet/src/access.rs", "SearchDisclosure::bind"),
        ("derived", "crates/norn-cell/src/search/types.rs", "VisibilitySet::bind_projection"),
        ("derived", "crates/norn-cell/src/search/types.rs", "VisibilitySet::bound_document"),
        ("derived", "crates/norn-cell/src/search/scoring.rs", "resolve_latest_authorized"),
        ("derived", "crates/norn-cell/src/search/store.rs", "resolve_live_doc_refs"),
        ("derived", "crates/norn-cell/src/search/revision_core.rs", "selects_live_revision"),
        ("derived", "crates/norn-cell/src/search/visibility_core.rs", "include_bound_document"),
    },
    "SEARCH-QUERY-ELIGIBILITY": {
        ("derived", "crates/norn-cell-rivet/src/search_actor.rs", "SearchActorService::governed_query"),
    },
}


REQUIRED_BINDINGS = {
    "COMMIT-SOURCE-REVISIONS": ("crates/norn-cell/src/host.rs", "SqliteCell::commit_admitted", "source_versions_permit_commit"),
    "COMMIT-STAGED-EXPECTATIONS": ("crates/norn-cell/src/host.rs", "SqliteCell::commit_admitted", "read_for_publication"),
    "GRID-FIELD-POLICIES": ("crates/norn-api/src/privacy.rs", "project", "exact_grid_field_release"),
    "GRID-CLASSIFICATION-REVISION": ("crates/norn-api/src/object_routes.rs", "held_marked_disclosed", "exact_grid_observations"),
    "GRID-CURRENT-AUTHORITY": ("crates/norn-api/src/object_routes.rs", "held_marked_disclosed", "exact_grid_observations"),
    "GRID-DISCLOSURE-INPUTS": ("crates/norn-cell/src/disclosure/mod.rs", "HostStore::classified_for_read", "occurrence_permitted"),
    "EVOLUTION-SOURCE-DIGESTS": ("crates/norn-api/src/provision.rs", "admit_submission", "admit_source_bundle"),
    "EVOLUTION-SOURCE-WINDOW": ("crates/norn-api/src/provision.rs", "admit_submission", "revalidate_source_bundle_after_upgrade"),
    "EVOLUTION-EXECUTION-BOUNDS": ("crates/norn-core/src/scaled.rs", "rounded_quotient", "open_execution_turn"),
    "EVOLUTION-EXECUTION-FUEL": ("crates/norn-core/src/eval.rs", "eval_with_budget", "run_execution_trace"),
    "SEARCH-CURRENT-DISCLOSURE": ("crates/norn-cell-rivet/src/search_actor.rs", "SearchActorService::governed_query", "include_row"),
    "SEARCH-QUERY-ELIGIBILITY": ("crates/norn-cell/src/search/governed.rs", "SearchSnapshot::answer", "include_row"),
}


def _node(item, name, node, network, layers):
    if not isinstance(node, dict) or set(node) != {"domain", "path", "symbol"}:
        raise ValueError(f"{item['id']}: malformed {name}")
    path, symbol, domain = node["path"], node["symbol"], node["domain"]
    if (not isinstance(path, str) or not path or path.startswith("/")
            or ".." in Path(path).parts or not isinstance(symbol, str)
            or not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*", symbol)
            or domain not in layers or domain not in network["domains"]):
        raise ValueError(f"{item['id']}: malformed {name}")
    if path not in network["domains"][domain]["inputs"]:
        raise ValueError(f"{item['id']}: {name} absent from {domain} input inventory")
    functions = network.get("production_functions", {}).get(path)
    if not isinstance(functions, list) or functions.count(symbol) != 1:
        raise ValueError(f"{item['id']}: missing or ambiguous production {name} {path}::{symbol}")


def validate(controls, network, layers, registry=None):
    registry = PROVIDERS if registry is None else registry
    if not isinstance(registry, list) or not registry:
        raise ValueError("provider registry must be a nonempty list")
    expected = {(key, assumption) for key, bridge in controls["handoffs"].items()
                for assumption in bridge["assumptions"]}
    assigned = {(item.get("bridge"), item.get("assumption")) for item in registry
                if isinstance(item, dict)}
    if assigned != expected or len(assigned) != len(registry):
        raise ValueError("provider registry does not own every bridge assumption exactly once")
    seen = set()
    result = []
    for item in registry:
        if not isinstance(item, dict):
            raise ValueError("malformed provider obligation")
        identifier, key, link = item.get("id"), item.get("bridge"), item.get("link")
        if (not isinstance(identifier, str) or not re.fullmatch(r"[A-Z][A-Z0-9-]+", identifier)
                or identifier in seen or key not in controls["handoffs"]
                or link not in network["links"]):
            raise ValueError("duplicate or unbound provider obligation")
        seen.add(identifier)
        bridge = BRIDGES.get(key)
        if bridge is None or link != bridge.link or link != controls["handoffs"][key]["link"]:
            raise ValueError(f"{identifier}: bridge and interface link differ")
        if identifier not in REQUIRED_PRODUCERS:
            raise ValueError(f"{identifier}: no registered producer contract")
        if (not isinstance(item.get("claim"), str) or not item["claim"].strip()
                or not isinstance(item.get("open"), str) or not item["open"].strip()
                or not isinstance(item.get("assumption"), str) or not item["assumption"].strip()
                or item.get("status", "open") != "open"):
            raise ValueError(f"{identifier}: missing claim or open boundary")
        producers = item.get("producers")
        if not isinstance(producers, list) or not producers:
            raise ValueError(f"{identifier}: no producer endpoints")
        model = item.get("model")
        if (not isinstance(model, dict) or set(model) != {"path", "symbol"}
                or model.get("path") != bridge.path
                or model.get("symbol") not in bridge.queries
                or model.get("symbol") not in controls["handoffs"][key]["queries"]):
            raise ValueError(f"{identifier}: model endpoint is not a checked bridge query")
        producer_keys = {(node.get("domain"), node.get("path"), node.get("symbol"))
                         for node in producers if isinstance(node, dict)}
        _node(item, "consumer", item.get("consumer"), network, layers)
        edge = network["links"][link]
        if (edge["provider"] + "->" + edge["consumer"] != link
                or item["consumer"]["domain"] != edge["consumer"]
                or any(domain not in (edge["provider"], edge["consumer"]) for domain, _, _ in producer_keys)):
            raise ValueError(f"{identifier}: endpoints differ from the interface")
        if len(producer_keys) != len(producers) or REQUIRED_PRODUCERS[identifier] != producer_keys:
            raise ValueError(f"{identifier}: missing required provider endpoint")
        for index, producer in enumerate(producers):
            _node(item, f"producer:{index}", producer, network, layers)
        consumer = item["consumer"]
        if (consumer["path"], consumer["symbol"], model["symbol"]) != REQUIRED_BINDINGS[identifier]:
            raise ValueError(f"{identifier}: unrelated consumer or proof query")
        result.append({**item, "status": "open", "evidence": "structural", "behavior": "unknown"})
    if seen != set(REQUIRED_PRODUCERS) or seen != set(REQUIRED_BINDINGS):
        raise ValueError("provider obligations differ from required producers")
    return result
