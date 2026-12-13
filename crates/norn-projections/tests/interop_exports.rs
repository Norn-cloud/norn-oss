#![allow(clippy::expect_used, clippy::panic, reason = "tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "tests")]
#![allow(clippy::pedantic, reason = "tests")]
#![deny(clippy::match_wildcard_for_single_variants, clippy::format_collect)]
#![deny(clippy::format_push_string, clippy::inefficient_to_string)]
#![deny(clippy::large_futures)]
#![deny(clippy::large_types_passed_by_value, clippy::needless_pass_by_value)]

use super::lineage::input;
use norn_ir::FactRef;
use norn_projections::{
    CausalChain, ExportScope, LineageNodeKind, explain,
    openlineage_run_events as export_openlineage_run_events, prov_document as export_prov_document,
};
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const NORN_FACETS: &str = include_str!("../schemas/openlineage-norn-facets.json");
const TECHNICAL: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/technical-view.object-types.json");
const BUSINESS: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/business.object-types.json");
const CELL: &str = "ab/:-e\u{e9}\u{301}";

fn cell(tc: &TestCase) -> String {
    tc.draw(gs::text().alphabet(CELL).min_size(1).max_size(5))
}
fn chain(tc: &TestCase) -> CausalChain {
    let version = tc.draw(gs::integers::<u64>().max_value(2));
    let order = Some(FactRef::new("commerce.SalesOrder", "1001", version));
    let fact = order.filter(|_| version > 0);
    let fact = fact.unwrap_or_else(|| FactRef::new("crm.Customer", "C-77", 1));
    explain(&input(), &fact).expect("a written fact")
}
fn json_of(value: &norn_ir::JsonValue) -> Value {
    serde_json::to_value(value).expect("export encodes")
}
fn errors(schema: &Value, instance: &Value) -> Vec<String> {
    let v = jsonschema::options()
        .should_validate_formats(true)
        .build(schema);
    v.expect("schema")
        .iter_errors(instance)
        .map(|e| e.to_string())
        .collect()
}
#[test]
fn interop_exports_openlineage_run_events_validate() {
    let schema: Value =
        serde_json::from_str(&interop_input("openlineage-2-0-2.schema.json")).expect("schema");
    let facets: Value = serde_json::from_str(NORN_FACETS).expect("facet schema");
    let facet_schema = json!({"$schema": "https://json-schema.org/draft/2020-12/schema", "$ref": "#/$defs/NornCommitRunFacet", "$defs": facets["$defs"].clone()});
    Hegel::new(|tc| {
        let (scope, chain) = (ExportScope::new(&cell(&tc)).expect("scope"), chain(&tc));
        let events = export_openlineage_run_events(&scope, &chain).expect("ol");
        let kinds = chain.nodes.iter().map(|n| &n.kind);
        let commits = kinds.filter(|k| **k == LineageNodeKind::Commit).count();
        assert_eq!(events.len(), commits);
        for event in events.iter().map(json_of) {
            assert_eq!(errors(&schema, &event), Vec::<String>::new(), "{event:#}");
            let facet = &event["run"]["facets"]["nornCommit"];
            assert_eq!(errors(&facet_schema, facet), Vec::<String>::new());
        }
    })
    .settings(Settings::new().test_cases(24))
    .run();
}
#[test]
fn interop_exports_scope_rejects_empty_whitespace_and_control_ids() {
    use norn_projections::InteropError as IE;
    Hegel::new(|tc| {
        let id: String = tc.draw(gs::text().max_size(6));
        let expected = if id.is_empty() {
            Some(IE::EmptyCellId)
        } else if id.contains(char::is_whitespace) {
            Some(IE::WhitespaceCellId)
        } else if id.contains(char::is_control) {
            Some(IE::ControlCharacterInCellId)
        } else {
            None
        };
        assert_eq!(ExportScope::new(&id).err(), expected);
        assert_eq!(ExportScope::new(&id), ExportScope::new(&id));
    })
    .run();
}
#[test]
fn interop_exports_scope_hashing_is_delimiter_safe_and_preserves_exact_unicode() {
    Hegel::new(|tc| {
        let key = || tc.draw(gs::text().alphabet(CELL).max_size(4));
        let (tenant, stable, flag) = (cell(&tc), key(), || tc.draw(gs::booleans()));
        let other_tenant = vec![cell(&tc), tenant.clone()].swap_remove(usize::from(flag()));
        let other_stable = vec![key(), stable.clone()].swap_remove(usize::from(flag()));
        let scope = |t: &str| ExportScope::new(t).expect("scope");
        let id = |t: &str, k: &str| scope(t).resource_id(k).expect("id");
        let equal = tenant == other_tenant && stable == other_stable;
        assert_eq!(
            id(&tenant, &stable) == id(&other_tenant, &other_stable),
            equal
        );
    })
    .run();
}
fn prov_schema() -> Value {
    let mut schema: Value =
        serde_json::from_str(&interop_input("prov-jsonld.schema.json")).expect("s");
    let defs = schema["definitions"].as_object_mut().expect("defs");
    for def in defs.values_mut() {
        let frag = |v: &Value| v.as_str().is_some_and(|id| id.starts_with('#'));
        if let Some(m) = def.as_object_mut()
            && m.get("$id").is_some_and(frag)
        {
            m.remove("$id");
        }
    }
    schema
}
#[test]
fn interop_exports_prov_document_validates() {
    let schema = prov_schema();
    let ctx_s = interop_input("prov-jsonld.context.jsonld");
    let ctx_v: Value = serde_json::from_str(&ctx_s).expect("ctx");
    let terms = ctx_v["@context"].as_object().expect("terms");
    Hegel::new(|tc| {
        let (scope, ch) = (ExportScope::new(&cell(&tc)).expect("scope"), chain(&tc));
        let doc = json_of(&export_prov_document(&scope, &ch).expect("prov"));
        assert!(errors(&schema, &doc).is_empty(), "{doc:#}");
        let graph = doc["@graph"].as_array().expect("graph");
        assert_eq!(graph.len(), ch.nodes.len().saturating_add(ch.edges.len()));
        let ctx = &doc["@context"];
        let url = "https://openprovenance.org/prov-jsonld/context.jsonld";
        assert_eq!(
            (&ctx[0], &ctx[1]),
            (&json!(url), &json!({"norn": "urn:norn:"}))
        );
        let cell_v = ctx[2]["cell"].as_str().expect("cell");
        assert!(cell_v.starts_with("urn:norn:cell:"));
        let ok_id = |i: &Value| {
            i.get("@id")
                .is_none_or(|v| v.as_str().is_some_and(|s| s.starts_with("cell:")))
        };
        assert!(graph.iter().all(ok_id));
        for stmt in graph {
            let obj = stmt.as_object().expect("stmt");
            let kind = obj["@type"].as_str().expect("@type");
            let scoped = terms
                .get(kind)
                .expect(kind)
                .get("@context")
                .and_then(Value::as_object);
            for name in obj.keys() {
                let ok =
                    name.starts_with('@') || name.starts_with("norn:") || terms.contains_key(name);
                assert!(
                    ok || scoped.is_some_and(|s| s.contains_key(name)),
                    "{kind}.{name}"
                );
            }
        }
    })
    .settings(Settings::new().test_cases(24))
    .run();
}
#[test]
fn interop_exports_all_four_formats_are_unique_per_cell() {
    let (inp, defs) = (input(), artifact_set());
    let ptrs = [
        "/run/runId",
        "/run/facets/nornCommit/commit",
        "/job/namespace",
        "/inputs/0/namespace",
        "/@id",
        "/@graph/0/@id",
        "/dcat:dataset/0/@id",
    ];
    Hegel::new(|tc| {
        let (a, b, ch) = (cell(&tc), cell(&tc), chain(&tc));
        let export = |id: &str| -> Vec<Value> {
            let scope = ExportScope::new(id).expect("scope");
            let mut out = export_openlineage_run_events(&scope, &ch).expect("ol");
            out.push(export_prov_document(&scope, &ch).expect("prov"));
            out.push(norn_projections::dcat_catalog(&scope, &inp.objects).expect("dcat"));
            out.push(norn_projections::skos_concept_scheme(&scope, &defs).expect("skos"));
            out.iter().map(json_of).collect()
        };
        let (first, second) = (export(&a), export(&b));
        assert_eq!((&first, first == second), (&export(&a), a == b));
        for (x, y) in first.iter().zip(&second) {
            for p in &ptrs {
                match (x.pointer(p), y.pointer(p)) {
                    (Some(u), Some(v)) => assert_eq!(u == v, a == b, "{p}"),
                    (u, v) => assert!(u.is_none() && v.is_none(), "{p}"),
                }
            }
        }
    })
    .settings(Settings::new().test_cases(48))
    .run();
}
fn interop_input(name: &str) -> String {
    let env = std::env::var_os("NORN_UPSTREAM_FIXTURE_DIR").expect("env");
    let dir = std::path::PathBuf::from(env).canonicalize().expect("dir");
    let inp = dir.join(name).canonicalize().expect("file");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(
        !inp.starts_with(root.canonicalize().expect("r")),
        "external"
    );
    let bytes = std::fs::read(inp).expect("read");
    let raw = include_str!("../../../scripts/importers/erpnext-runtime.lock.json");
    let lock: Value = serde_json::from_str(raw).expect("lock");
    let hex = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(hex, lock["interop"][name]["sha256"]);
    String::from_utf8(bytes).expect("utf8")
}
fn artifact_set() -> Vec<norn_ir::ObjectTypeDef> {
    let mut defs: Vec<norn_ir::ObjectTypeDef> = serde_json::from_str(TECHNICAL).expect("tech");
    defs.extend(serde_json::from_str::<Vec<norn_ir::ObjectTypeDef>>(BUSINESS).expect("biz"));
    defs
}
