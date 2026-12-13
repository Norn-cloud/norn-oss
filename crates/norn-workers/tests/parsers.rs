use hegel::generators as gs;
use lopdf::{Document, Object, Stream, dictionary};
use norn_workers::{
    EvidenceProvenance, LossKind as L,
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

#[hegel::test(crate::hegel_cases(16))]
fn delimited_loss(tc: hegel::TestCase) {
    let n = tc.draw(crate::ints::<u16>(1, 9998));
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
    let losses = result.losses;
    assert_eq!(losses.first().map(|l| l.kind), Some(L::RaggedRow));
}

#[hegel::test(crate::hegel_cases(16))]
fn html_keeps_visible_blocks_and_drops_executable_and_hidden_ones(tc: hegel::TestCase) {
    let block = hegel::tuples!(crate::ints::<u8>(0, 8), gs::from_regex("[a-z]{1,12}"));
    let blocks = tc.draw(gs::vecs(block).min_size(1).max_size(6));
    let mut source = String::from("<body>");
    let mut visible = Vec::new();
    for (kind, word) in &blocks {
        let (markup, kept) = match *kind {
            0 => (format!("<p>{word}</p>"), Some(word.clone())),
            1 => (format!("<p><em>{word}</em></p>"), Some(format!("*{word}*"))),
            2 => (
                format!("<p><a href='javascript:{word}'>{word}</a></p>"),
                Some(word.clone()),
            ),
            3 => (
                format!("<pre>{word}\n{word}</pre>"),
                Some(format!("    {word}\n    {word}")),
            ),
            4 => (format!("<script>{word}</script>"), None),
            5 => (format!("<style>{word}</style>"), None),
            6 => (format!("<template>{word}</template>"), None),
            7 => (format!("<iframe>{word}</iframe>"), None),
            _ => (format!("<div hidden><p>{word}</p></div>"), None),
        };
        source.push_str(&markup);
        visible.extend(kept);
    }
    let parsed = html::parse(source.as_bytes(), TextEncoding::Utf8).expect("HTML");
    assert_eq!(parsed.value, visible.join("\n\n"));
    let omitted = blocks.iter().any(|(kind, _)| *kind >= 4);
    let noted = parsed
        .losses
        .iter()
        .any(|l| l.kind == L::UnsupportedContent);
    assert!(noted || !omitted);
}

#[hegel::test(crate::hegel_cases(16))]
fn mime_attachment_hashes_decoded_bytes(tc: hegel::TestCase) {
    use base64::Engine as _;
    let payload = tc.draw(gs::binary().min_size(1).max_size(47));
    let raw = concat!(
        "From: alice@example.test\r\nSubject: Evidence\r\nMIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=example\r\n\r\n--example\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n\r\nMessage text\r\n--example\r\n",
        "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=data.bin\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nYWJj\r\n--example--\r\n",
    );
    let raw = raw.replace(
        "YWJj",
        &base64::engine::general_purpose::STANDARD.encode(&payload),
    );
    let parsed = email::eml(raw.as_bytes()).expect("MIME");
    assert_eq!(parsed.value.paragraphs, ["Message text"]);
    let attachment = parsed.value.attachments.first().expect("attachment");
    assert_eq!(attachment.name, "data.bin");
    assert_eq!(attachment.evidence, EvidenceProvenance::of(&payload));
}

#[hegel::test(crate::hegel_cases(16))]
fn office_extracts_ordered_blocks_and_attachment_evidence(tc: hegel::TestCase) {
    let bytes = tc.draw(gs::binary().min_size(1).max_size(127));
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
    let media = result.value.attachments.first().expect("media");
    assert_eq!(media.evidence, EvidenceProvenance::of(&bytes));
}

#[hegel::test(crate::hegel_cases(16))]
fn pdf_routes_text_and_visual_pages_and_preserves_selection_order(tc: hegel::TestCase) {
    let order = tc.draw(gs::vecs(crate::ints::<u32>(1, 2)).min_size(1).max_size(6));
    let bytes = fixture_pdf(false);
    let parsed = pdf::parse(&bytes).expect("PDF");
    let [first, second] = parsed.value.as_slice() else {
        unreachable!("fixture has two pages")
    };
    assert!(first.text.contains("First page"));
    assert!(!first.needs_vision_ocr);
    assert!(second.needs_vision_ocr);
    let losses = &parsed.losses;
    assert!(
        losses
            .iter()
            .any(|l| (l.location.as_str(), l.kind) == ("page 2", L::VisionRequired))
    );
    assert!(pdf_transform::select(&fixture_pdf(true), &[1]).is_err());
    let selected = pdf_transform::select(&bytes, &order).expect("selected pages");
    let reordered = pdf::parse(&selected.bytes).expect("selected PDF");
    assert_eq!(reordered.value.len(), order.len());
    for (page, id) in reordered.value.iter().zip(&order) {
        let original = if *id == 1 { first } else { second };
        assert_eq!(page.text, original.text);
        assert_eq!(page.needs_vision_ocr, original.needs_vision_ocr);
    }
    let joined =
        pdf_transform::merge(&[bytes.as_slice(), selected.bytes.as_slice()]).expect("joined PDF");
    let joined = pdf::parse(&joined.bytes).expect("joined pages").value;
    assert_eq!(joined.len(), order.len().saturating_add(2));
}

#[hegel::test(crate::hegel_cases(16))]
fn openapi_documents_keep_every_constraint_in_both_encodings(tc: hegel::TestCase) {
    use norn_workers::parsers::schema::{self, SchemaFormat};
    let bounds = tc.draw(gs::vecs(gs::integers::<i64>()).max_size(4));
    let schemas: serde_json::Map<String, serde_json::Value> = bounds
        .iter()
        .enumerate()
        .map(|(index, bound)| {
            let shape = json!({"type": "integer", "minimum": bound, "not": {"type": "null"}});
            (format!("S{index}"), shape)
        })
        .collect();
    let document = json!({
        "openapi": "3.1.0", "info": {"title": "Example", "version": "1"},
        "paths": {}, "components": {"schemas": schemas},
    });
    let text = document.to_string();
    for format in [SchemaFormat::OpenApiJson, SchemaFormat::OpenApiYaml] {
        let parsed = schema::parse(text.as_bytes(), format).expect("OpenAPI");
        let definition = parsed.value.definitions.first().expect("definition");
        assert_eq!(definition.shape, document);
    }
}

#[hegel::test(crate::hegel_cases(16))]
fn spreadsheet_rejects_sparse_coordinates_before_expansion(tc: hegel::TestCase) {
    let row = tc.draw(crate::ints::<u32>(6102, 99_999));
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.write_string(0, 0, "start").expect("first cell");
    sheet.write_string(row, 16383, "end").expect("distant cell");
    let bytes = workbook.save_to_buffer().expect("sparse XLSX");
    assert!(matches!(
        table::spreadsheet(&bytes),
        Err(norn_workers::WorkerError::Limit("table cells"))
    ));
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
