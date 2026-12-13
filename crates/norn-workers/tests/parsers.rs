use lopdf::{Document, Object, Stream, dictionary};
use norn_testkit::hegel::generators as gs;
use norn_workers::{
    EvidenceProvenance, LossKind,
    media::{
        archive::{self, ArchiveFormat, Member},
        pdf as pdf_transform,
    },
    parsers::{
        email, html,
        office::{self, Block, OfficeFormat},
        pdf,
        table::{self, Delimiter},
        text::TextEncoding,
    },
};
use serde_json::json;

#[test]
#[rustfmt::skip]
fn delimited_loss() {
    assert_hegel(16, |tc| {
        let n = tc.draw(gs::integers::<u16>().min_value(1).max_value(9998));
    let source = format!("name;amount;note\nمورد;١٢٣;   \nreturn{n};۴\n");
    let input = source.as_bytes();
    let result = table::csv(input, TextEncoding::Detect, Delimiter::Detect).expect("CSV");
    assert_eq!(
        json!(result.value.rows),
        json!([
            ["name", "amount", "note"],
            ["مورد", "123", null],
            [format!("return{n}"), "4"]
        ])
    );
    assert_eq!(result.source, EvidenceProvenance::of(input));
    assert_eq!(
        result.losses.first().map(|loss| loss.kind),
        Some(LossKind::RaggedRow)
    );
    });
}

#[test]
#[rustfmt::skip]
fn html_filters_executable_and_hidden_elements() {
    assert_hegel(16, |tc| {
        let secret = tc.draw(gs::from_regex("[a-z]{1,48}"));
    let source = format!("<h1>Title</h1><p>Hello <em>world</em> <a href='javascript:x'>link</a></p><script>{secret}</script><span hidden>{secret}</span>");
    let parsed = html::parse(source.as_bytes(), TextEncoding::Utf8).expect("HTML");
    assert_eq!(parsed.value, "# Title\n\nHello *world* link");
    let pre = html::parse(b"<pre>one\ntwo</pre>", TextEncoding::Utf8).expect("leading code");
    assert_eq!(pre.value, "    one\n    two");
    assert!(
        parsed
            .losses
            .iter()
            .any(|loss| loss.kind == LossKind::UnsupportedContent)
    );
    });
}

#[test]
#[rustfmt::skip]
fn mime_attachment_hashes_decoded_bytes() {
    assert_hegel(16, |tc| {
        let payload = tc.draw(gs::vecs(gs::integers::<u8>()).min_size(1).max_size(47));
    use base64::Engine as _;
    let raw = concat!(
        "From: alice@example.test\r\nSubject: Evidence\r\nMIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=example\r\n\r\n--example\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n\r\nMessage text\r\n--example\r\n",
        "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=data.bin\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nYWJj\r\n--example--\r\n",
    );
    let raw = raw.replace("YWJj", &base64::engine::general_purpose::STANDARD.encode(&payload));
    let parsed = email::eml(raw.as_bytes()).expect("MIME");
    assert_eq!(parsed.value.paragraphs, ["Message text"]);
    let attachment = parsed.value.attachments.first().expect("attachment");
    assert_eq!(attachment.name, "data.bin");
    assert_eq!(attachment.evidence, EvidenceProvenance::of(&payload));
    });
}

#[test]
#[rustfmt::skip]
fn office_extracts_ordered_blocks_and_attachment_evidence() {
    assert_hegel(16, |tc| {
        let bytes = tc.draw(gs::vecs(gs::integers::<u8>()).min_size(1).max_size(127));
    let members = [
        Member { name: "word/document.xml".into(), bytes: br#"<w:document xmlns:w="urn:word"><w:body><w:p><w:r><w:t>Opening &amp; closing</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Text</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#.to_vec() },
        Member { name: "word/media/image.png".into(), bytes: bytes.clone() },
    ];
    let zipped = archive::pack(&members, ArchiveFormat::Zip).expect("OOXML package");
    let result = office::parse(&zipped.bytes, OfficeFormat::Docx).expect("DOCX");
    let section = result.value.sections.first().expect("document part");
    assert_eq!(
        section.blocks,
        [
            Block::Paragraph("Opening & closing".to_owned()),
            Block::Table(vec![vec!["Text".to_owned()]])
        ]
    );
    assert_eq!(
        result.value.attachments.first().expect("media").evidence,
        EvidenceProvenance::of(&bytes)
    );
    });
}

#[test]
#[rustfmt::skip]
fn pdf_routes_text_and_visual_pages_and_preserves_selection_order() {
    assert_hegel(16, |tc| {
        let order = tc.draw(gs::vecs(gs::integers::<u32>().min_value(1).max_value(2)).min_size(1).max_size(6));
    let bytes = fixture_pdf(false);
    let parsed = pdf::parse(&bytes).expect("PDF");
    let [first, second] = parsed.value.as_slice() else {
        unreachable!("fixture has two pages")
    };
    assert!(first.text.contains("First page"));
    assert!(!first.needs_vision_ocr);
    assert!(second.needs_vision_ocr);
    assert!(
        parsed
            .losses
            .iter()
            .any(|loss| loss.location == "page 2" && loss.kind == LossKind::VisionRequired)
    );
    assert!(pdf_transform::select(&fixture_pdf(true), &[1]).is_err());
    let selected = pdf_transform::select(&bytes, &order).expect("selected pages");
    let reordered = pdf::parse(&selected.bytes).expect("selected PDF");
    assert_eq!(reordered.value.len(),order.len());
    for (page,id) in reordered.value.iter().zip(&order) {
        let original = if *id==1 {first} else {second};
        assert_eq!((&page.text,page.needs_vision_ocr),(&original.text,original.needs_vision_ocr));
    }
    let joined =
        pdf_transform::merge(&[bytes.as_slice(), selected.bytes.as_slice()]).expect("joined PDF");
    assert_eq!(
        pdf::parse(&joined.bytes).expect("joined pages").value.len(),
        order.len().saturating_add(2)
    );
    });
}

#[test]
#[rustfmt::skip]
fn openapi_retains_unmodeled_constraints() {
    assert_hegel(16, |tc| {
        let name = tc.draw(gs::from_regex("[A-Z][a-z]{1,20}"));
    use norn_workers::parsers::schema::{self, SchemaFormat};
    let spec = br"openapi: 3.1.0
info: { title: Example, version: '1' }
paths: {}
components: { schemas: { Input: { not: { type: 'null' } } } }
";
    let parsed = schema::parse(&String::from_utf8_lossy(spec).replace("Input",&name).into_bytes(), SchemaFormat::OpenApiYaml).expect("OpenAPI");
    let definition = parsed.value.definitions.first().expect("definition");
    assert_eq!(
        definition
            .shape
            .pointer(&format!("/components/schemas/{name}/not/type")),
        Some(&json!("null"))
    );
    });
}

#[test]
#[rustfmt::skip]
fn spreadsheet_rejects_sparse_coordinates_before_expansion() {
    assert_hegel(16, |tc| {
        let row = tc.draw(gs::integers::<u32>().min_value(6102).max_value(99_999));
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.write_string(0, 0, "start").expect("first cell");
    sheet
        .write_string(row, 16383, "end")
        .expect("distant cell");
    let bytes = workbook.save_to_buffer().expect("sparse XLSX");
    assert!(matches!(
        table::spreadsheet(&bytes),
        Err(norn_workers::WorkerError::Limit("table cells"))
    ));
    });
}
#[expect(clippy::expect_used, reason = "PDF fixture serialization must succeed")]
fn fixture_pdf(layered: bool) -> Vec<u8> {
    let mut document = Document::with_version("1.7");
    let pages = document.new_object_id();
    let font = document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1",
    "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
    let image = document.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image",
        "Width" => 600, "Height" => 600, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8 },
        vec![0; 1_080_000],
    ));
    let mut kids = Vec::new();
    for content in [
        b"BT /F1 12 Tf 10 70 Td (First page) Tj ET".as_slice(),
        b"q 50 0 0 50 0 0 cm /Im0 Do Q BT /F1 12 Tf (2) Tj ET",
    ] {
        let contents = document.add_object(Stream::new(dictionary! {}, content.to_vec()));
        let page = document.add_object(
            dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => contents },
        );
        kids.push(Object::Reference(page));
    }
    document.objects.insert(pages, dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font }, "XObject" => dictionary! { "Im0" => image } },
    }.into());
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => pages };
    if layered {
        catalog.set("OCProperties", dictionary! {});
    }
    let root = document.add_object(catalog);
    document.trailer.set("Root", root);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("PDF fixture");
    bytes
}

fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};
    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled);
    Hegel::new(property)
        .settings(settings.suppress_health_check([HealthCheck::TooSlow]))
        .run();
}
