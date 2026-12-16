#![doc = " Disaggregated Git Smart HTTP engine backed by immutable pack layers and CAS manifests."]

pub mod hash;
pub mod manifest;
pub mod pack;
pub mod pktline;
#[cfg(feature = "native")]
pub mod store;
pub mod zlib;

#[cfg(all(test, feature = "native", not(target_arch = "wasm32")))]
mod tests;

pub use hash::{
    GitHashFormat, GitObjectKind, GitOid, Sha1Hasher, digest_bytes, hash_git_object,
    parse_commit_parents_and_tree, parse_tag_target, parse_tree_entries, sha1_digest,
    sha256_digest, sha256_hex,
};
pub use manifest::{
    AllowAllPushPolicy, CompactionOutcome, DEFAULT_HEAD_REF, GIT_MANIFEST_FORMAT, GitRepoManifest,
    PackLayerMeta, PushJudgmentRequest, PushPolicyDecision, PushPolicyJudge, ReceivePackOutcome,
    RefUpdateIntent,
};
pub use pack::{
    BuiltPack, GitObject, PackLayerIndex, PackLimits, PackObjectEntry, apply_git_delta, build_pack,
    decode_single_pack_entry, parse_pack,
};
pub use pktline::{
    GitService, MAX_PKT_LINE_LEN, MAX_PKT_PAYLOAD_LEN, PktLine, ReceivePackCommand,
    ReceivePackRequest, UploadPackRequest, advertise_refs, append_pkt_line, encode_pkt_line,
    encode_receive_pack_response, encode_upload_pack_response, parse_receive_pack_request,
    parse_upload_pack_request, read_pkt_line, validate_ref_name,
};
#[cfg(feature = "native")]
pub use store::{DisaggregatedGitStore, DisposablePackCache, GitRepoConfig};
pub use zlib::{adler32, zlib_compress_stored, zlib_decompress_prefix};

#[doc = " Errors produced by the disaggregated Git engine and its wire/pack codecs."]
#[derive(Debug, thiserror::Error)]
pub enum GitLakeError {
    #[doc = " Invalid hexadecimal or raw Git object identifier."]
    #[error("invalid git object identifier: {0}")]
    InvalidOid(String),
    #[doc = " Malformed commit, tree, or tag payload."]
    #[error("invalid git object: {0}")]
    InvalidObject(String),
    #[doc = " Invalid RFC 1950/1951 `zlib` or `DEFLATE` stream or output bound exceeded."]
    #[error("zlib codec error: {0}")]
    Zlib(String),
    #[doc = " Malformed or over-limit Git `PACK` v2 stream or delta."]
    #[error("packfile codec error: {0}")]
    Pack(String),
    #[doc = " Malformed Smart HTTP `pkt-line` frame or service payload."]
    #[error("smart HTTP protocol error: {0}")]
    Protocol(String),
    #[doc = " Invalid or incompatible [`GitRepoManifest`]."]
    #[error("manifest error: {0}")]
    Manifest(String),
    #[doc = " Referenced Git object is absent from the incoming pack and active manifest layers."]
    #[error("missing git object: {0}")]
    MissingObject(String),
    #[doc = " Content digest verification failed for a pack layer, object, or trailer."]
    #[error("digest mismatch for {context}: expected {expected}, got {actual}")]
    DigestMismatch {
        #[doc = " Human-readable description of the verified artifact."]
        context: String,
        #[doc = " Expected hexadecimal digest or byte length."]
        expected: String,
        #[doc = " Observed hexadecimal digest or byte length."]
        actual: String,
    },
    #[doc = " Optimistic CAS conflict on a ref transition or `manifest.json` generation."]
    #[error("ref conflict for {ref_name}: expected {expected}, actual {actual}")]
    RefConflict {
        #[doc = " Reference or manifest key that experienced the conflict."]
        ref_name: String,
        #[doc = " Expected OID or manifest generation."]
        expected: String,
        #[doc = " Observed OID or concurrent state."]
        actual: String,
    },
    #[doc = " Error returned by a [`PushPolicyJudge`] implementation."]
    #[error("policy judge error: {0}")]
    Policy(String),
    #[doc = " Error reported by the backing object store."]
    #[error("object storage error: {0}")]
    Storage(String),
    #[doc = " JSON decoding error while reading a manifest."]
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[doc = " Local filesystem error while reading or writing a disk-backed disposable cache."]
    #[cfg(feature = "native")]
    #[error("local cache I/O error: {0}")]
    Io(#[from] std::io::Error),
}
