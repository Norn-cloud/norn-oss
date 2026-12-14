#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration tests"
)]

use hegel::generators as gs;
use norn_formats::{
    SchemaImporter,
    xsd::{XsdFile, XsdReader},
};

use super::support::{self, flip_hex_byte, xsd_config};

const DOC: &[u8] = br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:test:doc" targetNamespace="urn:test:doc" elementFormDefault="qualified">
  <xs:complexType name="DocumentType"><xs:sequence><xs:element name="ID" type="xs:string"/><xs:element name="IssueDate" type="xs:date"/><xs:element name="Line" type="t:LineType" maxOccurs="unbounded"/></xs:sequence></xs:complexType>
  <xs:complexType name="LineType"><xs:sequence><xs:element name="ID" type="xs:string"/><xs:element name="Amount" type="xs:decimal"/></xs:sequence></xs:complexType>
</xs:schema>"#;

fn profile(bytes: &[u8]) -> [XsdFile<'_>; 1] {
    [XsdFile {
        path: "https://example.test/synthetic-document/1.0/profile.xsd",
        bytes,
    }]
}

#[hegel::test(crate::hegel_cases(256))]
fn xsd_unadmitted_bytes_fail_closed_with_complete_inventory(tc: hegel::TestCase) {
    let index = tc.draw(gs::integers::<usize>().max_value(63));
    let files = [XsdFile {
        path: "https://example.test/synthetic-document/1.0/doc.xsd",
        bytes: DOC,
    }];
    let mut cfg = xsd_config(&files, "2026-10-21T00:00:00Z");
    flip_hex_byte(&mut cfg.admission.files.as_mut().unwrap()[0].sha256, index);
    let result = XsdReader.import(&files, &cfg);
    assert!(result.source_schema.is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "format.xsd.invalid" && d.message.starts_with("unadmitted bytes"))
    );
    let inventory = XsdReader.inventory(&files, &cfg);
    assert_eq!(inventory.len(), 1);
    assert_eq!(result.loss_report.entries.len(), 1);
    assert!(result.loss_report.validate_inventory(&inventory).is_empty());
}

#[hegel::test(crate::hegel_cases(6))]
fn xsd_particles_facets_and_nil_are_preserved_without_float_rounding(tc: hegel::TestCase) {
    let generated = tc.draw(gs::from_regex("9[0-9]{15}[.][0-9]{18}"));
    let xml = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:test" targetNamespace="urn:test" elementFormDefault="qualified">
          <xs:simpleType name="Exact"><xs:restriction base="xs:decimal"><xs:fractionDigits value="18"/><xs:minInclusive value="{generated}"/></xs:restriction></xs:simpleType>
          <xs:complexType name="Record"><xs:sequence><xs:element name="label" type="xs:string"/><xs:element name="flag" type="xs:boolean" minOccurs="0" nillable="true"/><xs:choice minOccurs="0" maxOccurs="unbounded"><xs:element name="a" type="t:Exact"/><xs:element name="b" type="xs:string"/></xs:choice></xs:sequence></xs:complexType>
        </xs:schema>"#
    );
    let files = profile(xml.as_bytes());
    let result = support::check_conformance(
        &XsdReader,
        &files,
        &xsd_config(&files, "2026-10-21T00:00:00Z"),
        "profile",
    );
    let ext = serde_json::to_value(
        result
            .source_schema
            .as_ref()
            .unwrap()
            .extensions
            .as_ref()
            .unwrap(),
    )
    .unwrap();
    let prof = &ext["norn.formats.xsd/0.1.0"]["profile"];
    assert!(
        prof["facets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["lexicalValue"] == generated.as_str())
    );
    assert!(
        prof["particles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["kind"] == "choice" && p["maxOccurs"]["kind"] == "unbounded")
    );
    assert!(
        prof["particles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "flag" && p["minOccurs"] == "0" && p["nillable"] == true)
    );
    let artifact = serde_json::to_value(&result.layers[0].artifacts[0]).unwrap();
    let props = &artifact["payload"]["objectType"]["properties"];
    for (idx, expected) in [(0, "text"), (1, "boolean"), (3, "json-ext")] {
        assert_eq!(props[idx]["type"]["kind"], expected);
    }
}

#[hegel::test(crate::hegel_cases(256))]
fn particle_and_attribute_spaces_are_distinct(tc: hegel::TestCase) {
    let zeros = tc.draw(gs::from_regex("0{0,6}"));
    let nil = tc.draw(gs::booleans());
    let xml = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:tns="urn:t" targetNamespace="urn:t" elementFormDefault="qualified">
        <xs:element name="shared" type="xs:string" nillable="{nil}"/>
        <xs:attribute name="shared" type="xs:boolean"/>
        <xs:complexType name="R">
            <xs:sequence>
                <xs:element name="none" type="xs:string" minOccurs="0" maxOccurs="0"/>
                <xs:element ref="tns:shared" minOccurs="1" maxOccurs=" {zeros}1 "/>
            </xs:sequence>
            <xs:attribute ref="tns:shared" use="required"/>
        </xs:complexType>
    </xs:schema>"#
    );
    let files = profile(xml.as_bytes());
    let result = XsdReader.import(&files, &xsd_config(&files, "2026-10-21T00:00:00Z"));
    assert!(result.diagnostics.is_empty());
    let schema = result.source_schema.unwrap();
    assert!(norn_formats::xsd::repeating_fields(&schema).is_empty());
    for (suffix, expected_required) in [("}string", !nil), ("}boolean", true)] {
        let field = schema
            .fields
            .iter()
            .find(|f| f.name.contains("{urn:t}shared@") && f.native_type.ends_with(suffix))
            .unwrap();
        assert_eq!(field.required, Some(expected_required));
    }
}
