use super::{
    PACK, REGISTRY, ontology_term_is_a, validate_ontology_instance_in_registry,
    validate_ontology_pack, validate_ontology_registry,
};
use crate::{EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ArtifactEnvelope, JsonValue, ScopeRef};
use serde_json::{Value, json};

const COMMERCE: &str =
    include_str!("../../../../verification/ontology/packs/company-commerce-v0/pack.json");
const QUANTITY: &str =
    include_str!("../../../../verification/ontology/packs/quantity-units-v0/pack.json");
const CASES: &str =
    include_str!("../../../../verification/ontology/fixtures/registry-conformance-v0.json");
type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixtures() -> Result<[Value; 2], Box<dyn std::error::Error>> {
    let mut commerce: Value = serde_json::from_str(COMMERCE)?;
    for item in commerce
        .pointer_mut("/payload/mappings")
        .and_then(Value::as_array_mut)
        .ok_or("missing mappings")?
    {
        *item.get_mut("reviewedBy").ok_or("review field")? = json!("principal.synthetic-reviewer");
    }
    Ok([commerce, serde_json::from_str(QUANTITY)?])
}

#[test]
fn the_foundation_carries_reviewed_terms_and_quarantines_proposals() -> TestResult {
    let measures: ArtifactEnvelope = serde_json::from_str(include_str!(
        "../../../../registry/packs/quantity-units/artifacts/norn.ontology-pack.quantity-units.json"
    ))?;
    validate_ontology_pack(&measures.payload.to_json_value()).map_err(|why| format!("{why:?}"))?;
    for (raw, expected) in [
        (
            include_str!(
                "../../../../registry/packs/canon/proposals/norn.ontology-pack.canon.json"
            ),
            5,
        ),
        (
            include_str!(
                "../../../../registry/packs/org/proposals/norn.ontology-pack.workforce.json"
            ),
            14,
        ),
    ] {
        let proposal: ArtifactEnvelope = serde_json::from_str(raw)?;
        let dependent = super::check_set(
            std::slice::from_ref(&measures),
            std::slice::from_ref(&proposal),
        );
        assert!(
            dependent
                .iter()
                .any(|d| d.code == REGISTRY && d.message.contains("invalid base ontology"))
        );
        let diagnostics = validate_ontology_pack(&proposal.payload.to_json_value())
            .err()
            .ok_or("proposed crosswalk became a reviewed mapping")?;
        assert_eq!(diagnostics.len(), expected, "{diagnostics:?}");
        assert!(
            diagnostics
                .iter()
                .all(|d| d.code == PACK && d.message.contains("named review"))
        );
    }
    Ok(())
}

#[test]
fn undeclared_reviews_are_gaps_in_actual_set_admission() -> TestResult {
    let unreviewed: ArtifactEnvelope = serde_json::from_str(COMMERCE)?;
    let quantity: ArtifactEnvelope = serde_json::from_str(QUANTITY)?;
    let ctx = EntityArtifactSetContext {
        base: &[],
        registry: &std::collections::BTreeSet::new(),
        tenant: None,
    };
    let findings = check_artifact_set(&[unreviewed, quantity], &ctx);
    assert!(
        findings
            .iter()
            .any(|d| d.code == PACK && d.message.contains("review"))
    );
    let [commerce, units] = fixtures()?;
    let docs: [ArtifactEnvelope; 2] = [
        serde_json::from_value(commerce)?,
        serde_json::from_value(units)?,
    ];
    let findings = check_artifact_set(&docs, &ctx);
    assert!(findings.is_empty(), "{findings:?}");
    let [product, mut unit] = docs;
    unit.scope.org_id = Some("org_other".into());
    let findings = check_artifact_set(&[product, unit], &ctx);
    assert!(findings.iter().any(|d| d.code == REGISTRY));
    Ok(())
}

#[test]
fn checked_registry_resolves_only_active_members_and_closed_instances() -> TestResult {
    let [commerce, units] = fixtures()?;
    let payloads = [commerce, units]
        .map(|v| serde_json::from_value::<ArtifactEnvelope>(v).map(|a| a.payload.to_json_value()));
    let [catalog, measures] = payloads;
    let registry = [catalog?, measures?];
    assert!(validate_ontology_registry(&registry).is_ok());
    let [first, second] = &registry;
    assert!(validate_ontology_registry(std::slice::from_ref(first)).is_err());
    assert!(validate_ontology_registry(&[second.clone(), second.clone()]).is_err());
    let cases: Value = serde_json::from_str(CASES)?;
    for item in cases
        .get("membershipCases")
        .and_then(Value::as_array)
        .ok_or("membership cases")?
    {
        let term = item.get("termId").and_then(Value::as_str).ok_or("term")?;
        let target = item
            .get("targetTermId")
            .and_then(Value::as_str)
            .ok_or("target")?;
        let expected = item
            .get("expected")
            .and_then(Value::as_bool)
            .ok_or("membership")?;
        assert_eq!(ontology_term_is_a(&registry, term, target), Ok(expected));
    }
    for item in cases
        .get("instanceCases")
        .and_then(Value::as_array)
        .ok_or("instance cases")?
    {
        let mut sample = item.get("instance").ok_or("instance")?.clone();
        let expected = item
            .get("expected")
            .and_then(Value::as_bool)
            .ok_or("case")?;
        let instance: JsonValue = serde_json::from_value(sample.clone())?;
        let result = validate_ontology_instance_in_registry(&registry, &instance);
        assert_eq!(result.is_ok(), expected, "{item}");
        if let Err(diagnostics) = result {
            let path = item["expectedPath"]
                .as_str()
                .ok_or("missing failure path")?;
            assert_eq!(diagnostics.len(), 1);
            let failure = diagnostics.first().ok_or("missing diagnosis")?;
            assert_eq!(failure.path.as_deref(), Some(path));
            assert_eq!(failure.code, super::INSTANCE);
        }
        assert!(
            sample
                .get_mut("values")
                .and_then(Value::as_object_mut)
                .ok_or("fields")?
                .insert("conversionRate".to_string(), json!([2]))
                .is_none()
        );
        assert!(
            validate_ontology_instance_in_registry(&registry, &serde_json::from_value(sample)?)
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn mapping_and_promotion_rules_are_not_advisory() -> TestResult {
    let [commerce, units] = fixtures()?;
    let mut renamed = units.get("payload").ok_or("unit terms")?.clone();
    *renamed
        .pointer_mut("/mappings/0/mappingId")
        .ok_or("unit mapping")? = json!("map.units.local-identity");
    validate_ontology_pack(&serde_json::from_value(renamed)?).map_err(|why| format!("{why:?}"))?;
    for (doc, path, wrong) in [
        (&commerce, "/mappings/0/mappingId", json!("mapping..empty")),
        (&commerce, "/mappings/0/mappingId", json!("")),
        (&commerce, "/mappings/0/mappingId", json!("unchanged id")),
        (
            &commerce,
            "/mappings/0/mappingId",
            commerce
                .pointer("/payload/mappings/1/mappingId")
                .ok_or("duplicate mapping")?
                .clone(),
        ),
        (&commerce, "/mappings/0/confidenceBasisPoints", json!(10001)),
        (&commerce, "/mappings/0/confidenceBasisPoints", json!(-1)),
        (&commerce, "/mappings/0/reviewedBy", json!("unreviewed")),
        (
            &commerce,
            "/mappings/0/reviewedAt",
            json!("2026-02-31T00:00:00Z"),
        ),
        (&commerce, "/mappings/0/evidenceRefs", json!([])),
        (
            &commerce,
            "/mappings/8/supersededByMappingId",
            commerce
                .pointer("/payload/mappings/8/mappingId")
                .ok_or("prior identity")?
                .clone(),
        ),
        (
            &commerce,
            "/mappings/8/supersededByMappingId",
            commerce
                .pointer("/payload/mappings/0/mappingId")
                .ok_or("mapping identity")?
                .clone(),
        ),
        (
            &commerce,
            "/mappings/9/termId",
            commerce
                .pointer("/payload/terms/0/termId")
                .ok_or("term identity")?
                .clone(),
        ),
        (
            &commerce,
            "/mappings/9/sourceId",
            json!("source.schema-org"),
        ),
        (&commerce, "/terms/0/semanticAuthority", json!("writes")),
        (
            &commerce,
            "/terms/1/parentTermId",
            json!("norn.company.legal-entity"),
        ),
        (&commerce, "/sources/1/files/0/sha256", json!("mutable")),
        (&units, "/shapes/0/closed", json!(false)),
        (&units, "/sources/0/releaseId", json!("latest")),
        (&units, "/mappings/0/sourceId", json!("source.ucum")),
        (&units, "/mappings/0/relation", json!("exact_match")),
    ] {
        let mut payload = doc.get("payload").ok_or("pack payload")?.clone();
        *payload
            .pointer_mut(path)
            .ok_or_else(|| format!("fixture drift at {path}"))? = wrong;
        assert!(
            validate_ontology_pack(&serde_json::from_value(payload)?).is_err(),
            "{path}"
        );
    }
    Ok(())
}

#[test]
fn pins_require_valid_authorities_and_relative_vendored_paths() -> TestResult {
    for value in [
        "https://[",
        "https:///x",
        "https://[xyz]/",
        "https://example.test:70000",
        "https://a.test:x",
        "https://999.1.1.1",
        "https://example.test/a%zz",
        "https://a.test/a#b#c",
    ] {
        assert!(!super::iri(value), "{value}");
    }
    for value in [
        "http://localhost:9000/x",
        "https://[::1]:443/a%20b",
        "https://example.test/測定?a=1#x",
    ] {
        assert!(super::iri(value), "{value}");
    }
    let [commerce, _] = fixtures()?;
    for (path, bad) in [
        ("/sources/0/canonicalUrl", "https://["),
        ("/mappings/0/externalIri", "https://["),
        ("/sources/0/files/0/path", "http://example.test/unsigned"),
        ("/sources/0/files/0/path", "https://["),
        ("/sources/0/files/0/path", "vendor/units.json"),
        ("/sources/1/files/0/path", "../units.json"),
        ("/sources/1/files/0/path", "/tmp/units.json"),
        ("/sources/1/files/0/path", "https://example.test/units.json"),
    ] {
        let mut payload = commerce.get("payload").ok_or("missing pack")?.clone();
        *payload.pointer_mut(path).ok_or("pin fixture")? = json!(bad);
        assert!(
            validate_ontology_pack(&serde_json::from_value(payload)?).is_err(),
            "{path} {bad}"
        );
    }
    Ok(())
}

#[test]
fn omissible_members_do_not_accept_explicit_null() -> TestResult {
    let [commerce, _] = fixtures()?;
    let payload = commerce.get("payload").ok_or("missing pack")?;
    for (path, key) in [
        ("/terms/0", "parentTermId"),
        ("/terms/0", "domainTermId"),
        ("/terms/0", "supersededBy"),
        ("/mappings/0", "ratifiedBy"),
        ("/mappings/0", "ratifiedAt"),
        ("/mappings/0", "supersededByMappingId"),
        ("/sources/0", "importer"),
        ("/shapes/0/fields/0", "targetTermId"),
    ] {
        let mut raw = payload.clone();
        let node = raw.pointer_mut(path).ok_or("missing member parent")?;
        node[key] = Value::Null;
        assert!(
            super::decode(&serde_json::from_value(raw)?).is_err(),
            "{path}/{key}"
        );
    }
    Ok(())
}

#[test]
fn shapes_are_required_and_their_ids_are_local_to_each_pack() -> TestResult {
    let [commerce, units] = fixtures()?;
    let mut catalog = commerce.get("payload").ok_or("commerce payload")?.clone();
    let mut measures = units.get("payload").ok_or("quantity payload")?.clone();
    let shared = catalog.pointer("/shapes/0/shapeId").ok_or("shape")?.clone();
    measures["shapes"][0]["shapeId"] = shared.clone();
    validate_ontology_registry(&[
        serde_json::from_value(catalog.clone())?,
        serde_json::from_value(measures)?,
    ])
    .map_err(|why| format!("{why:?}"))?;
    catalog["shapes"][1]["shapeId"] = shared;
    assert!(validate_ontology_pack(&serde_json::from_value(catalog.clone())?).is_err());
    let term = catalog.pointer("/terms/0/termId").ok_or("term")?.clone();
    let predicate = json!({"termId":term,"termKind":"predicate","label":"accepts","definition":"accepts","status":"active","semanticAuthority":"semantic_only"});
    let mut mapping = catalog.pointer("/mappings/0").ok_or("mapping")?.clone();
    mapping["termId"] = term;
    catalog["terms"] = json!([predicate]);
    catalog["shapes"] = json!([]);
    catalog["mappings"] = json!([mapping]);
    let diagnostics = validate_ontology_pack(&serde_json::from_value(catalog)?)
        .err()
        .ok_or("missing shapes accepted")?;
    assert!(
        diagnostics
            .iter()
            .any(|d| d.path.as_deref() == Some("payload.shapes"))
    );
    Ok(())
}

#[test]
fn predicate_domains_replacements_and_shape_counts_match_the_shared_ir() -> TestResult {
    let [commerce, _] = fixtures()?;
    let mut payload = commerce.get("payload").ok_or("missing pack")?.clone();
    payload["extensions"] = json!({"example/1.0.0":{}});
    let terms = payload
        .get_mut("terms")
        .and_then(Value::as_array_mut)
        .ok_or("missing terms")?;
    for (id, kind, state) in [
        ("condition", "predicate", "active"),
        ("old-party", "class", "superseded"),
    ] {
        terms.push(
            json!({"termId":format!("norn.example.{id}"),"termKind":kind,"label":id,"definition":id,
            "status":state,"semanticAuthority":"semantic_only"}),
        );
    }
    let prior = terms.len().checked_sub(1).ok_or("missing prior")?;
    let predicate = prior.checked_sub(1).ok_or("missing predicate")?;
    let party = terms
        .first()
        .and_then(|term| term.get("termId"))
        .and_then(Value::as_str)
        .ok_or("missing class")?
        .to_owned();
    payload["terms"][prior]["supersededBy"] = json!(party);
    payload["terms"][predicate]["domainTermId"] = json!(party);
    payload["shapes"][0]["fields"][0]["maxCount"] = json!(9_007_199_254_740_992_u64);
    assert_eq!(
        validate_ontology_pack(&serde_json::from_value(payload.clone())?),
        Ok(())
    );
    for (index, field, value) in [
        (predicate, "domainTermId", "norn.company.postal-address"),
        (prior, "supersededBy", "norn.example.old-party"),
        (prior, "status", "active"),
        (0, "domainTermId", party.as_str()),
    ] {
        let mut bad = payload.clone();
        bad["terms"][index][field] = json!(value);
        assert!(validate_ontology_pack(&serde_json::from_value(bad)?).is_err());
    }
    payload["shapes"][0]["fields"][0]["maxCount"] = json!(9_007_199_254_740_994_u64);
    assert!(validate_ontology_pack(&serde_json::from_value(payload)?).is_err());
    Ok(())
}

#[test]
fn reviewed_mapping_needs_provenance_and_nonempty_https_evidence() -> TestResult {
    let [commerce, _] = fixtures()?;
    for (path, replacement) in [
        ("/mappings", json!([])),
        ("/sources/0/files", json!([])),
        ("/sources/0/canonicalUrl", json!("http://example.org/")),
        ("/mappings/0/externalIri", json!("http://example.org/term")),
    ] {
        let mut payload = commerce.get("payload").ok_or("missing pack")?.clone();
        *payload.pointer_mut(path).ok_or("missing member")? = replacement;
        assert!(
            validate_ontology_pack(&serde_json::from_value(payload)?).is_err(),
            "{path}"
        );
    }
    Ok(())
}

#[test]
fn global_changes_recheck_narrower_ontology_registries() -> TestResult {
    let [_, units] = fixtures()?;
    let mut local: ArtifactEnvelope = serde_json::from_value(units.clone())?;
    local.scope.workspace_id = Some("w1".into());
    let mut candidate = units;
    candidate["artifactId"] = json!("norn.ontology-pack.another");
    candidate["payload"]["packId"] = candidate["artifactId"].clone();
    let mut document: ArtifactEnvelope = serde_json::from_value(candidate)?;
    let base = [local];
    let check = |doc: &ArtifactEnvelope| super::check_set(std::slice::from_ref(doc), &base);
    assert!(check(&document).iter().any(|d| d.code == REGISTRY));
    document.scope.workspace_id = Some("w2".into());
    assert_eq!(check(&document), []);
    Ok(())
}

fn scoped_pack(
    doc: &Value,
    id: &str,
    org: Option<&str>,
    workspace: Option<&str>,
    business_unit: Option<&str>,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut raw = doc.clone();
    raw["artifactId"] = json!(id);
    raw["payload"]["packId"] = json!(id);
    let mut envelope: ArtifactEnvelope = serde_json::from_value(raw)?;
    envelope.scope = ScopeRef {
        org_id: org.map(str::to_owned),
        workspace_id: workspace.map(str::to_owned),
        business_unit_id: business_unit.map(str::to_owned),
        ..ScopeRef::default()
    };
    Ok(envelope)
}

#[test]
fn lowercase_schema_identifiers_reject_uppercase_without_restricting_mappings() -> TestResult {
    let [commerce, units] = fixtures()?;
    let mut mixed_mapping = units.get("payload").ok_or("unit payload")?.clone();
    *mixed_mapping
        .pointer_mut("/mappings/0/mappingId")
        .ok_or("mapping id")? = json!("map.Units.Local-Identity");
    validate_ontology_pack(&serde_json::from_value(mixed_mapping)?)
        .map_err(|why| format!("{why:?}"))?;

    let mut bad_source = units.get("payload").ok_or("unit payload")?.clone();
    *bad_source
        .pointer_mut("/sources/0/sourceId")
        .ok_or("source id")? = json!("source.Schema");
    for mapping in bad_source
        .pointer_mut("/mappings")
        .and_then(Value::as_array_mut)
        .ok_or("unit mappings")?
    {
        if mapping.get("sourceId").and_then(Value::as_str) == Some("source.qudt") {
            *mapping.get_mut("sourceId").ok_or("mapping source")? = json!("source.Schema");
        }
    }
    let source_err = validate_ontology_pack(&serde_json::from_value(bad_source)?)
        .err()
        .ok_or("uppercase sourceId accepted")?;
    assert!(
        source_err
            .iter()
            .any(|d| d.code == PACK && d.path.as_deref() == Some("payload.sources[0]")),
        "{source_err:?}"
    );

    let mut bad_term = commerce.get("payload").ok_or("commerce payload")?.clone();
    bad_term
        .get_mut("terms")
        .and_then(Value::as_array_mut)
        .ok_or("commerce terms")?
        .push(json!({"termId":"norn.Example.party","termKind":"predicate","label":"party","definition":"party predicate","status":"active","semanticAuthority":"semantic_only"}));
    let term_err = validate_ontology_pack(&serde_json::from_value(bad_term.clone())?)
        .err()
        .ok_or("uppercase termId accepted")?;
    assert!(
        term_err
            .iter()
            .any(|d| d.code == PACK && d.path.as_deref() == Some("payload.terms")),
        "{term_err:?}"
    );
    let terms = bad_term
        .get_mut("terms")
        .and_then(Value::as_array_mut)
        .ok_or("commerce terms")?;
    let id = terms
        .last_mut()
        .and_then(|term| term.get_mut("termId"))
        .ok_or("added term")?;
    *id = json!(id.as_str().ok_or("term id")?.to_ascii_lowercase());
    validate_ontology_pack(&serde_json::from_value(bad_term)?).map_err(|why| format!("{why:?}"))?;

    for (path, bad, expected_path) in [
        (
            "/shapes/5/fields/8/targetTermId",
            "norn.Example.party",
            "payload.shapes",
        ),
        (
            "/sources/1/importer/name",
            "norn.Ontology.Builder",
            "payload.sources[1]",
        ),
        ("/sources/1/importer/name", "builder", "payload.sources[1]"),
    ] {
        let mut payload = commerce.get("payload").ok_or("commerce payload")?.clone();
        *payload.pointer_mut(path).ok_or("fixture field")? = json!(bad);
        let err = validate_ontology_pack(&serde_json::from_value(payload)?)
            .err()
            .ok_or_else(|| format!("uppercase {path} accepted"))?;
        assert!(
            err.iter()
                .any(|d| d.code == PACK && d.path.as_deref() == Some(expected_path)),
            "{path}: {err:?}"
        );
    }
    Ok(())
}

#[test]
fn independent_scope_restrictions_reject_joint_collisions_in_both_orderings() -> TestResult {
    use std::slice::from_ref;
    let [commerce, units] = fixtures()?;
    let w1 = scoped_pack(&units, "norn.ontology-pack.w1", None, Some("w1"), None)?;
    let w2 = scoped_pack(&units, "norn.ontology-pack.w2", None, Some("w2"), None)?;
    let b1 = scoped_pack(&units, "norn.ontology-pack.b1", None, None, Some("b1"))?;
    let org_workspace = scoped_pack(
        &units,
        "norn.ontology-pack.o1-w1",
        Some("o1"),
        Some("w1"),
        None,
    )?;
    let org_unit = scoped_pack(
        &units,
        "norn.ontology-pack.o1-b1",
        Some("o1"),
        None,
        Some("b1"),
    )?;
    let shared_units = scoped_pack(&units, "norn.ontology-pack.shared", None, Some("w1"), None)?;
    let shared_commerce = scoped_pack(
        &commerce,
        "norn.ontology-pack.shared",
        None,
        None,
        Some("b1"),
    )?;

    let check = |artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope], path: &str| {
        let findings = super::check_set(artifacts, base);
        assert!(
            findings
                .iter()
                .any(|d| d.code == REGISTRY && d.path.as_deref() == Some(path)),
            "{findings:?}"
        );
    };
    check(from_ref(&b1), from_ref(&w1), "payload.terms");
    check(from_ref(&w1), from_ref(&b1), "payload.terms");
    check(&[w1.clone(), b1.clone()], &[], "payload.terms");
    check(&[b1.clone(), w1.clone()], &[], "payload.terms");
    check(
        from_ref(&org_unit),
        from_ref(&org_workspace),
        "payload.terms",
    );
    check(&[org_workspace, org_unit], &[], "payload.terms");
    check(
        from_ref(&shared_commerce),
        from_ref(&shared_units),
        "payload.packId",
    );
    check(
        from_ref(&shared_units),
        from_ref(&shared_commerce),
        "payload.packId",
    );
    check(&[shared_units, shared_commerce], &[], "payload.packId");

    let mut self_contained = commerce;
    let party = self_contained
        .pointer("/payload/terms/0/termId")
        .ok_or("party term")?
        .clone();
    *self_contained
        .pointer_mut("/payload/shapes/5/fields/8/targetTermId")
        .ok_or("measurement unit")? = party;
    let site =
        |work, unit| scoped_pack(&self_contained, "norn.ontology-pack.site", None, work, unit);
    let ctx = EntityArtifactSetContext {
        base: from_ref(&w1),
        registry: &std::collections::BTreeSet::new(),
        tenant: None,
    };
    assert!(
        check_artifact_set(from_ref(&b1), &ctx)
            .iter()
            .any(|d| d.code == REGISTRY)
    );
    assert_eq!(check_artifact_set(from_ref(&w2), &ctx), []);

    let global = site(None, None)?;
    let installed = [w1, b1];
    check(from_ref(&global), &installed, "payload.terms");
    let separate = [site(Some("w1"), Some("b2"))?, site(Some("w2"), Some("b1"))?];
    assert_eq!(super::check_set(&separate, &installed), []);
    Ok(())
}

#[test]
fn disjoint_scopes_and_visible_references_are_preserved_under_overlap_checks() -> TestResult {
    use std::slice::from_ref;
    let [commerce, units] = fixtures()?;
    let w1 = scoped_pack(&units, "norn.ontology-pack.w1", None, Some("w1"), None)?;
    let w2 = scoped_pack(&units, "norn.ontology-pack.w2", None, Some("w2"), None)?;
    let b1 = scoped_pack(&units, "norn.ontology-pack.b1", None, None, Some("b1"))?;
    let w1_b1 = scoped_pack(
        &units,
        "norn.ontology-pack.w1-b1",
        None,
        Some("w1"),
        Some("b1"),
    )?;
    let w1_b2 = scoped_pack(
        &units,
        "norn.ontology-pack.w1-b2",
        None,
        Some("w1"),
        Some("b2"),
    )?;
    let org_workspace = scoped_pack(
        &units,
        "norn.ontology-pack.o1-w1",
        Some("o1"),
        Some("w1"),
        None,
    )?;
    let other_org = scoped_pack(
        &units,
        "norn.ontology-pack.o2-b1",
        Some("o2"),
        None,
        Some("b1"),
    )?;
    let c_w1 = scoped_pack(&commerce, "norn.ontology-pack.c-w1", None, Some("w1"), None)?;
    let c_w1_b1 = scoped_pack(
        &commerce,
        "norn.ontology-pack.c-w1-b1",
        None,
        Some("w1"),
        Some("b1"),
    )?;

    assert_eq!(super::check_set(from_ref(&w2), from_ref(&w1)), []);
    assert_eq!(super::check_set(from_ref(&w1), from_ref(&w2)), []);
    assert_eq!(super::check_set(&[w1.clone(), w2.clone()], &[]), []);
    assert_eq!(super::check_set(&[w1_b1, w1_b2], &[]), []);
    assert_eq!(super::check_set(&[org_workspace, other_org], &[]), []);
    assert_eq!(super::check_set(from_ref(&c_w1_b1), from_ref(&b1)), []);
    assert_eq!(super::check_set(from_ref(&c_w1), &[w1, w2]), []);

    for findings in [
        super::check_set(from_ref(&c_w1), from_ref(&b1)),
        super::check_set(&[b1, c_w1], &[]),
    ] {
        assert!(findings.iter().any(|d| {
            d.code == REGISTRY
                && d.path.as_deref() == Some("payload.shapes.fields.targetTermId")
                && d.artifact_id.as_deref() == Some("norn.ontology-pack.c-w1")
        }));
    }
    Ok(())
}
