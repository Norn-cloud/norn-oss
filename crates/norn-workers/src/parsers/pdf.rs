use lopdf::{Document, LoadOptions};
use serde::{Deserialize, Serialize};

use crate::{LossKind, Parsed, Result, ResultExt as _, WorkerError, invalid, limit_input, loss};

const MAX_PAGES: usize = 512;
const MAX_PAGE_CONTENT: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PdfPage {
    pub page: u32,
    /// Text follows PDF content-stream order.
    pub text: String,
    pub needs_vision_ocr: bool,
}

/// Extract digital text and identify pages requiring visual extraction.
pub fn parse(bytes: &[u8]) -> Result<Parsed<Vec<PdfPage>>> {
    let document = load(bytes)?;
    let pages = document.get_pages();
    let mut result = Vec::with_capacity(pages.len());
    let mut losses = Vec::new();
    if document.xref_recovery.is_some() {
        losses.push(loss(
            LossKind::Metadata,
            "PDF",
            "the damaged cross-reference table was reconstructed",
        ));
    }
    let mut text_bytes = 0_usize;
    for (&page, &id) in &pages {
        let mut text = String::new();
        let mut incomplete = false;
        for chunk in document.extract_text_chunks_with_limit(&[page], MAX_PAGE_CONTENT) {
            match chunk {
                Ok(chunk) => text.push_str(&chunk),
                Err(error) => {
                    losses.push(loss(
                        LossKind::UnsupportedContent,
                        format!("page {page}"),
                        error.to_string(),
                    ));
                    incomplete = true;
                }
            }
        }
        text_bytes = text_bytes.saturating_add(text.len());
        if text_bytes > crate::MAX_EXPANDED_BYTES {
            return Err(WorkerError::Limit("extracted PDF text bytes"));
        }
        let text_chars = text.trim().chars().take(65).count();
        let needs_vision_ocr =
            incomplete || (text_chars <= 64 && page_needs_vision_ocr(&document, id, text_chars));
        if needs_vision_ocr {
            losses.push(loss(
                LossKind::VisionRequired,
                format!("page {page}"),
                "visual content has no complete text representation",
            ));
        }
        result.push(PdfPage {
            page,
            text,
            needs_vision_ocr,
        });
    }
    if result.iter().any(|page| !page.text.trim().is_empty()) {
        losses.push(loss(
            LossKind::Layout,
            "PDF",
            "text follows content-stream order; visual columns and tables may differ",
        ));
    }
    Ok(Parsed::new(bytes, result, losses))
}

fn page_needs_vision_ocr(document: &Document, id: lopdf::ObjectId, text_chars: usize) -> bool {
    let Some(content) = document
        .get_page_content_with_limit(id, MAX_PAGE_CONTENT)
        .ok()
        .and_then(|content| lopdf::content::Content::decode(&content).ok())
    else {
        return false;
    };
    let (mut has_graphics, mut has_bi, mut has_do) = (false, false, false);
    for operation in &content.operations {
        match operation.operator.as_str() {
            "BI" => {
                has_graphics = true;
                has_bi = true;
            }
            "Do" => {
                has_graphics = true;
                has_do = true;
            }
            "sh" | "S" | "f" | "F" | "f*" | "B" | "B*" => has_graphics = true,
            _ => {}
        }
    }
    (text_chars == 0 && has_graphics)
        || has_bi
        || (has_do
            && document.get_page_images(id).is_ok_and(|images| {
                images
                    .iter()
                    .any(|image| image.width >= 256 && image.height >= 256)
            }))
}

pub(crate) fn load(bytes: &[u8]) -> Result<Document> {
    limit_input(bytes)?;
    let options = LoadOptions::with_max_decompressed_size(16 * 1024 * 1024);
    let document = Document::load_mem_with_options(bytes, options).or_invalid("PDF")?;
    if document.is_encrypted() {
        return Err(invalid(
            "PDF",
            "encrypted documents require prior decryption",
        ));
    }
    let count = document
        .page_iter()
        .take(MAX_PAGES.saturating_add(1))
        .count();
    if count > MAX_PAGES {
        return Err(WorkerError::Limit("PDF pages"));
    }
    if count == 0 {
        return Err(invalid("PDF", "document has no pages"));
    }
    Ok(document)
}
