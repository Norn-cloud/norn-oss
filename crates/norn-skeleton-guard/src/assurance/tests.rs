use std::path::Path;

use super::{Contracts, Inventory, effects, evidence, proofs, report, surfaces};
use crate::production_ast::ModuleGraph;

const SPEC: &str = include_str!("../../../../verification/engine/contracts.toml");

fn parsed(text: &str) -> Result<syn::File, String> {
    syn::parse_file(text).map_err(|e| e.to_string())
}

#[test]
fn no_vacuous_dimension_or_circular_coverage() -> Result<(), String> {
    for invalid in [
        SPEC.replace("revoked =", "past ="),
        SPEC.replace("[profiles.hosted]", "[profiles.other]"),
        SPEC.replace("[layers.delivery]", "[layers.api]"),
        SPEC.replace("version = 1", "version = 2"),
        SPEC.replace("version = 1", "version = 1\nready = true"),
    ] {
        assert!(Contracts::parse(&invalid).is_err());
    }
    let mut contracts = Contracts::parse(SPEC)?;
    let source = contracts.layers.get_mut("source").ok_or("source")?;
    source.requires.insert("checker".to_owned());
    let action = contracts.features.get("action").ok_or("action")?;
    assert!(contracts.closure(action).is_err());
    Ok(())
}

#[test]
fn no_cross_product_with_an_incompatible_client() -> Result<(), String> {
    for (feature, profile) in [
        ("version", "browser"),
        ("browser-version", "native"),
        ("replica", "conformance"),
    ] {
        let mut contracts = Contracts::parse(SPEC)?;
        contracts.validate_features()?;
        contracts
            .features
            .get_mut(feature)
            .ok_or("missing feature")?
            .profiles
            .insert(profile.to_owned());
        assert!(contracts.validate_features().is_err());
    }
    Ok(())
}

#[test]
fn registration_and_implementation_cannot_disappear_together() -> Result<(), String> {
    let old = Contracts::parse(SPEC)?;
    let mut changed = Contracts::parse(SPEC)?;
    let mut out = Vec::new();
    changed.features.remove("health").ok_or("health")?;
    let layer = changed.layers.get_mut("commit").ok_or("commit")?;
    assert!(layer.laws.remove("affine-consumption"));
    changed.regressions(&old, &mut out);
    assert_eq!(out.len(), 2);
    assert!(
        out.iter()
            .all(|finding| finding.rule == "assurance-regression")
    );
    Ok(())
}

#[test]
fn both_directions_of_the_surface_contract_are_required() -> Result<(), String> {
    let mut contracts = Contracts::parse(SPEC)?;
    let mut inventory = Inventory::default();
    for feature in contracts.features.values() {
        for entry in &feature.entries {
            inventory.entries.insert(entry.clone(), "fixture".into());
        }
    }
    let mut out = Vec::new();
    inventory.reconcile(&contracts, &mut out);
    assert_eq!(out, Vec::<crate::Violation>::new());
    inventory
        .entries
        .remove("sdk get_object")
        .ok_or("client operation")?;
    inventory.entries.insert(
        "GET /v1/objects/{type} PublicHealth Reads".into(),
        "fixture".into(),
    );
    contracts
        .features
        .get_mut("health")
        .ok_or("health")?
        .entries
        .insert("cli check".into());
    inventory.reconcile(&contracts, &mut out);
    for rule in ["unregistered-entry", "missing-entry", "duplicate-entry"] {
        assert!(out.iter().any(|finding| finding.rule == rule));
    }
    Ok(())
}

#[test]
fn only_current_generated_operations_enter_feature_contracts() -> Result<(), String> {
    let spec = Contracts::parse(SPEC)?;
    let promised: std::collections::BTreeSet<_> = spec
        .features
        .values()
        .flat_map(|f| f.entries.iter())
        .filter_map(|s| s.strip_prefix("sdk "))
        .collect();
    let (active, _) = surfaces::api(include_str!(
        "../../../../sdks/openapi/norn-api.openapi.json"
    ))?;
    let (archived, _) = surfaces::api(include_str!(
        "../../../../sdks/openapi/norn-api.legacy.openapi.json"
    ))?;
    assert_eq!(
        active,
        surfaces::client(include_str!(
            "../../../../packages/norn-sdk/src/generated/norn-api.ts"
        ))?
    );
    assert_eq!(
        archived,
        surfaces::client(include_str!(
            "../../../../packages/norn-sdk/src/legacy/generated/norn-api.ts"
        ))?
    );
    let generated: std::collections::BTreeSet<_> = active.values().map(String::as_str).collect();
    assert_eq!(promised, generated);
    assert!(promised.contains("query_decision"));
    assert!(archived.values().any(|id| id == "call_action"));
    assert!(!promised.contains("call_action"));
    Ok(())
}

#[test]
fn changed_client_method_or_operation_is_visible() -> Result<(), String> {
    let spec =
        r#"{"paths":{"/feature":{"post":{"operationId":"apply"},"x-norn-commits":["post"]}}}"#;
    let client =
        "export interface paths {\n  \"/feature\": {\n    post: operations[\"apply\"]\n  }\n}";
    let (api, commits) = surfaces::api(spec)?;
    assert_eq!(
        commits,
        std::collections::BTreeSet::from(["POST /feature".to_owned()])
    );
    assert!(surfaces::api(&spec.replace("[\"post\"]", "[\"get\"]")).is_err());
    assert_eq!(api, surfaces::client(client)?);
    for changed in [
        client.replace("post", "get"),
        client.replace("apply", "list"),
    ] {
        assert_ne!(api, surfaces::client(&changed)?);
    }
    assert!(surfaces::client(&client.replace("operations", "other")).is_err());
    assert!(surfaces::api(r#"{"paths":{}}"#).is_err());
    Ok(())
}

#[test]
fn exports_are_bound_to_actual_names_and_targets() -> Result<(), String> {
    let source = r#"#[cfg(feature="checker")] #[wasm_bindgen(js_name = evaluate)] pub fn run() {}"#;
    let mut inventory = Inventory::default();
    surfaces::wasm_file("wasm", "checker", &parsed(source)?, &mut inventory)?;
    assert!(inventory.entries.contains_key("checker evaluate"));
    for changed in [
        source.replace("checker", "other"),
        source.replace("pub fn", "fn"),
    ] {
        assert!(
            surfaces::wasm_file(
                "wasm",
                "checker",
                &parsed(&changed)?,
                &mut Inventory::default()
            )
            .is_err()
        );
    }
    let actors =
        parsed("impl Handler<Wake> for Store { fn run(&self) {} #[cfg(test)] fn fake() {} }")?;
    surfaces::actor_file("actors", &actors, &mut inventory)?;
    assert!(inventory.entries.contains_key("actor Store.run"));
    assert!(!inventory.entries.contains_key("actor Store.fake"));
    Ok(())
}

#[test]
fn effect_identity_and_module_reachability_survive_adversarial_moves() -> Result<(), String> {
    let path = Path::new("crates/runtime/src/store.rs");
    let first = effects(
        path,
        &parsed(
            "impl First { fn save(&self) { db.execute(sql); } } impl Second { fn save(&self) {} }",
        )?,
    );
    let moved = effects(
        path,
        &parsed(
            "impl First { fn save(&self) {} } impl Second { fn save(&self) { db.execute(sql); } }",
        )?,
    );
    assert_eq!(first[0].function, "First::save");
    assert_eq!(moved[0].function, "Second::save");
    assert_eq!(effects::new_calls(&first, &moved).len(), 1);

    let trait_source = parsed(
        r"trait Persist {
            fn save(&self) { db.execute(sql); crate::guards::allow(); }
            fn other(&self) { db.execute(other); crate::guards::allow(); }
        }",
    )?;
    let trait_default = effects(path, &trait_source);
    assert_eq!(trait_default[0].function, "Persist::save");
    assert!(super::mediation::site_calls_guard(
        &trait_source,
        "crate::guards::allow",
        "Persist::save",
        trait_default[0].line
    ));
    assert!(!super::mediation::site_calls_guard(
        &trait_source,
        "crate::guards::allow",
        "Persist::save",
        trait_default[1].line
    ));

    Ok(())
}

#[test]
fn activating_an_unchanged_subtree_rechecks_every_effect() -> Result<(), String> {
    use crate::ci::cache::{CACHE_SCHEMA_VERSION, FileScanSummary, Summaries, extract_mod_tree};
    use crate::ci::facts::FileFacts;
    use std::collections::BTreeMap;
    let root = Path::new("crates/runtime/src/lib.rs");
    let child = Path::new("crates/runtime/src/child.rs");
    let store = Path::new("crates/runtime/src/child/store.rs");
    let mut files = Summaries::new();
    for (path, code) in [
        (root, "mod child;"),
        (child, "mod store;"),
        (store, "fn persist() { db.execute(sql); }"),
    ] {
        let syntax = parsed(code)?;
        files.insert(
            path.to_owned(),
            FileScanSummary {
                schema: CACHE_SCHEMA_VERSION,
                mod_tree: extract_mod_tree(&syntax).map_err(|e| e.to_string())?,
                facts: FileFacts::scan(path, code, &syntax).map_err(|e| e.to_string())?,
            },
        );
    }
    let graph = ModuleGraph::new(&files);
    let current = graph.reachable_from_crates(&BTreeMap::new());
    assert!(current.contains(store));
    for declaration in ["#[cfg(test)] mod child;", "", "#[cfg(kani)] mod child;"] {
        let tree = extract_mod_tree(&parsed(declaration)?).map_err(|e| e.to_string())?;
        let edges = crate::ci::cache::resolve_module_declarations(root, &tree, true);
        let before = graph.reachable_from_crates(&BTreeMap::from([(root.to_owned(), Some(edges))]));
        assert!(current.difference(&before).any(|p| p == store));
        assert!(current.difference(&before).any(|p| p == child));
    }
    let before = graph.reachable_from_crates(&BTreeMap::from([(child.to_owned(), None)]));
    assert!(!before.contains(store));
    Ok(())
}

#[test]
fn local_trait_default_cannot_supply_a_guard_for_its_enclosing_function() -> Result<(), String> {
    let file = parsed(
        r"
        fn persist() {
            trait Other { fn save() { crate::guards::check(); } }
            db.execute(sql);
        }
    ",
    )?;
    assert!(!super::mediation::site_calls_guard(
        &file,
        "crate::guards::check",
        "persist",
        4
    ));
    assert!(super::mediation::site_calls_guard(
        &file,
        "crate::guards::check",
        "Other::save",
        3
    ));
    Ok(())
}

#[test]
fn production_parent_determines_if_an_unchanged_mediated_site_is_active() -> Result<(), String> {
    use crate::ci::cache::{CACHE_SCHEMA_VERSION, FileScanSummary, Summaries, extract_mod_tree};
    use crate::ci::facts::FileFacts;
    let key = "crates/runtime/src/store.rs::persist -> execute";
    for (declaration, active) in [("mod store;", true), ("#[cfg(test)] mod store;", false)] {
        let mut files = Summaries::new();
        for (path, code) in [
            ("crates/runtime/src/lib.rs", declaration),
            (
                "crates/runtime/src/store.rs",
                "fn persist() { db.execute(sql); }",
            ),
        ] {
            let syntax = parsed(code)?;
            let scan = FileScanSummary {
                schema: CACHE_SCHEMA_VERSION,
                mod_tree: extract_mod_tree(&syntax).map_err(|e| e.to_string())?,
                facts: FileFacts::scan(Path::new(path), code, &syntax)
                    .map_err(|e| e.to_string())?,
            };
            files.insert(path.into(), scan);
        }
        let graph = ModuleGraph::new(&files);
        assert!(
            graph
                .file(Path::new("crates/runtime/src/store.rs"))
                .is_some()
        );
        assert_eq!(super::effects::active_site(&graph, key), active);
    }
    Ok(())
}

#[test]
fn removed_mediation_fails_only_while_its_effect_remains() -> Result<(), String> {
    let old = Contracts::parse(SPEC)?;
    let mut current = Contracts::parse(SPEC)?;
    current
        .mediation
        .remove("crates/norn-cell/src/store.rs::HostStore::init_schema -> execute");
    let active = super::contracts::lost_mediations(&old, &current, |_| true);
    let gone = super::contracts::lost_mediations(&old, &current, |_| false);
    assert_eq!(active.len(), 1);
    assert_eq!(gone, Vec::<String>::new());
    Ok(())
}

#[test]
fn added_sink_including_aliased_and_repeated_calls_needs_mediation() -> Result<(), String> {
    let path = Path::new("crates/runtime/src/store.rs");
    let base = effects(path, &parsed("fn store() { db.execute(sql); }")?);
    let current = effects(
        path,
        &parsed(
            r"
        use std::fs::write as save;
        fn store() { db.execute(sql); db.execute(sql); save(path, data); }
        #[cfg(test)] fn fixture() { send(message); }
    ",
        )?,
    );
    let added = effects::new_calls(&base, &current);
    assert_eq!(added.len(), 2);
    assert!(added.iter().any(|effect| effect.kind == "filesystem"));
    assert!(added.iter().any(|effect| effect.kind == "database-write"));
    Ok(())
}

fn fixture_review(root: &Path) -> Result<super::Review, String> {
    let contracts = Contracts::parse(SPEC)?;
    let units = proofs::scopes(root)?;
    let network = super::domains::Network::load(root, &contracts, &units, None, &mut Vec::new())?;
    Ok(super::Review {
        production_calls: std::collections::BTreeMap::new(),
        network,
        policy: super::policy::Policy::load(root)?,
        requirements_sha256: super::policy::inputs(root)?,
        contracts,
        surfaces: Inventory::default(),
        units,
        findings: Vec::new(),
    })
}

fn feature_closures(
    contracts: &Contracts,
) -> Result<std::collections::BTreeMap<&str, std::collections::BTreeSet<String>>, String> {
    contracts
        .features
        .iter()
        .map(|(id, f)| Ok((id.as_str(), contracts.closure(f)?)))
        .collect()
}

fn single_unit_report(id: &str, outcome: proofs::Outcome) -> proofs::Report {
    proofs::Report {
        ok: true,
        key: "fixture".into(),
        material_schema: 1,
        tool_fingerprints: std::collections::BTreeMap::new(),
        unit_order: vec![id.to_owned()],
        elapsed_ms: 0,
        units: vec![proofs::UnitReport {
            id: id.to_owned(),
            key: "fixture".into(),
            outcome,
            elapsed_ms: 0,
            failure: None,
        }],
    }
}

fn clean_binding(root: &Path) -> Result<super::Binding, String> {
    let mut binding = super::binding(root)?;
    binding.dirty_paths = 0;
    Ok(binding)
}

#[test]
fn exact_proof_scope_never_promotes_a_model_or_trace_to_a_journey() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let contracts = Contracts::parse(SPEC)?;
    let mut units = proofs::scopes(&root)?;
    contracts.validate(&root, &units)?;
    let removed = "crates/norn-kernel/src/action_commit/v2_claims_core.rs";
    let scope = units.remove(removed).ok_or("missing claims proof")?;
    assert!(contracts.validate(&root, &units).is_err());
    let trace_run = single_unit_report("spock:traces", proofs::Outcome::Proved);
    assert_eq!(evidence(removed, &scope, Some(&trace_run)).kind, "unknown");
    let trace = units.get("spock:traces").ok_or("trace")?;
    assert_eq!(
        evidence("spock:traces", trace, Some(&trace_run)).kind,
        "sampled"
    );
    let cached_run = single_unit_report(removed, proofs::Outcome::Cached);
    assert_eq!(
        evidence(removed, &scope, Some(&cached_run)).kind,
        "cached-verdict"
    );
    let review = fixture_review(&root)?;
    let layers = feature_closures(&review.contracts)?;
    let summaries = std::collections::BTreeMap::new();
    let graph = ModuleGraph::new(&summaries);
    let assessment = report(
        &review,
        &layers,
        &graph,
        super::binding(&root)?,
        Some(&cached_run),
    )?;
    assert!(!assessment.journeys.is_empty());
    let (healthz, others): (Vec<_>, Vec<_>) = assessment.journeys.iter().partition(|j| {
        j.feature == "health" && j.entry == "GET /healthz PublicHealth Reads" && j.profile == "cell"
    });
    assert_eq!(healthz.len(), 6);
    assert!(healthz.iter().all(|j| {
        j.open_layers.len() == 1
            && j.open_layers.contains("delivery")
            && j.open_links.is_empty()
            && j.status == "awaiting-composition"
    }));
    assert!(others.len() >= 1128);
    assert!(others.iter().all(|j| j.open_layers.contains("source")
        && !j.open_links.is_empty()
        && j.status == "unknown"));
    assert_eq!(assessment.release_composition, "per-journey-v1");
    assert!(!assessment.release_ready);
    Ok(())
}

#[test]
fn journey_certificate_rejects_unrelated_model_and_omitted_link() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let summaries = std::collections::BTreeMap::new();
    let graph = ModuleGraph::new(&summaries);
    let commit_unit = "crates/norn-kernel/src/action_commit/v2_claims_core.rs";
    {
        let mut review = fixture_review(&root)?;
        review
            .contracts
            .journey_certificates
            .get_mut("healthz_cell")
            .ok_or("healthz_cell")?
            .proof_units
            .insert(commit_unit.to_owned());
        assert!(review.contracts.validate(&root, &review.units).is_err());
        let layers = feature_closures(&review.contracts)?;
        let run = single_unit_report(commit_unit, proofs::Outcome::Proved);
        let assessment = report(&review, &layers, &graph, clean_binding(&root)?, Some(&run))?;
        assert!(assessment.journeys.iter().all(|j| j.status == "unknown"));
    }
    {
        let mut review = fixture_review(&root)?;
        let model_unit = "spock:prove:visibility";
        assert!(
            review
                .contracts
                .layers
                .get_mut("authority")
                .ok_or("authority")?
                .units
                .remove(model_unit)
        );
        review
            .contracts
            .layers
            .get_mut("delivery")
            .ok_or("delivery")?
            .units
            .insert(model_unit.to_owned());
        review
            .contracts
            .journey_certificates
            .get_mut("healthz_cell")
            .ok_or("healthz_cell")?
            .proof_units
            .insert(model_unit.to_owned());
        assert!(review.contracts.validate(&root, &review.units).is_err());
        let layers = feature_closures(&review.contracts)?;
        let run = single_unit_report(model_unit, proofs::Outcome::Proved);
        let assessment = report(&review, &layers, &graph, clean_binding(&root)?, Some(&run))?;
        assert!(assessment.journeys.iter().all(|j| j.status == "unknown"));
    }
    {
        let mut review = fixture_review(&root)?;
        let health_feature = review.contracts.features.get("health").ok_or("health")?;
        let full_closure = review.contracts.closure(health_feature)?;
        let cert = review
            .contracts
            .journey_certificates
            .get_mut("healthz_cell")
            .ok_or("healthz_cell")?;
        cert.active_layers = full_closure;
        cert.active_links.clear();
        assert!(review.contracts.validate(&root, &review.units).is_err());
        let mut findings = Vec::new();
        super::check_journey_certificates(
            &root,
            &review.contracts,
            &review.network,
            &mut findings,
        )?;
        assert_ne!(findings.len(), 0);
        let layers = feature_closures(&review.contracts)?;
        let run = single_unit_report(commit_unit, proofs::Outcome::Proved);
        let assessment = report(&review, &layers, &graph, clean_binding(&root)?, Some(&run))?;
        assert!(assessment.journeys.iter().all(|j| j.status == "unknown"));
    }
    Ok(())
}

fn review_with_delivery_unit(root: &Path, unit_id: &str) -> Result<super::Review, String> {
    let mut review = fixture_review(root)?;
    assert!(
        review
            .contracts
            .layers
            .get_mut("commit")
            .ok_or("commit")?
            .units
            .remove(unit_id)
    );
    let delivery = review
        .contracts
        .layers
        .get_mut("delivery")
        .ok_or("delivery")?;
    delivery.units.insert(unit_id.to_owned());
    delivery.callers.insert(
        format!("{unit_id}#decide"),
        std::collections::BTreeSet::from([
            "crates/norn-api/src/http_server.rs::ServerState::handle".to_owned(),
        ]),
    );
    review
        .contracts
        .journey_certificates
        .get_mut("healthz_cell")
        .ok_or("healthz_cell")?
        .proof_units
        .insert(unit_id.to_owned());
    Ok(review)
}

#[test]
fn journey_certificate_rejects_unbound_delivery_unit_and_duplicate_layer_unit() -> Result<(), String>
{
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let summaries = std::collections::BTreeMap::new();
    let graph = ModuleGraph::new(&summaries);
    let unit_id = "crates/norn-kernel/src/action_commit/v2_claims_core.rs";
    {
        let mut review = fixture_review(&root)?;
        assert!(
            review
                .contracts
                .layers
                .get_mut("commit")
                .ok_or("commit")?
                .units
                .remove(unit_id)
        );
        let delivery = review
            .contracts
            .layers
            .get_mut("delivery")
            .ok_or("delivery")?;
        delivery.units.insert(unit_id.to_owned());
        delivery.gap.clear();
        review
            .contracts
            .journey_certificates
            .get_mut("healthz_cell")
            .ok_or("healthz_cell")?
            .proof_units
            .insert(unit_id.to_owned());
        assert!(review.contracts.validate(&root, &review.units).is_err());
        let layers = feature_closures(&review.contracts)?;
        let fresh = single_unit_report(unit_id, proofs::Outcome::Proved);
        let assessment = report(
            &review,
            &layers,
            &graph,
            clean_binding(&root)?,
            Some(&fresh),
        )?;
        assert!(assessment.journeys.iter().all(|j| j.status == "unknown"));
    }
    {
        let mut review = fixture_review(&root)?;
        review
            .contracts
            .layers
            .get_mut("delivery")
            .ok_or("delivery")?
            .units
            .insert(unit_id.to_owned());
        assert!(review.contracts.validate(&root, &review.units).is_err());
    }
    Ok(())
}

#[test]
fn journey_certificate_keeps_awaiting_composition_when_layer_gap_remains() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let summaries = std::collections::BTreeMap::new();
    let graph = ModuleGraph::new(&summaries);
    let unit_id = "crates/norn-kernel/src/action_commit/v2_claims_core.rs";
    let review = review_with_delivery_unit(&root, unit_id)?;
    review.contracts.validate(&root, &review.units)?;
    let fresh = single_unit_report(unit_id, proofs::Outcome::Proved);
    let layers = feature_closures(&review.contracts)?;
    let with_gap = report(
        &review,
        &layers,
        &graph,
        clean_binding(&root)?,
        Some(&fresh),
    )?;
    let healthz: Vec<_> = with_gap
        .journeys
        .iter()
        .filter(|j| {
            j.feature == "health"
                && j.entry == "GET /healthz PublicHealth Reads"
                && j.profile == "cell"
        })
        .collect();
    assert_eq!(healthz.len(), 6);
    assert!(healthz.iter().all(|j| {
        j.status == "awaiting-composition"
            && j.open_layers.len() == 1
            && j.open_layers.contains("delivery")
            && j.open_links.is_empty()
    }));
    Ok(())
}

#[test]
fn journey_certificate_promotes_only_when_gap_closed_and_proof_fresh() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let summaries = std::collections::BTreeMap::new();
    let graph = ModuleGraph::new(&summaries);
    let unit_id = "crates/norn-kernel/src/action_commit/v2_claims_core.rs";
    let mut review = review_with_delivery_unit(&root, unit_id)?;
    review
        .contracts
        .layers
        .get_mut("delivery")
        .ok_or("delivery")?
        .gap
        .clear();
    review.contracts.validate(&root, &review.units)?;
    let layers = feature_closures(&review.contracts)?;
    let cached = single_unit_report(unit_id, proofs::Outcome::Cached);
    let cached_assessment = report(
        &review,
        &layers,
        &graph,
        clean_binding(&root)?,
        Some(&cached),
    )?;
    assert!(
        cached_assessment
            .journeys
            .iter()
            .all(|j| j.status == "unknown")
    );
    let fresh = single_unit_report(unit_id, proofs::Outcome::Proved);
    let promoted = report(
        &review,
        &layers,
        &graph,
        clean_binding(&root)?,
        Some(&fresh),
    )?;
    let checked = promoted
        .journeys
        .iter()
        .filter(|j| {
            j.status == "checked-proof" && j.open_layers.is_empty() && j.open_links.is_empty()
        })
        .count();
    let unknown = promoted
        .journeys
        .iter()
        .filter(|j| j.status == "unknown")
        .count();
    assert_eq!(checked, 6);
    assert_eq!(checked.saturating_add(unknown), promoted.journeys.len());
    assert!(!promoted.release_ready);
    Ok(())
}

#[test]
fn healthz_short_circuit_verifies_clock_advance_and_response_ast() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(super::verify_healthz_short_circuit(&root)?);
    let server_src =
        crate::workspace_policy::read(&root.join("crates/norn-api/src/http_server.rs"))?;
    let runtime_src = crate::workspace_policy::read(&root.join("crates/norn-api/src/runtime.rs"))?;
    let server_file = parsed(&server_src)?;
    let runtime_file = parsed(&runtime_src)?;
    let mutated_clock = server_src.replace(
        "let _advanced = self.runtime.advance_clock_to(now_ms);",
        "let _advanced = self.runtime.scope();",
    );
    assert_ne!(server_src, mutated_clock);
    assert!(!super::verify_healthz_ast(
        &parsed(&mutated_clock)?,
        &runtime_file
    ));
    for (before, after) in [
        (
            "HttpResponse::json(200, json!({ \"status\": \"ok\" }).to_string())",
            "other::json(200, json!({ \"status\": \"ok\" }).to_string())",
        ),
        (
            "HttpResponse::json(200, json!({ \"status\": \"ok\" }).to_string())",
            "HttpResponse::json(500, json!({ \"status\": \"ok\" }).to_string())",
        ),
        (
            "HttpResponse::json(200, json!({ \"status\": \"ok\" }).to_string())",
            "HttpResponse::json(200, json!({ \"scope\": self.scope() }).to_string())",
        ),
        (
            "HttpResponse::method_not_allowed(\"GET\")",
            "HttpResponse::method_not_allowed(self.allowed())",
        ),
    ] {
        let mutated_runtime = runtime_src.replace(before, after);
        assert_ne!(runtime_src, mutated_runtime, "{after}");
        assert!(
            !super::verify_healthz_ast(&server_file, &parsed(&mutated_runtime)?),
            "{after}"
        );
    }
    Ok(())
}
