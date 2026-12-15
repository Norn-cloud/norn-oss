use std::fmt::{self, Write as _};

use lopdf::{Document, Object, Stream, dictionary};
use serde::Serialize;

use crate::media::{
    image::{rasterize_svg_with, svg_options},
    pdf::finish,
};
use crate::{
    Artifact, EvidenceProvenance, LossKind, Result, ResultExt as _, WorkerError, canonical_json,
    invalid, limit_input, loss,
};

const ROWS_PER_PAGE: usize = 24;
const MAX_ROWS: usize = 240;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Bilingual {
    pub en: String,
    pub ar: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReportRow {
    pub label: Bilingual,
    pub value: Bilingual,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Report {
    pub title: Bilingual,
    pub rows: Vec<ReportRow>,
}

#[derive(Clone, Copy)]
pub struct Fonts<'a> {
    /// Explicit TTF or OTF supporting the Latin text.
    pub latin: &'a [u8],
    /// Explicit TTF or OTF supporting Arabic glyph shaping.
    pub arabic: &'a [u8],
}

#[derive(Clone, Copy)]
pub enum Format<'a> {
    Html,
    Pdf(Fonts<'a>),
}

/// Render bilingual, escaped HTML or an A4 PDF shaped by the supplied fonts.
/// The PDF uses rasterized text and includes an explicit searchability loss.
pub fn report(report: &Report, format: Format<'_>) -> Result<Artifact> {
    if report.rows.len() > MAX_ROWS {
        return Err(WorkerError::Limit("report rows"));
    }
    let source = canonical_json("report", report)?;
    limit_input(&source)?;
    match format {
        Format::Html => Ok(Artifact::new(
            &source,
            html(report).into_bytes(),
            Vec::new(),
        )),
        Format::Pdf(fonts) => {
            if fonts.latin.is_empty() || fonts.arabic.is_empty() {
                return Err(invalid(
                    "PDF fonts",
                    "Latin and Arabic font bytes are required",
                ));
            }
            let source = canonical_json(
                "report provenance",
                &(
                    EvidenceProvenance::of(&source),
                    EvidenceProvenance::of(fonts.latin),
                    EvidenceProvenance::of(fonts.arabic),
                ),
            )?;
            let bytes = pdf(report, fonts)?;
            Ok(Artifact::new(
                &source,
                bytes,
                vec![loss(
                    LossKind::Layout,
                    "PDF",
                    "text is rasterized; use the HTML representation for selection and accessibility",
                )],
            ))
        }
    }
}

fn html(report: &Report) -> String {
    let mut output =
        String::from("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>");
    let _written = write!(output, "{}", XmlEscaped(&report.title.en));
    output.push_str("</title><style>body{font:16px system-ui;margin:2rem;color:#172131}table{border-collapse:collapse;width:100%}td,th{padding:.75rem;border-bottom:1px solid #ddd;text-align:start}bdi{display:block}[dir=rtl]{text-align:right}</style><main><h1>");
    html_pair(&mut output, &report.title);
    output.push_str("</h1><table><tbody>");
    for row in &report.rows {
        output.push_str("<tr><th scope=\"row\">");
        html_pair(&mut output, &row.label);
        output.push_str("</th><td>");
        html_pair(&mut output, &row.value);
        output.push_str("</td></tr>");
    }
    output.push_str("</tbody></table></main></html>");
    output
}

fn html_pair(output: &mut String, pair: &Bilingual) {
    let _written = write!(
        output,
        "<bdi lang=\"en\" dir=\"ltr\">{}</bdi><bdi lang=\"ar\" dir=\"rtl\">{}</bdi>",
        XmlEscaped(&pair.en),
        XmlEscaped(&pair.ar)
    );
}

fn pdf(report: &Report, fonts: Fonts<'_>) -> Result<Vec<u8>> {
    let mut options = svg_options(&[fonts.latin])?;
    let latin_count = options.fontdb.len();
    let latin = family_at(&options.fontdb, 0)?;
    limit_input(fonts.arabic)?;
    options.fontdb_mut().load_font_data(fonts.arabic.to_vec());
    if options.fontdb.len() <= latin_count {
        return Err(invalid("PDF font", "no font family in supplied bytes"));
    }
    let arabic = family_at(&options.fontdb, latin_count)?;
    let mut document = Document::with_version("1.7");
    let parent = document.new_object_id();
    let mut kids = Vec::new();
    for page in 0..report.rows.len().max(1).div_ceil(ROWS_PER_PAGE) {
        let start = page.saturating_mul(ROWS_PER_PAGE);
        let end = start.saturating_add(ROWS_PER_PAGE).min(report.rows.len());
        let rows = report
            .rows
            .get(start..end)
            .ok_or_else(|| invalid("PDF report", "invalid row extent"))?;
        let svg = page_svg(&report.title, rows, (&latin, &arabic))?;
        let pixels = rasterize_svg_with(svg.as_bytes(), &options)?;
        let chunks = pixels.data().as_chunks::<4>().0;
        let mut rgb = Vec::with_capacity(chunks.len().saturating_mul(3));
        for &[red, green, blue, _] in chunks {
            rgb.extend_from_slice(&[red, green, blue]);
        }
        let mut image = Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
                "Width" => i64::from(pixels.width()), "Height" => i64::from(pixels.height()),
            },
            rgb,
        );
        image.compress().or_invalid("PDF image")?;
        let image = document.add_object(image);
        let content = document.add_object(Stream::new(
            dictionary! {},
            b"q 595 0 0 842 0 0 cm /Report Do Q".to_vec(),
        ));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => parent, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Report" => image } },
        });
        kids.push(Object::Reference(page));
    }
    finish(document, parent, kids)
}

fn family_at(db: &resvg::usvg::fontdb::Database, index: usize) -> Result<String> {
    db.faces()
        .nth(index)
        .and_then(|face| face.families.first())
        .map(|pair| pair.0.clone())
        .ok_or_else(|| invalid("PDF font", "no font family in supplied bytes"))
}

fn page_svg(title: &Bilingual, rows: &[ReportRow], families: (&str, &str)) -> Result<String> {
    let mut svg = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1190\" height=\"1684\" viewBox=\"0 0 595 842\"><rect width=\"595\" height=\"842\" fill=\"white\"/>",
    );
    svg_pair(&mut svg, title, families, 52, 18)?;
    for (index, row) in rows.iter().enumerate() {
        let y = 85_usize.saturating_add(index.saturating_mul(30));
        let en = format!("{} · {}", row.label.en, row.value.en);
        let ar = format!("{} · {}", row.label.ar, row.value.ar);
        svg_pair(&mut svg, &Bilingual { en, ar }, families, y, 10)?;
    }
    svg.push_str("</svg>");
    Ok(svg)
}

fn fits_column(text: &str, size: usize) -> bool {
    text.chars().count() <= if size > 10 { 22 } else { 42 } && !text.contains(['\n', '\r'])
}

fn svg_pair(
    svg: &mut String,
    pair: &Bilingual,
    families: (&str, &str),
    y: usize,
    size: usize,
) -> Result<()> {
    for (text, family, x, anchor) in [
        (pair.en.as_str(), families.0, 32, "start"),
        (pair.ar.as_str(), families.1, 563, "end"),
    ] {
        if !fits_column(text, size) {
            return Err(WorkerError::Limit(
                "PDF column text; use shorter report lines",
            ));
        }
        let _written = write!(
            svg,
            "<text x=\"{x}\" y=\"{y}\" font-family=\"{}\" font-size=\"{size}\" text-anchor=\"{anchor}\" fill=\"#172131\">{}</text>",
            XmlEscaped(family),
            XmlEscaped(text)
        );
    }
    Ok(())
}

pub(crate) struct XmlEscaped<'a>(pub(crate) &'a str);

impl fmt::Display for XmlEscaped<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut last = 0;
        for (index, byte) in self.0.bytes().enumerate() {
            let entity = match byte {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'"' => "&quot;",
                b'\'' => "&#39;",
                _ => continue,
            };
            if let Some(chunk) = self.0.get(last..index) {
                formatter.write_str(chunk)?;
            }
            formatter.write_str(entity)?;
            last = index.saturating_add(1);
        }
        if let Some(rest) = self.0.get(last..) {
            formatter.write_str(rest)?;
        }
        Ok(())
    }
}
