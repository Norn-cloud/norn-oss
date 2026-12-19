import re
from pathlib import Path

from controls import BRIDGES, ROOT


PROVIDERS = [
    {
        "id": "GRID-CLASSIFICATION-REVISION",
        "bridge": "grid",
        "link": "durable->authority",
        "assumption": "the slots and count describe this object and revision",
        "claim": "Target claim remains open. Prove marking classification matches the requested object revision.",
        "producers": [
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "classified_records"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "classified_record"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "decode_current_marking_group"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/markings_batch.rs", "symbol": "effective_markings_for_record"},
            {"domain": "durable", "path": "crates/norn-cell/src/history.rs", "symbol": "current_record_matches"},
            {"domain": "durable", "path": "crates/norn-cell/src/history.rs", "symbol": "current_snapshot_hash"},
            {"domain": "durable", "path": "crates/norn-cell/src/history.rs", "symbol": "proven_snapshot"},
            {"domain": "durable", "path": "crates/norn-cell/src/migration.rs", "symbol": "installed_column_default"},
            {"domain": "durable", "path": "crates/norn-cell/src/write.rs", "symbol": "capture_value_commitment"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "observation_is_quarantined_for"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "review_subjects"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "chain"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "interface_aliases"},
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
            {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "decide"},
            {"domain": "authority", "path": "crates/norn-api/src/host.rs", "symbol": "read_permitted"},
            {"domain": "authority", "path": "crates/norn-api/src/authz.rs", "symbol": "matches_physical_scope"},
            {"domain": "authority", "path": "crates/norn-api/src/authz.rs", "symbol": "read_unconditional"},
            {"domain": "authority", "path": "crates/norn-api/src/policy.rs", "symbol": "current_actor"},
            {"domain": "authority", "path": "crates/norn-api/src/policy.rs", "symbol": "evaluate_read"},
            {"domain": "authority", "path": "crates/norn-api/src/policy.rs", "symbol": "access"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/read_binding.rs", "symbol": "mapped_read_matches"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/read_binding.rs", "symbol": "scoped_read_matches"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/read_binding.rs", "symbol": "policy_read_matches"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/row_visibility.rs", "symbol": "disclose_matching_rows"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "actor_clearance"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "issue_authority"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/cell_disclosure.rs", "symbol": "disclosed_batch"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "classified_for_read"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "permits_identity"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "permits"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "permits_label"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "flows_to"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "rank"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "join"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "flows"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "covers"},
            {"domain": "authority", "path": "crates/norn-api/src/privacy/row_visibility.rs", "symbol": "decide"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "observation_is_quarantined_for"},
            {"domain": "durable", "path": "crates/norn-cell/src/observation_quality.rs", "symbol": "review_subjects"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "chain"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "interface_aliases"},
            {"domain": "durable", "path": "crates/norn-cell/src/review_subjects.rs", "symbol": "quarantined_for_subjects"},
        ],
        "consumer": {"domain": "authority", "path": "crates/norn-api/src/object_routes.rs", "symbol": "held_marked_disclosed"},
        "model": {"path": "verification/engine/marking_to_grid.rs", "symbol": "exact_grid_observations"},
        "open": "Runtime checks bind the actor and the same classified record. The policy decision, clearance derivation, catalog contents and active policy epoch still need implementation proofs.",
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
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "may_count"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "project_classified"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "check"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "permits_scope"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "permits_identity"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "permits"},
            {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "permits_label"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "new"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "from_marking"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "join"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "flows_to"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "rank"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/mod.rs", "symbol": "has_ancestor"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "flows"},
            {"domain": "authority", "path": "crates/norn-checker/src/ifc/flow_core.rs", "symbol": "covers"},
            {"domain": "durable", "path": "crates/norn-cell/src/model.rs", "symbol": "identity_properties"},
            {"domain": "durable", "path": "crates/norn-cell/src/read/objects.rs", "symbol": "identity_properties"},
            {"domain": "durable", "path": "crates/norn-cell/src/review_subjects.rs", "symbol": "contains_exact"},
        ],
        "consumer": {"domain": "authority", "path": "crates/norn-cell/src/disclosure/mod.rs", "symbol": "classified_for_read"},
        "model": {"path": "verification/engine/marking_to_grid.rs", "symbol": "occurrence_permitted"},
        "open": "Extraction of occurrence, identity-property and action-call required labels, actor clearance issuance, compartment ancestor normalization, disclosure role enforcement (Read vs Export/Mirror) and completeness of the active marking catalog and declared identity properties remain open.",
    },
    {
        "id": "SEARCH-CURRENT-DISCLOSURE",
        "bridge": "search",
        "link": "authority->derived",
        "assumption": "the supplied row and field evidence is current",
        "claim": "Target claim remains open. Prove governed search binds the current cell projection to its indexed candidate.",
        "producers": [
            {"domain": "authority", "path": "crates/norn-cell-rivet/src/access.rs", "symbol": "read_projection"},
            {"domain": "authority", "path": "crates/norn-cell-rivet/src/access.rs", "symbol": "search_disclosure"},
            {"domain": "derived", "path": "crates/norn-cell-rivet/src/search_actor.rs", "symbol": "index_segment"},
        ],
        "consumer": {"domain": "derived", "path": "crates/norn-cell-rivet/src/search_actor.rs", "symbol": "governed_query"},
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
            {"domain": "derived", "path": "crates/norn-cell-rivet/src/search_actor.rs", "symbol": "governed_query"},
        ],
        "consumer": {"domain": "derived", "path": "crates/norn-cell-rivet/src/search_actor.rs", "symbol": "query_against_manifest"},
        "model": {"path": "verification/engine/marking_to_search.rs", "symbol": "include_row"},
        "open": "The model predicates, field restrictions, selected corpus, ranking, pagination and returned hits have not been proved equivalent for every query.",
    },
]

REQUIRED_PRODUCERS = {
    "GRID-CLASSIFICATION-REVISION": {
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "classified_records"),
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "classified_record"),
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "decode_current_marking_group"),
        ("durable", "crates/norn-cell/src/read/markings_batch.rs", "effective_markings_for_record"),
        ("durable", "crates/norn-cell/src/history.rs", "current_record_matches"),
        ("durable", "crates/norn-cell/src/history.rs", "current_snapshot_hash"),
        ("durable", "crates/norn-cell/src/history.rs", "proven_snapshot"),
        ("durable", "crates/norn-cell/src/migration.rs", "installed_column_default"),
        ("durable", "crates/norn-cell/src/write.rs", "capture_value_commitment"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "observation_is_quarantined_for"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "review_subjects"),
        ("durable", "crates/norn-cell/src/model.rs", "chain"),
        ("durable", "crates/norn-cell/src/model.rs", "interface_aliases"),
        ("durable", "crates/norn-cell/src/review_subjects.rs", "quarantined_for_subjects"),
    },
    "GRID-CURRENT-AUTHORITY": {
        ("authority", "crates/norn-api/src/object_routes.rs", "permitted"),
        ("authority", "crates/norn-api/src/object_routes.rs", "mapped"),
        ("authority", "crates/norn-api/src/object_routes.rs", "decide"),
        ("authority", "crates/norn-api/src/host.rs", "read_permitted"),
        ("authority", "crates/norn-api/src/authz.rs", "matches_physical_scope"),
        ("authority", "crates/norn-api/src/authz.rs", "read_unconditional"),
        ("authority", "crates/norn-api/src/policy.rs", "current_actor"),
        ("authority", "crates/norn-api/src/policy.rs", "evaluate_read"),
        ("authority", "crates/norn-api/src/policy.rs", "access"),
        ("authority", "crates/norn-api/src/privacy/read_binding.rs", "mapped_read_matches"),
        ("authority", "crates/norn-api/src/privacy/read_binding.rs", "scoped_read_matches"),
        ("authority", "crates/norn-api/src/privacy/read_binding.rs", "policy_read_matches"),
        ("authority", "crates/norn-api/src/privacy/row_visibility.rs", "disclose_matching_rows"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "actor_clearance"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "issue_authority"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "disclosed_batch"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "classified_for_read"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "permits_identity"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "permits"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "permits_label"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "flows_to"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "rank"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "join"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "flows"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "covers"),
        ("authority", "crates/norn-api/src/privacy/row_visibility.rs", "decide"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "observation_is_quarantined_for"),
        ("durable", "crates/norn-cell/src/observation_quality.rs", "review_subjects"),
        ("durable", "crates/norn-cell/src/model.rs", "chain"),
        ("durable", "crates/norn-cell/src/model.rs", "interface_aliases"),
        ("durable", "crates/norn-cell/src/review_subjects.rs", "quarantined_for_subjects"),
    },
    "GRID-DISCLOSURE-INPUTS": {
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "actor_clearance"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "issue_authority"),
        ("authority", "crates/norn-api/src/privacy/cell_disclosure.rs", "disclosed_batch"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "catalog"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "may_count"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "project_classified"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "check"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "permits_scope"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "permits_identity"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "permits"),
        ("authority", "crates/norn-cell/src/disclosure/mod.rs", "permits_label"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "new"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "from_marking"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "join"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "flows_to"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "rank"),
        ("authority", "crates/norn-checker/src/ifc/mod.rs", "has_ancestor"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "flows"),
        ("authority", "crates/norn-checker/src/ifc/flow_core.rs", "covers"),
        ("durable", "crates/norn-cell/src/model.rs", "identity_properties"),
        ("durable", "crates/norn-cell/src/read/objects.rs", "identity_properties"),
        ("durable", "crates/norn-cell/src/review_subjects.rs", "contains_exact"),
    },
    "SEARCH-CURRENT-DISCLOSURE": {
        ("authority", "crates/norn-cell-rivet/src/access.rs", "read_projection"),
        ("authority", "crates/norn-cell-rivet/src/access.rs", "search_disclosure"),
        ("derived", "crates/norn-cell-rivet/src/search_actor.rs", "index_segment"),
    },
    "SEARCH-QUERY-ELIGIBILITY": {
        ("derived", "crates/norn-cell-rivet/src/search_actor.rs", "governed_query"),
    },
}


def _node(item, name, node, network, layers):
    if not isinstance(node, dict) or set(node) != {"domain", "path", "symbol"}:
        raise ValueError(f"{item['id']}: malformed {name}")
    path, symbol, domain = node["path"], node["symbol"], node["domain"]
    if (not isinstance(path, str) or not path or path.startswith("/")
            or ".." in Path(path).parts or not isinstance(symbol, str)
            or not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", symbol)
            or domain not in layers or domain not in network["domains"]):
        raise ValueError(f"{item['id']}: malformed {name}")
    if path not in network["domains"][domain]["inputs"]:
        raise ValueError(f"{item['id']}: {name} absent from {domain} input inventory")
    try:
        source = (ROOT / path).read_text()
    except (OSError, ValueError):
        raise ValueError(f"{item['id']}: missing {name} path {path}") from None
    if not re.search(r"\bfn\s+" + re.escape(symbol) + r"\s*(?:<[^>]*>)?\s*\(", source):
        raise ValueError(f"{item['id']}: missing {name} function {path}::{symbol}")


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
        if len(producer_keys) != len(producers) or not REQUIRED_PRODUCERS[identifier] <= producer_keys:
            raise ValueError(f"{identifier}: missing required provider endpoint")
        for index, producer in enumerate(producers):
            _node(item, f"producer:{index}", producer, network, layers)
        _node(item, "consumer", item.get("consumer"), network, layers)
        model_source = (ROOT / model["path"]).read_text()
        if not re.search(r"\bfn\s+" + re.escape(model["symbol"])
                         + r"\s*(?:<[^>]*>)?\s*\(", model_source):
            raise ValueError(f"{identifier}: missing bridge query {model['symbol']}")
        result.append({**item, "status": "open", "evidence": "structural", "behavior": "unknown"})
    if seen != set(REQUIRED_PRODUCERS):
        raise ValueError("provider obligations differ from required producers")
    return result
