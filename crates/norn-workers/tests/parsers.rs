use hegel::generators as gs;
use lopdf::{Document, Object, Stream, dictionary};
use norn_workers::media::archive::{self, ArchiveFormat, Member};
use norn_workers::media::pdf as pdf_tx;
use norn_workers::parsers::office::{self, Block, OfficeFormat};
use norn_workers::parsers::schema::{self, SchemaFormat as SF};
use norn_workers::parsers::table::{self, Delimiter};
use norn_workers::parsers::{email, html, pdf, text::TextEncoding as TE};
use norn_workers::{EvidenceProvenance as EP, LossKind as L};
use serde_json::json;

#[hegel::test(super::hegel_cases(16))]
fn delimited_loss(tc: hegel::TestCase) {
    let n = tc.draw(super::ints::<u16>(1, 9998));
    let src = format!("name;amount;note\nمورد;١٢٣;   \nreturn{n};۴\n");
    let raw = src.as_bytes();
    let res = table::csv(raw, TE::Detect, Delimiter::Detect).expect("CSV");
    let want = json!([
        ["name", "amount", "note"],
        ["مورد", "123", null],
        [format!("return{n}"), "4"]
    ]);
    assert_eq!(json!(res.value.rows), want);
    assert_eq!(res.source, EP::of(raw));
    assert_eq!(res.losses.first().map(|l| l.kind), Some(L::RaggedRow));
}

#[hegel::test(super::hegel_cases(16))]
fn html_keeps_visible_blocks_and_drops_executable_and_hidden_ones(tc: hegel::TestCase) {
    let block = hegel::tuples!(super::ints::<u8>(0, 8), gs::from_regex("[a-z]{1,12}"));
    let blocks = tc.draw(gs::vecs(block).min_size(1).max_size(6));
    let (mut src, mut vis) = (String::from("<body>"), Vec::new());
    for (kind, w) in &blocks {
        let (tag, kept) = match *kind {
            0 => (format!("<p>{w}</p>"), Some(w.clone())),
            1 => (format!("<p><em>{w}</em></p>"), Some(format!("*{w}*"))),
            2 => (
                format!("<p><a href='javascript:{w}'>{w}</a></p>"),
                Some(w.clone()),
            ),
            3 => (
                format!("<pre>{w}\n{w}</pre>"),
                Some(format!("    {w}\n    {w}")),
            ),
            4 => (format!("<script>{w}</script>"), None),
            5 => (format!("<style>{w}</style>"), None),
            6 => (format!("<template>{w}</template>"), None),
            7 => (format!("<iframe>{w}</iframe>"), None),
            _ => (format!("<div hidden><p>{w}</p></div>"), None),
        };
        src.push_str(&tag);
        vis.extend(kept);
    }
    let parsed = html::parse(src.as_bytes(), TE::Utf8).expect("HTML");
    assert_eq!(parsed.value, vis.join("\n\n"));
    let omitted = blocks.iter().any(|(k, _)| *k >= 4);
    assert!(
        parsed
            .losses
            .iter()
            .any(|l| l.kind == L::UnsupportedContent)
            || !omitted
    );
}

#[hegel::test(super::hegel_cases(16))]
fn mime_attachment_hashes_decoded_bytes(tc: hegel::TestCase) {
    use base64::Engine as _;
    let payload = tc.draw(gs::binary().min_size(1).max_size(47));
    let b64 = base64::engine::general_purpose::STANDARD.encode(&payload);
    let raw = format!(
        "From: alice@example.test\r\nSubject: Evidence\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=ex\r\n\r\n--ex\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\nMessage text\r\n--ex\r\n\
         Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=data.bin\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{b64}\r\n--ex--\r\n"
    );
    let parsed = email::eml(raw.as_bytes()).expect("MIME");
    assert_eq!(parsed.value.paragraphs, ["Message text"]);
    let att = parsed.value.attachments.first().expect("attachment");
    assert_eq!(
        (att.name.as_str(), &att.evidence),
        ("data.bin", &EP::of(&payload))
    );
}

#[hegel::test(super::hegel_cases(16))]
fn office_extracts_ordered_blocks_and_attachment_evidence(tc: hegel::TestCase) {
    let bytes = tc.draw(gs::binary().min_size(1).max_size(127));
    let xml = br#"<w:document xmlns:w="urn:word"><w:body><w:p><w:r><w:t>Opening &amp; closing</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Text</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#;
    let members = [
        Member {
            name: "word/document.xml".into(),
            bytes: xml.to_vec(),
        },
        Member {
            name: "word/media/image.png".into(),
            bytes: bytes.clone(),
        },
    ];
    let zip = archive::pack(&members, ArchiveFormat::Zip).expect("OOXML");
    let res = office::parse(&zip.bytes, OfficeFormat::Docx)
        .expect("DOCX")
        .value;
    let want = [
        Block::Paragraph("Opening & closing".to_owned()),
        Block::Table(vec![vec!["Text".to_owned()]]),
    ];
    assert_eq!(res.sections.first().expect("doc").blocks, want);
    assert_eq!(
        res.attachments.first().expect("media").evidence,
        EP::of(&bytes)
    );
}

#[hegel::test(super::hegel_cases(16))]
fn pdf_routes_text_and_visual_pages_and_preserves_selection_order(tc: hegel::TestCase) {
    let order = tc.draw(gs::vecs(super::ints::<u32>(1, 2)).min_size(1).max_size(6));
    let bytes = fixture_pdf(false);
    let parsed = pdf::parse(&bytes).expect("PDF");
    let [p1, p2] = parsed.value.as_slice() else {
        unreachable!("two pages")
    };
    assert!(p1.text.contains("First page") && !p1.needs_vision_ocr && p2.needs_vision_ocr);
    assert!(
        parsed
            .losses
            .iter()
            .any(|l| (l.location.as_str(), l.kind) == ("page 2", L::VisionRequired))
    );
    assert!(pdf_tx::select(&fixture_pdf(true), &[1]).is_err());
    let sel = pdf_tx::select(&bytes, &order).expect("select");
    let out = pdf::parse(&sel.bytes).expect("reordered").value;
    assert_eq!(out.len(), order.len());
    for (page, id) in out.iter().zip(&order) {
        let orig = if *id == 1 { p1 } else { p2 };
        assert_eq!(
            (&page.text, page.needs_vision_ocr),
            (&orig.text, orig.needs_vision_ocr)
        );
    }
    let merged = pdf_tx::merge(&[bytes.as_slice(), sel.bytes.as_slice()]).expect("merge");
    let count = pdf::parse(&merged.bytes).expect("merged").value.len();
    assert_eq!(count, order.len().saturating_add(2));
}

#[hegel::test(super::hegel_cases(16))]
fn openapi_documents_keep_every_constraint_in_both_encodings(tc: hegel::TestCase) {
    let bounds = tc.draw(gs::vecs(gs::integers::<i64>()).max_size(4));
    let mut schemas = serde_json::Map::new();
    for (i, b) in bounds.iter().enumerate() {
        let s = json!({"type": "integer", "minimum": b, "not": {"type": "null"}});
        schemas.insert(format!("S{i}"), s);
    }
    let doc = json!({"openapi": "3.1.0", "info": {"title": "Example", "version": "1"}, "paths": {}, "components": {"schemas": schemas}});
    let text = doc.to_string();
    for fmt in [SF::OpenApiJson, SF::OpenApiYaml] {
        let parsed = schema::parse(text.as_bytes(), fmt).expect("OpenAPI");
        assert_eq!(parsed.value.definitions.first().expect("def").shape, doc);
    }
}

#[hegel::test(super::hegel_cases(16))]
fn spreadsheet_rejects_sparse_coordinates_before_expansion(tc: hegel::TestCase) {
    let row = tc.draw(super::ints::<u32>(6102, 99_999));
    let mut wb = rust_xlsxwriter::Workbook::new();
    let sheet = wb.add_worksheet();
    sheet.write_string(0, 0, "start").expect("first");
    sheet.write_string(row, 16383, "end").expect("distant");
    let bytes = wb.save_to_buffer().expect("XLSX");
    let res = table::spreadsheet(&bytes);
    assert!(matches!(
        res,
        Err(norn_workers::WorkerError::Limit("table cells"))
    ));
}

#[expect(clippy::expect_used, reason = "PDF fixture serialization must succeed")]
fn fixture_pdf(layered: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let font = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
    let img = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8 },
        vec![0; 1_080_000],
    ));
    let streams = [
        b"BT /F1 12 Tf 10 70 Td (First page) Tj ET".as_slice(),
        b"q 50 0 0 50 0 0 cm /Im0 Do Q BT /F1 12 Tf (2) Tj ET",
    ];
    let kids: Vec<_> =
        streams
            .into_iter()
            .map(|s| {
                let c = doc.add_object(Stream::new(dictionary! {}, s.to_vec()));
                Object::Reference(doc.add_object(
                    dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c },
                ))
            })
            .collect();
    doc.objects.insert(pages, dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font }, "XObject" => dictionary! { "Im0" => img } },
    }.into());
    let mut cat = dictionary! { "Type" => "Catalog", "Pages" => pages };
    if layered {
        cat.set("OCProperties", dictionary! {});
    }
    let root = doc.add_object(cat);
    doc.trailer.set("Root", root);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).expect("PDF");
    bytes
}
