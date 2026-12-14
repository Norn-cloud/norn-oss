use lopdf::{Dictionary, Document, Object, ObjectId, dictionary};

use crate::{
    Artifact, EvidenceProvenance, LossKind, Result, ResultExt as _, WorkerError, canonical_json,
    invalid, loss,
};

/// Copy the specified one-based pages into a new PDF in the requested order.
pub fn select(bytes: &[u8], selected: &[u32]) -> Result<Artifact> {
    let document = crate::parsers::pdf::load(bytes)?;
    let pages = document.get_pages();
    let ids = selected
        .iter()
        .map(|page| {
            pages
                .get(page)
                .copied()
                .ok_or_else(|| invalid("PDF page selection", format!("page {page} is absent")))
        })
        .collect::<Result<Vec<_>>>()?;
    let output = assemble(vec![(document, ids)])?;
    Ok(Artifact::new(bytes, output, layout_loss()))
}

/// Join input PDFs in order without rendering or re-encoding their page streams.
pub fn merge(sources: &[&[u8]]) -> Result<Artifact> {
    let total = sources
        .iter()
        .fold(0_usize, |sum, source| sum.saturating_add(source.len()));
    if sources.len() > 64 || total > crate::MAX_INPUT_BYTES {
        return Err(WorkerError::Limit("PDF merge inputs"));
    }
    let entries: Vec<_> = sources
        .iter()
        .map(|source| EvidenceProvenance::of(source))
        .collect();
    let fingerprint = canonical_json("PDF merge provenance", &entries)?;
    let documents = sources
        .iter()
        .map(|bytes| {
            let document = crate::parsers::pdf::load(bytes)?;
            let pages = document.get_pages().into_values().collect();
            Ok((document, pages))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Artifact::new(
        &fingerprint,
        assemble(documents)?,
        layout_loss(),
    ))
}

fn assemble(documents: Vec<(Document, Vec<ObjectId>)>) -> Result<Vec<u8>> {
    let count = documents.iter().map(|(_, ids)| ids.len()).sum::<usize>();
    if count == 0 || count > 512 {
        return Err(WorkerError::Limit("output PDF pages"));
    }
    let mut output = Document::with_version("1.7");
    let parent = output.new_object_id();
    let mut kids = Vec::new();
    for (mut document, ids) in documents {
        if document
            .catalog()
            .or_invalid("PDF catalog")?
            .has(b"OCProperties")
        {
            return Err(invalid("PDF", "optional-content layers are unsupported"));
        }
        let requested: Vec<_> = ids
            .iter()
            .map(|&id| {
                let mut page = document.get_dictionary(id).or_invalid("PDF page")?.clone();
                for key in ["Resources", "MediaBox", "CropBox", "Rotate"] {
                    if let Some(value) = inherited(&document, id, key.as_bytes())? {
                        page.set(key, value);
                    }
                }
                page.remove(b"Parent");
                page.remove(b"Annots");
                Ok(document.add_object(page))
            })
            .collect::<Result<_>>()?;
        document.trailer = Dictionary::new();
        document.trailer.set(
            "WorkerPages",
            requested
                .into_iter()
                .map(Object::Reference)
                .collect::<Vec<_>>(),
        );
        for reference in document.traverse_objects(|_| {}) {
            if !document.objects.contains_key(&reference) {
                return Err(invalid("PDF page", "missing referenced object"));
            }
        }
        document.prune_objects();
        document.renumber_objects_with(output.max_id.saturating_add(1));
        let Some(Object::Array(requested)) = document.trailer.remove(b"WorkerPages") else {
            return Err(invalid("PDF pages", "missing WorkerPages"));
        };
        for page in requested {
            let id = page.as_reference().or_invalid("PDF page")?;
            document
                .get_dictionary_mut(id)
                .or_invalid("PDF page")?
                .set("Parent", parent);
            kids.push(Object::Reference(id));
        }
        output.max_id = document.max_id;
        output.objects.extend(document.objects);
    }
    finish(output, parent, kids)
}

fn inherited(document: &Document, mut id: ObjectId, key: &[u8]) -> Result<Option<Object>> {
    for _ in 0..64 {
        let dictionary = document.get_dictionary(id).or_invalid("PDF parent")?;
        if let Ok(value) = dictionary.get(key) {
            return Ok(Some(value.clone()));
        }
        if let Ok(parent) = dictionary.get(b"Parent").and_then(Object::as_reference) {
            id = parent;
        } else {
            return Ok(None);
        }
    }
    Err(WorkerError::Limit("PDF page inheritance"))
}

pub(crate) fn finish(
    mut document: Document,
    parent: ObjectId,
    kids: Vec<Object>,
) -> Result<Vec<u8>> {
    let count = i64::try_from(kids.len()).or_invalid("PDF pages")?;
    let pages = dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count };
    document.objects.insert(parent, Object::Dictionary(pages));
    let root = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => parent });
    document.trailer = Dictionary::new();
    document.trailer.set("Root", root);
    document.prune_objects();
    let mut output = Vec::new();
    document.save_to(&mut output).or_invalid("PDF writer")?;
    Ok(output)
}

fn layout_loss() -> Vec<crate::Loss> {
    vec![loss(
        LossKind::Metadata,
        "PDF",
        "document-level metadata, signatures, outlines, and page annotations are omitted",
    )]
}
