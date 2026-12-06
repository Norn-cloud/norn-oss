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
}

#[test]
fn interop_exports_scope_rejects_empty_whitespace_and_control_ids() {
    use norn_projections::InteropError as IE;
    for (id, err) in [
        ("", IE::EmptyCellId),
        (" \t ", IE::WhitespaceCellId),
        ("tenant\u{7}cell", IE::ControlCharacterInCellId),
        ("tenant cell", IE::WhitespaceCellId),
    ] {
        assert_eq!(ExportScope::new(id), Err(err));
    }
}

#[test]
fn interop_exports_scope_hashing_is_delimiter_safe_and_preserves_exact_unicode() {
    let sc = |id: &str| ExportScope::new(id).expect(id);
    assert_ne!(
        sc("tenant/a").resource_id("b:c").expect("a"),
        sc("tenant/a:b").resource_id("c").expect("b")
    );
    assert_ne!(
        sc("caf\u{e9}").resource_id("commit:main/3").expect("c"),
        sc("cafe\u{301}").resource_id("commit:main/3").expect("d")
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
