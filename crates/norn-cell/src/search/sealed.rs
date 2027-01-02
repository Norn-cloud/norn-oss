use super::packed::{PackedHeader, PackedSegment};
use super::packed_writer::encode_packed;
#[cfg(test)]
use super::segment::EncodedSegment;
use super::segment::sha256_hex;
use super::types::{AnalyzerPin, EmbeddingPin, SearchDocument, SearchError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedSegment {
    segment_id: String,
    bytes: Vec<u8>,
    header_len: u32,
    toc_sha256: String,
    whole_sha256: String,
    doc_count: u32,
}

impl SealedSegment {
    pub fn build(
        segment_id: &str,
        analyzer: &AnalyzerPin,
        embedding: Option<&EmbeddingPin>,
        docs: &[SearchDocument],
    ) -> Result<Self, SearchError> {
        Self::seal(encode_packed(segment_id, analyzer, embedding, docs, false)?)
    }

    pub fn rebuild(
        segment_id: &str,
        analyzer: &AnalyzerPin,
        embedding: Option<&EmbeddingPin>,
        docs: &[SearchDocument],
    ) -> Result<Self, SearchError> {
        Self::seal(encode_packed(segment_id, analyzer, embedding, docs, true)?)
    }

    #[must_use]
    pub fn segment_id(&self) -> &str {
        &self.segment_id
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[must_use]
    pub const fn header_len(&self) -> u32 {
        self.header_len
    }

    #[must_use]
    pub fn toc_sha256(&self) -> &str {
        &self.toc_sha256
    }

    #[must_use]
    pub fn whole_sha256(&self) -> &str {
        &self.whole_sha256
    }

    #[must_use]
    pub const fn doc_count(&self) -> u32 {
        self.doc_count
    }

    fn seal(bytes: Vec<u8>) -> Result<Self, SearchError> {
        let header_end = PackedHeader::len_in(&bytes)?;
        let segment = PackedSegment::open(bytes)?;
        segment.validate()?;
        let header = segment.header();
        let (segment_id, doc_count) = (header.segment_id.clone(), header.doc_count);
        let bytes = segment.into_bytes();
        let invalid = || SearchError::InvalidSegment("segment header too large".to_owned());
        let prefixed = bytes.get(..header_end).ok_or_else(invalid)?;
        Ok(Self {
            segment_id,
            header_len: header_end
                .checked_sub(PackedHeader::PREFIX_LEN)
                .and_then(|len| u32::try_from(len).ok())
                .ok_or_else(invalid)?,
            toc_sha256: sha256_hex(prefixed),
            whole_sha256: sha256_hex(&bytes),
            doc_count,
            bytes,
        })
    }
}

#[cfg(test)]
impl From<EncodedSegment> for SealedSegment {
    fn from(old: EncodedSegment) -> Self {
        Self {
            segment_id: old.toc.segment_id,
            bytes: old.bytes,
            header_len: old.header_len,
            toc_sha256: old.toc_sha256,
            whole_sha256: old.whole_sha256,
            doc_count: old.toc.doc_count,
        }
    }
}
