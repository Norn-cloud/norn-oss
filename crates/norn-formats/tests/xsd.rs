#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration tests"
)]
use super::support;
use norn_formats::{
    SchemaImporter,
    xsd::{XsdConfig, XsdFile, XsdReader},
};
use norn_ir::OntologySource;
/// A synthetic two-type document schema: a header type with a repeated
/// line, as business documents are shaped.
const DOC: &[u8] = br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:test:doc" targetNamespace="urn:test:doc" elementFormDefault="qualified">
  <xs:complexType name="DocumentType"><xs:sequence><xs:element name="ID" type="xs:string"/><xs:element name="IssueDate" type="xs:date"/><xs:element name="Line" type="t:LineType" maxOccurs="unbounded"/></xs:sequence></xs:complexType>
  <xs:complexType name="LineType"><xs:sequence><xs:element name="ID" type="xs:string"/><xs:element name="Amount" type="xs:decimal"/></xs:sequence></xs:complexType>
</xs:schema>"#;
fn config(files: &[XsdFile<'_>]) -> XsdConfig {
    let mut admission =
        serde_json::from_str::<OntologySource>(include_str!("fixtures/synthetic/source.json"))
            .unwrap();
    admission.files = Some(
        files
            .iter()
            .map(|file| norn_ir::OntologySourceFile {
                path: file.path.into(),
                sha256: norn_formats::contract::sha256_hex(file.bytes),
            })
            .collect(),
    );
    XsdConfig {
        admission,
        observed_at: "2026-10-21T00:00:00Z".into(),
    }
}
#[test]
fn xsd_document_conformance() {
    let files = [XsdFile {
        path: "https://example.test/synthetic-document/1.0/doc.xsd",
        bytes: DOC,
    }];
    let result = support::check_conformance(&XsdReader, &files, &config(&files), "document");
    let schema = result.source_schema.unwrap();
    assert_eq!(schema.datasets.len(), 2);
    assert!(schema.datasets[0].native_name.ends_with("}DocumentType"));
    assert!(schema.fields.iter().any(|f| f.name.contains("}Line@")));
    assert_eq!(result.loss_report.summary().unexplained, 0);
}

#[test]
fn xsd_unadmitted_bytes_fail_closed_with_complete_inventory() {
    let files = [XsdFile {
        path: "https://example.test/synthetic-document/1.0/doc.xsd",
        bytes: DOC,
    }];
    let mut c = config(&files);
    c.admission.files.as_mut().unwrap()[0].sha256 = "0".repeat(64);
    let result = XsdReader.import(&files, &c);
    assert!(result.source_schema.is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "format.xsd.invalid" && d.message.starts_with("unadmitted bytes"))
    );
    let inventory = XsdReader.inventory(&files, &c);
    assert_eq!(inventory.len(), 1);
    assert_eq!(result.loss_report.entries.len(), 1);
    assert_eq!(result.loss_report.validate_inventory(&inventory).len(), 0);
}
#[test]
fn xsd_particles_facets_and_nil_are_preserved_without_float_rounding() {
    let xml=br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:test" targetNamespace="urn:test" elementFormDefault="qualified">
      <xs:simpleType name="Exact"><xs:restriction base="xs:decimal"><xs:fractionDigits value="18"/><xs:minInclusive value="9007199254740993.123456789012345678"/></xs:restriction></xs:simpleType>
      <xs:complexType name="Record"><xs:sequence><xs:element name="label" type="xs:string"/><xs:element name="flag" type="xs:boolean" minOccurs="0" nillable="true"/><xs:choice minOccurs="0" maxOccurs="unbounded"><xs:element name="a" type="t:Exact"/><xs:element name="b" type="xs:string"/></xs:choice></xs:sequence></xs:complexType>
    </xs:schema>"#;
    let files = [XsdFile {
        path: "https://example.test/synthetic-document/1.0/profile.xsd",
        bytes: xml,
    }];
    let result = support::check_conformance(&XsdReader, &files, &config(&files), "profile");
    let schema = result.source_schema.as_ref().unwrap();
    let ext = serde_json::to_value(schema.extensions.as_ref().unwrap()).unwrap();
    let profile = &ext["norn.formats.xsd/0.1.0"]["profile"];
    assert!(
        profile["facets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["lexicalValue"] == "9007199254740993.123456789012345678")
    );
    assert!(
        profile["particles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["kind"] == "choice" && p["maxOccurs"]["kind"] == "unbounded")
    );
    assert!(
        profile["particles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "flag" && p["minOccurs"] == "0" && p["nillable"] == true)
    );
    let artifact = serde_json::to_value(&result.layers[0].artifacts[0]).unwrap();
    let props = artifact["payload"]["objectType"]["properties"]
        .as_array()
        .unwrap();
    assert_eq!(props[0]["type"]["kind"], "text");
    assert_eq!(props[1]["type"]["kind"], "boolean");
    assert_eq!(props[3]["type"]["kind"], "json-ext");
}
#[test]
fn xsd_external_references_are_evidence_and_never_fetched() {
    let xml=br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:import namespace="urn:elsewhere" schemaLocation="https://unreachable.invalid/schema.xsd"/><xs:complexType name="Local"/></xs:schema>"#;
    let files = [XsdFile {
        path: "https://example.test/synthetic-document/1.0/profile.xsd",
        bytes: xml,
    }];
    let result = support::check_conformance(&XsdReader, &files, &config(&files), "offline");
    assert!(
        result
            .loss_report
            .entries
            .iter()
            .any(|e| matches!(&e.disposition, norn_formats::Disposition::Deferred { .. }))
    );
}

#[test]
fn xsd_prohibited_particle_is_not_repeating_and_attribute_ref_uses_attribute_space() {
    let xml = br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:tns="urn:t" targetNamespace="urn:t" elementFormDefault="qualified">
        <xs:element name="shared" type="xs:string" nillable="true"/>
        <xs:attribute name="shared" type="xs:boolean"/>
        <xs:complexType name="R">
            <xs:sequence>
                <xs:element name="none" type="xs:string" minOccurs="0" maxOccurs="0"/>
                <xs:element ref="tns:shared" minOccurs="1" maxOccurs=" 01 "/>
            </xs:sequence>
            <xs:attribute ref="tns:shared" use="required"/>
        </xs:complexType>
    </xs:schema>"#;
    let files = [XsdFile {
        path: "https://example.test/synthetic-document/1.0/profile.xsd",
        bytes: xml,
    }];
    let result = XsdReader.import(&files, &config(&files));
    assert_eq!(result.diagnostics, [], "{:?}", result.diagnostics);
    let schema = result.source_schema.unwrap();
    let repeating = norn_formats::xsd::repeating_fields(&schema);
    assert!(
        repeating.is_empty(),
        "maxOccurs=0 and maxOccurs=' 01 ' must not be marked repeating: {repeating:?}"
    );
    let el_ref = schema
        .fields
        .iter()
        .find(|f| f.name.contains("{urn:t}shared@") && f.native_type.ends_with("}string"))
        .expect("element ref field");
    assert_eq!(
        el_ref.required,
        Some(false),
        "global nillable=true must apply to element ref"
    );
    let attr_ref = schema
        .fields
        .iter()
        .find(|f| f.name.contains("{urn:t}shared@") && f.native_type.ends_with("}boolean"))
        .expect("attribute ref must resolve against global attributes, not elements");
    assert_eq!(attr_ref.required, Some(true));
}
