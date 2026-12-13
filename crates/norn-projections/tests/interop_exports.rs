#![allow(clippy::expect_used, clippy::panic, reason = "tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "tests")]
#![allow(clippy::pedantic, reason = "tests")]
#![deny(clippy::match_wildcard_for_single_variants, clippy::format_collect)]
#![deny(clippy::format_push_string, clippy::inefficient_to_string)]
#![deny(clippy::large_futures)]
#![deny(clippy::large_types_passed_by_value, clippy::needless_pass_by_value)]

use super::lineage::input;
use norn_ir::{LineageInput, ObjectTypeName};
use norn_projections::{
    CausalChain, ExportScope, explain_latest,
    openlineage_run_events as export_openlineage_run_events, prov_document as export_prov_document,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const NORN_FACETS: &str = include_str!("../schemas/openlineage-norn-facets.json");
const TECHNICAL: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/technical-view.object-types.json");
const BUSINESS: &str =
    include_str!("../../../fixtures/ir/entity-v2/technical-view/business.object-types.json");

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
    crate::check_property(&events, |event| {
        assert_eq!(errors(&schema, event), Vec::<String>::new(), "{event:#}");
        let facet = &event["run"]["facets"]["nornCommit"];
        assert_eq!(errors(&facet_schema, facet), Vec::<String>::new());
    });
}
#[test]
fn interop_exports_scope_rejects_empty_whitespace_and_control_ids() {
    use norn_projections::InteropError as IE;
    crate::check_property(
        (0..=u8::MAX)
            .map(|c| format!("tenant{}cell", char::from(c)))
            .chain([String::new()]),
        |id| {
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
        },
    );
}
#[test]
fn interop_exports_scope_hashing_is_delimiter_safe_and_preserves_exact_unicode() {
    let mut seen = std::collections::BTreeSet::new();
    crate::check_property(
        ["tenant/a", "tenant/a:b", "café", "cafe\u{301}"],
        |tenant| {
            let scope = ExportScope::new(tenant).expect("scope");
            for key in ["b:c", "c", "commit:main/3"] {
                assert!(seen.insert(scope.resource_id(key).expect("id")));
            }
        },
    );
}
fn prov_schema() -> Value {
    let mut schema: Value =
        serde_json::from_str(&interop_input("prov-jsonld.schema.json")).expect("schema");
    let defs = schema["definitions"].as_object_mut().expect("defs");
    for def in defs.values_mut() {
        let is_frag = |v: &Value| v.as_str().is_some_and(|id| id.starts_with('#'));
        if let Some(m) = def.as_object_mut()
            && m.get("$id").is_some_and(is_frag)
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
    let errs = errors(&prov_schema(), &doc);
    assert!(errs.is_empty(), "{errs:?}\n{doc:#}");
    let graph = doc["@graph"].as_array().expect("graph");
    assert_eq!(graph.len(), ch.nodes.len() + ch.edges.len());
    let ctx = &doc["@context"];
    let url = "https://openprovenance.org/prov-jsonld/context.jsonld";
    assert_eq!(ctx[0], url);
    assert_eq!(ctx[1], json!({"norn": "urn:norn:"}));
    let cell = ctx[2]["cell"].as_str().expect("cell");
    assert!(cell.starts_with("urn:norn:cell:"));
    let cell_id = |i: &Value| {
        i.get("@id").is_none() || i["@id"].as_str().is_some_and(|id| id.starts_with("cell:"))
    };
    assert!(graph.iter().all(cell_id));
    let context: Value =
        serde_json::from_str(&interop_input("prov-jsonld.context.jsonld")).expect("ctx");
    let terms = context["@context"].as_object().expect("terms");
    crate::check_property(graph, |stmt| {
        let obj = stmt.as_object().expect("stmt");
        let kind = obj["@type"].as_str().expect("@type");
        let entry = terms.get(kind).unwrap_or_else(|| panic!("{kind}"));
        let scoped = entry.get("@context").and_then(Value::as_object);
        for name in obj.keys() {
            assert!(
                name.starts_with('@')
                    || name.starts_with("norn:")
                    || terms.contains_key(name)
                    || scoped.is_some_and(|s| s.contains_key(name)),
                "{kind}.{name}"
            );
        }
    });
}
#[test]
fn interop_exports_all_four_formats_are_unique_per_cell() {
    let (inp, defs) = (input(), artifact_set());
    let ch = chain(&inp);
    let a = ExportScope::new("tenant/a").expect("a");
    let b = ExportScope::new("tenant/a:b").expect("b");
    let ol = |s: &ExportScope| -> Vec<Value> {
        let evs = export_openlineage_run_events(s, &ch).expect("ol");
        evs.iter().map(json_of).collect()
    };
    let (e1, e2) = (ol(&a), ol(&b));
    assert_eq!(e1, ol(&a));
    assert_ne!(e1[0], e2[0]);
    assert_ne!(e1[0]["run"]["runId"], e2[0]["run"]["runId"]);
    let p = "/run/facets/nornCommit/commit";
    assert_ne!(e1[0].pointer(p), e2[0].pointer(p));
    assert_ne!(e1[0]["job"]["namespace"], e2[0]["job"]["namespace"]);
    assert_ne!(datasets(&e1[1], "inputs"), datasets(&e2[1], "inputs"));
    let export = |scope: &ExportScope| {
        [
            json_of(&export_prov_document(scope, &ch).expect("prov")),
            json_of(&norn_projections::dcat_catalog(scope, &inp.objects).expect("dcat")),
            json_of(&norn_projections::skos_concept_scheme(scope, &defs).expect("skos")),
        ]
    };
    let first = export(&a);
    assert_eq!(first, export(&a));
    crate::check_property(
        first.iter().zip(export(&b)).zip([
            &["/@graph/0/@id"][..],
            &["/@id", "/dcat:dataset/0/@id"],
            &["/@graph/0/@id"],
        ]),
        |((a, b), pointers)| {
            for pointer in pointers {
                let id = a.pointer(pointer).expect(pointer);
                assert_ne!(id, b.pointer(pointer).expect(pointer), "{pointer}");
            }
        },
    );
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
