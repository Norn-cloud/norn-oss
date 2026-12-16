#![doc = " Process-wide content-addressed [`CompiledPackRegistry`]."]
#![doc = ""]
#![doc = " Shares immutable compiled pack structures (`Model`, stripped Cedar"]
#![doc = " `PolicySnapshot`, `MarkingCatalog`, compact `ViewIndex`, `SharedV2Pack`,"]
#![doc = " and per-locale resolved labels) across all tenants on a runner process."]
#![doc = ""]
#![doc = " Strictly content-addressed by `(receipt_sha256, model_hash, ddl_hash,"]
#![doc = " serving_bits)` with **zero** tenant identifiers or tenant-private state."]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use norn_cell::{InstalledDefinitionSet, Model};
use norn_ir::ArtifactEnvelope;
use sha2::{Digest as _, Sha256};

use crate::kernel_set::Serving;
use crate::label_routes::ResolvedLabelsTemplate;
use crate::policy::PolicySnapshot;
use crate::privacy::MarkingCatalog;
use crate::view_routes::ViewIndex;

#[doc = " Default strong-reference hot cache byte budget (256 MiB)."]
pub const DEFAULT_REGISTRY_MAX_BYTES: usize = 256 * 1024 * 1024;
#[doc = " Maximum number of resolved locales cached per pack."]
const MAX_CACHED_LOCALES_PER_PACK: usize = 32;

#[doc = " Strict content-addressed cache key with zero tenant identifiers."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackKey {
    #[doc = " SHA-256 digest of the admission receipt digest string."]
    pub receipt_sha256: [u8; 32],
    #[doc = " SHA-256 digest of the model hash string."]
    pub model_hash: [u8; 32],
    #[doc = " SHA-256 digest of the DDL hash string."]
    pub ddl_hash: [u8; 32],
    #[doc = " Compact serving capability flags (`Serving::bits`)."]
    pub serving_bits: u8,
}

type PackHashesKey = ([u8; 32], [u8; 32], [u8; 32]);

impl PackKey {
    #[doc = " Construct a content-addressed key from active pack digests and serving flags."]
    #[must_use]
    pub fn from_parts(
        receipt_sha256: &str,
        model_hash: &str,
        ddl_hash: &str,
        serving: Serving,
    ) -> Self {
        Self {
            receipt_sha256: digest_str(receipt_sha256),
            model_hash: digest_str(model_hash),
            ddl_hash: digest_str(ddl_hash),
            serving_bits: serving.bits(),
        }
    }

    const fn hashes(&self) -> PackHashesKey {
        (self.receipt_sha256, self.model_hash, self.ddl_hash)
    }
}

fn digest_str(raw: &str) -> [u8; 32] {
    Sha256::digest(raw.as_bytes()).into()
}

#[doc = " Immutable, tenant-free compiled pack shared across all tenants running the"]
#[doc = " exact same `(receipt_sha256, model_hash, ddl_hash, serving_bits)`."]
pub struct CompiledPack {
    key: PackKey,
    receipt_sha256: String,
    model: Model,
    policy_snapshot: Arc<PolicySnapshot>,
    markings: MarkingCatalog,
    views: Arc<ViewIndex>,
    #[cfg(not(target_arch = "wasm32"))]
    v2_pack: Result<Option<Arc<crate::actions::v2::SharedV2Pack>>, String>,
    labels_cache: RwLock<BTreeMap<String, Arc<ResolvedLabelsTemplate>>>,
    estimated_bytes: usize,
}

impl CompiledPack {
    #[doc = " Compile all immutable pack structures once from `model`, `set`, and"]
    #[doc = " decoded `artifacts`."]
    #[must_use]
    pub(crate) fn compile(
        model: Model,
        set: &InstalledDefinitionSet,
        artifacts: &[ArtifactEnvelope],
    ) -> Self {
        let serving = Serving::of(&model);
        let key = PackKey::from_parts(
            &set.receipt_sha256,
            model.model_hash(),
            model.ddl_hash(),
            serving,
        );
        let policy_snapshot = Arc::new(PolicySnapshot::from_artifacts(&model, artifacts));
        let markings = build_marking_catalog(artifacts);
        let views = Arc::new(
            ViewIndex::from_canonical_set(&set.receipt_sha256, &set.canonical_set).unwrap_or_else(
                |_err| {
                    ViewIndex::from_canonical_set(&set.receipt_sha256, "[]")
                        .unwrap_or_else(|_empty| unreachable!("empty JSON array always parses"))
                },
            ),
        );
        #[cfg(not(target_arch = "wasm32"))]
        let v2_pack = crate::actions::v2::SharedV2Pack::from_canonical_set(
            &set.canonical_set,
            &set.receipt_sha256,
        )
        .map(|opt| opt.map(Arc::new));

        #[cfg(not(target_arch = "wasm32"))]
        let v2_bytes = v2_pack
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map_or(0, |v2| v2.estimated_bytes());
        #[cfg(target_arch = "wasm32")]
        let v2_bytes = 0usize;

        let estimated_bytes = set
            .canonical_set
            .len()
            .saturating_mul(2)
            .saturating_add(views.estimated_bytes())
            .saturating_add(markings.len().saturating_mul(128))
            .saturating_add(8192)
            .saturating_add(v2_bytes);

        Self {
            key,
            receipt_sha256: set.receipt_sha256.clone(),
            model,
            policy_snapshot,
            markings,
            views,
            #[cfg(not(target_arch = "wasm32"))]
            v2_pack,
            labels_cache: RwLock::new(BTreeMap::new()),
            estimated_bytes,
        }
    }

    #[doc = " Content-addressed key for this pack."]
    #[must_use]
    pub const fn key(&self) -> PackKey {
        self.key
    }

    #[doc = " Admission receipt digest string."]
    #[must_use]
    pub fn receipt_sha256(&self) -> &str {
        &self.receipt_sha256
    }

    #[doc = " Shared `Model` (`Arc<ModelInner>`)."]
    #[must_use]
    pub const fn model(&self) -> &Model {
        &self.model
    }

    #[doc = " Shared immutable `PolicySnapshot` (stateless Cedar read + action evaluators)."]
    #[must_use]
    pub fn policy_snapshot(&self) -> Arc<PolicySnapshot> {
        Arc::clone(&self.policy_snapshot)
    }

    #[doc = " Shared declared `MarkingCatalog`."]
    #[must_use]
    pub fn markings(&self) -> MarkingCatalog {
        Arc::clone(&self.markings)
    }

    #[doc = " Shared compact `ViewIndex`."]
    #[must_use]
    pub(crate) fn views(&self) -> Arc<ViewIndex> {
        Arc::clone(&self.views)
    }

    #[doc = " Shared v2 action pack, if this pack declares v2 actions."]
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub(crate) fn v2_pack(&self) -> Option<Arc<crate::actions::v2::SharedV2Pack>> {
        self.v2_pack
            .as_ref()
            .ok()
            .and_then(|opt| opt.as_ref().map(Arc::clone))
    }

    #[doc = " Look up cached resolved labels for canonical `locale`."]
    #[must_use]
    pub(crate) fn cached_labels(&self, locale: &str) -> Option<Arc<ResolvedLabelsTemplate>> {
        self.labels_cache
            .read()
            .ok()
            .and_then(|map| map.get(locale).map(Arc::clone))
    }

    #[doc = " Store resolved labels for canonical `locale` in the pack-shared cache."]
    pub(crate) fn cache_labels(&self, locale: String, template: ResolvedLabelsTemplate) {
        if let Ok(mut map) = self.labels_cache.write() {
            if map.len() >= MAX_CACHED_LOCALES_PER_PACK
                && !map.contains_key(&locale)
                && let Some(first) = map.keys().next().cloned()
            {
                map.remove(&first);
            }
            map.insert(locale, Arc::new(template));
        }
    }

    #[doc = " Estimated heap bytes for LRU admission weighting."]
    #[must_use]
    pub const fn estimated_bytes(&self) -> usize {
        self.estimated_bytes
    }
}

fn build_marking_catalog(artifacts: &[ArtifactEnvelope]) -> MarkingCatalog {
    let mut catalog: BTreeMap<String, norn_ir::MarkingIr> =
        norn_checker::marking_catalog_from_artifacts(artifacts)
            .into_iter()
            .map(|(id, marking)| (id.0, marking))
            .collect();
    if !catalog.is_empty() {
        catalog.extend(
            crate::privacy::built_in_catalog()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
    }
    Arc::new(catalog)
}

struct RegistryState {
    weak: HashMap<PackKey, Weak<CompiledPack>>,
    by_hashes: HashMap<PackHashesKey, PackKey>,
    lru: VecDeque<(PackKey, Arc<CompiledPack>)>,
    lru_bytes: usize,
    max_bytes: usize,
}

impl RegistryState {
    fn new(max_bytes: usize) -> Self {
        Self {
            weak: HashMap::new(),
            by_hashes: HashMap::new(),
            lru: VecDeque::new(),
            lru_bytes: 0,
            max_bytes,
        }
    }

    fn touch_lru(&mut self, key: PackKey, pack: &Arc<CompiledPack>) {
        if let Some(pos) = self.lru.iter().position(|(k, _)| *k == key)
            && let Some(entry) = self.lru.remove(pos)
        {
            self.lru.push_back(entry);
            return;
        }
        let weight = pack.estimated_bytes();
        if weight > self.max_bytes {
            return;
        }
        while self.lru_bytes.saturating_add(weight) > self.max_bytes {
            let Some((_, evicted)) = self.lru.pop_front() else {
                break;
            };
            self.lru_bytes = self.lru_bytes.saturating_sub(evicted.estimated_bytes());
        }
        self.lru.push_back((key, Arc::clone(pack)));
        self.lru_bytes = self.lru_bytes.saturating_add(weight);
    }

    fn get(&mut self, key: &PackKey) -> Option<Arc<CompiledPack>> {
        if let Some(weak) = self.weak.get(key) {
            if let Some(pack) = weak.upgrade() {
                self.touch_lru(*key, &pack);
                return Some(pack);
            }
            self.weak.remove(key);
            self.by_hashes.remove(&key.hashes());
        }
        None
    }

    fn get_by_hashes(
        &mut self,
        receipt_sha256: &str,
        model_hash: &str,
        ddl_hash: &str,
    ) -> Option<Arc<CompiledPack>> {
        let hashes = (
            digest_str(receipt_sha256),
            digest_str(model_hash),
            digest_str(ddl_hash),
        );
        let key = *self.by_hashes.get(&hashes)?;
        let pack = self.get(&key)?;
        if pack.receipt_sha256() == receipt_sha256
            && pack.model().model_hash() == model_hash
            && pack.model().ddl_hash() == ddl_hash
        {
            Some(pack)
        } else {
            None
        }
    }

    fn insert(&mut self, pack: Arc<CompiledPack>) -> Arc<CompiledPack> {
        let key = pack.key();
        if let Some(existing) = self.get(&key) {
            return existing;
        }
        self.weak.insert(key, Arc::downgrade(&pack));
        self.by_hashes.insert(key.hashes(), key);
        self.touch_lru(key, &pack);
        pack
    }
}

#[doc = " Bounded byte-weighted LRU + `Weak` process-wide compiled pack registry."]
pub struct CompiledPackRegistry {
    state: Mutex<RegistryState>,
}

impl CompiledPackRegistry {
    #[doc = " Construct a registry with a maximum hot-cache byte budget."]
    #[must_use]
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(RegistryState::new(max_bytes)),
        }
    }

    #[doc = " Look up a compiled pack by exact [`PackKey`]."]
    #[must_use]
    pub fn get(&self, key: &PackKey) -> Option<Arc<CompiledPack>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
    }

    #[doc = " Cold-wake lookup by `(receipt_sha256, model_hash, ddl_hash)` without"]
    #[doc = " reading or parsing `canonical_set`."]
    #[must_use]
    pub fn get_by_hashes(
        &self,
        receipt_sha256: &str,
        model_hash: &str,
        ddl_hash: &str,
    ) -> Option<Arc<CompiledPack>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_by_hashes(receipt_sha256, model_hash, ddl_hash)
    }

    #[doc = " Insert `pack` or return an already-resident identical `Arc<CompiledPack>`."]
    #[must_use]
    pub fn intern(&self, pack: Arc<CompiledPack>) -> Arc<CompiledPack> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pack)
    }

    #[doc = " Look up an existing pack or compile and intern it once."]
    #[must_use]
    pub(crate) fn get_or_compile(
        &self,
        model: Model,
        set: &InstalledDefinitionSet,
        artifacts: &[ArtifactEnvelope],
    ) -> Arc<CompiledPack> {
        let key = PackKey::from_parts(
            &set.receipt_sha256,
            model.model_hash(),
            model.ddl_hash(),
            Serving::of(&model),
        );
        if let Some(existing) = self.get(&key) {
            return existing;
        }
        let compiled = Arc::new(CompiledPack::compile(model, set, artifacts));
        self.intern(compiled)
    }
}

#[doc = " Process-wide singleton [`CompiledPackRegistry`]."]
#[must_use]
pub fn global_pack_registry() -> &'static CompiledPackRegistry {
    static REGISTRY: OnceLock<CompiledPackRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| CompiledPackRegistry::with_max_bytes(DEFAULT_REGISTRY_MAX_BYTES))
}

#[cfg(test)]
mod tests {
    use super::{CompiledPackRegistry, PackKey};
    use crate::kernel_set::Serving;

    #[test]
    fn pack_key_is_purely_content_addressed_and_respects_serving_bits() {
        let k1 = PackKey::from_parts("r1", "m1", "d1", Serving::ACTIONS);
        let k2 = PackKey::from_parts("r1", "m1", "d1", Serving::ACTIONS);
        let k3 = PackKey::from_parts("r2", "m1", "d1", Serving::ACTIONS);
        let mut with_fn = Serving::ACTIONS;
        with_fn.function_commands = true;
        let k4 = PackKey::from_parts("r1", "m1", "d1", with_fn);
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);
        assert_ne!(k1, k4);
        let reg = CompiledPackRegistry::with_max_bytes(1024);
        assert!(reg.get(&k1).is_none());
        assert!(reg.get_by_hashes("r1", "m1", "d1").is_none());
    }
}
