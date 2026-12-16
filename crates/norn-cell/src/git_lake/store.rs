#![doc = " Disaggregated Git object-store engine with CAS ref ledger, bounded pack cache, and LSM compaction."]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, UpdateVersion};

use super::GitLakeError;
use super::hash::{
    GitHashFormat, GitObjectKind, GitOid, parse_commit_parents_and_tree, parse_tag_target,
    parse_tree_entries, sha256_hex,
};
use super::manifest::{
    CompactionOutcome, DEFAULT_HEAD_REF, GitRepoManifest, PackLayerMeta, PushJudgmentRequest,
    PushPolicyDecision, PushPolicyJudge, ReceivePackOutcome, RefUpdateIntent,
    validate_safe_path_segment, validate_sha256_hex,
};
use super::pack::{GitObject, PackLimits, build_pack, decode_single_pack_entry, parse_pack};
use super::pktline::{
    GitService, ReceivePackCommand, advertise_refs, encode_receive_pack_response,
    encode_upload_pack_response, parse_receive_pack_request, parse_upload_pack_request,
};

const DEFAULT_CACHE_MAX_BYTES: u64 = 67_108_864;

#[derive(Debug)]
enum CacheBackend {
    Memory {
        entries: BTreeMap<String, Vec<u8>>,
    },
    Disk {
        dir: PathBuf,
        sizes: BTreeMap<String, u64>,
    },
}

#[derive(Debug)]
struct CacheState {
    max_bytes: u64,
    used_bytes: u64,
    order: VecDeque<String>,
    backend: CacheBackend,
}

impl CacheState {
    fn evict_entry(&mut self, layer_id: &str) -> Result<(), GitLakeError> {
        let removed_bytes = match &mut self.backend {
            CacheBackend::Memory { entries } => entries
                .remove(layer_id)
                .map_or(0_u64, |buf| u64::try_from(buf.len()).unwrap_or(0)),
            CacheBackend::Disk { dir, sizes } => {
                let bytes = sizes.remove(layer_id).unwrap_or(0);
                let path = dir.join(format!("{layer_id}.pack"));
                if let Err(err) = std::fs::remove_file(path)
                    && err.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(GitLakeError::Io(err));
                }
                bytes
            }
        };
        self.used_bytes = self.used_bytes.saturating_sub(removed_bytes);
        self.order.retain(|item| item != layer_id);
        Ok(())
    }

    fn evict_to_fit(&mut self, incoming_bytes: u64) -> Result<(), GitLakeError> {
        while self.used_bytes.saturating_add(incoming_bytes) > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.evict_entry(&oldest)?;
        }
        Ok(())
    }
}

#[doc = " Bounded-byte disposable cache for immutable pack layers, backed by memory or local disk."]
#[derive(Debug)]
pub struct DisposablePackCache {
    inner: Mutex<CacheState>,
}

impl DisposablePackCache {
    #[doc = " Create a bounded in-memory pack cache."]
    #[must_use]
    pub fn new_memory(max_bytes: u64) -> Self {
        Self {
            inner: Mutex::new(CacheState {
                max_bytes,
                used_bytes: 0,
                order: VecDeque::new(),
                backend: CacheBackend::Memory {
                    entries: BTreeMap::new(),
                },
            }),
        }
    }

    #[doc = " Create a bounded disk-backed pack cache under `dir`."]
    pub fn new_disk(dir: PathBuf, max_bytes: u64) -> Result<Self, GitLakeError> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            inner: Mutex::new(CacheState {
                max_bytes,
                used_bytes: 0,
                order: VecDeque::new(),
                backend: CacheBackend::Disk {
                    dir,
                    sizes: BTreeMap::new(),
                },
            }),
        })
    }

    #[doc = " Return the number of bytes currently held in the cache."]
    #[must_use]
    pub fn used_bytes(&self) -> u64 {
        self.inner.lock().map_or(0, |guard| guard.used_bytes)
    }

    #[doc = " Discard all cached pack layers to simulate or execute a cold restart."]
    pub fn wipe(&self) -> Result<(), GitLakeError> {
        let mut state = self.lock_state()?;
        match &mut state.backend {
            CacheBackend::Memory { entries } => entries.clear(),
            CacheBackend::Disk { dir, sizes } => {
                if dir.exists() {
                    for entry_res in std::fs::read_dir(dir)? {
                        let path = entry_res?.path();
                        if path
                            .extension()
                            .and_then(std::ffi::OsStr::to_str)
                            .is_some_and(|ext| ext == "pack" || ext == "tmp")
                            && let Err(err) = std::fs::remove_file(path)
                            && err.kind() != std::io::ErrorKind::NotFound
                        {
                            return Err(GitLakeError::Io(err));
                        }
                    }
                }
                sizes.clear();
            }
        }
        state.order.clear();
        state.used_bytes = 0;
        Ok(())
    }

    #[doc = " Read a cached pack layer only if its `SHA-256` digest matches `expected_sha256`."]
    pub fn get_verified(
        &self,
        layer_id: &str,
        expected_sha256: &str,
    ) -> Result<Option<Vec<u8>>, GitLakeError> {
        validate_layer_id(layer_id)?;
        let mut state = self.lock_state()?;
        let mut missing_on_disk = false;
        let maybe_bytes = match &state.backend {
            CacheBackend::Memory { entries } => entries.get(layer_id).cloned(),
            CacheBackend::Disk { dir, sizes } => {
                if sizes.contains_key(layer_id) {
                    let path = dir.join(format!("{layer_id}.pack"));
                    match std::fs::read(path) {
                        Ok(bytes) => Some(bytes),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                            missing_on_disk = true;
                            None
                        }
                        Err(err) => return Err(GitLakeError::Io(err)),
                    }
                } else {
                    None
                }
            }
        };
        if missing_on_disk {
            state.evict_entry(layer_id)?;
            return Ok(None);
        }
        let Some(bytes) = maybe_bytes else {
            return Ok(None);
        };
        if sha256_hex(&bytes) != expected_sha256 {
            state.evict_entry(layer_id)?;
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    #[doc = " Read an exact verified byte slice from a cached pack layer."]
    pub fn get_verified_range(
        &self,
        layer_id: &str,
        expected_sha256: &str,
        offset: u64,
        len: u64,
    ) -> Result<Option<Vec<u8>>, GitLakeError> {
        let Some(bytes) = self.get_verified(layer_id, expected_sha256)? else {
            return Ok(None);
        };
        let start = usize::try_from(offset)
            .map_err(|_err| GitLakeError::Pack("cached range offset overflow".to_owned()))?;
        let byte_len = usize::try_from(len)
            .map_err(|_err| GitLakeError::Pack("cached range length overflow".to_owned()))?;
        let end = start
            .checked_add(byte_len)
            .ok_or_else(|| GitLakeError::Pack("cached range end overflow".to_owned()))?;
        let Some(slice) = bytes.get(start..end) else {
            return Ok(None);
        };
        Ok(Some(slice.to_vec()))
    }

    #[doc = " Insert a digest-verified pack layer into the bounded cache, evicting oldest entries as needed."]
    pub fn put_verified(
        &self,
        layer_id: &str,
        expected_sha256: &str,
        bytes: &[u8],
    ) -> Result<(), GitLakeError> {
        validate_layer_id(layer_id)?;
        let actual = sha256_hex(bytes);
        if actual != expected_sha256 {
            return Err(GitLakeError::DigestMismatch {
                context: format!("pack layer {layer_id}"),
                expected: expected_sha256.to_owned(),
                actual,
            });
        }
        let size = u64::try_from(bytes.len())
            .map_err(|_err| GitLakeError::Pack("pack layer length exceeds u64".to_owned()))?;
        let mut state = self.lock_state()?;
        if size > state.max_bytes {
            return Ok(());
        }
        state.evict_entry(layer_id)?;
        state.evict_to_fit(size)?;
        match &mut state.backend {
            CacheBackend::Memory { entries } => {
                entries.insert(layer_id.to_owned(), bytes.to_vec());
            }
            CacheBackend::Disk { dir, sizes } => {
                let path = dir.join(format!("{layer_id}.pack"));
                let tmp = dir.join(format!("{layer_id}.tmp"));
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(tmp, path)?;
                sizes.insert(layer_id.to_owned(), size);
            }
        }
        state.order.push_back(layer_id.to_owned());
        state.used_bytes = state.used_bytes.saturating_add(size);
        Ok(())
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, CacheState>, GitLakeError> {
        self.inner
            .lock()
            .map_err(|_err| GitLakeError::Storage("pack cache mutex poisoned".to_owned()))
    }
}

fn validate_layer_id(layer_id: &str) -> Result<(), GitLakeError> {
    if layer_id.is_empty()
        || !layer_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(GitLakeError::Manifest(format!(
            "invalid pack layer identifier `{layer_id}`"
        )));
    }
    Ok(())
}

#[doc = " Configuration for a single disaggregated Git repository under `git/{org}/{env}/{repo}`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepoConfig {
    #[doc = " Owning organization identifier."]
    pub org_id: String,
    #[doc = " Owning environment identifier."]
    pub environment_id: String,
    #[doc = " Repository identifier."]
    pub repo_id: String,
    #[doc = " Git object hash format (`sha1` or `sha256`)."]
    pub hash_format: GitHashFormat,
    #[doc = " Symbolic `HEAD` reference advertised when present."]
    pub head_ref: String,
    #[doc = " Safety limits enforced when unpacking client `PACK` v2 payloads."]
    pub pack_limits: PackLimits,
    #[doc = " Default bounded-byte capacity for the disposable pack cache."]
    pub cache_max_bytes: u64,
}

impl GitRepoConfig {
    #[doc = " Build a default repository configuration (`SHA-1`, `refs/heads/main`, 64 MiB cache)."]
    #[must_use]
    pub fn new(
        org_id: impl Into<String>,
        environment_id: impl Into<String>,
        repo_id: impl Into<String>,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            environment_id: environment_id.into(),
            repo_id: repo_id.into(),
            hash_format: GitHashFormat::Sha1,
            head_ref: DEFAULT_HEAD_REF.to_owned(),
            pack_limits: PackLimits::default(),
            cache_max_bytes: DEFAULT_CACHE_MAX_BYTES,
        }
    }

    #[doc = " Override the repository [`GitHashFormat`]."]
    #[must_use]
    pub const fn with_hash_format(mut self, hash_format: GitHashFormat) -> Self {
        self.hash_format = hash_format;
        self
    }

    #[doc = " Override the repository's default symbolic `HEAD` ref."]
    #[must_use]
    pub fn with_head_ref(mut self, head_ref: impl Into<String>) -> Self {
        self.head_ref = head_ref.into();
        self
    }

    #[doc = " Override the disposable pack cache capacity in bytes."]
    #[must_use]
    pub const fn with_cache_max_bytes(mut self, cache_max_bytes: u64) -> Self {
        self.cache_max_bytes = cache_max_bytes;
        self
    }
}

#[doc = " Disaggregated Git Smart HTTP engine backed solely by object storage and a disposable cache."]
#[derive(Debug)]
pub struct DisaggregatedGitStore {
    storage: Arc<dyn ObjectStore>,
    config: GitRepoConfig,
    cache: DisposablePackCache,
}

impl DisaggregatedGitStore {
    #[doc = " Create a store with a bounded in-memory [`DisposablePackCache`]."]
    #[must_use]
    pub fn new(storage: Arc<dyn ObjectStore>, config: GitRepoConfig) -> Self {
        let cache = DisposablePackCache::new_memory(config.cache_max_bytes);
        Self {
            storage,
            config,
            cache,
        }
    }

    #[doc = " Create a store with an explicit caller-provided [`DisposablePackCache`]."]
    #[must_use]
    pub fn with_cache(
        storage: Arc<dyn ObjectStore>,
        config: GitRepoConfig,
        cache: DisposablePackCache,
    ) -> Self {
        Self {
            storage,
            config,
            cache,
        }
    }

    #[doc = " Borrow the underlying [`DisposablePackCache`] for inspection or cold-restart wipes."]
    #[must_use]
    pub const fn cache(&self) -> &DisposablePackCache {
        &self.cache
    }

    #[doc = " Borrow the repository configuration."]
    #[must_use]
    pub const fn config(&self) -> &GitRepoConfig {
        &self.config
    }

    #[doc = " Canonical object-store path for `manifest.json`."]
    pub fn manifest_path(&self) -> Result<ObjectPath, GitLakeError> {
        validate_safe_path_segment("org_id", &self.config.org_id)?;
        validate_safe_path_segment("environment_id", &self.config.environment_id)?;
        validate_safe_path_segment("repo_id", &self.config.repo_id)?;
        let raw = format!(
            "git/{}/{}/{}/manifest.json",
            self.config.org_id, self.config.environment_id, self.config.repo_id
        );
        ObjectPath::parse(&raw)
            .map_err(|err| GitLakeError::Manifest(format!("invalid manifest path `{raw}`: {err}")))
    }

    #[doc = " Canonical object-store path for an immutable pack layer."]
    pub fn layer_path(&self, level: u8, layer_id: &str) -> Result<ObjectPath, GitLakeError> {
        validate_safe_path_segment("org_id", &self.config.org_id)?;
        validate_safe_path_segment("environment_id", &self.config.environment_id)?;
        validate_safe_path_segment("repo_id", &self.config.repo_id)?;
        validate_layer_id(layer_id)?;
        let raw = format!(
            "git/{}/{}/{}/layers/L{level}/{layer_id}.pack",
            self.config.org_id, self.config.environment_id, self.config.repo_id
        );
        ObjectPath::parse(&raw)
            .map_err(|err| GitLakeError::Manifest(format!("invalid layer path `{raw}`: {err}")))
    }

    fn resolve_layer_path(&self, layer: &PackLayerMeta) -> Result<ObjectPath, GitLakeError> {
        validate_sha256_hex("layer.whole_sha256", &layer.whole_sha256)?;
        let expected = self.layer_path(layer.level, &layer.layer_id)?;
        if layer.object_path != expected.as_ref() {
            return Err(GitLakeError::Manifest(format!(
                "pack layer `{}` object_path `{}` escapes repository layer prefix `{}`",
                layer.layer_id,
                layer.object_path,
                expected.as_ref()
            )));
        }
        Ok(expected)
    }

    #[doc = " Load the current [`GitRepoManifest`], returning a genesis manifest when absent."]
    pub async fn load_manifest(&self) -> Result<GitRepoManifest, GitLakeError> {
        let (manifest, _, _) = self.load_manifest_with_version().await?;
        Ok(manifest)
    }

    #[doc = " Serve Smart HTTP `/info/refs?service=...` ref advertisement bytes."]
    pub async fn info_refs(&self, service: GitService) -> Result<Vec<u8>, GitLakeError> {
        let manifest = self.load_manifest().await?;
        let mut refs = manifest.parsed_refs()?;
        if let Some(head_oid) = refs.get(&manifest.head_ref).cloned() {
            refs.insert("HEAD".to_owned(), head_oid);
        }
        Ok(advertise_refs(service, manifest.hash_format, &refs))
    }

    #[doc = " Handle a Smart HTTP `git-receive-pack` push atomically with policy judgment and CAS refs."]
    pub async fn receive_pack(
        &self,
        actor: &str,
        body: &[u8],
        judge: &dyn PushPolicyJudge,
    ) -> Result<ReceivePackOutcome, GitLakeError> {
        let req = parse_receive_pack_request(self.config.hash_format, body)?;
        if req.commands.is_empty() {
            return Err(GitLakeError::Protocol(
                "receive-pack requires at least one ref command".to_owned(),
            ));
        }
        ensure_unique_command_refs(&req.commands)?;

        let incoming = decode_incoming_pack(&self.config, &req.pack_bytes)?;
        let (current, cas_version, parent_sha256) = self.load_manifest_with_version().await?;
        verify_expected_old_oids(&current, &req.commands)?;
        verify_push_reachability(&current, &incoming, &req.commands)?;

        let judgment_req = build_judgment_request(&self.config, actor, &req.commands);
        let decision = judge.judge_push(&judgment_req)?;
        if !decision.allowed {
            return Ok(build_denied_outcome(
                current.generation,
                &req.commands,
                decision,
            ));
        }

        let next_gen = current
            .generation
            .checked_add(1)
            .ok_or_else(|| GitLakeError::Manifest("manifest generation overflow".to_owned()))?;
        let new_layer = self.stage_l0_layer(&current, &incoming, next_gen).await?;
        let layer_id = new_layer.as_ref().map(|meta| meta.layer_id.clone());
        let (next_manifest, updated_refs) =
            advance_manifest_for_push(current, next_gen, parent_sha256, &req.commands, new_layer);

        self.commit_manifest(&next_manifest, cas_version).await?;

        let ok_results: Vec<(&str, Result<(), &str>)> = updated_refs
            .iter()
            .map(|name| (name.as_str(), Ok(())))
            .collect();
        let response_bytes = encode_receive_pack_response(Ok(()), &ok_results);
        Ok(ReceivePackOutcome {
            applied: true,
            generation: next_gen,
            layer_id,
            updated_refs,
            decision,
            response_bytes,
        })
    }

    #[doc = " Serve a Smart HTTP `git-upload-pack` clone/fetch request using verified range reads."]
    pub async fn upload_pack(&self, body: &[u8]) -> Result<Vec<u8>, GitLakeError> {
        let req = parse_upload_pack_request(self.config.hash_format, body)?;
        let manifest = self.load_manifest().await?;
        for want in &req.wants {
            if !manifest.contains_object(want) {
                return Err(GitLakeError::MissingObject(want.as_str().to_owned()));
            }
        }

        let excluded = self.collect_excluded_oids(&manifest, &req.haves).await?;
        let needed = self
            .collect_wanted_objects(&manifest, &req.wants, &excluded)
            .await?;
        let built = build_pack(manifest.hash_format, &needed)?;
        let use_sideband = req
            .capabilities
            .iter()
            .any(|cap| cap == "side-band-64k" || cap == "side-band");
        Ok(encode_upload_pack_response(&built.pack_bytes, use_sideband))
    }

    #[doc = " Compact L0 pack layers into one deduplicated L1 layer once `min_l0_layers` accumulate."]
    pub async fn compact_layers(
        &self,
        min_l0_layers: usize,
    ) -> Result<Option<CompactionOutcome>, GitLakeError> {
        let (manifest, cas_version, parent_sha256) = self.load_manifest_with_version().await?;
        let l0_layers: Vec<PackLayerMeta> = manifest
            .layers
            .iter()
            .filter(|layer| layer.level == 0)
            .cloned()
            .collect();
        if l0_layers.is_empty() || l0_layers.len() < min_l0_layers {
            return Ok(None);
        }

        let retained_layers: Vec<PackLayerMeta> = manifest
            .layers
            .iter()
            .filter(|layer| layer.level > 0)
            .cloned()
            .collect();
        let merged = self
            .collect_l0_objects(manifest.hash_format, &l0_layers, &retained_layers)
            .await?;
        let compacted_layer_count = u64::try_from(l0_layers.len())
            .map_err(|_err| GitLakeError::Manifest("L0 layer count overflow".to_owned()))?;
        let next_gen = manifest
            .generation
            .checked_add(1)
            .ok_or_else(|| GitLakeError::Manifest("manifest generation overflow".to_owned()))?;

        let new_meta = self
            .stage_l1_layer(manifest.hash_format, &merged, next_gen)
            .await?;
        let outcome = CompactionOutcome {
            compacted_layer_count,
            new_layer_id: new_meta.layer_id.clone(),
            object_count: new_meta.object_count,
            total_bytes: new_meta.total_bytes,
            generation: next_gen,
        };

        let mut next_layers = retained_layers;
        next_layers.push(new_meta);
        let mut next_manifest = manifest;
        next_manifest.generation = next_gen;
        next_manifest.parent_manifest_sha256 = parent_sha256;
        next_manifest.layers = next_layers;
        self.commit_manifest(&next_manifest, cas_version).await?;

        Ok(Some(outcome))
    }

    async fn collect_l0_objects(
        &self,
        format: GitHashFormat,
        l0_layers: &[PackLayerMeta],
        retained_layers: &[PackLayerMeta],
    ) -> Result<Vec<GitObject>, GitLakeError> {
        let retained_oids: BTreeSet<&str> = retained_layers
            .iter()
            .flat_map(|layer| layer.index.entries.keys().map(String::as_str))
            .collect();
        let mut merged: BTreeMap<GitOid, GitObject> = BTreeMap::new();
        for layer in l0_layers {
            let bytes = self.fetch_verified_layer(layer).await?;
            let objects = parse_pack(format, &bytes, &self.config.pack_limits)?;
            for object in objects {
                if !retained_oids.contains(object.oid.as_str()) {
                    merged.entry(object.oid.clone()).or_insert(object);
                }
            }
        }
        Ok(merged.into_values().collect())
    }

    async fn stage_l0_layer(
        &self,
        current: &GitRepoManifest,
        incoming: &BTreeMap<GitOid, GitObject>,
        next_gen: u64,
    ) -> Result<Option<PackLayerMeta>, GitLakeError> {
        let new_objects: Vec<GitObject> = incoming
            .values()
            .filter(|obj| !current.contains_object(&obj.oid))
            .cloned()
            .collect();
        if new_objects.is_empty() {
            return Ok(None);
        }
        let meta = self
            .publish_built_layer(self.config.hash_format, &new_objects, 0, next_gen)
            .await?;
        Ok(Some(meta))
    }

    async fn stage_l1_layer(
        &self,
        format: GitHashFormat,
        merged: &[GitObject],
        next_gen: u64,
    ) -> Result<PackLayerMeta, GitLakeError> {
        self.publish_built_layer(format, merged, 1, next_gen).await
    }

    async fn publish_built_layer(
        &self,
        format: GitHashFormat,
        objects: &[GitObject],
        level: u8,
        next_gen: u64,
    ) -> Result<PackLayerMeta, GitLakeError> {
        let built = build_pack(format, objects)?;
        let short_hash = built
            .pack_sha256
            .get(..16)
            .unwrap_or(built.pack_sha256.as_str());
        let layer_id = format!("l{level}-g{next_gen:08}-{short_hash}");
        let object_path = self.layer_path(level, &layer_id)?;
        self.publish_immutable_layer(&object_path, &built.pack_bytes, &built.pack_sha256)
            .await?;
        self.cache
            .put_verified(&layer_id, &built.pack_sha256, &built.pack_bytes)?;

        let total_bytes = u64::try_from(built.pack_bytes.len())
            .map_err(|_err| GitLakeError::Pack("pack layer length exceeds u64".to_owned()))?;
        Ok(PackLayerMeta {
            layer_id,
            level,
            object_path: object_path.as_ref().to_owned(),
            whole_sha256: built.pack_sha256,
            total_bytes,
            object_count: built.object_count,
            index: built.index,
        })
    }

    async fn load_manifest_with_version(
        &self,
    ) -> Result<(GitRepoManifest, Option<UpdateVersion>, Option<String>), GitLakeError> {
        let path = self.manifest_path()?;
        match self.storage.get(&path).await {
            Ok(result) => {
                let version = UpdateVersion {
                    e_tag: result.meta.e_tag.clone(),
                    version: result.meta.version.clone(),
                };
                let bytes = result
                    .bytes()
                    .await
                    .map_err(|err| GitLakeError::Storage(err.to_string()))?;
                let sha256 = sha256_hex(&bytes);
                let manifest = GitRepoManifest::from_json_bytes(&bytes)?;
                if manifest.org_id != self.config.org_id
                    || manifest.environment_id != self.config.environment_id
                    || manifest.repo_id != self.config.repo_id
                    || manifest.hash_format != self.config.hash_format
                {
                    return Err(GitLakeError::Manifest(
                        "stored git manifest identity or hash format mismatch".to_owned(),
                    ));
                }
                for layer in &manifest.layers {
                    let _validated = self.resolve_layer_path(layer)?;
                }
                Ok((manifest, Some(version), Some(sha256)))
            }
            Err(object_store::Error::NotFound { .. }) => Ok((
                GitRepoManifest::empty(
                    &self.config.org_id,
                    &self.config.environment_id,
                    &self.config.repo_id,
                    self.config.hash_format,
                    &self.config.head_ref,
                ),
                None,
                None,
            )),
            Err(err) => Err(GitLakeError::Storage(err.to_string())),
        }
    }

    async fn commit_manifest(
        &self,
        manifest: &GitRepoManifest,
        cas_version: Option<UpdateVersion>,
    ) -> Result<(), GitLakeError> {
        manifest.validate()?;
        for layer in &manifest.layers {
            let _validated = self.resolve_layer_path(layer)?;
        }
        let path = self.manifest_path()?;
        let bytes = manifest.canonical_bytes()?;
        let mode = match cas_version {
            None => PutMode::Create,
            Some(version) => PutMode::Update(version),
        };
        let opts = PutOptions {
            mode,
            ..PutOptions::default()
        };
        match self.storage.put_opts(&path, bytes.into(), opts).await {
            Ok(_) => Ok(()),
            Err(
                object_store::Error::AlreadyExists { .. }
                | object_store::Error::Precondition { .. },
            ) => Err(GitLakeError::RefConflict {
                ref_name: "manifest.json".to_owned(),
                expected: format!("generation {}", manifest.generation.saturating_sub(1)),
                actual: "concurrent manifest update".to_owned(),
            }),
            Err(err) => Err(GitLakeError::Storage(err.to_string())),
        }
    }

    async fn publish_immutable_layer(
        &self,
        path: &ObjectPath,
        pack_bytes: &[u8],
        expected_sha256: &str,
    ) -> Result<(), GitLakeError> {
        let opts = PutOptions {
            mode: PutMode::Create,
            ..PutOptions::default()
        };
        match self
            .storage
            .put_opts(path, pack_bytes.to_vec().into(), opts)
            .await
        {
            Ok(_) => Ok(()),
            Err(object_store::Error::AlreadyExists { .. }) => {
                let existing = self
                    .storage
                    .get(path)
                    .await
                    .map_err(|err| GitLakeError::Storage(err.to_string()))?
                    .bytes()
                    .await
                    .map_err(|err| GitLakeError::Storage(err.to_string()))?;
                let actual = sha256_hex(&existing);
                if actual != expected_sha256 {
                    return Err(GitLakeError::DigestMismatch {
                        context: format!("existing immutable pack layer {path}"),
                        expected: expected_sha256.to_owned(),
                        actual,
                    });
                }
                Ok(())
            }
            Err(err) => Err(GitLakeError::Storage(err.to_string())),
        }
    }

    async fn fetch_verified_layer(&self, layer: &PackLayerMeta) -> Result<Vec<u8>, GitLakeError> {
        let path = self.resolve_layer_path(layer)?;
        if let Some(cached) = self
            .cache
            .get_verified(&layer.layer_id, &layer.whole_sha256)?
        {
            return Ok(cached);
        }
        let bytes = self
            .storage
            .get(&path)
            .await
            .map_err(|err| GitLakeError::Storage(err.to_string()))?
            .bytes()
            .await
            .map_err(|err| GitLakeError::Storage(err.to_string()))?;
        let actual = sha256_hex(&bytes);
        if actual != layer.whole_sha256 {
            return Err(GitLakeError::DigestMismatch {
                context: format!("pack layer {}", layer.layer_id),
                expected: layer.whole_sha256.clone(),
                actual,
            });
        }
        let raw = bytes.to_vec();
        self.cache
            .put_verified(&layer.layer_id, &layer.whole_sha256, &raw)?;
        Ok(raw)
    }

    async fn fetch_object(
        &self,
        manifest: &GitRepoManifest,
        oid: &GitOid,
    ) -> Result<GitObject, GitLakeError> {
        let (layer, entry) = manifest
            .find_object(oid)
            .ok_or_else(|| GitLakeError::MissingObject(oid.as_str().to_owned()))?;
        let max_obj_usize = usize::try_from(self.config.pack_limits.max_object_bytes)
            .map_err(|_err| GitLakeError::Pack("max_object_bytes exceeds usize".to_owned()))?;

        let entry_bytes = if let Some(cached) = self.cache.get_verified_range(
            &layer.layer_id,
            &layer.whole_sha256,
            entry.offset,
            entry.encoded_len,
        )? {
            cached
        } else {
            let end = entry
                .offset
                .checked_add(entry.encoded_len)
                .ok_or_else(|| GitLakeError::Pack("pack object range end overflow".to_owned()))?;
            let path = self.resolve_layer_path(layer)?;
            let fetched = self
                .storage
                .get_range(&path, entry.offset..end)
                .await
                .map_err(|err| GitLakeError::Storage(err.to_string()))?;
            let actual_len = u64::try_from(fetched.len())
                .map_err(|_err| GitLakeError::Pack("fetched range length overflow".to_owned()))?;
            if actual_len != entry.encoded_len {
                return Err(GitLakeError::DigestMismatch {
                    context: format!("pack layer {} object {oid}", layer.layer_id),
                    expected: format!("{} bytes", entry.encoded_len),
                    actual: format!("{actual_len} bytes"),
                });
            }
            fetched.to_vec()
        };

        decode_single_pack_entry(
            manifest.hash_format,
            &entry_bytes,
            oid,
            entry.kind,
            max_obj_usize,
        )
        .map_err(|err| {
            if let GitLakeError::Zlib(detail) | GitLakeError::Pack(detail) = err {
                GitLakeError::DigestMismatch {
                    context: format!("pack layer {} object {oid}", layer.layer_id),
                    expected: oid.as_str().to_owned(),
                    actual: format!("corrupt entry ({detail})"),
                }
            } else {
                err
            }
        })
    }

    async fn collect_excluded_oids(
        &self,
        manifest: &GitRepoManifest,
        haves: &[GitOid],
    ) -> Result<BTreeSet<GitOid>, GitLakeError> {
        let mut excluded = BTreeSet::new();
        let mut queue = VecDeque::new();
        for have in haves {
            if manifest.contains_object(have) {
                queue.push_back(have.clone());
            }
        }
        while let Some(oid) = queue.pop_front() {
            if !excluded.insert(oid.clone()) {
                continue;
            }
            let Some((_, entry)) = manifest.find_object(&oid) else {
                continue;
            };
            if entry.kind == GitObjectKind::Blob {
                continue;
            }
            let object = self.fetch_object(manifest, &oid).await?;
            for child in object_children(manifest.hash_format, &object)? {
                if !excluded.contains(&child) && manifest.contains_object(&child) {
                    queue.push_back(child);
                }
            }
        }
        Ok(excluded)
    }

    async fn collect_wanted_objects(
        &self,
        manifest: &GitRepoManifest,
        wants: &[GitOid],
        excluded: &BTreeSet<GitOid>,
    ) -> Result<Vec<GitObject>, GitLakeError> {
        let mut visited = excluded.clone();
        let mut queue: VecDeque<GitOid> = wants.iter().cloned().collect();
        let mut needed = Vec::new();

        while let Some(oid) = queue.pop_front() {
            if !visited.insert(oid.clone()) {
                continue;
            }
            let object = self.fetch_object(manifest, &oid).await?;
            for child in object_children(manifest.hash_format, &object)? {
                if !visited.contains(&child) {
                    queue.push_back(child);
                }
            }
            needed.push(object);
        }
        Ok(needed)
    }
}

fn decode_incoming_pack(
    config: &GitRepoConfig,
    pack_bytes: &[u8],
) -> Result<BTreeMap<GitOid, GitObject>, GitLakeError> {
    if pack_bytes.is_empty() {
        return Ok(BTreeMap::new());
    }
    let objects = parse_pack(config.hash_format, pack_bytes, &config.pack_limits)?;
    Ok(objects
        .into_iter()
        .map(|obj| (obj.oid.clone(), obj))
        .collect())
}

fn build_denied_outcome(
    generation: u64,
    commands: &[ReceivePackCommand],
    decision: PushPolicyDecision,
) -> ReceivePackOutcome {
    let reason = decision
        .reason
        .as_deref()
        .or(decision.refusal_code.as_deref())
        .unwrap_or("push refused by policy");
    let ref_results: Vec<(&str, Result<(), &str>)> = commands
        .iter()
        .map(|cmd| (cmd.ref_name.as_str(), Err(reason)))
        .collect();
    let response_bytes = encode_receive_pack_response(Ok(()), &ref_results);
    ReceivePackOutcome {
        applied: false,
        generation,
        layer_id: None,
        updated_refs: Vec::new(),
        decision,
        response_bytes,
    }
}

fn advance_manifest_for_push(
    mut manifest: GitRepoManifest,
    next_gen: u64,
    parent_sha256: Option<String>,
    commands: &[ReceivePackCommand],
    new_layer: Option<PackLayerMeta>,
) -> (GitRepoManifest, Vec<String>) {
    manifest.generation = next_gen;
    manifest.parent_manifest_sha256 = parent_sha256;
    let mut updated_refs = Vec::with_capacity(commands.len());
    for cmd in commands {
        if cmd.new_oid.is_zero() {
            manifest.refs.remove(&cmd.ref_name);
        } else {
            manifest
                .refs
                .insert(cmd.ref_name.clone(), cmd.new_oid.as_str().to_owned());
        }
        updated_refs.push(cmd.ref_name.clone());
    }
    if let Some(meta) = new_layer {
        manifest.layers.push(meta);
    }
    (manifest, updated_refs)
}

fn ensure_unique_command_refs(commands: &[ReceivePackCommand]) -> Result<(), GitLakeError> {
    let mut seen = BTreeSet::new();
    for cmd in commands {
        if !seen.insert(cmd.ref_name.as_str()) {
            return Err(GitLakeError::Protocol(format!(
                "duplicate ref update in receive-pack: `{}`",
                cmd.ref_name
            )));
        }
    }
    Ok(())
}

fn verify_expected_old_oids(
    manifest: &GitRepoManifest,
    commands: &[ReceivePackCommand],
) -> Result<(), GitLakeError> {
    let zero = GitOid::zero(manifest.hash_format);
    for cmd in commands {
        let actual = match manifest.refs.get(&cmd.ref_name) {
            Some(oid_hex) => GitOid::parse(manifest.hash_format, oid_hex)?,
            None => zero.clone(),
        };
        if actual != cmd.old_oid {
            return Err(GitLakeError::RefConflict {
                ref_name: cmd.ref_name.clone(),
                expected: cmd.old_oid.as_str().to_owned(),
                actual: actual.as_str().to_owned(),
            });
        }
    }
    Ok(())
}

fn verify_push_reachability(
    manifest: &GitRepoManifest,
    incoming: &BTreeMap<GitOid, GitObject>,
    commands: &[ReceivePackCommand],
) -> Result<(), GitLakeError> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for cmd in commands {
        if !cmd.new_oid.is_zero() {
            queue.push_back(cmd.new_oid.clone());
        }
    }

    while let Some(oid) = queue.pop_front() {
        if !visited.insert(oid.clone()) {
            continue;
        }
        if let Some(object) = incoming.get(&oid) {
            for child in object_children(manifest.hash_format, object)? {
                if !visited.contains(&child) {
                    queue.push_back(child);
                }
            }
        } else if !manifest.contains_object(&oid) {
            return Err(GitLakeError::MissingObject(oid.as_str().to_owned()));
        }
    }
    Ok(())
}

fn build_judgment_request(
    config: &GitRepoConfig,
    actor: &str,
    commands: &[ReceivePackCommand],
) -> PushJudgmentRequest {
    let updates = commands
        .iter()
        .map(|cmd| RefUpdateIntent {
            ref_name: cmd.ref_name.clone(),
            old_oid: cmd.old_oid.clone(),
            new_oid: cmd.new_oid.clone(),
        })
        .collect();
    PushJudgmentRequest {
        org_id: config.org_id.clone(),
        environment_id: config.environment_id.clone(),
        repo_id: config.repo_id.clone(),
        actor: actor.to_owned(),
        updates,
    }
}

fn object_children(format: GitHashFormat, object: &GitObject) -> Result<Vec<GitOid>, GitLakeError> {
    match object.kind {
        GitObjectKind::Blob => Ok(Vec::new()),
        GitObjectKind::Commit => {
            let (tree, parents) = parse_commit_parents_and_tree(&object.body);
            let Some(tree_oid) = tree else {
                return Err(GitLakeError::InvalidObject(format!(
                    "commit {} missing root tree header",
                    object.oid
                )));
            };
            let mut out = Vec::with_capacity(parents.len().saturating_add(1));
            out.push(tree_oid);
            out.extend(parents);
            Ok(out)
        }
        GitObjectKind::Tree => {
            let entries = parse_tree_entries(format, &object.body)?;
            Ok(entries.into_iter().map(|(_, oid)| oid).collect())
        }
        GitObjectKind::Tag => {
            let Some(target) = parse_tag_target(&object.body) else {
                return Err(GitLakeError::InvalidObject(format!(
                    "tag {} missing target object header",
                    object.oid
                )));
            };
            Ok(vec![target])
        }
    }
}
