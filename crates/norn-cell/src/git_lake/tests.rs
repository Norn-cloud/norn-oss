#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test module helpers and assertions"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use object_store::memory::InMemory;
use object_store::{ObjectStore, ObjectStoreExt as _};
use tempfile::TempDir;

use super::GitLakeError;
use super::hash::{
    GitHashFormat, GitObjectKind, GitOid, Sha1Hasher, digest_bytes, hash_git_object,
    parse_commit_parents_and_tree, parse_tree_entries, sha1_digest,
};
use super::manifest::{
    AllowAllPushPolicy, GitRepoManifest, PushJudgmentRequest, PushPolicyDecision, PushPolicyJudge,
};
use super::pack::{GitObject, PackLimits, build_pack, decode_single_pack_entry, parse_pack};
use super::pktline::{
    GitService, PktLine, advertise_refs, append_pkt_line, parse_receive_pack_request,
    parse_upload_pack_request, read_pkt_line,
};
use super::store::{DisaggregatedGitStore, DisposablePackCache, GitRepoConfig};
use super::zlib::{adler32, zlib_compress_stored, zlib_decompress_prefix};

fn make_tree_body(entries: &[(&str, &str, &GitOid)]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(mode, name, oid) in entries {
        out.extend_from_slice(mode.as_bytes());
        out.push(b' ');
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(&oid.to_raw_bytes().unwrap());
    }
    out
}

fn make_commit_body(tree: &GitOid, parents: &[&GitOid], message: &str) -> Vec<u8> {
    let mut text = format!("tree {tree}\n");
    for parent in parents {
        text.push_str("parent ");
        text.push_str(parent.as_str());
        text.push('\n');
    }
    text.push_str("author Dev <dev@example.invalid> 1700000000 +0000\n");
    text.push_str("committer Dev <dev@example.invalid> 1700000000 +0000\n\n");
    text.push_str(message);
    text.into_bytes()
}

fn make_commit_pack(
    file_name: &str,
    blob_bytes: &[u8],
    parents: &[&GitOid],
    message: &str,
) -> (GitObject, GitObject, GitObject, Vec<u8>) {
    let format = GitHashFormat::Sha1;
    let blob = GitObject::new(format, GitObjectKind::Blob, blob_bytes.to_vec());
    let tree = GitObject::new(
        format,
        GitObjectKind::Tree,
        make_tree_body(&[("100644", file_name, &blob.oid)]),
    );
    let commit = GitObject::new(
        format,
        GitObjectKind::Commit,
        make_commit_body(&tree.oid, parents, message),
    );
    let built = build_pack(format, &[blob.clone(), tree.clone(), commit.clone()]).unwrap();
    (blob, tree, commit, built.pack_bytes)
}

fn build_receive_pack_body(commands: &[(&GitOid, &GitOid, &str)], pack_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for (idx, &(old_oid, new_oid, ref_name)) in commands.iter().enumerate() {
        let line = if idx == 0 {
            format!("{old_oid} {new_oid} {ref_name}\0report-status delete-refs\n")
        } else {
            format!("{old_oid} {new_oid} {ref_name}\n")
        };
        append_pkt_line(&mut out, line.as_bytes()).unwrap();
    }
    out.extend_from_slice(b"0000");
    out.extend_from_slice(pack_bytes);
    out
}

fn build_upload_pack_body(wants: &[&GitOid], haves: &[&GitOid], sideband: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (idx, want) in wants.iter().enumerate() {
        let line = if idx == 0 && sideband {
            format!("want {want} side-band-64k\n")
        } else {
            format!("want {want}\n")
        };
        append_pkt_line(&mut out, line.as_bytes()).unwrap();
    }
    out.extend_from_slice(b"0000");
    for have in haves {
        let line = format!("have {have}\n");
        append_pkt_line(&mut out, line.as_bytes()).unwrap();
    }
    append_pkt_line(&mut out, b"done\n").unwrap();
    out
}

fn extract_sideband_pack(response: &[u8]) -> Vec<u8> {
    let (nak, mut pos) = read_pkt_line(response).unwrap();
    assert_eq!(nak, PktLine::Data(b"NAK\n".to_vec()));
    let mut pack = Vec::new();
    while pos < response.len() {
        let (frame, consumed) = read_pkt_line(&response[pos..]).unwrap();
        pos = pos.checked_add(consumed).unwrap();
        match frame {
            PktLine::Flush => break,
            PktLine::Delim => panic!("unexpected delimiter frame in upload-pack response"),
            PktLine::Data(payload) => {
                assert_eq!(payload.first().copied(), Some(1));
                pack.extend_from_slice(&payload[1..]);
            }
        }
    }
    pack
}

fn encode_test_object_header(type_id: u8, size: u64, out: &mut Vec<u8>) {
    let low = u8::try_from(size & 0x0f).unwrap();
    let mut rem = size.wrapping_shr(4);
    let mut first = type_id.wrapping_shl(4) | low;
    if rem != 0 {
        first |= 0x80;
    }
    out.push(first);
    while rem != 0 {
        let mut next = u8::try_from(rem & 0x7f).unwrap();
        rem = rem.wrapping_shr(7);
        if rem != 0 {
            next |= 0x80;
        }
        out.push(next);
    }
}

fn encode_test_ofs_offset(mut rel: u64) -> Vec<u8> {
    let mut bytes = vec![u8::try_from(rel & 0x7f).unwrap()];
    rel = rel.wrapping_shr(7);
    while rel > 0 {
        rel = rel.wrapping_sub(1);
        bytes.push(u8::try_from(rel & 0x7f).unwrap() | 0x80);
        rel = rel.wrapping_shr(7);
    }
    bytes.reverse();
    bytes
}

fn expected_dynamic_payload() -> Vec<u8> {
    let mut expected = Vec::new();
    for _ in 0..8 {
        expected.extend_from_slice(b"disaggregated git lake dynamic huffman test payload! ");
    }
    for _ in 0..4 {
        expected.extend_from_slice(
            b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!@#$%^&*()-_=+[]{};:,.<>/?\n",
        );
    }
    for _ in 0..6 {
        expected.extend_from_slice(
            b"commit tree blob tag packfile delta side-band-64k report-status delete-refs ofs-delta\n",
        );
    }
    expected
}

#[test]
fn nist_sha1_vectors_and_git_object_oids() {
    assert_eq!(
        hex::encode(sha1_digest(b"")),
        "da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    assert_eq!(
        hex::encode(sha1_digest(b"abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    let nist3 = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    assert_eq!(
        hex::encode(sha1_digest(nist3)),
        "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
    );

    let mut streaming = Sha1Hasher::new();
    streaming.update(&nist3[..17]);
    streaming.update(&nist3[17..41]);
    streaming.update(&nist3[41..]);
    assert_eq!(
        hex::encode(streaming.finalize()),
        "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
    );

    assert_eq!(
        hash_git_object(GitHashFormat::Sha1, GitObjectKind::Blob, b"").as_str(),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
    assert_eq!(
        hash_git_object(GitHashFormat::Sha1, GitObjectKind::Blob, b"hello world\n").as_str(),
        "3b18e512dba79e4c8300dd08aeb37f8e728b8dad"
    );

    let blob = GitObject::new(
        GitHashFormat::Sha256,
        GitObjectKind::Blob,
        b"sha256".to_vec(),
    );
    assert_eq!(blob.oid.as_str().len(), 64);
    let tree_body = make_tree_body(&[("100644", "README.md", &blob.oid)]);
    let tree = GitObject::new(GitHashFormat::Sha256, GitObjectKind::Tree, tree_body);
    let linked = make_tree_body(&[
        ("160000", "module", &tree.oid),
        ("0160000", "padded", &tree.oid),
        ("100644", "README.md", &blob.oid),
    ]);
    assert_eq!(
        parse_tree_entries(GitHashFormat::Sha256, &linked)
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        super::hash::parse_tree_children(GitHashFormat::Sha256, &linked).unwrap(),
        vec![blob.oid.clone()]
    );
    let parsed_entries = parse_tree_entries(GitHashFormat::Sha256, &tree.body).unwrap();
    assert_eq!(parsed_entries, vec![("README.md".to_owned(), blob.oid)]);

    let commit_body = make_commit_body(&tree.oid, &[], "initial commit\n");
    let (parsed_tree, parents) = parse_commit_parents_and_tree(&commit_body);
    assert_eq!(parsed_tree, Some(tree.oid));
    assert!(parents.is_empty(), "root commit should have no parents");
}

#[test]
fn zlib_roundtrip_stored_fixed_and_dynamic_huffman() {
    let mut large = Vec::with_capacity(70_000);
    for idx in 0_u32..70_000 {
        large.push(u8::try_from(idx & 0xff).unwrap());
    }
    let mut stored_stream = zlib_compress_stored(&large);
    let expected_stored_len = stored_stream.len();
    stored_stream.extend_from_slice(b"TRAILING");
    let (inflated_large, consumed_large) = zlib_decompress_prefix(&stored_stream, 80_000).unwrap();
    assert_eq!(inflated_large, large);
    assert_eq!(consumed_large, expected_stored_len);

    // Authentic RFC 1950/1951 BTYPE=1 fixed Huffman stream.
    let fixed_hex =
        "789ccb48cdc9c95748cbac484d51c8284d4bcb4dcc5348494dcb492c4955c8c094530400b89311c9";
    let mut fixed_bytes = hex::decode(fixed_hex).unwrap();
    let fixed_len = fixed_bytes.len();
    assert_eq!((fixed_bytes[2].wrapping_shr(1)) & 3, 1);
    fixed_bytes.extend_from_slice(b"NEXT");
    let (fixed_out, fixed_consumed) = zlib_decompress_prefix(&fixed_bytes, 1024).unwrap();
    assert_eq!(
        fixed_out.as_slice(),
        b"hello fixed huffman deflate hello fixed huffman!"
    );
    assert_eq!(fixed_consumed, fixed_len);

    // Authentic RFC 1950/1951 BTYPE=2 dynamic Huffman stream (229 bytes -> 1296 bytes).
    let dyn_hex = concat!(
        "78daed91c74ec4301400ef7cc55b51443375593a2cbdf70e02f4123f7b4d9c38",
        "d82f4040fc3b81039f808494fbcc5c469a805a7bd2c824411b068b09812c334c",
        "4d0c9d42a91433600a0c3996d6a16c80aca5bf96c6c627269b53ade999d995d5",
        "b5f58dcdaded9dddbdfd83c3a3e393d3b3f38bcbabeb9b5b8c62494a77cc5362",
        "d3cce5cf3e70f1f2fa56be37dadd3dbd0f7d83fd03e27171e8eefee3737e6e78",
        "64616974b9ab0eff866397a6d50df64410591701a3ae0ec48932b6fa43961182",
        "912422cca4683513f0943bcf22307211be0962129e5400a782f831eaeabfaa7e",
        "0174b8c510"
    );
    let mut dyn_bytes = hex::decode(dyn_hex).unwrap();
    let dyn_len = dyn_bytes.len();
    assert_eq!((dyn_bytes[2].wrapping_shr(1)) & 3, 2);
    dyn_bytes.extend_from_slice(b"AFTER");
    let (dyn_out, dyn_consumed) = zlib_decompress_prefix(&dyn_bytes, 4096).unwrap();
    let expected_dyn = expected_dynamic_payload();
    assert_eq!(dyn_out, expected_dyn);
    assert_eq!(dyn_consumed, dyn_len);
    assert_eq!(adler32(&expected_dyn), 0x74b8_c510);

    let bomb_err = zlib_decompress_prefix(&dyn_bytes, 512).unwrap_err();
    assert!(
        matches!(bomb_err, GitLakeError::Zlib(_)),
        "output cap must reject oversized stream"
    );
    let mut tampered = fixed_bytes[..fixed_len].to_vec();
    let last_idx = tampered.len().checked_sub(1).unwrap();
    tampered[last_idx] ^= 0xff;
    let adler_err = zlib_decompress_prefix(&tampered, 1024).unwrap_err();
    assert!(
        matches!(adler_err, GitLakeError::Zlib(_)),
        "tampered adler32 checksum must fail"
    );
}

#[test]
fn pack_v2_roundtrip_with_ofs_delta_and_ref_delta() {
    let format = GitHashFormat::Sha1;
    let base_body = b"hello disaggregated git lake v1\n".to_vec();
    let base_obj = GitObject::new(format, GitObjectKind::Blob, base_body.clone());
    let v2_obj = GitObject::new(
        format,
        GitObjectKind::Blob,
        b"hello disaggregated git lake v2\n".to_vec(),
    );
    let v3_obj = GitObject::new(
        format,
        GitObjectKind::Blob,
        b"hello disaggregated git lake v3-chained\n".to_vec(),
    );

    let mut pack = Vec::new();
    pack.extend_from_slice(b"PACK");
    pack.extend_from_slice(&2_u32.to_be_bytes());
    pack.extend_from_slice(&3_u32.to_be_bytes());

    let base_offset = u64::try_from(pack.len()).unwrap();
    encode_test_object_header(3, u64::try_from(base_body.len()).unwrap(), &mut pack);
    pack.extend_from_slice(&zlib_compress_stored(&base_body));

    // Entry 1: OFS_DELTA (type 6) pointing back to entry 0.
    let ofs_entry_offset = u64::try_from(pack.len()).unwrap();
    let rel_offset = ofs_entry_offset.checked_sub(base_offset).unwrap();
    let delta_ofs: Vec<u8> = vec![0x20, 0x20, 0x90, 0x1d, 0x03, b'v', b'2', b'\n'];
    encode_test_object_header(6, u64::try_from(delta_ofs.len()).unwrap(), &mut pack);
    pack.extend_from_slice(&encode_test_ofs_offset(rel_offset));
    pack.extend_from_slice(&zlib_compress_stored(&delta_ofs));

    // Entry 2: REF_DELTA (type 7) chained on top of entry 1.
    let mut delta_ref = vec![0x20, 0x28, 0x90, 0x1d, 0x0b];
    delta_ref.extend_from_slice(b"v3-chained\n");
    encode_test_object_header(7, u64::try_from(delta_ref.len()).unwrap(), &mut pack);
    pack.extend_from_slice(&v2_obj.oid.to_raw_bytes().unwrap());
    pack.extend_from_slice(&zlib_compress_stored(&delta_ref));

    let trailer = digest_bytes(format, &pack);
    pack.extend_from_slice(&trailer);

    let parsed = parse_pack(format, &pack, &PackLimits::default()).unwrap();
    assert_eq!(parsed, vec![base_obj, v2_obj, v3_obj]);

    let built = build_pack(format, &parsed).unwrap();
    assert_eq!(built.object_count, 3);
    for obj in &parsed {
        let entry = built.index.entries.get(obj.oid.as_str()).unwrap();
        let start = usize::try_from(entry.offset).unwrap();
        let end = usize::try_from(entry.offset.checked_add(entry.encoded_len).unwrap()).unwrap();
        let decoded = decode_single_pack_entry(
            format,
            &built.pack_bytes[start..end],
            &obj.oid,
            obj.kind,
            4096,
        )
        .unwrap();
        assert_eq!(decoded, *obj);
    }
}

#[tokio::test]
async fn smart_http_push_and_full_clone() {
    let storage: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let store = DisaggregatedGitStore::new(
        Arc::clone(&storage),
        GitRepoConfig::new("acme", "prod", "core"),
    );

    let empty_adv =
        String::from_utf8(store.info_refs(GitService::ReceivePack).await.unwrap()).unwrap();
    assert!(
        empty_adv.contains("# service=git-receive-pack\n")
            && empty_adv.contains("capabilities^{}\0"),
        "empty repo advertisement must include service header and capabilities"
    );

    let (first_blob, _, first_commit, first_pack) =
        make_commit_pack("README.md", b"v1\n", &[], "first commit\n");
    let zero = GitOid::zero(GitHashFormat::Sha1);
    let push_first = build_receive_pack_body(
        &[(&zero, &first_commit.oid, "refs/heads/main")],
        &first_pack,
    );
    assert_eq!(
        parse_receive_pack_request(GitHashFormat::Sha1, &push_first)
            .unwrap()
            .commands
            .len(),
        1
    );

    let first_outcome = store
        .receive_pack("alice", &push_first, &AllowAllPushPolicy)
        .await
        .unwrap();
    assert!(first_outcome.applied, "initial push must succeed");
    assert_eq!(first_outcome.generation, 1);

    let adv_text =
        String::from_utf8(store.info_refs(GitService::UploadPack).await.unwrap()).unwrap();
    assert!(
        adv_text.find(" HEAD\0").unwrap() < adv_text.find(" refs/heads/main\n").unwrap(),
        "HEAD must be advertised before refs/heads/main"
    );

    let clone_req = build_upload_pack_body(&[&first_commit.oid], &[], true);
    assert!(
        parse_upload_pack_request(GitHashFormat::Sha1, &clone_req)
            .unwrap()
            .done,
        "upload-pack request should parse done"
    );
    let clone_pack = extract_sideband_pack(&store.upload_pack(&clone_req).await.unwrap());
    let cloned_objs = parse_pack(GitHashFormat::Sha1, &clone_pack, &PackLimits::default()).unwrap();
    assert_eq!(cloned_objs.len(), 3);
    assert!(
        cloned_objs.contains(&first_blob) && cloned_objs.contains(&first_commit),
        "clone pack must contain pushed blob and commit"
    );
}

#[tokio::test]
async fn smart_http_incremental_fetch_negotiates_haves() {
    let storage: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let store = DisaggregatedGitStore::new(
        Arc::clone(&storage),
        GitRepoConfig::new("acme", "prod", "fetch"),
    );

    let (first_blob, _, first_commit, first_pack) =
        make_commit_pack("README.md", b"v1\n", &[], "first commit\n");
    let zero = GitOid::zero(GitHashFormat::Sha1);
    let push_first = build_receive_pack_body(
        &[(&zero, &first_commit.oid, "refs/heads/main")],
        &first_pack,
    );
    assert!(
        store
            .receive_pack("alice", &push_first, &AllowAllPushPolicy)
            .await
            .unwrap()
            .applied,
        "first push must succeed"
    );

    let (second_blob, _, second_commit, second_pack) = make_commit_pack(
        "README.md",
        b"v2\n",
        &[&first_commit.oid],
        "second commit\n",
    );
    let push_second = build_receive_pack_body(
        &[(&first_commit.oid, &second_commit.oid, "refs/heads/main")],
        &second_pack,
    );
    assert!(
        store
            .receive_pack("alice", &push_second, &AllowAllPushPolicy)
            .await
            .unwrap()
            .applied,
        "second push must succeed"
    );

    let fetch_req = build_upload_pack_body(&[&second_commit.oid], &[&first_commit.oid], true);
    let fetch_pack = extract_sideband_pack(&store.upload_pack(&fetch_req).await.unwrap());
    let fetched = parse_pack(GitHashFormat::Sha1, &fetch_pack, &PackLimits::default()).unwrap();
    let fetched_oids: Vec<GitOid> = fetched.into_iter().map(|obj| obj.oid).collect();
    assert_eq!(fetched_oids.len(), 3);
    assert!(
        fetched_oids.contains(&second_commit.oid) && fetched_oids.contains(&second_blob.oid),
        "incremental fetch must include new commit and blob"
    );
    assert!(
        !fetched_oids.contains(&first_commit.oid) && !fetched_oids.contains(&first_blob.oid),
        "incremental fetch must exclude negotiated have objects"
    );
}

struct ProtectedMainJudge;

impl PushPolicyJudge for ProtectedMainJudge {
    fn judge_push(&self, req: &PushJudgmentRequest) -> Result<PushPolicyDecision, GitLakeError> {
        if req
            .updates
            .iter()
            .any(|update| update.ref_name == "refs/heads/main")
        {
            return Ok(PushPolicyDecision::deny(
                "branch.protected",
                "protected branch requires approval",
            ));
        }
        Ok(PushPolicyDecision::allow(Some("receipt-ok".to_owned())))
    }
}

#[tokio::test]
async fn push_policy_judge_refusal_leaves_manifest_unchanged() {
    let storage: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let store = DisaggregatedGitStore::new(
        Arc::clone(&storage),
        GitRepoConfig::new("acme", "prod", "governed"),
    );

    let (_, _, commit, pack_bytes) =
        make_commit_pack("policy.txt", b"secret\n", &[], "unauthorized direct push\n");
    let zero = GitOid::zero(GitHashFormat::Sha1);
    let push_body =
        build_receive_pack_body(&[(&zero, &commit.oid, "refs/heads/main")], &pack_bytes);

    let outcome = store
        .receive_pack("bob", &push_body, &ProtectedMainJudge)
        .await
        .unwrap();
    assert!(!outcome.applied, "policy denial must not apply ref update");
    assert_eq!(outcome.generation, 0);
    assert!(
        outcome.layer_id.is_none(),
        "no pack layer should be written"
    );
    let status = String::from_utf8(outcome.response_bytes).unwrap();
    assert!(
        status.contains("unpack ok\n")
            && status.contains("ng refs/heads/main protected branch requires approval\n"),
        "report-status must convey ng refusal reason"
    );

    let manifest = store.load_manifest().await.unwrap();
    assert_eq!(manifest.generation, 0);
    assert!(
        manifest.refs.is_empty(),
        "refs must remain empty after refusal"
    );
    assert!(
        manifest.layers.is_empty(),
        "layers must remain empty after refusal"
    );
}

struct InterleavingCasJudge {
    competing_store: Arc<DisaggregatedGitStore>,
    competing_body: Vec<u8>,
}

impl PushPolicyJudge for InterleavingCasJudge {
    fn judge_push(&self, _req: &PushJudgmentRequest) -> Result<PushPolicyDecision, GitLakeError> {
        let store = Arc::clone(&self.competing_store);
        let body = self.competing_body.clone();
        tokio::task::block_in_place(move || {
            tokio::runtime::Handle::current().block_on(async move {
                let res = store
                    .receive_pack("bob", &body, &AllowAllPushPolicy)
                    .await
                    .unwrap();
                assert!(res.applied, "competing push must commit first");
            });
        });
        Ok(PushPolicyDecision::allow(None))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_push_cas_conflict_returns_ref_conflict() {
    let storage: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let config = GitRepoConfig::new("acme", "prod", "cas-race");
    let primary_store = DisaggregatedGitStore::new(Arc::clone(&storage), config.clone());
    let competing_store = Arc::new(DisaggregatedGitStore::new(Arc::clone(&storage), config));

    let (_, _, commit, pack_bytes) = make_commit_pack("base.txt", b"base\n", &[], "base\n");
    let zero = GitOid::zero(GitHashFormat::Sha1);
    let seed = build_receive_pack_body(&[(&zero, &commit.oid, "refs/heads/main")], &pack_bytes);
    let seeded = primary_store
        .receive_pack("init", &seed, &AllowAllPushPolicy)
        .await
        .unwrap();
    assert_eq!(seeded.generation, 1);

    let stale_err = primary_store
        .receive_pack("stale", &seed, &AllowAllPushPolicy)
        .await
        .unwrap_err();
    assert!(
        matches!(stale_err, GitLakeError::RefConflict { .. }),
        "stale old_oid must return RefConflict"
    );

    let push_primary = build_receive_pack_body(&[(&zero, &commit.oid, "refs/heads/branch-a")], &[]);
    let push_competing =
        build_receive_pack_body(&[(&zero, &commit.oid, "refs/heads/branch-b")], &[]);
    let judge = InterleavingCasJudge {
        competing_store: Arc::clone(&competing_store),
        competing_body: push_competing,
    };
    let race_err = primary_store
        .receive_pack("alice", &push_primary, &judge)
        .await
        .unwrap_err();
    assert!(
        matches!(race_err, GitLakeError::RefConflict { .. }),
        "concurrent manifest CAS race must return RefConflict"
    );

    let final_manifest = primary_store.load_manifest().await.unwrap();
    assert_eq!(final_manifest.generation, 2);
    assert!(
        final_manifest.refs.contains_key("refs/heads/branch-b"),
        "winning concurrent branch must be present"
    );
    assert!(
        !final_manifest.refs.contains_key("refs/heads/branch-a"),
        "losing concurrent branch must not be committed"
    );
}

#[tokio::test]
async fn lsm_compaction_and_cold_restart_after_cache_wipe() {
    let storage: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let cache_dir = TempDir::new().unwrap();
    let config = GitRepoConfig::new("acme", "prod", "lsm");
    let cache = DisposablePackCache::new_disk(cache_dir.path().to_path_buf(), 4_194_304).unwrap();
    let store = DisaggregatedGitStore::with_cache(Arc::clone(&storage), config.clone(), cache);

    let mut parent: Option<GitOid> = None;
    let zero = GitOid::zero(GitHashFormat::Sha1);
    for idx in 1_u8..=3 {
        let parents: Vec<&GitOid> = parent.iter().collect();
        let (_, _, commit, pack_bytes) = make_commit_pack(
            "file.txt",
            format!("payload-{idx}\n").as_bytes(),
            &parents,
            &format!("commit {idx}\n"),
        );
        let old = parent.as_ref().unwrap_or(&zero);
        let body = build_receive_pack_body(&[(old, &commit.oid, "refs/heads/main")], &pack_bytes);
        let out = store
            .receive_pack("alice", &body, &AllowAllPushPolicy)
            .await
            .unwrap();
        assert!(out.applied, "push {idx} must apply");
        parent = Some(commit.oid);
    }

    let tip = parent.unwrap();
    let clone_req = build_upload_pack_body(&[&tip], &[], true);
    let pre_compact_pack = extract_sideband_pack(&store.upload_pack(&clone_req).await.unwrap());
    let pre_compact_objs = parse_pack(
        GitHashFormat::Sha1,
        &pre_compact_pack,
        &PackLimits::default(),
    )
    .unwrap();
    assert_eq!(pre_compact_objs.len(), 9);

    let compaction = store.compact_layers(3).await.unwrap().unwrap();
    assert_eq!(compaction.compacted_layer_count, 3);
    assert_eq!(compaction.object_count, 9);
    assert_eq!(compaction.generation, 4);

    let compacted_manifest = store.load_manifest().await.unwrap();
    assert_eq!(compacted_manifest.layers.len(), 1);
    assert_eq!(compacted_manifest.layers[0].level, 1);

    store.cache().wipe().unwrap();
    assert_eq!(store.cache().used_bytes(), 0);
    let cold_dir = TempDir::new().unwrap();
    let cold_cache =
        DisposablePackCache::new_disk(cold_dir.path().to_path_buf(), 4_194_304).unwrap();
    let cold_store = DisaggregatedGitStore::with_cache(Arc::clone(&storage), config, cold_cache);

    let cold_pack = extract_sideband_pack(&cold_store.upload_pack(&clone_req).await.unwrap());
    let cold_objs = parse_pack(GitHashFormat::Sha1, &cold_pack, &PackLimits::default()).unwrap();
    assert_eq!(cold_objs, pre_compact_objs);
}

#[tokio::test]
async fn corrupt_pack_layer_is_refused_with_digest_mismatch() {
    let storage: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
    let store = DisaggregatedGitStore::new(
        Arc::clone(&storage),
        GitRepoConfig::new("acme", "prod", "integrity"),
    );

    let (_, _, commit, pack_bytes) =
        make_commit_pack("ok.txt", b"verified\n", &[], "integrity check\n");
    let zero = GitOid::zero(GitHashFormat::Sha1);
    let push_body =
        build_receive_pack_body(&[(&zero, &commit.oid, "refs/heads/main")], &pack_bytes);
    store
        .receive_pack("alice", &push_body, &AllowAllPushPolicy)
        .await
        .unwrap();

    let manifest = store.load_manifest().await.unwrap();
    let layer = &manifest.layers[0];
    let layer_path = object_store::path::Path::from(layer.object_path.as_str());
    let mut bytes = storage
        .get(&layer_path)
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap()
        .to_vec();
    let commit_entry = layer.index.entries.get(commit.oid.as_str()).unwrap();
    let tamper_pos = usize::try_from(commit_entry.offset)
        .unwrap()
        .checked_add(2)
        .unwrap();
    bytes[tamper_pos] ^= 0x55;
    storage.put(&layer_path, bytes.into()).await.unwrap();
    store.cache().wipe().unwrap();

    let clone_req = build_upload_pack_body(&[&commit.oid], &[], true);
    let upload_err = store.upload_pack(&clone_req).await.unwrap_err();
    assert!(
        matches!(upload_err, GitLakeError::DigestMismatch { .. }),
        "corrupt pack entry during upload-pack must return DigestMismatch"
    );

    let compact_err = store.compact_layers(1).await.unwrap_err();
    assert!(
        matches!(compact_err, GitLakeError::DigestMismatch { .. }),
        "corrupt pack layer during compaction must return DigestMismatch"
    );

    let mut refs = BTreeMap::new();
    refs.insert("refs/heads/main".to_owned(), commit.oid.clone());
    refs.insert("HEAD".to_owned(), commit.oid);
    let adv = advertise_refs(GitService::UploadPack, GitHashFormat::Sha1, &refs);
    assert!(!adv.is_empty(), "advertisement must not be empty");
    let adv_str = String::from_utf8_lossy(&adv);
    assert!(
        adv_str.contains("side-band-64k"),
        "upload-pack should advertise side-band-64k"
    );
    let recv_adv = advertise_refs(GitService::ReceivePack, GitHashFormat::Sha1, &refs);
    let recv_str = String::from_utf8_lossy(&recv_adv);
    assert!(
        !recv_str.contains("side-band-64k"),
        "receive-pack must not advertise side-band-64k without sideband framing"
    );
}

#[test]
fn delta_copy_oom_bomb_is_rejected_before_allocation() {
    let base = vec![0x42_u8; 65_536];
    // src_size = 65_536 (varint: 0x80, 0x80, 0x04), dst_size = 16 (0x10),
    // followed by 0x80 copy opcode requesting 65_536 bytes from base[0..65_536].
    let crafted_delta = [0x80_u8, 0x80, 0x04, 0x10, 0x80];
    let err = super::pack::apply_git_delta(&base, &crafted_delta, 1024).unwrap_err();
    assert!(
        matches!(err, GitLakeError::Pack(_)),
        "oversized delta copy exceeding declared dst_len must fail immediately, got {err:?}"
    );
}

#[test]
fn manifest_path_traversal_and_cross_tenant_layer_escape_are_rejected() {
    let bad_cfg = GitRepoConfig::new("../escape", "prod", "repo");
    let store = DisaggregatedGitStore::new(Arc::new(InMemory::new()), bad_cfg);
    assert!(
        matches!(store.manifest_path(), Err(GitLakeError::Manifest(_))),
        "path traversal in org_id must fail manifest_path"
    );

    let mut manifest = GitRepoManifest::empty(
        "acme",
        "prod",
        "repo",
        GitHashFormat::Sha1,
        "refs/heads/main",
    );
    manifest.layers.push(super::manifest::PackLayerMeta {
        layer_id: "l0-g00000001-deadbeef".to_owned(),
        level: 0,
        object_path: "git/other-tenant/prod/repo/layers/L0/l0-g00000001-deadbeef.pack".to_owned(),
        whole_sha256: "a".repeat(64),
        total_bytes: 32,
        object_count: 0,
        index: super::pack::PackLayerIndex::default(),
    });
    let raw = manifest.canonical_bytes().unwrap();
    let err = GitRepoManifest::from_json_bytes(&raw).unwrap_err();
    assert!(
        matches!(err, GitLakeError::Manifest(_)),
        "cross-tenant layer object_path must be rejected, got {err:?}"
    );
}
