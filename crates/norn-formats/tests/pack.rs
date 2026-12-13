#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    missing_docs,
    reason = "integration tests"
)]
//! A pack's hand-written source contract may claim no more than the pinned
//! originals: each field must exist upstream with the reader's candidate type,
//! and may be required only where upstream requires it.

use norn_formats::SchemaImporter;
use norn_formats::pack::{Flatten, ProjectionSpec, check_contract, project};
use norn_formats::xsd::{XsdConfig, XsdFile, XsdReader, repeating_fields};
use norn_ir::OntologySource;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

const PATH: &str = "https://example.test/synthetic-invoice/1.0/invoice-shaped.xsd";
const XSD: &[u8] = include_bytes!("fixtures/synthetic/invoice-shaped.xsd");
const DOC: &str = "{urn:test:invoice}InvoiceDocumentType";

fn schema() -> norn_ir::source_schema::SourceSchemaIr {
    let mut admission =
        serde_json::from_str::<OntologySource>(include_str!("fixtures/synthetic/source.json"))
            .unwrap();
    admission.files = Some(vec![norn_ir::OntologySourceFile {
        path: PATH.into(),
        sha256: norn_formats::contract::sha256_hex(XSD),
    }]);
    let config = XsdConfig {
        admission,
        observed_at: "2026-11-11T00:00:00Z".into(),
    };
    let files = [XsdFile {
        path: PATH,
        bytes: XSD,
    }];
    XsdReader.import(&files, &config).source_schema.unwrap()
}

fn flat(path: &[&str], name: &str) -> Flatten {
    Flatten {
        dataset: DOC.into(),
        path: path.iter().map(|s| (*s).to_owned()).collect(),
        name: name.into(),
    }
}

fn spec(flatten: Vec<Flatten>) -> ProjectionSpec {
    ProjectionSpec {
        contract: "unused".into(),
        select: vec![DOC.into(), "{urn:test:invoice}LineType".into()],
        flatten,
    }
}

fn projection() -> Value {
    let schema = schema();
    let spec = spec(vec![
        flat(&["Supplier", "Endpoint"], "supplier_endpoint"),
        flat(&["Totals", "Payable"], "payable"),
    ]);
    project(&schema, &spec, &repeating_fields(&schema)).unwrap()
}

/// A faithful contract: four of the document's fields, as a mapping reads them.
fn contract(projection: &Value) -> Value {
    let field = |name: &str, native: &str, kind: &str, required: bool| {
        json!({"dataset": "InvoiceDocumentType", "name": name, "nativeType": native,
               "typeCandidate": {"type": kind, "origin": "inferred"}, "required": required})
    };
    json!({
        "rawMetadata": projection["rawMetadata"],
        "datasets": [{"id": "InvoiceDocumentType", "nativeName": DOC, "kind": "document"}],
        "fields": [
            field("ID", "{urn:test:invoice}IdentifierType", "string", true),
            field("IssueDate", "{http://www.w3.org/2001/XMLSchema}date", "date", true),
            field("DueDate", "{http://www.w3.org/2001/XMLSchema}date", "date", false),
            field("payable", "{urn:test:invoice}AmountType", "json", true),
            field("supplier_endpoint", "{urn:test:invoice}IdentifierType", "string", false),
        ],
        "constraints": [{"id": "lines", "kind": "parent_child", "dataset": "LineType",
            "fields": [], "target": {"dataset": "InvoiceDocumentType", "fields": []},
            "collection": "Line", "origin": "declared"}],
    })
}

#[test]
#[rustfmt::skip]
fn contracts_cannot_invent_fields_or_flatten_repeated_rows() {
    crate::assert_hegel(256, |tc| {
        let field = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
        let name = tc.draw(gs::from_regex("added_[a-z]{1,16}"));
        let index = tc.draw(gs::integers::<usize>().min_value(0).max_value(1));
        let projection = projection();
        let mut doc = contract(&projection);
        assert_eq!(check_contract(&doc,&projection),Vec::<String>::new());
        doc["fields"][field]["name"] = json!(name);
        assert_ne!(check_contract(&doc,&projection),Vec::<String>::new());
        let schema = schema();
        let repeating = repeating_fields(&schema);
        let invalid = spec(vec![flat(&["Line","ID"],&name)]);
        assert!(project(&schema,&invalid,&repeating).unwrap_err().contains("step Line can occur more than once"));
        let mut duplicate = spec(vec![]);
        let selected = duplicate.select.get(index).unwrap().clone();
        duplicate.select.push(selected);
        assert!(project(&schema,&duplicate,&repeating).unwrap_err().contains("more than once"));
    });
}
