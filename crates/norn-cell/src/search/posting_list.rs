use std::ops::Range;

use super::postings::{
    BLOCK_LEN, Block, decode_frequencies, decode_ordinals, encode_frequencies, encode_ordinals,
    ordinals_len,
};
use super::segment::PostingEntry;
use super::types::SearchError;
use super::wire::{Reader, put_column};

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("posting list: {what}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PostingSpan {
    pub(crate) count: usize,
    pub(crate) last: u32,
    pub(crate) max_tf: u32,
    pub(crate) min_doc_len: u32,
    ordinals: Range<usize>,
    frequencies: Range<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PostingList {
    spans: Vec<PostingSpan>,
    segment_docs: u32,
}

pub(crate) fn encode_list(
    entries: &[PostingEntry],
    doc_lens: Option<&[u32]>,
    out: &mut Vec<u8>,
) -> Result<(), SearchError> {
    let (mut ordinals, mut frequencies) = (Vec::new(), Vec::new());
    let mut columns: [Vec<u64>; 5] = Default::default();
    for chunk in entries.chunks(BLOCK_LEN) {
        let starts = (ordinals.len(), frequencies.len());
        let places: Vec<u32> = chunk.iter().map(|entry| entry.doc_id).collect();
        encode_ordinals(&places, &mut ordinals)?;
        let (mut max_tf, mut min_doc_len) = (0, 0);
        if let Some(doc_lens) = doc_lens {
            let counts: Vec<u32> = chunk.iter().map(|entry| entry.tf).collect();
            encode_frequencies(&counts, &mut frequencies)?;
            max_tf = counts.iter().copied().max().unwrap_or(0);
            min_doc_len = places
                .iter()
                .map(|place| {
                    usize::try_from(*place)
                        .ok()
                        .and_then(|place| doc_lens.get(place).copied())
                        .ok_or_else(|| invalid("document outside the segment"))
                })
                .try_fold(u32::MAX, |least, len| len.map(|len| least.min(len)))?;
        }
        let row = [
            places.last().copied().map(u64::from),
            u64::try_from(ordinals.len().saturating_sub(starts.0)).ok(),
            u64::try_from(frequencies.len().saturating_sub(starts.1)).ok(),
            Some(u64::from(max_tf)),
            Some(u64::from(min_doc_len)),
        ];
        for (column, value) in columns.iter_mut().zip(row) {
            column.push(value.ok_or_else(|| invalid("block too large"))?);
        }
    }
    if entries.len() > BLOCK_LEN {
        for column in columns.iter().take(if doc_lens.is_some() { 5 } else { 2 }) {
            put_column(column, out)?;
        }
    }
    out.append(&mut ordinals);
    out.append(&mut frequencies);
    Ok(())
}

impl PostingList {
    pub(crate) fn open(
        bytes: &[u8],
        doc_count: u32,
        ranked: bool,
        segment_docs: u32,
    ) -> Result<Self, SearchError> {
        let total = usize::try_from(doc_count).map_err(|_err| invalid("too many documents"))?;
        if doc_count == 0 || doc_count > segment_docs {
            return Err(invalid("wrong document count"));
        }
        if total <= BLOCK_LEN {
            return Self::open_single(bytes, total, ranked, segment_docs);
        }
        let blocks = total.div_ceil(BLOCK_LEN);
        if blocks > bytes.len() {
            return Err(invalid("cut short"));
        }
        let mut reader = Reader(bytes);
        let lasts = reader.narrow_column(blocks)?;
        let ordinal_lens = reader.column(blocks)?;
        let [frequency_lens, max_tfs, min_doc_lens] = if ranked {
            [
                reader.column(blocks)?,
                reader.column(blocks)?,
                reader.column(blocks)?,
            ]
        } else {
            [vec![0; blocks], vec![0; blocks], vec![0; blocks]]
        };
        let mut cursor = bytes.len().saturating_sub(reader.0.len());
        let ordinals = ranges(&ordinal_lens, &mut cursor)?;
        let frequencies = ranges(&frequency_lens, &mut cursor)?;
        if cursor != bytes.len()
            || !lasts.is_sorted_by(|before, after| before < after)
            || lasts.last().is_some_and(|last| *last >= segment_docs)
        {
            return Err(invalid("blocks do not cover the list"));
        }
        let mut left = total;
        let spans = lasts
            .into_iter()
            .zip(ordinals.into_iter().zip(frequencies))
            .zip(max_tfs.iter().zip(&min_doc_lens))
            .map(|((last, (ordinals, frequencies)), (max_tf, min_doc_len))| {
                let count = left.min(BLOCK_LEN);
                left = left.saturating_sub(count);
                let max_tf = u32::try_from(*max_tf).map_err(|_err| invalid("number too large"))?;
                let min_doc_len =
                    u32::try_from(*min_doc_len).map_err(|_err| invalid("number too large"))?;
                if ranked && (max_tf == 0 || min_doc_len == 0) {
                    return Err(invalid("block bound must be positive"));
                }
                Ok(PostingSpan {
                    count,
                    last,
                    max_tf,
                    min_doc_len,
                    ordinals,
                    frequencies,
                })
            })
            .collect::<Result<Vec<_>, SearchError>>()?;
        Ok(Self {
            spans,
            segment_docs,
        })
    }

    fn open_single(
        bytes: &[u8],
        count: usize,
        ranked: bool,
        segment_docs: u32,
    ) -> Result<Self, SearchError> {
        let split = if ranked {
            ordinals_len(bytes, count).ok_or_else(|| invalid("cut short"))?
        } else {
            bytes.len()
        };
        let mut block = [0; BLOCK_LEN];
        let places = bytes.get(..split).ok_or_else(|| invalid("cut short"))?;
        let last = decode_ordinals(places, count, segment_docs, &mut block)?
            .last()
            .copied()
            .unwrap_or(0);
        let (mut max_tf, mut min_doc_len) = (0, 0);
        if ranked {
            let counts = bytes.get(split..).ok_or_else(|| invalid("cut short"))?;
            let counts = decode_frequencies(counts, count, &mut block)?;
            max_tf = counts.iter().copied().max().unwrap_or(0);
            min_doc_len = 1;
        }
        Ok(Self {
            spans: vec![PostingSpan {
                count,
                last,
                max_tf,
                min_doc_len,
                ordinals: 0..split,
                frequencies: split..bytes.len(),
            }],
            segment_docs,
        })
    }

    pub(crate) fn spans(&self) -> &[PostingSpan] {
        &self.spans
    }

    pub(crate) fn ordinals<'a>(
        &self,
        bytes: &[u8],
        at: usize,
        out: &'a mut Block,
    ) -> Result<&'a [u32], SearchError> {
        let span = self.spans.get(at).ok_or_else(|| invalid("no such block"))?;
        let before = at
            .checked_sub(1)
            .and_then(|at| self.spans.get(at))
            .map(|span| span.last);
        let packed = bytes
            .get(span.ordinals.clone())
            .ok_or_else(|| invalid("cut short"))?;
        let ordinals = decode_ordinals(packed, span.count, self.segment_docs, out)?;
        if ordinals.last() != Some(&span.last) || ordinals.first().copied() <= before {
            return Err(invalid("block does not match its entry"));
        }
        Ok(ordinals)
    }

    pub(crate) fn frequencies<'a>(
        &self,
        bytes: &[u8],
        at: usize,
        out: &'a mut Block,
    ) -> Result<&'a [u32], SearchError> {
        let span = self.spans.get(at).ok_or_else(|| invalid("no such block"))?;
        let packed = bytes
            .get(span.frequencies.clone())
            .ok_or_else(|| invalid("cut short"))?;
        let frequencies = decode_frequencies(packed, span.count, out)?;
        if frequencies.iter().any(|tf| *tf > span.max_tf) {
            return Err(invalid("block does not match its entry"));
        }
        Ok(frequencies)
    }
}

fn ranges(lens: &[u64], cursor: &mut usize) -> Result<Vec<Range<usize>>, SearchError> {
    lens.iter()
        .map(|len| {
            let start = *cursor;
            *cursor = usize::try_from(*len)
                .ok()
                .and_then(|len| start.checked_add(len))
                .ok_or_else(|| invalid("block too large"))?;
            Ok(start..*cursor)
        })
        .collect()
}
