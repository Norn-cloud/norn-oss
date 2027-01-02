use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole};
use norn_cell::search::{
    AnalyzerPin, AnswerLimits, DisaggregatedSearchStore, DisposableSearchCache, EmbeddingPin,
    Followed, Listed, MANIFEST_FORMAT, OpenSegment, SealedSegment, SearchDocument, SearchError,
    SearchManifest, SearchMode, SearchQuery, SegmentManifestEntry, StoredDocFields, VectorMetric,
    VisibilitySet,
};
use norn_cell::{CommitOutcome, HostStore, InstalledDefinitionInput, MAIN_WORLD, Model};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_testkit::finite::check_property;
use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::builders::{install_input, put_row, writes_batch};
use crate::governed::GovernedCommit as _;
use crate::hegel_support::{assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const SCOPE: &str = "org_demo/dev";
const PAGE_BYTES: usize = 65_536;
const SECTIONS: usize = 14;
const SEC_TERM_INDEX: usize = 2;
const SEC_VECTOR_PLACES: usize = 5;
const SEC_TERMS: usize = 6;
const SEC_TERM_POSTINGS: usize = 9;
const SEC_VECTORS: usize = 12;

fn run_async<F: Future>(future: F) -> Outcome<F::Output> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok(runtime.block_on(future))
}

fn note_model() -> Outcome<Model> {
    let text = |id: &str| json!({"id": id, "type": {"kind": "text"}});
    let types: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name": "shelf.Note", "properties": [text("title")]},
        {"name": "shelf.Memo", "extends": "shelf.Note", "properties": [text("body")]},
        {"name": "shelf.Tag", "properties": [text("title")]},
    ]))?;
    Ok(Model::from_definitions(&types, &[])?)
}

fn install_for_model(model: &Model) -> Outcome<InstalledDefinitionInput> {
    let arts: Vec<serde_json::Value> = model
        .object_types()
        .map(|ty| {
            json!({
                "irVersion": "0.1",
                "artifactId": format!("{}.entity", ty.name.as_str()),
                "kind": "entity",
                "namespace": "shelf",
                "name": ty.name.as_str(),
                "version": "1.0.0",
                "lifecycle": "active",
                "scope": {"orgId": "org_demo", "environmentId": "dev"},
                "dependencies": [],
                "provenance": {"source": "system", "sourcePath": "test"},
                "payload": {"entityVersion": "2.0", "objectType": ty}
            })
        })
        .collect();
    let canonical = String::from_utf8(RuntimeValue::from_json(json!(arts))?.canonical_json()?)?;
    Ok(install_input(
        canonical,
        "receipt-search-validation".to_owned(),
        json!({}),
        1,
    ))
}

fn reader_authority(store: &HostStore) -> CallerAuthority {
    store.issue_caller_authority(AuthorityGrants {
        principal: "search".to_owned(),
        clearance: ClassificationLabel::default(),
        roles: BTreeMap::from([(
            DisclosureRole::Read,
            std::iter::once(SCOPE.to_owned()).collect(),
        )]),
        declassifications: BTreeSet::new(),
    })
}

fn open_seeded_store(
    batches: usize,
    per_batch: usize,
) -> Outcome<(HostStore, BTreeMap<String, String>)> {
    let model = note_model()?;
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.bind("scope", SCOPE)?;
    store.install_definitions(model.clone(), install_for_model(&model)?, Some(0), SCOPE)?;
    let mut expected = BTreeMap::new();
    for batch_idx in 0..batches {
        let mut rows = Vec::new();
        for item_idx in 0..per_batch {
            let id = format!("n{batch_idx:02}-{item_idx:02}");
            let title = format!("alpha-{batch_idx}-{item_idx}");
            let values = BTreeMap::from([("title".to_owned(), RuntimeValue::from(title.as_str()))]);
            rows.push(put_row("shelf.Note", id.clone(), values));
            expected.insert(id, title);
        }
        let logical_time = u64::try_from(batch_idx)?.saturating_add(2);
        let outcome = store.commit(&writes_batch(SCOPE, logical_time, rows))?;
        assert!(matches!(outcome, CommitOutcome::Committed(_)));
    }
    Ok((store, expected))
}

fn collect_all(
    store: &HostStore,
    authority: &CallerAuthority,
    start: Option<&Followed>,
    limits: AnswerLimits,
) -> Outcome<(bool, BTreeMap<String, String>, Followed)> {
    let mut cursor = start.cloned();
    let mut first_from_start = None;
    let mut found = BTreeMap::new();
    for _ in 0..256 {
        let changes = store.search_changes(authority, cursor.as_ref(), limits)?;
        if first_from_start.is_none() {
            first_from_start = Some(changes.from_start);
        }
        if changes.from_start {
            found.clear();
        }
        for doc in changes.documents {
            if let Some(title) = doc.text_fields.get("title") {
                found.insert(doc.object_id, title.clone());
            }
        }
        let done = changes.complete;
        let now = changes.now;
        cursor = Some(now.clone());
        if done {
            return Ok((first_from_start.unwrap_or(false), found, now));
        }
    }
    Err("search_changes did not finish".into())
}

#[derive(Clone, Copy, Debug)]
enum MalformedCursor {
    ThroughBeyondZeroHead,
    ThroughBeyondLiveHead,
    RowsOfNextAtHead,
    RowsOfNextPastHead,
    RowsOfNextBeyondWritten,
    ListedWithRowsOfNext,
    ListedWithThroughBeyondHead,
    ListedAfterGreaterThanUntil,
    ListedUnknownRoot,
    ListedSubtypeRoot,
}

const MALFORMED_CURSORS: [MalformedCursor; 10] = [
    MalformedCursor::ThroughBeyondZeroHead,
    MalformedCursor::ThroughBeyondLiveHead,
    MalformedCursor::RowsOfNextAtHead,
    MalformedCursor::RowsOfNextPastHead,
    MalformedCursor::RowsOfNextBeyondWritten,
    MalformedCursor::ListedWithRowsOfNext,
    MalformedCursor::ListedWithThroughBeyondHead,
    MalformedCursor::ListedAfterGreaterThanUntil,
    MalformedCursor::ListedUnknownRoot,
    MalformedCursor::ListedSubtypeRoot,
];

fn build_malformed_cursor(
    kind: MalformedCursor,
    valid_head: &Followed,
    mid_seq: u64,
    mid_receipt: &str,
    per_batch: usize,
    extra: u64,
) -> Followed {
    let head = valid_head.head;
    match kind {
        MalformedCursor::ThroughBeyondZeroHead => Followed {
            through: extra,
            head: 0,
            receipt: String::new(),
            definitions: valid_head.definitions.clone(),
            rows_of_next: 0,
            listed_to: None,
        },
        MalformedCursor::ThroughBeyondLiveHead => Followed {
            through: head.saturating_add(extra),
            ..valid_head.clone()
        },
        MalformedCursor::RowsOfNextAtHead => Followed {
            rows_of_next: 1,
            ..valid_head.clone()
        },
        MalformedCursor::RowsOfNextPastHead => Followed {
            through: head.saturating_add(1),
            rows_of_next: 2,
            ..valid_head.clone()
        },
        MalformedCursor::RowsOfNextBeyondWritten => Followed {
            through: mid_seq,
            head,
            receipt: valid_head.receipt.clone(),
            definitions: valid_head.definitions.clone(),
            rows_of_next: per_batch.saturating_add(5),
            listed_to: None,
        },
        MalformedCursor::ListedWithRowsOfNext => Followed {
            through: mid_seq,
            head: mid_seq,
            receipt: mid_receipt.to_owned(),
            definitions: valid_head.definitions.clone(),
            rows_of_next: 1,
            listed_to: Some(Listed {
                root: "shelf.Note".to_owned(),
                after: String::new(),
                until: "n99-99".to_owned(),
            }),
        },
        MalformedCursor::ListedWithThroughBeyondHead => Followed {
            through: head.saturating_add(1),
            listed_to: Some(Listed {
                root: "shelf.Note".to_owned(),
                after: String::new(),
                until: "n99-99".to_owned(),
            }),
            ..valid_head.clone()
        },
        MalformedCursor::ListedAfterGreaterThanUntil => Followed {
            listed_to: Some(Listed {
                root: "shelf.Note".to_owned(),
                after: "z".to_owned(),
                until: "a".to_owned(),
            }),
            ..valid_head.clone()
        },
        MalformedCursor::ListedUnknownRoot => Followed {
            listed_to: Some(Listed {
                root: "zzz.Missing".to_owned(),
                after: String::new(),
                until: String::new(),
            }),
            ..valid_head.clone()
        },
        MalformedCursor::ListedSubtypeRoot => Followed {
            listed_to: Some(Listed {
                root: "shelf.Memo".to_owned(),
                after: String::new(),
                until: "n99-99".to_owned(),
            }),
            ..valid_head.clone()
        },
    }
}

#[test]
fn malformed_followed_cursors_rebuild_and_valid_cursors_stay_incremental() {
    assert_hegel(12, |tc| {
        let batches = draw(&tc, 2..5_usize);
        let per_batch = draw(&tc, 2..5_usize);
        let extra = draw(&tc, 1..50_u64);
        let run = || -> Outcome<()> {
            let (mut store, mut expected) = open_seeded_store(batches, per_batch)?;
            let authority = reader_authority(&store);
            let (initial_from_start, initial_docs, valid_head) =
                collect_all(&store, &authority, None, AnswerLimits::default())?;
            assert!(initial_from_start);
            assert_eq!(initial_docs, expected);
            assert!(valid_head.is_finished());

            let head = valid_head.head;
            let mid_seq = head.saturating_sub(1);
            let mid_receipt = store
                .read()
                .receipt_at(mid_seq)?
                .map_or_else(String::new, |receipt| receipt.hash);

            for kind in MALFORMED_CURSORS {
                let bad = build_malformed_cursor(
                    kind,
                    &valid_head,
                    mid_seq,
                    &mid_receipt,
                    per_batch,
                    extra,
                );
                assert!(!bad.is_finished(), "malformed cursor {kind:?}");
                let (rebuilt, rebuilt_docs, now) =
                    collect_all(&store, &authority, Some(&bad), AnswerLimits::default())?;
                assert!(rebuilt, "malformed cursor {kind:?} must trigger rebuild");
                assert_eq!(rebuilt_docs, expected, "malformed cursor {kind:?}");
                assert!(now.is_finished());
            }

            let idle =
                store.search_changes(&authority, Some(&valid_head), AnswerLimits::default())?;
            assert!(!idle.from_start);
            assert!(idle.complete);
            assert_eq!(idle.documents.len(), 0);
            assert_eq!(idle.removed.len(), 0);

            let one_record = AnswerLimits {
                records: 1,
                ..AnswerLimits::default()
            };
            let listed_page = store.search_changes(&authority, None, one_record)?;
            assert!(listed_page.from_start);
            assert!(listed_page.now.listed_to.is_some());
            assert!(!listed_page.now.is_finished());
            let listed_next =
                store.search_changes(&authority, Some(&listed_page.now), one_record)?;
            assert!(!listed_next.from_start);

            let new_rows = vec![
                put_row(
                    "shelf.Note",
                    "inc-0",
                    BTreeMap::from([("title".to_owned(), RuntimeValue::from("delta-0"))]),
                ),
                put_row(
                    "shelf.Note",
                    "inc-1",
                    BTreeMap::from([("title".to_owned(), RuntimeValue::from("delta-1"))]),
                ),
            ];
            let logical_time = head.saturating_add(10);
            let outcome = store.commit(&writes_batch(SCOPE, logical_time, new_rows))?;
            assert!(matches!(outcome, CommitOutcome::Committed(_)));
            expected.insert("inc-0".to_owned(), "delta-0".to_owned());
            expected.insert("inc-1".to_owned(), "delta-1".to_owned());

            let first_inc = store.search_changes(&authority, Some(&valid_head), one_record)?;
            assert!(!first_inc.from_start);
            assert!(!first_inc.complete);
            assert_eq!(first_inc.now.rows_of_next, 1);
            assert!(!first_inc.now.is_finished());
            assert_eq!(first_inc.documents.len(), 1);

            let second_inc = store.search_changes(&authority, Some(&first_inc.now), one_record)?;
            assert!(!second_inc.from_start);
            assert!(second_inc.complete);
            assert!(second_inc.now.is_finished());
            assert_eq!(second_inc.documents.len(), 1);

            let mut incremental_ids: Vec<String> = first_inc
                .documents
                .into_iter()
                .chain(second_inc.documents)
                .map(|doc| doc.object_id)
                .collect();
            incremental_ids.sort();
            assert_eq!(
                incremental_ids,
                vec!["inc-0".to_owned(), "inc-1".to_owned()]
            );
            Ok(())
        };
        let result = run();
        assert!(result.is_ok(), "{result:?}");
    });
}

fn put_varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let low = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value == 0 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

fn read_varint(input: &mut &[u8]) -> Outcome<u64> {
    let mut value = 0_u64;
    for shift in (0..u64::BITS).step_by(7) {
        let (byte, rest) = input.split_first().ok_or("varint cut short")?;
        *input = rest;
        let low = u64::from(byte & 0x7f);
        value |= low.wrapping_shl(shift);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err("malformed varint".into())
}

fn read_usize(input: &mut &[u8]) -> Outcome<usize> {
    Ok(usize::try_from(read_varint(input)?)?)
}

fn take_bytes<'a>(input: &mut &'a [u8], len: usize) -> Outcome<&'a [u8]> {
    let (head, rest) = input.split_at_checked(len).ok_or("bytes cut short")?;
    *input = rest;
    Ok(head)
}

fn byte_width(largest: u64) -> usize {
    largest
        .to_le_bytes()
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |last| last.saturating_add(1))
}

fn put_column(values: &[u64], out: &mut Vec<u8>) -> Outcome<()> {
    let base = values.iter().copied().min().unwrap_or(0);
    let largest = values.iter().copied().max().unwrap_or(0);
    let width = byte_width(largest.saturating_sub(base));
    put_varint(base, out);
    put_varint(u64::try_from(width)?, out);
    for value in values {
        let bytes = value.saturating_sub(base).to_le_bytes();
        out.extend(bytes.iter().take(width));
    }
    Ok(())
}

fn read_column(input: &mut &[u8], count: usize) -> Outcome<Vec<u64>> {
    let base = read_varint(input)?;
    let width = read_usize(input)?;
    if width == 0 {
        return Ok(vec![base; count]);
    }
    let total = count.checked_mul(width).ok_or("column overflow")?;
    let raw = take_bytes(input, total)?;
    raw.chunks_exact(width)
        .map(|chunk| {
            let mut bytes = [0_u8; size_of::<u64>()];
            for (to, from) in bytes.iter_mut().zip(chunk) {
                *to = *from;
            }
            base.checked_add(u64::from_le_bytes(bytes))
                .ok_or_else(|| "column value overflow".into())
        })
        .collect()
}

struct ParsedNsg3 {
    meta_prefix: Vec<u8>,
    sections: Vec<Vec<u8>>,
}

fn parse_nsg3(bytes: &[u8]) -> Outcome<ParsedNsg3> {
    let len_slice = bytes
        .get(4..8)
        .and_then(<[u8]>::first_chunk::<4>)
        .ok_or("missing prefix")?;
    let header_len = usize::try_from(u32::from_be_bytes(*len_slice))?;
    let header_end = 8_usize.checked_add(header_len).ok_or("header overflow")?;
    let header_full = bytes.get(8..header_end).ok_or("header cut short")?;
    let mut reader = header_full;
    let _codec = read_varint(&mut reader)?;
    let seg_id_len = read_usize(&mut reader)?;
    let _seg_id = take_bytes(&mut reader, seg_id_len)?;
    let analyzer_len = read_usize(&mut reader)?;
    let _analyzer = take_bytes(&mut reader, analyzer_len)?;
    let _analyzer_ver = read_varint(&mut reader)?;
    let has_embed = read_varint(&mut reader)?;
    if has_embed == 1 {
        let model_len = read_usize(&mut reader)?;
        let _model = take_bytes(&mut reader, model_len)?;
        let _dims = read_varint(&mut reader)?;
        let _metric = read_varint(&mut reader)?;
    }
    let _doc_count = read_varint(&mut reader)?;
    let meta_len = header_full.len().saturating_sub(reader.len());
    let meta_prefix = header_full
        .get(..meta_len)
        .ok_or("meta prefix slice")?
        .to_vec();
    let mut lengths = Vec::with_capacity(SECTIONS);
    for _ in 0..SECTIONS {
        lengths.push(read_usize(&mut reader)?);
    }
    let mut body = bytes.get(header_end..).ok_or("body cut short")?;
    let mut sections = Vec::with_capacity(SECTIONS);
    for len in lengths {
        sections.push(take_bytes(&mut body, len)?.to_vec());
    }
    Ok(ParsedNsg3 {
        meta_prefix,
        sections,
    })
}

fn rebuild_nsg3(parsed: &ParsedNsg3) -> Outcome<Vec<u8>> {
    let mut header = parsed.meta_prefix.clone();
    let mut body = Vec::new();
    for section in &parsed.sections {
        put_varint(u64::try_from(section.len())?, &mut header);
        body.extend_from_slice(section);
    }
    for page in body.chunks(PAGE_BYTES) {
        header.extend_from_slice(&Sha256::digest(page));
    }
    let header_len = u32::try_from(header.len())?;
    let mut out = b"NSG3".to_vec();
    out.extend_from_slice(&header_len.to_be_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(&body);
    Ok(out)
}

fn manifest_entry_for(
    segment_id: &str,
    object_path: &str,
    doc_count: u32,
    bytes: &[u8],
) -> Outcome<SegmentManifestEntry> {
    let len_slice = bytes
        .get(4..8)
        .and_then(<[u8]>::first_chunk::<4>)
        .ok_or("missing prefix")?;
    let header_len = u32::from_be_bytes(*len_slice);
    let header_end = 8_usize
        .checked_add(usize::try_from(header_len)?)
        .ok_or("header overflow")?;
    let header_bytes = bytes.get(..header_end).ok_or("header cut short")?;
    Ok(SegmentManifestEntry {
        segment_id: segment_id.to_owned(),
        object_path: object_path.to_owned(),
        whole_sha256: hex::encode(Sha256::digest(bytes)),
        toc_sha256: hex::encode(Sha256::digest(header_bytes)),
        header_len,
        total_bytes: u64::try_from(bytes.len())?,
        doc_count,
    })
}

fn single_term_dictionary(
    term: &str,
    doc_count: u32,
    postings_len: usize,
) -> Outcome<(Vec<u8>, Vec<u8>)> {
    let mut block = Vec::new();
    put_varint(0, &mut block);
    put_varint(u64::try_from(term.len())?, &mut block);
    block.extend_from_slice(term.as_bytes());
    put_varint(u64::from(doc_count), &mut block);
    put_varint(u64::try_from(postings_len)?, &mut block);

    let mut index = Vec::new();
    put_varint(u64::try_from(term.len())?, &mut index);
    put_varint(u64::try_from(block.len())?, &mut index);
    put_varint(u64::try_from(postings_len)?, &mut index);
    index.extend_from_slice(term.as_bytes());
    Ok((index, block))
}

#[derive(Clone, Copy, Debug)]
enum PostingTamper {
    ZeroMaxTf(usize),
    ZeroMinDocLen(usize),
    OverstatedMinDocLen { block: usize, value: u32 },
    UnderstatedMaxTf(usize),
}

const POSTING_TAMPERS: [PostingTamper; 8] = [
    PostingTamper::ZeroMaxTf(0),
    PostingTamper::ZeroMaxTf(1),
    PostingTamper::ZeroMinDocLen(0),
    PostingTamper::ZeroMinDocLen(1),
    PostingTamper::OverstatedMinDocLen { block: 0, value: 2 },
    PostingTamper::OverstatedMinDocLen { block: 1, value: 3 },
    PostingTamper::OverstatedMinDocLen {
        block: 1,
        value: u32::MAX,
    },
    PostingTamper::UnderstatedMaxTf(1),
];

fn tamper_multi_block_posting(bytes: &[u8], tamper: PostingTamper) -> Outcome<Vec<u8>> {
    let mut parsed = parse_nsg3(bytes)?;
    let postings = parsed
        .sections
        .get(SEC_TERM_POSTINGS)
        .ok_or("missing term postings")?;
    let mut reader = postings.as_slice();
    let lasts = read_column(&mut reader, 2)?;
    let ordinal_lens = read_column(&mut reader, 2)?;
    let frequency_lens = read_column(&mut reader, 2)?;
    let mut max_tfs = read_column(&mut reader, 2)?;
    let mut min_doc_lens = read_column(&mut reader, 2)?;
    let tail = reader.to_vec();

    match tamper {
        PostingTamper::ZeroMaxTf(block) => {
            *max_tfs.get_mut(block).ok_or("missing block")? = 0;
        }
        PostingTamper::ZeroMinDocLen(block) => {
            *min_doc_lens.get_mut(block).ok_or("missing block")? = 0;
        }
        PostingTamper::OverstatedMinDocLen { block, value } => {
            *min_doc_lens.get_mut(block).ok_or("missing block")? = u64::from(value);
        }
        PostingTamper::UnderstatedMaxTf(block) => {
            *max_tfs.get_mut(block).ok_or("missing block")? = 1;
        }
    }

    let mut rewritten = Vec::new();
    for column in [
        &lasts,
        &ordinal_lens,
        &frequency_lens,
        &max_tfs,
        &min_doc_lens,
    ] {
        put_column(column, &mut rewritten)?;
    }
    rewritten.extend_from_slice(&tail);

    let (index, block) = single_term_dictionary("alpha", 200, rewritten.len())?;
    *parsed
        .sections
        .get_mut(SEC_TERM_INDEX)
        .ok_or("missing term index")? = index;
    *parsed.sections.get_mut(SEC_TERMS).ok_or("missing terms")? = block;
    *parsed
        .sections
        .get_mut(SEC_TERM_POSTINGS)
        .ok_or("missing term postings")? = rewritten;
    rebuild_nsg3(&parsed)
}

fn multi_block_docs() -> Vec<SearchDocument> {
    let mut docs = Vec::with_capacity(260);
    for idx in 0_u32..200 {
        let body = if idx < 4 {
            "alpha alpha alpha alpha alpha alpha alpha alpha alpha alpha"
        } else if idx < 128 {
            "alpha"
        } else {
            "alpha alpha"
        };
        docs.push(SearchDocument {
            doc_id: idx,
            object_type: "Note".to_owned(),
            object_id: format!("a-{idx:03}"),
            version: 1,
            commit_seq: 1,
            text_fields: BTreeMap::from([("body".to_owned(), body.to_owned())]),
            filter_fields: BTreeMap::new(),
            embedding: None,
        });
    }
    for idx in 200_u32..260 {
        docs.push(SearchDocument {
            doc_id: idx,
            object_type: "Note".to_owned(),
            object_id: format!("z-{idx:03}"),
            version: 1,
            commit_seq: 1,
            text_fields: BTreeMap::new(),
            filter_fields: BTreeMap::new(),
            embedding: None,
        });
    }
    docs
}

fn bind_segment_docs(segment_idx: usize, docs: &[SearchDocument]) -> VisibilitySet {
    let mut visibility = VisibilitySet::empty();
    let empty = BTreeSet::new();
    for doc in docs {
        let stored = StoredDocFields {
            doc_id: doc.doc_id,
            text_fields: doc.text_fields.clone(),
            filter_fields: doc.filter_fields.clone(),
        };
        let values: BTreeMap<String, RuntimeValue> = doc
            .text_fields
            .iter()
            .chain(&doc.filter_fields)
            .map(|(name, value)| (name.clone(), RuntimeValue::String(value.clone())))
            .collect();
        visibility.bind_projection(
            (doc.object_type.clone(), doc.object_id.clone()),
            (segment_idx, doc.doc_id),
            doc.version,
            &stored,
            &values,
            &empty,
        );
    }
    visibility
}

fn manifest_for(entry: SegmentManifestEntry, embedding: Option<EmbeddingPin>) -> SearchManifest {
    SearchManifest {
        format: MANIFEST_FORMAT.to_owned(),
        generation: 1,
        parent_manifest_sha256: None,
        org_id: "org-test".to_owned(),
        environment_id: "env-dev".to_owned(),
        world: MAIN_WORLD.to_owned(),
        frontier_commit_seq: 1,
        policy_hash: "policy-v1".to_owned(),
        analyzer: AnalyzerPin::default(),
        embedding,
        segments: vec![entry],
        tombstones: BTreeMap::new(),
        followed: None,
        rebuilds: 0,
    }
}

#[test]
fn crafted_multi_block_posting_bounds_are_refused_in_wand_and_exhaustive() {
    let docs = multi_block_docs();
    let sealed_res = SealedSegment::build("seg-multi", &AnalyzerPin::default(), None, &docs);
    assert!(sealed_res.is_ok(), "{sealed_res:?}");
    let Ok(sealed) = sealed_res else {
        return;
    };
    let visibility = bind_segment_docs(0, &docs);

    check_property(POSTING_TAMPERS, |tamper| {
        let run = || -> Outcome<()> {
            let crafted = tamper_multi_block_posting(sealed.bytes(), tamper)?;
            let mem = Arc::new(InMemory::new());
            let obj_store: Arc<dyn ObjectStore> = Arc::<InMemory>::clone(&mem);
            let store = DisaggregatedSearchStore::new(
                obj_store,
                "crafted",
                DisposableSearchCache::new(1_048_576, None),
            );
            let object_path = store.segment_object_path("seg-multi");
            let doc_count = u32::try_from(docs.len())?;
            let entry = manifest_entry_for("seg-multi", &object_path, doc_count, &crafted)?;
            let manifest = manifest_for(entry, None);
            let path = ObjectPath::parse(&object_path)?;
            run_async(async {
                mem.put(&path, crafted.into()).await?;
                for mode in [SearchMode::Bm25Wand, SearchMode::Bm25Exhaustive] {
                    let query = SearchQuery {
                        mode,
                        text: Some("alpha".to_owned()),
                        vector: None,
                        substring: None,
                        filters: Vec::new(),
                        top_k: 3,
                        include_snippets: false,
                    };
                    let outcome = store.query_hybrid(&manifest, &visibility, &query).await;
                    assert!(
                        matches!(outcome, Err(SearchError::InvalidSegment(_))),
                        "tamper {tamper:?} under {mode:?} returned {outcome:?}"
                    );
                }
                Ok::<(), Box<dyn std::error::Error>>(())
            })?
        };
        let result = run();
        assert!(result.is_ok(), "{result:?}");
    });

    let baseline = run_async(async {
        let mem = Arc::new(InMemory::new());
        let obj_store: Arc<dyn ObjectStore> = Arc::<InMemory>::clone(&mem);
        let store = DisaggregatedSearchStore::new(
            obj_store,
            "clean",
            DisposableSearchCache::new(1_048_576, None),
        );
        let entry = store.publish_segment(&sealed).await?;
        let manifest = manifest_for(entry, None);
        let query = |mode| SearchQuery {
            mode,
            text: Some("alpha".to_owned()),
            vector: None,
            substring: None,
            filters: Vec::new(),
            top_k: 3,
            include_snippets: false,
        };
        let full = store
            .query_hybrid(&manifest, &visibility, &query(SearchMode::Bm25Exhaustive))
            .await?;
        assert_eq!(store.stats().blocks_skipped_wand, 0);
        let wand = store
            .query_hybrid(&manifest, &visibility, &query(SearchMode::Bm25Wand))
            .await?;
        assert!(store.stats().blocks_skipped_wand > 0);
        assert_eq!(wand, full);
        assert_eq!(wand.hits.len(), 3);
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .and_then(|inner| inner);
    assert!(baseline.is_ok(), "{baseline:?}");
}

#[derive(Clone, Copy, Debug)]
enum VectorSectionCase {
    OneVectorWithoutPin,
    TwoVectorsWithoutPin,
    NonZeroPlaceBaseWithoutVectors,
    NonEmptyPlacesWithoutVectors,
    TrailingPlaceByteWithoutVectors,
    ValidEmptyWithoutPin,
    ValidEmptyWithPin,
    ValidPopulatedWithPin,
}

const VECTOR_SECTION_CASES: [VectorSectionCase; 8] = [
    VectorSectionCase::OneVectorWithoutPin,
    VectorSectionCase::TwoVectorsWithoutPin,
    VectorSectionCase::NonZeroPlaceBaseWithoutVectors,
    VectorSectionCase::NonEmptyPlacesWithoutVectors,
    VectorSectionCase::TrailingPlaceByteWithoutVectors,
    VectorSectionCase::ValidEmptyWithoutPin,
    VectorSectionCase::ValidEmptyWithPin,
    VectorSectionCase::ValidPopulatedWithPin,
];

fn vector_case_bytes(case: VectorSectionCase, pin: &EmbeddingPin) -> Outcome<Vec<u8>> {
    let base_docs = |with_vectors: bool| -> Vec<SearchDocument> {
        (0_u32..4)
            .map(|doc_id| SearchDocument {
                doc_id,
                object_type: "Note".to_owned(),
                object_id: format!("d-{doc_id}"),
                version: 1,
                commit_seq: 1,
                text_fields: BTreeMap::from([("body".to_owned(), format!("word-{doc_id}"))]),
                filter_fields: BTreeMap::new(),
                embedding: with_vectors.then(|| vec![1.0, 0.0, 0.0]),
            })
            .collect()
    };
    match case {
        VectorSectionCase::ValidEmptyWithoutPin => {
            let sealed =
                SealedSegment::build("seg-vec", &AnalyzerPin::default(), None, &base_docs(false))?;
            Ok(sealed.bytes().to_vec())
        }
        VectorSectionCase::ValidEmptyWithPin => {
            let sealed = SealedSegment::build(
                "seg-vec",
                &AnalyzerPin::default(),
                Some(pin),
                &base_docs(false),
            )?;
            Ok(sealed.bytes().to_vec())
        }
        VectorSectionCase::ValidPopulatedWithPin => {
            let sealed = SealedSegment::build(
                "seg-vec",
                &AnalyzerPin::default(),
                Some(pin),
                &base_docs(true),
            )?;
            Ok(sealed.bytes().to_vec())
        }
        VectorSectionCase::OneVectorWithoutPin
        | VectorSectionCase::TwoVectorsWithoutPin
        | VectorSectionCase::NonZeroPlaceBaseWithoutVectors
        | VectorSectionCase::NonEmptyPlacesWithoutVectors
        | VectorSectionCase::TrailingPlaceByteWithoutVectors => {
            let sealed =
                SealedSegment::build("seg-vec", &AnalyzerPin::default(), None, &base_docs(false))?;
            let mut parsed = parse_nsg3(sealed.bytes())?;
            let mut places = Vec::new();
            let mut vectors = Vec::new();
            match case {
                VectorSectionCase::OneVectorWithoutPin => {
                    put_column(&[0], &mut places)?;
                    vectors.extend_from_slice(&1.0_f32.to_le_bytes());
                }
                VectorSectionCase::TwoVectorsWithoutPin => {
                    put_column(&[0, 1], &mut places)?;
                    vectors.extend_from_slice(&1.0_f32.to_le_bytes());
                    vectors.extend_from_slice(&2.0_f32.to_le_bytes());
                }
                VectorSectionCase::NonZeroPlaceBaseWithoutVectors => {
                    put_column(&[1], &mut places)?;
                }
                VectorSectionCase::NonEmptyPlacesWithoutVectors => {
                    put_column(&[0, 1], &mut places)?;
                }
                VectorSectionCase::TrailingPlaceByteWithoutVectors => {
                    put_column(&[], &mut places)?;
                    places.push(0);
                }
                VectorSectionCase::ValidEmptyWithoutPin
                | VectorSectionCase::ValidEmptyWithPin
                | VectorSectionCase::ValidPopulatedWithPin => {}
            }
            *parsed
                .sections
                .get_mut(SEC_VECTOR_PLACES)
                .ok_or("missing vector places")? = places;
            *parsed
                .sections
                .get_mut(SEC_VECTORS)
                .ok_or("missing vectors")? = vectors;
            rebuild_nsg3(&parsed)
        }
    }
}

#[test]
fn open_segment_refuses_vectors_or_places_when_embedding_pin_is_missing() {
    let pin = EmbeddingPin {
        model_id: "embed-v1".to_owned(),
        dims: 3,
        metric: VectorMetric::DotProduct,
    };

    check_property(VECTOR_SECTION_CASES, |case| {
        let run = || -> Outcome<()> {
            let raw = vector_case_bytes(case, &pin)?;
            let mem = Arc::new(InMemory::new());
            let obj_store: Arc<dyn ObjectStore> = Arc::<InMemory>::clone(&mem);
            let store = DisaggregatedSearchStore::new(
                obj_store,
                "vec-check",
                DisposableSearchCache::new(1_048_576, None),
            );
            let object_path = store.segment_object_path("seg-vec");
            let entry = manifest_entry_for("seg-vec", &object_path, 4, &raw)?;
            let path = ObjectPath::parse(&object_path)?;
            run_async(async {
                mem.put(&path, raw.into()).await?;
                let outcome = OpenSegment::open(&store, &entry).await;
                match case {
                    VectorSectionCase::OneVectorWithoutPin
                    | VectorSectionCase::TwoVectorsWithoutPin => {
                        assert!(
                            matches!(outcome, Err(SearchError::MissingEmbeddingPin)),
                            "case {case:?} returned {outcome:?}"
                        );
                    }
                    VectorSectionCase::NonZeroPlaceBaseWithoutVectors
                    | VectorSectionCase::NonEmptyPlacesWithoutVectors
                    | VectorSectionCase::TrailingPlaceByteWithoutVectors => {
                        assert!(
                            matches!(
                                outcome,
                                Err(SearchError::InvalidSegment(_)
                                    | SearchError::MissingEmbeddingPin)
                            ),
                            "case {case:?} returned {outcome:?}"
                        );
                    }
                    VectorSectionCase::ValidEmptyWithoutPin
                    | VectorSectionCase::ValidEmptyWithPin
                    | VectorSectionCase::ValidPopulatedWithPin => {
                        assert!(outcome.is_ok(), "case {case:?} returned {outcome:?}");
                    }
                }
                Ok::<(), Box<dyn std::error::Error>>(())
            })?
        };
        let result = run();
        assert!(result.is_ok(), "{result:?}");
    });
}
