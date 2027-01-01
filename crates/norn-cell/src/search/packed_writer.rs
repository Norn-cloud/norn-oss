use std::borrow::Cow;
use std::collections::BTreeMap;

use norn_ir::canonical::{is_nfc_str, nfc};

use super::dictionary::DictionaryWriter;
use super::documents::{DocumentRow, encode_documents};
use super::packed::encode_header;
use super::posting_list::encode_list;
use super::segment::{PostingEntry, index_doc_text, is_valid_segment_id, prepare_embedding};
use super::stored_text::encode_stored;
use super::types::{AnalyzerPin, EmbeddingPin, SearchDocument, SearchError};
use super::wire::put_column;

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("packed segment: {what}"))
}

pub(crate) fn filter_key(field: &str, value: &str) -> String {
    format!("{}:{field}{value}", field.len())
}

fn composed(doc: &SearchDocument) -> Result<Cow<'_, SearchDocument>, SearchError> {
    let fields = doc.text_fields.iter().chain(&doc.filter_fields);
    let mut texts = fields.flat_map(|(name, text)| [name, text]);
    if is_nfc_str(&doc.object_type)
        && is_nfc_str(&doc.object_id)
        && texts.all(|text| is_nfc_str(text))
    {
        return Ok(Cow::Borrowed(doc));
    }
    let compose = |fields: &BTreeMap<String, String>| {
        let out: BTreeMap<String, String> = fields
            .iter()
            .map(|(name, text)| (nfc(name), nfc(text)))
            .collect();
        if out.len() == fields.len() {
            Ok(out)
        } else {
            Err(invalid("two field names are the same text"))
        }
    };
    Ok(Cow::Owned(SearchDocument {
        object_type: nfc(&doc.object_type),
        object_id: nfc(&doc.object_id),
        text_fields: compose(&doc.text_fields)?,
        filter_fields: compose(&doc.filter_fields)?,
        ..doc.clone()
    }))
}

pub(crate) fn encode_packed(
    segment_id: &str,
    analyzer: &AnalyzerPin,
    embedding: Option<&EmbeddingPin>,
    docs: &[SearchDocument],
    prepared_vectors: bool,
) -> Result<Vec<u8>, SearchError> {
    if !is_valid_segment_id(segment_id) {
        return Err(invalid("unsafe segment id"));
    }
    if embedding.is_some_and(|pin| pin.dims == 0) {
        return Err(SearchError::ZeroDimension);
    }
    let docs = docs.iter().map(composed).collect::<Result<Vec<_>, _>>()?;
    let mut docs: Vec<&SearchDocument> = docs.iter().map(Cow::as_ref).collect();
    docs.sort_by_key(|doc| (&doc.object_type, &doc.object_id, doc.doc_id));

    let (mut terms, mut filters) = (BTreeMap::new(), BTreeMap::new());
    let mut trigrams: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let (mut rows, mut doc_lens) = (Vec::new(), Vec::new());
    let (mut places, mut vectors) = (Vec::new(), Vec::new());
    for (ordinal, doc) in (0_u32..).zip(&docs) {
        let doc_len = index_doc_text(doc, ordinal, &mut terms, &mut trigrams);
        rows.push(DocumentRow {
            object_type: &doc.object_type,
            object_id: &doc.object_id,
            doc_id: doc.doc_id,
            version: doc.version,
            commit_seq: doc.commit_seq,
            doc_len,
        });
        doc_lens.push(doc_len);
        for (field, value) in &doc.filter_fields {
            let list: &mut Vec<u32> = filters.entry(filter_key(field, value)).or_default();
            list.push(ordinal);
        }
        if let Some(vector) = &doc.embedding {
            places.push(u64::from(ordinal));
            let pin = embedding.ok_or(SearchError::MissingEmbeddingPin)?;
            for number in prepare_embedding(vector, pin, prepared_vectors)? {
                vectors.extend_from_slice(&number.to_le_bytes());
            }
        }
    }
    let documents = encode_documents(&rows)?;
    let (stored_index, stored) = encode_stored(&docs)?;
    let terms = keyed_lists(terms, Some(&doc_lens))?;
    let filters = keyed_lists(unranked(filters), None)?;
    let trigrams = keyed_lists(unranked(trigrams), None)?;
    let mut vector_places = Vec::new();
    put_column(&places, &mut vector_places)?;
    let body = [
        documents,
        stored_index,
        terms.index,
        filters.index,
        trigrams.index,
        vector_places,
        terms.blocks,
        filters.blocks,
        trigrams.blocks,
        terms.postings,
        filters.postings,
        trigrams.postings,
        vectors,
        stored,
    ];
    let mut out = encode_header(segment_id, analyzer, embedding, docs.len(), &body)?;
    for section in &body {
        out.extend_from_slice(section);
    }
    Ok(out)
}

struct KeyedLists {
    index: Vec<u8>,
    blocks: Vec<u8>,
    postings: Vec<u8>,
}

fn unranked(
    lists: BTreeMap<String, Vec<u32>>,
) -> impl IntoIterator<Item = (String, Vec<PostingEntry>)> {
    lists.into_iter().map(|(key, places)| {
        let entries = places
            .into_iter()
            .map(|doc_id| PostingEntry { doc_id, tf: 0 })
            .collect();
        (key, entries)
    })
}

fn keyed_lists(
    lists: impl IntoIterator<Item = (String, Vec<PostingEntry>)>,
    doc_lens: Option<&[u32]>,
) -> Result<KeyedLists, SearchError> {
    let mut dictionary = DictionaryWriter::default();
    let mut postings = Vec::new();
    for (key, entries) in lists {
        let start = postings.len();
        encode_list(&entries, doc_lens, &mut postings)?;
        let len = postings.len().saturating_sub(start);
        dictionary.push(
            &key,
            u32::try_from(entries.len()).map_err(|_err| invalid("too many documents"))?,
            u64::try_from(len).map_err(|_err| invalid("postings too large"))?,
        )?;
    }
    let (index, blocks) = dictionary.finish();
    Ok(KeyedLists {
        index,
        blocks,
        postings,
    })
}
