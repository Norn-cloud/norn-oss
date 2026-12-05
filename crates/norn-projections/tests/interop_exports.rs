#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use std::collections::BTreeSet;

use norn_ir::{LineageInput, ObjectTypeName};
use norn_projections::{
    CausalChain, ExportScope, explain_latest,
    openlineage_run_events as export_openlineage_run_events, prov_document as export_prov_document,
    stable_uuid as export_stable_uuid,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const ORDER_ON_HOLD: &str =
    include_str!("../../../fixtures/lineage/order-1001-on-hold.lineage.json");
const NORN_FACETS: &str = include_str!("../schemas/openlineage-norn-facets.json");
const TECHNICAL: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/technical-view.object-types.json");
const BUSINESS: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/business.object-types.json");

fn input() -> LineageInput {
    serde_json::from_str(ORDER_ON_HOLD).expect("lineage fixture decodes")
}
fn chain(input: &LineageInput) -> CausalChain {
    explain_latest(input, &ObjectTypeName("commerce.SalesOrder".into()), "1001")
        .expect("order 1001")
}
fn json_of(value: &norn_ir::JsonValue) -> Value {
    serde_json::to_value(value).expect("export encodes")
}
fn scope() -> ExportScope {
    ExportScope::new("tenant-cell:commerce-demo").expect("valid cell id")
}
fn resource_id(id: &str) -> String {
    scope().resource_id(id).expect("canonicalizes")
}
fn stable_uuid(id: &str) -> String {
    export_stable_uuid(&scope(), id).expect("canonicalizes")
}
fn errors(schema: &Value, instance: &Value) -> Vec<String> {
    jsonschema::options()
        .should_validate_formats(true)
        .build(schema)
        .expect("schema")
        .iter_errors(instance)
        .map(|e| e.to_string())
        .collect()
}
fn datasets(event: &Value, member: &str) -> Vec<(String, String)> {
    event[member]
        .as_array()
        .expect("list")
        .iter()
        .map(|d| {
            (
                d["namespace"].as_str().expect("ns").into(),
                d["name"].as_str().expect("name").into(),
            )
        })
        .collect()
}
fn pair(ns: &str, name: &str) -> (String, String) {
    (ns.into(), name.into())
}

#[test]
fn interop_exports_openlineage_run_events_validate() {
    let events: Vec<Value> = export_openlineage_run_events(&scope(), &chain(&input()))
        .expect("ol")
        .iter()
        .map(json_of)
        .collect();
    assert_eq!(events.len(), 3, "one run event per commit in the chain");
    let schema: Value =
        serde_json::from_str(&interop_input("openlineage-2-0-2.schema.json")).expect("schema");
    let facets: Value = serde_json::from_str(NORN_FACETS).expect("facet schema");
    let facet_schema = json!({"$schema": "https://json-schema.org/draft/2020-12/schema", "$ref": "#/$defs/NornCommitRunFacet", "$defs": facets["$defs"].clone()});
    for event in &events {
        assert_eq!(errors(&schema, event), Vec::<String>::new(), "{event:#}");
        assert_eq!(
            errors(&facet_schema, &event["run"]["facets"]["nornCommit"]),
            Vec::<String>::new()
        );
    }
    let hold = &events[0];
    assert_eq!(
        (&hold["eventType"], &hold["eventTime"], &hold["job"]["name"]),
        (
            &json!("COMPLETE"),
            &json!("2026-09-30T08:15:00Z"),
            &json!("credit.hold_policy@2")
        )
    );
    let ns = hold["job"]["namespace"].as_str().expect("ns");
    assert!(ns.starts_with("urn:norn:cell:"));
    let commit = hold["run"]["facets"]["nornCommit"]["commit"]
        .as_str()
        .expect("commit");
    assert!(commit.starts_with("commit:") && commit != "commit:main/3");
    assert!(
        hold["run"]["facets"]["nornCommit"]["decision"]
            .as_str()
            .expect("decision")
            .starts_with("decision:")
    );
    assert_eq!(hold["run"]["runId"], stable_uuid("commit:main/3").as_str());
    assert_eq!(
        datasets(hold, "inputs"),
        [pair(ns, "crm.Customer"), pair(ns, "commerce.SalesOrder")]
    );
    assert_eq!(datasets(hold, "outputs"), [pair(ns, "commerce.SalesOrder")]);

    let order = &events[1];
    assert_eq!(order["job"]["name"], "erpnext.sales_order@3");
    assert!(
        order["run"]["facets"]["nornCommit"]
            .get("decision")
            .is_none()
    );
    let src_ns = datasets(order, "inputs")[0].0.clone();
    assert!(src_ns.starts_with("urn:norn:cell:") && src_ns != ns);
    assert_eq!(
        datasets(order, "inputs"),
        [pair(&src_ns, "erpnext.prod.tabSales Order")]
    );
    assert_eq!(
        datasets(order, "outputs"),
        [pair(ns, "commerce.SalesOrder")]
    );
    assert_eq!(events[2]["job"]["name"], "erpnext.customer@2");
    assert_eq!(
        datasets(&events[2], "inputs"),
        [pair(&src_ns, "erpnext.prod.tabCustomer")]
    );
    let run_ids: BTreeSet<&str> = events
        .iter()
        .map(|e| e["run"]["runId"].as_str().expect("run id"))
        .collect();
    assert_eq!(run_ids.len(), 3, "run ids are distinct per commit");
}

#[test]
fn interop_exports_stable_uuid_is_rfc9562_v8() {
    let id = stable_uuid("commit:main/3");
    assert_eq!(id, stable_uuid("commit:main/3"));
    assert_ne!(id, stable_uuid("commit:main/2"));
    let groups: Vec<&str> = id.split('-').collect();
    assert_eq!(
        groups.iter().map(|g| g.len()).collect::<Vec<_>>(),
        [8, 4, 4, 4, 12]
    );
    assert!(
        groups[2].starts_with('8')
            && matches!(groups[3].chars().next(), Some('8' | '9' | 'a' | 'b'))
    );
}

#[test]
fn interop_exports_scope_rejects_empty_whitespace_and_control_ids() {
    use norn_projections::InteropError as IE;
    assert!(matches!(ExportScope::new(""), Err(IE::EmptyCellId)));
    assert!(matches!(
        ExportScope::new(" \t "),
        Err(IE::WhitespaceCellId)
    ));
    assert!(matches!(
        ExportScope::new("tenant\u{7}cell"),
        Err(IE::ControlCharacterInCellId)
    ));
    assert!(matches!(
        ExportScope::new("tenant cell"),
        Err(IE::WhitespaceCellId)
    ));
}

#[test]
fn interop_exports_scope_hashing_is_delimiter_safe_and_preserves_exact_unicode() {
    let (a, b) = (
        ExportScope::new("tenant/a").expect("a"),
        ExportScope::new("tenant/a:b").expect("b"),
    );
    assert_ne!(
        a.resource_id("b:c").expect("a"),
        b.resource_id("c").expect("b")
    );
    let (c, d) = (
        ExportScope::new("caf\u{e9}").expect("c"),
        ExportScope::new("cafe\u{301}").expect("d"),
    );
    assert_ne!(
        c.resource_id("commit:main/3").expect("c"),
        d.resource_id("commit:main/3").expect("d")
    );
}

fn prov_schema() -> Value {
    let mut schema: Value =
        serde_json::from_str(&interop_input("prov-jsonld.schema.json")).expect("schema");
    for def in schema["definitions"]
        .as_object_mut()
        .expect("defs")
        .values_mut()
    {
        if let Some(m) = def.as_object_mut()
            && m.get("$id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.starts_with('#'))
        {
            m.remove("$id");
        }
    }
    schema
}

#[test]
fn interop_exports_prov_document_validates() {
    let ch = chain(&input());
    let doc = json_of(&export_prov_document(&scope(), &ch).expect("prov"));
    assert_eq!(
        errors(&prov_schema(), &doc),
        Vec::<String>::new(),
        "{doc:#}"
    );
    let graph = doc["@graph"].as_array().expect("graph");
    assert_eq!(graph.len(), ch.nodes.len() + ch.edges.len());
    assert_eq!(
        doc["@context"][0],
        "https://openprovenance.org/prov-jsonld/context.jsonld"
    );
    assert_eq!(doc["@context"][1], json!({"norn": "urn:norn:"}));
    assert!(
        doc["@context"][2]["cell"]
            .as_str()
            .expect("cell")
            .starts_with("urn:norn:cell:")
    );
    assert!(
        graph
            .iter()
            .filter(|i| i.get("@id").is_some())
            .all(|i| i["@id"].as_str().is_some_and(|id| id.starts_with("cell:")))
    );

    let context: Value =
        serde_json::from_str(&interop_input("prov-jsonld.context.jsonld")).expect("ctx");
    let terms = context["@context"].as_object().expect("terms");
    for stmt in graph {
        let obj = stmt.as_object().expect("stmt");
        let kind = obj["@type"].as_str().expect("@type");
        let scoped = terms
            .get(kind)
            .unwrap_or_else(|| panic!("{kind}"))
            .get("@context")
            .and_then(Value::as_object);
        for name in obj.keys() {
            assert!(
                name.starts_with('@')
                    || name.starts_with("norn:")
                    || terms.contains_key(name)
                    || scoped.is_some_and(|s| s.contains_key(name)),
                "{kind}.{name}"
            );
        }
    }
    for expected in [
        json!({"@type":"Generation","entity":resource_id("fact:commerce.SalesOrder/1001@v2"),"activity":resource_id("commit:main/3"),"time":"2026-09-30T08:15:00Z","type":["norn:writtenBy"]}),
        json!({"@type":"Association","activity":resource_id("commit:main/3"),"plan":resource_id("decision:credit.hold_policy@2")}),
        json!({"@type":"Usage","activity":resource_id("commit:main/3"),"entity":resource_id("fact:crm.Customer/C-77@v1"),"role":["norn:read"]}),
        json!({"@type":"Derivation","generatedEntity":resource_id("observation:obs-erp-so-1001"),"usedEntity":resource_id("source:ERPNext/Sales Order/SO-1001"),"type":["norn:observedFrom"]}),
        json!({"@type":"Influence","influencee":resource_id("observation:obs-erp-so-1001"),"influencer":resource_id("object:technical.Mapping/erpnext.sales_order@3"),"type":["norn:mappedBy"],"norn:transform":[{"@value":"sales_order.header"}]}),
        json!({"@type":"Attribution","entity":resource_id("object:technical.Source/ERPNext"),"agent":resource_id("object:technical.Owner/finance-ops"),"type":["norn:owner"]}),
        json!({"@type":"Entity","@id":resource_id("decision:credit.hold_policy@2"),"label":[{"@value":"decision credit.hold_policy@2"}],"type":["prov:Plan","norn:Decision"]}),
        json!({"@type":"Activity","@id":resource_id("commit:main/3"),"label":[{"@value":"commit main/3 by credit.hold_policy@2"}],"startTime":"2026-09-30T08:15:00Z","endTime":"2026-09-30T08:15:00Z","type":["norn:Commit"]}),
    ] {
        assert!(graph.contains(&expected), "{expected:#}");
    }
}

#[test]
fn interop_exports_all_four_formats_are_unique_per_cell() {
    let (inp, defs) = (input(), artifact_set());
    let ch = chain(&inp);
    let (a, b) = (
        ExportScope::new("tenant/a").expect("a"),
        ExportScope::new("tenant/a:b").expect("b"),
    );
    let ol = |s: &ExportScope| -> Vec<Value> {
        export_openlineage_run_events(s, &ch)
            .expect("ol")
            .iter()
            .map(json_of)
            .collect()
    };
    let (e1, e2) = (ol(&a), ol(&b));
    assert_eq!(e1, ol(&a));
    assert_ne!(e1[0], e2[0]);
    assert_ne!(e1[0]["run"]["runId"], e2[0]["run"]["runId"]);
    assert_ne!(
        e1[0]["run"]["facets"]["nornCommit"]["commit"],
        e2[0]["run"]["facets"]["nornCommit"]["commit"]
    );
    assert_ne!(e1[0]["job"]["namespace"], e2[0]["job"]["namespace"]);
    assert_ne!(datasets(&e1[1], "inputs"), datasets(&e2[1], "inputs"));
    let prov = |s: &ExportScope| json_of(&export_prov_document(s, &ch).expect("prov"));
    let (p1, p2) = (prov(&a), prov(&b));
    assert_eq!(p1, prov(&a));
    assert_ne!(p1["@graph"][0]["@id"], p2["@graph"][0]["@id"]);
    let dcat =
        |s: &ExportScope| json_of(&norn_projections::dcat_catalog(s, &inp.objects).expect("dcat"));
    let (d1, d2) = (dcat(&a), dcat(&b));
    assert_eq!(d1, dcat(&a));
    assert_ne!(d1["@id"], d2["@id"]);
    assert_ne!(d1["dcat:dataset"][0]["@id"], d2["dcat:dataset"][0]["@id"]);
    let skos =
        |s: &ExportScope| json_of(&norn_projections::skos_concept_scheme(s, &defs).expect("skos"));
    let (s1, s2) = (skos(&a), skos(&b));
    assert_eq!(s1, skos(&a));
    assert_ne!(s1["@graph"][0]["@id"], s2["@graph"][0]["@id"]);
}

fn interop_input(name: &str) -> String {
    let dir = std::env::var_os("NORN_UPSTREAM_FIXTURE_DIR")
        .map(std::path::PathBuf::from)
        .expect("NORN_UPSTREAM_FIXTURE_DIR")
        .canonicalize()
        .expect("dir");
    let inp = dir.join(name).canonicalize().expect("file");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo");
    assert!(!inp.starts_with(repo), "interop input must remain external");
    let bytes = std::fs::read(inp).expect("read");
    let lock: Value = serde_json::from_str(include_str!(
        "../../../scripts/importers/erpnext-runtime.lock.json"
    ))
    .expect("lock");
    assert_eq!(
        format!("{:x}", Sha256::digest(&bytes)),
        lock["interop"][name]["sha256"]
    );
    String::from_utf8(bytes).expect("utf8")
}

fn artifact_set() -> Vec<norn_ir::ObjectTypeDef> {
    let mut defs: Vec<norn_ir::ObjectTypeDef> = serde_json::from_str(TECHNICAL).expect("tech");
    defs.extend(serde_json::from_str::<Vec<norn_ir::ObjectTypeDef>>(BUSINESS).expect("biz"));
    defs
}

fn prefixed_terms(value: &Value, prefixes: &[&str], out: &mut BTreeSet<String>) {
    let is_term = |t: &str| prefixes.iter().any(|p| t.starts_with(&format!("{p}:")));
    match value {
        Value::Object(m) => {
            for (k, v) in m {
                if is_term(k) {
                    out.insert(k.clone());
                }
                if k == "@type"
                    && let Some(kind) = v.as_str()
                    && is_term(kind)
                {
                    out.insert(kind.into());
                }
                prefixed_terms(v, prefixes, out);
            }
        }
        Value::Array(items) => {
            for i in items {
                prefixed_terms(i, prefixes, out);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn turtle_declares(vocab: &str, term: &str) -> bool {
    vocab
        .lines()
        .any(|l| l == term || l.starts_with(&format!("{term} ")))
}

#[test]
fn interop_exports_dcat_catalog_uses_declared_dcat_terms() {
    let (dcterms, dcat) = (interop_input("dcterms.ttl"), interop_input("dcat3.ttl"));
    let cat = json_of(&norn_projections::dcat_catalog(&scope(), &input().objects).expect("dcat"));
    assert_eq!(cat["@type"], "dcat:Catalog");
    assert!(
        cat["@context"]["cell"]
            .as_str()
            .expect("cell")
            .starts_with("urn:norn:cell:")
    );
    assert!(dcat.contains(&format!(
        "@prefix dcat: <{}> .",
        cat["@context"]["dcat"].as_str().expect("dcat")
    )));
    assert!(dcterms.contains(&format!(
        "@prefix dcterms: <{}> .",
        cat["@context"]["dcterms"].as_str().expect("dcterms")
    )));
    let mut terms = BTreeSet::new();
    prefixed_terms(&cat, &["dcat", "dcterms"], &mut terms);
    assert!(terms.contains("dcat:Dataset") && terms.contains("dcterms:isPartOf"));
    for term in &terms {
        assert!(
            turtle_declares(
                if term.starts_with("dcat:") {
                    &dcat
                } else {
                    &dcterms
                },
                term
            ),
            "{term}"
        );
    }
    assert_eq!(
        cat["dcat:dataset"],
        json!([
            {"@id":resource_id("object:technical.Dataset/erpnext.prod"),"@type":"dcat:Dataset","dcterms:identifier":"erpnext.prod","dcterms:title":"erpnext.prod","dcterms:type":{"@id":"norn:type:technical.Dataset"},"dcterms:source":{"@id":resource_id("object:technical.Source/ERPNext")}},
            {"@id":resource_id("object:technical.Table/erpnext.prod.tabCustomer"),"@type":"dcat:Dataset","dcterms:identifier":"erpnext.prod.tabCustomer","dcterms:title":"erpnext.prod.tabCustomer","dcterms:type":{"@id":"norn:type:technical.Table"},"dcterms:isPartOf":{"@id":resource_id("object:technical.Dataset/erpnext.prod")}},
            {"@id":resource_id("object:technical.Table/erpnext.prod.tabSales Order"),"@type":"dcat:Dataset","dcterms:identifier":"erpnext.prod.tabSales Order","dcterms:title":"erpnext.prod.tabSales Order","dcterms:type":{"@id":"norn:type:technical.Table"},"dcterms:isPartOf":{"@id":resource_id("object:technical.Dataset/erpnext.prod")}}
        ])
    );
}

#[test]
fn interop_exports_skos_scheme_uses_declared_skos_terms() {
    let scheme =
        json_of(&norn_projections::skos_concept_scheme(&scope(), &artifact_set()).expect("skos"));
    let skos = interop_input("skos.rdf");
    assert!(skos.contains(&format!(
        "xmlns:skos=\"{}\"",
        scheme["@context"]["skos"].as_str().expect("skos")
    )));
    let mut terms = BTreeSet::new();
    prefixed_terms(&scheme, &["skos"], &mut terms);
    for term in &terms {
        assert!(
            skos.contains(&format!(
                "rdf:about=\"#{}\"",
                term.trim_start_matches("skos:")
            )),
            "{term}"
        );
    }
    let graph = scheme["@graph"].as_array().expect("graph");
    let ids: Vec<String> = graph
        .iter()
        .map(|i| i["@id"].as_str().expect("id").into())
        .collect();
    assert_eq!(
        ids,
        [
            resource_id("scheme:crm"),
            resource_id("scheme:commerce"),
            resource_id("type:crm.Customer"),
            resource_id("type:commerce.SalesOrder")
        ]
    );
    let order = &graph[3];
    assert_eq!(
        (
            &order["skos:prefLabel"],
            &order["skos:altLabel"],
            &order["skos:notation"]
        ),
        (
            &json!("Sales Order"),
            &json!("SalesOrder"),
            &json!("commerce.SalesOrder")
        )
    );
    assert_eq!(
        order["skos:inScheme"],
        json!({"@id": resource_id("scheme:commerce")})
    );
    assert_eq!(
        order["skos:related"],
        json!([{"@id": resource_id("type:crm.Customer")}])
    );
    assert_eq!(
        order["skos:definition"],
        "A sales order that a credit decision may put on hold."
    );
    assert!(graph[2].get("skos:altLabel").is_none());
}
