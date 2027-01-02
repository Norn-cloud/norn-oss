use std::any::Any;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::ops::Range;
use std::sync::Arc;

use super::dictionary::TermPostings;
use super::manifest::SegmentManifestEntry;
use super::packed::{Keyed, PACKED_MAGIC, PackedFront, PackedHeader, Section};
use super::packed_writer::encode_packed;
use super::ranking::LoadedList;
use super::segment::{
    BlockKind, DocMetaBlock, DocStoreBlock, EncodedSegment, SEGMENT_MAGIC, SEGMENT_PREFIX_LEN,
    StoredDocFields, VectorBlock, sha256_hex,
};
use super::types::{SearchDocument, SearchError};
use super::typos::Speller;

const EAGER_BYTES: u64 = 262_144;
const LARGEST_GAP: usize = 4;

pub type Ready = Arc<dyn Any + Send + Sync>;

pub trait SegmentHost: Send + Sync {
    fn read(
        &self,
        object_path: &str,
        digest: &str,
        range: Range<u64>,
    ) -> impl Future<Output = Result<Vec<u8>, SearchError>> + Send;

    fn held(&self, object_path: &str, digest: &str, part: &str) -> Option<Ready>;

    fn hold(&self, object_path: &str, digest: &str, part: &str, bytes: usize, value: Ready);

    fn refuse(&self, object_path: &str, digest: &str, range: Range<u64>);
}

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(what.to_owned())
}

fn size(value: u64) -> Result<usize, SearchError> {
    usize::try_from(value).map_err(|_err| invalid("segment too large"))
}

#[derive(Debug, Clone)]
struct Window {
    bytes: Arc<[u8]>,
    range: Range<usize>,
}

impl Window {
    fn as_slice(&self) -> &[u8] {
        self.bytes.get(self.range.clone()).unwrap_or_default()
    }
}

#[derive(Debug)]
pub struct OpenSegment {
    object_path: String,
    digest: String,
    header: PackedHeader,
    front: PackedFront,
    converted: Option<Arc<[u8]>>,
}

struct Pages {
    held: BTreeMap<usize, Arc<[u8]>>,
}

impl OpenSegment {
    pub(crate) const fn header(&self) -> &PackedHeader {
        &self.header
    }

    pub(crate) const fn front(&self) -> &PackedFront {
        &self.front
    }

    fn check_entry(&self, entry: &SegmentManifestEntry) -> Result<(), SearchError> {
        if self.header.segment_id == entry.segment_id && self.header.doc_count == entry.doc_count {
            return Ok(());
        }
        Err(SearchError::InvalidSegment(format!(
            "segment `{}` does not match its manifest entry",
            entry.segment_id
        )))
    }

    pub async fn open<H: SegmentHost>(
        host: &H,
        entry: &SegmentManifestEntry,
    ) -> Result<Arc<Self>, SearchError> {
        let digest = format!("{}:{}", entry.whole_sha256, entry.toc_sha256);
        let front = format!("front:{}:{}", entry.header_len, entry.total_bytes);
        if let Some(ready) = host.held(&entry.object_path, &digest, &front)
            && let Ok(segment) = ready.downcast::<Self>()
        {
            segment.check_entry(entry)?;
            return Ok(segment);
        }
        let header_end = SEGMENT_PREFIX_LEN
            .checked_add(u64::from(entry.header_len))
            .filter(|end| *end <= entry.total_bytes)
            .ok_or_else(|| invalid("header does not fit the segment"))?;
        let eager = header_end
            .saturating_add(EAGER_BYTES)
            .min(entry.total_bytes);
        let bytes = host.read(&entry.object_path, &digest, 0..eager).await?;
        let header = bytes.get(..size(header_end)?).unwrap_or_default();
        let actual = sha256_hex(header);
        if actual != entry.toc_sha256 {
            host.refuse(&entry.object_path, &digest, 0..eager);
            return Err(SearchError::DigestMismatch {
                label: format!("header:{}", entry.segment_id),
                expected: entry.toc_sha256.clone(),
                actual,
            });
        }
        let segment = if header.starts_with(PACKED_MAGIC) {
            Self::open_packed(host, entry, digest, header, &bytes).await?
        } else if header.starts_with(SEGMENT_MAGIC) {
            Self::convert(host, entry, digest).await?
        } else {
            return Err(invalid("unrecognized segment magic"));
        };
        segment.check_entry(entry)?;
        let segment = Arc::new(segment);
        let weight = size_of::<Self>()
            .saturating_add(segment.object_path.len())
            .saturating_add(segment.digest.len())
            .saturating_add(segment.header.size())
            .saturating_add(segment.front.size())
            .saturating_add(segment.converted.as_ref().map_or(0, |bytes| bytes.len()));
        host.hold(
            &entry.object_path,
            &segment.digest,
            &front,
            weight,
            Arc::<Self>::clone(&segment),
        );
        Ok(segment)
    }

    async fn open_packed<H: SegmentHost>(
        host: &H,
        entry: &SegmentManifestEntry,
        digest: String,
        header: &[u8],
        bytes: &[u8],
    ) -> Result<Self, SearchError> {
        let header = PackedHeader::open(header)?;
        if header.total_len() != size(entry.total_bytes)? {
            return Err(invalid("segment length does not match its manifest entry"));
        }
        let reader = PageReader {
            host,
            object_path: &entry.object_path,
            digest: &digest,
            header: &header,
        };
        let mut pages = Pages {
            held: BTreeMap::new(),
        };
        reader.keep(&mut pages, 0, bytes)?;
        let range = header.front_range();
        reader
            .fill(&mut pages, std::slice::from_ref(&range))
            .await?;
        let front = pages.window(&header, range)?;
        Ok(Self {
            object_path: entry.object_path.clone(),
            digest,
            front: PackedFront::open(&header, front.as_slice())?,
            header,
            converted: None,
        })
    }

    async fn convert<H: SegmentHost>(
        host: &H,
        entry: &SegmentManifestEntry,
        digest: String,
    ) -> Result<Self, SearchError> {
        let bytes = host
            .read(&entry.object_path, &digest, 0..entry.total_bytes)
            .await?;
        let actual = sha256_hex(&bytes);
        if actual != entry.whole_sha256 {
            host.refuse(&entry.object_path, &digest, 0..entry.total_bytes);
            return Err(SearchError::DigestMismatch {
                label: entry.segment_id.clone(),
                expected: entry.whole_sha256.clone(),
                actual,
            });
        }
        let old = EncodedSegment::decode_from_bytes(bytes)?;
        let bytes = encode_packed(
            &old.toc.segment_id,
            &old.toc.analyzer,
            old.toc.embedding.as_ref(),
            &source_documents(&old)?,
            true,
        )?;
        let header_len = PackedHeader::len_in(&bytes)?;
        let header = PackedHeader::open(bytes.get(..header_len).unwrap_or_default())?;
        let front = bytes.get(header.front_range()).unwrap_or_default();
        Ok(Self {
            object_path: entry.object_path.clone(),
            digest,
            front: PackedFront::open(&header, front)?,
            header,
            converted: Some(bytes.into()),
        })
    }

    async fn windows<H: SegmentHost>(
        &self,
        host: &H,
        ranges: &[Range<usize>],
    ) -> Result<Vec<Window>, SearchError> {
        if let Some(bytes) = &self.converted {
            return Ok(ranges
                .iter()
                .map(|range| Window {
                    bytes: Arc::clone(bytes),
                    range: range.clone(),
                })
                .collect());
        }
        let reader = PageReader {
            host,
            object_path: &self.object_path,
            digest: &self.digest,
            header: &self.header,
        };
        let mut pages = Pages {
            held: BTreeMap::new(),
        };
        reader.fill(&mut pages, ranges).await?;
        let mut joined: BTreeMap<(usize, usize), Window> = BTreeMap::new();
        let mut out = Vec::with_capacity(ranges.len());
        for range in ranges {
            let window = match joined.entry((range.start, range.end)) {
                Entry::Occupied(held) => held.get().clone(),
                Entry::Vacant(free) => free
                    .insert(pages.window(&self.header, range.clone())?)
                    .clone(),
            };
            out.push(window);
        }
        Ok(out)
    }

    pub(crate) async fn lists<H: SegmentHost>(
        &self,
        host: &H,
        keyed: Keyed,
        keys: &[String],
    ) -> Result<Vec<Option<Arc<LoadedList>>>, SearchError> {
        let part = |key: &str| format!("{}:{key}", keyed.label());
        let mut out: Vec<Option<Arc<LoadedList>>> = keys
            .iter()
            .map(|key| {
                host.held(&self.object_path, &self.digest, &part(key))?
                    .downcast()
                    .ok()
            })
            .collect();
        let index = self.front.index(keyed);
        let wanted: Vec<_> = keys
            .iter()
            .enumerate()
            .filter(|(at, _)| out.get(*at).is_some_and(Option::is_none))
            .filter_map(|(at, key)| Some((at, key, index.block_for(key)?)))
            .collect();
        let ranges = wanted
            .iter()
            .map(|(_, _, block)| self.header.within(keyed.blocks(), block.start, block.len))
            .collect::<Result<Vec<_>, _>>()?;
        let blocks = self.windows(host, &ranges).await?;
        let mut found: Vec<(usize, &String, TermPostings)> = Vec::new();
        for ((at, key, block), window) in wanted.into_iter().zip(&blocks) {
            if let Some(postings) = block.find(window.as_slice(), key)? {
                found.push((at, key, postings));
            }
        }
        let ranges = found
            .iter()
            .map(|(_, _, postings)| {
                self.header
                    .within(keyed.postings(), postings.start, postings.len)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let lists = self.windows(host, &ranges).await?;
        for ((at, key, postings), window) in found.into_iter().zip(&lists) {
            let list = Arc::new(LoadedList::load(
                window.as_slice(),
                postings.doc_count,
                keyed == Keyed::Terms,
                self.header.doc_count,
            )?);
            host.hold(
                &self.object_path,
                &self.digest,
                &part(key),
                list.size(),
                Arc::<LoadedList>::clone(&list),
            );
            if let Some(slot) = out.get_mut(at) {
                *slot = Some(list);
            }
        }
        Ok(out)
    }

    pub(crate) async fn spellings<H: SegmentHost>(
        &self,
        host: &H,
        speller: &mut Speller,
        near: &mut BTreeMap<usize, BTreeSet<String>>,
    ) -> Result<(), SearchError> {
        let blocks = self
            .front
            .index(Keyed::Terms)
            .blocks_opening(&speller.opening());
        let ranges = blocks
            .iter()
            .map(|block| self.header.within(Section::Terms, block.start, block.len))
            .collect::<Result<Vec<_>, _>>()?;
        let windows = self.windows(host, &ranges).await?;
        for (block, window) in blocks.iter().zip(&windows) {
            block.each_term(window.as_slice(), |term| {
                if let Some(edits) = speller.edits(term) {
                    near.entry(edits).or_default().insert(term.to_owned());
                }
            })?;
        }
        Ok(())
    }

    pub(crate) async fn stored<H: SegmentHost>(
        &self,
        host: &H,
        ordinals: &[usize],
    ) -> Result<Vec<StoredDocFields>, SearchError> {
        let blocks: BTreeMap<usize, _> = ordinals
            .iter()
            .filter_map(|ordinal| self.front.stored().block_for(*ordinal))
            .map(|block| (block.first, block))
            .collect();
        let ranges = blocks
            .values()
            .map(|block| self.header.within(Section::Stored, block.start, block.len))
            .collect::<Result<Vec<_>, _>>()?;
        let windows = self.windows(host, &ranges).await?;
        let mut out = Vec::new();
        for (block, window) in blocks.values().zip(&windows) {
            out.append(&mut self.front.stored().read(
                block,
                window.as_slice(),
                self.front.documents().doc_ids(),
            )?);
        }
        Ok(out)
    }

    pub(crate) async fn vectors<H: SegmentHost>(
        &self,
        host: &H,
    ) -> Result<Vec<(usize, Vec<f32>)>, SearchError> {
        let windows = self
            .windows(host, &[self.header.section(Section::Vectors)])
            .await?;
        let window = windows.first().ok_or_else(|| invalid("no vectors"))?;
        self.front.vectors(window.as_slice())
    }
}

fn source_documents(old: &EncodedSegment) -> Result<Vec<SearchDocument>, SearchError> {
    let mut fields: BTreeMap<u32, StoredDocFields> = BTreeMap::new();
    for (at, _) in old.toc.blocks_of_kind(BlockKind::DocStore) {
        let block: DocStoreBlock = old.decode_block_json(at)?;
        fields.extend(block.docs.into_iter().map(|doc| (doc.doc_id, doc)));
    }
    let mut vectors: BTreeMap<u32, Vec<f32>> = BTreeMap::new();
    for (at, _) in old.toc.blocks_of_kind(BlockKind::Vector) {
        let block: VectorBlock = old.decode_block_json(at)?;
        for entry in block.entries {
            let vector = entry.vector_bits.into_iter().map(f32::from_bits).collect();
            vectors.insert(entry.doc_id, vector);
        }
    }
    let mut docs = Vec::new();
    for (at, _) in old.toc.blocks_of_kind(BlockKind::DocMeta) {
        let block: DocMetaBlock = old.decode_block_json(at)?;
        for doc in block.docs {
            let fields = fields
                .remove(&doc.doc_id)
                .ok_or_else(|| SearchError::MissingBlock(format!("stored doc {}", doc.doc_id)))?;
            docs.push(SearchDocument {
                doc_id: doc.doc_id,
                object_type: doc.object_type,
                object_id: doc.object_id,
                version: doc.version,
                commit_seq: doc.commit_seq,
                text_fields: fields.text_fields,
                filter_fields: fields.filter_fields,
                embedding: vectors.remove(&doc.doc_id),
            });
        }
    }
    Ok(docs)
}

impl Pages {
    fn window(&self, header: &PackedHeader, range: Range<usize>) -> Result<Window, SearchError> {
        let pages = header.pages_for(&range);
        let start = header.page_range(pages.start).start;
        let inside = |at: usize| at.checked_sub(start).ok_or_else(|| invalid("cut short"));
        if range.is_empty() {
            return Ok(Window {
                bytes: Arc::from([]),
                range: 0..0,
            });
        }
        let here = inside(range.start)?..inside(range.end)?;
        let page = |page: usize| {
            self.held
                .get(&page)
                .ok_or_else(|| SearchError::MissingBlock(format!("page {page}")))
        };
        if pages.len() == 1 {
            return Ok(Window {
                bytes: Arc::clone(page(pages.start)?),
                range: here,
            });
        }
        let mut joined = Vec::new();
        for at in pages {
            joined.extend_from_slice(page(at)?);
        }
        Ok(Window {
            bytes: joined.into(),
            range: here,
        })
    }
}

struct PageReader<'a, H> {
    host: &'a H,
    object_path: &'a str,
    digest: &'a str,
    header: &'a PackedHeader,
}

impl<H: SegmentHost> PageReader<'_, H> {
    fn keep(&self, pages: &mut Pages, start: usize, bytes: &[u8]) -> Result<(), SearchError> {
        let supplied = start..start.saturating_add(bytes.len());
        for page in self.header.pages_for(&supplied) {
            let range = self.header.page_range(page);
            let inside = range
                .start
                .checked_sub(start)
                .zip(range.end.checked_sub(start))
                .and_then(|(from, to)| bytes.get(from..to));
            let Some(inside) = inside else {
                continue;
            };
            if let Err(error) = self.header.check_page(page, inside) {
                let end = start.saturating_add(bytes.len());
                self.host
                    .refuse(self.object_path, self.digest, wide(start)?..wide(end)?);
                return Err(error);
            }
            let inside: Arc<[u8]> = Arc::from(inside);
            self.host.hold(
                self.object_path,
                self.digest,
                &format!("page:{page}"),
                inside.len(),
                Arc::new(Arc::clone(&inside)),
            );
            pages.held.insert(page, inside);
        }
        Ok(())
    }

    async fn fill(&self, pages: &mut Pages, ranges: &[Range<usize>]) -> Result<(), SearchError> {
        let mut wanted = BTreeSet::new();
        for range in ranges {
            wanted.extend(self.header.pages_for(range));
        }
        let mut missing = Vec::new();
        for page in wanted {
            if pages.held.contains_key(&page) {
                continue;
            }
            let held = self
                .host
                .held(self.object_path, self.digest, &format!("page:{page}"))
                .and_then(|ready| ready.downcast::<Arc<[u8]>>().ok());
            if let Some(bytes) = held {
                pages.held.insert(page, Arc::clone(&bytes));
            } else {
                missing.push(page);
            }
        }
        for run in missing.chunk_by(|before, after| after.saturating_sub(*before) <= LARGEST_GAP) {
            let (Some(first), Some(last)) = (run.first(), run.last()) else {
                continue;
            };
            let start = self.header.page_range(*first).start;
            let end = self.header.page_range(*last).end;
            let bytes = self
                .host
                .read(self.object_path, self.digest, wide(start)?..wide(end)?)
                .await?;
            if bytes.len() != end.saturating_sub(start) {
                return Err(SearchError::Storage("range read was cut short".to_owned()));
            }
            self.keep(pages, start, &bytes)?;
        }
        Ok(())
    }
}

fn wide(value: usize) -> Result<u64, SearchError> {
    u64::try_from(value).map_err(|_err| invalid("segment too large"))
}
