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

#[derive(Debug, thiserror::Error)]
pub enum GitLakeError {
    #[error("invalid git object identifier: {0}")]
    InvalidOid(String),
    #[error("invalid git object: {0}")]
    InvalidObject(String),
    #[error("zlib codec error: {0}")]
    Zlib(String),
    #[error("packfile codec error: {0}")]
    Pack(String),
    #[error("smart HTTP protocol error: {0}")]
    Protocol(String),
    #[error("manifest error: {0}")]
    Manifest(String),
    #[error("missing git object: {0}")]
    MissingObject(String),
    #[error("digest mismatch for {context}: expected {expected}, got {actual}")]
    DigestMismatch {
        context: String,
        expected: String,
        actual: String,
    },
    #[error("ref conflict for {ref_name}: expected {expected}, actual {actual}")]
    RefConflict {
        ref_name: String,
        expected: String,
        actual: String,
    },
    #[error("policy judge error: {0}")]
    Policy(String),
    #[error("object storage error: {0}")]
    Storage(String),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[cfg(feature = "native")]
    #[error("local cache I/O error: {0}")]
    Io(#[from] std::io::Error),
}
