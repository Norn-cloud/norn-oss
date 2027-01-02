use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use norn_cell::{InstalledDefinitionInput, InstalledDefinitionSet, Model};
use norn_ir::ArtifactEnvelope;
use norn_ir::Keyed as _;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::kernel_set::Serving;
use crate::label_routes::ResolvedLabelsTemplate;
use crate::policy::PolicySnapshot;
use crate::privacy::MarkingCatalog;
use crate::view_routes::ViewIndex;

pub const DEFAULT_REGISTRY_MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_CACHED_LOCALES_PER_PACK: usize = 32;
fn label_reserve(source_bytes: usize) -> usize {
    source_bytes.saturating_mul(2).max(128 * 1024)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackKey {
    pub receipt_sha256: [u8; 32],
    pub model_hash: [u8; 32],
    pub ddl_hash: [u8; 32],
    pub serving_bits: u8,
}

mod eviction;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PackSources<'a> {
    receipt: &'a str,
    canonical: &'a str,
    registry: &'a [String],
}

impl<'a> From<&'a InstalledDefinitionInput> for PackSources<'a> {
    fn from(input: &'a InstalledDefinitionInput) -> Self {
        Self {
            receipt: &input.receipt_sha256,
            canonical: &input.canonical_set,
            registry: &input.registry,
        }
    }
}

impl<'a> From<&'a InstalledDefinitionSet> for PackSources<'a> {
    fn from(active: &'a InstalledDefinitionSet) -> Self {
        Self {
            receipt: &active.receipt_sha256,
            canonical: &active.canonical_set,
            registry: &active.registry,
        }
    }
}

struct CompiledWorld {
    canonical: norn_cell::model::CompiledSource,
    registry: Box<[String]>,
    model: Model,
}

impl CompiledWorld {
    fn projects(&self, active: &InstalledDefinitionSet) -> bool {
        self.model.model_hash() == active.model_hash
            && self.model.ddl_hash() == active.ddl_hash
            && self.model.effective_marking_mode() == norn_ir::EffectiveMarkingMode::Full
            && self.registry.as_ref() == active.registry.as_slice()
            && self.canonical.as_ref() == active.canonical_set
    }
}

impl PackKey {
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
}

fn digest_str(raw: &str) -> [u8; 32] {
    Sha256::digest(raw.as_bytes()).into()
}

pub struct CompiledPack {
    key: PackKey,
    receipt_sha256: String,
    world: Arc<CompiledWorld>,
    policy_snapshot: Arc<PolicySnapshot>,
    markings: MarkingCatalog,
    views: Arc<ViewIndex>,
    #[cfg(not(target_arch = "wasm32"))]
    v2_pack: Result<Option<Arc<crate::actions::v2::SharedV2Pack>>, String>,
    labels_cache: RwLock<BTreeMap<String, (usize, Arc<ResolvedLabelsTemplate>)>>,
    estimated_bytes: usize,
}

pub(crate) struct InstalledPack {
    version: u64,
    pack: Arc<CompiledPack>,
}

impl InstalledPack {
    pub(crate) fn bind(
        pack: &Arc<CompiledPack>,
        active: &InstalledDefinitionSet,
        model: &Model,
    ) -> Option<Self> {
        pack.is_of(active, model).then(|| Self {
            version: active.version,
            pack: Arc::clone(pack),
        })
    }

    pub(crate) fn identity(&self) -> (u64, String) {
        (self.version, self.pack.receipt_sha256().to_owned())
    }

    pub(crate) fn pack(&self) -> &Arc<CompiledPack> {
        &self.pack
    }

    pub(crate) fn at(&self, version: u64, receipt: &str) -> Option<Arc<CompiledPack>> {
        (self.version == version && self.pack.receipt_sha256() == receipt)
            .then(|| Arc::clone(&self.pack))
    }
}

impl CompiledPack {
    #[must_use]
    pub(crate) fn compile(
        model: Model,
        sources: PackSources<'_>,
        artifacts: &[ArtifactEnvelope],
    ) -> Self {
        let world = Arc::new(CompiledWorld {
            canonical: model.share_source(sources.canonical),
            model,
            registry: sources.registry.into(),
        });
        Self::overlay(world, sources.receipt, artifacts)
    }

    fn overlay(
        world: Arc<CompiledWorld>,
        receipt_sha256: &str,
        artifacts: &[ArtifactEnvelope],
    ) -> Self {
        let model = &world.model;
        let canonical_set = world.canonical.as_ref();
        let registry = &world.registry;
        let serving = Serving::of(model);
        let key = PackKey::from_parts(
            receipt_sha256,
            model.model_hash(),
            model.ddl_hash(),
            serving,
        );
        let policy_snapshot = Arc::new(PolicySnapshot::from_artifacts(model, artifacts));
        let markings = build_marking_catalog(artifacts);
        let envelopes: Result<Vec<Value>, String> =
            serde_json::from_str(canonical_set).map_err(|error| error.to_string());
        let views = Arc::new(
            envelopes
                .as_ref()
                .ok()
                .and_then(|envelopes| ViewIndex::from_envelopes(receipt_sha256, envelopes).ok())
                .unwrap_or_else(|| {
                    ViewIndex::from_envelopes(receipt_sha256, &[])
                        .unwrap_or_else(|_empty| unreachable!("no definitions have no views"))
                }),
        );
        #[cfg(not(target_arch = "wasm32"))]
        let v2_pack = envelopes.and_then(|envelopes| {
            crate::actions::v2::SharedV2Pack::from_canonical_set(
                &envelopes,
                receipt_sha256,
                Some(model),
                || Ok(artifacts.into()),
            )
            .map(|opt| opt.map(Arc::new))
        });

        #[cfg(not(target_arch = "wasm32"))]
        let v2_bytes = v2_pack
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .map_or(0, |v2| v2.estimated_bytes());
        #[cfg(target_arch = "wasm32")]
        let v2_bytes = 0usize;

        let source_bytes = registry.iter().fold(canonical_set.len(), |bytes, entry| {
            bytes
                .saturating_add(size_of::<String>())
                .saturating_add(entry.len())
        });
        let projection = canonical_set.len().saturating_add(model.ddl_sql().len());
        let models = projection.saturating_mul(2);
        let dictionaries = 2_usize * 16 * 1024;
        let policy_and_laws = canonical_set.len().saturating_mul(2);
        let estimated_bytes = source_bytes
            .saturating_add(receipt_sha256.len())
            .saturating_add(models)
            .saturating_add(dictionaries)
            .saturating_add(policy_and_laws)
            .saturating_add(canonical_set.len())
            .saturating_add(label_reserve(canonical_set.len()))
            .saturating_add(views.estimated_bytes())
            .saturating_add(markings.len().saturating_mul(128))
            .saturating_add(8192)
            .saturating_add(v2_bytes);

        Self {
            key,
            receipt_sha256: receipt_sha256.to_owned(),
            world,
            policy_snapshot,
            markings,
            views,
            #[cfg(not(target_arch = "wasm32"))]
            v2_pack,
            labels_cache: RwLock::new(BTreeMap::new()),
            estimated_bytes,
        }
    }

    #[must_use]
    pub const fn key(&self) -> PackKey {
        self.key
    }

    #[must_use]
    pub fn receipt_sha256(&self) -> &str {
        &self.receipt_sha256
    }

    fn sources(&self) -> PackSources<'_> {
        PackSources {
            receipt: &self.receipt_sha256,
            canonical: self.world.canonical.as_ref(),
            registry: &self.world.registry,
        }
    }

    pub(crate) fn is_of(&self, active: &InstalledDefinitionSet, model: &Model) -> bool {
        self.receipt_sha256 == active.receipt_sha256
            && self.world.projects(active)
            && self.model().same_definitions(model)
    }

    #[must_use]
    pub fn model(&self) -> &Model {
        &self.world.model
    }

    fn rebind(&self, world: Arc<CompiledWorld>) -> Self {
        Self {
            world,
            key: self.key,
            receipt_sha256: self.receipt_sha256.clone(),
            policy_snapshot: Arc::clone(&self.policy_snapshot),
            markings: Arc::clone(&self.markings),
            views: Arc::clone(&self.views),
            #[cfg(not(target_arch = "wasm32"))]
            v2_pack: self.v2_pack.clone(),
            labels_cache: RwLock::default(),
            estimated_bytes: self.estimated_bytes,
        }
    }

    fn external_owners(pack: &mut Arc<Self>) -> usize {
        let Some(pack) = Arc::get_mut(pack) else {
            return Arc::strong_count(pack).saturating_sub(1).max(1);
        };
        let Some(world) = Arc::get_mut(&mut pack.world) else {
            return 1;
        };
        if Arc::get_mut(&mut pack.policy_snapshot).is_none()
            || Arc::get_mut(&mut pack.markings).is_none()
            || Arc::get_mut(&mut pack.views).is_none()
            || pack.labels_cache.get_mut().map_or(true, |labels| {
                labels
                    .values_mut()
                    .any(|(_, label)| Arc::get_mut(label).is_none())
            })
        {
            return 1;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Ok(Some(v2)) = &mut pack.v2_pack
            && Arc::get_mut(v2).is_none()
        {
            return 1;
        }
        usize::from(world.model.has_external_handles(&world.canonical))
    }

    #[must_use]
    pub fn policy_snapshot(&self) -> Arc<PolicySnapshot> {
        Arc::clone(&self.policy_snapshot)
    }

    #[must_use]
    pub fn markings(&self) -> MarkingCatalog {
        Arc::clone(&self.markings)
    }

    #[must_use]
    pub(crate) fn views(&self) -> Arc<ViewIndex> {
        Arc::clone(&self.views)
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub(crate) fn v2_pack(&self) -> Option<Arc<crate::actions::v2::SharedV2Pack>> {
        self.v2_pack
            .as_ref()
            .ok()
            .and_then(|opt| opt.as_ref().map(Arc::clone))
    }

    #[must_use]
    pub(crate) fn cached_labels(&self, locale: &str) -> Option<Arc<ResolvedLabelsTemplate>> {
        self.labels_cache
            .read()
            .ok()
            .and_then(|map| map.get(locale).map(|(_, label)| Arc::clone(label)))
    }

    pub(crate) fn cache_labels(&self, locale: String, template: ResolvedLabelsTemplate) {
        let charge = template
            .charge()
            .saturating_add(locale.capacity())
            .saturating_add(size_of::<(String, usize, Arc<ResolvedLabelsTemplate>)>());
        let Some(room) = label_reserve(self.world.canonical.as_ref().len()).checked_sub(charge)
        else {
            return;
        };
        if let Ok(mut map) = self.labels_cache.write() {
            if map.contains_key(&locale) {
                return;
            }
            while map.len() >= MAX_CACHED_LOCALES_PER_PACK
                || map.values().map(|(bytes, _)| bytes).sum::<usize>() > room
            {
                let Some(victim) = map
                    .iter_mut()
                    .find_map(|(key, (_, cached))| Arc::get_mut(cached).map(|_| key.clone()))
                else {
                    return;
                };
                map.remove(&victim);
            }
            map.insert(locale, (charge, Arc::new(template)));
        }
    }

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
            .keyed();
    if !catalog.is_empty() {
        catalog.extend(
            crate::privacy::built_in_catalog()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
    }
    Arc::new(catalog)
}

struct SharedModelPool {
    lru: VecDeque<Arc<CompiledPack>>,
    bypass: Vec<Weak<CompiledPack>>,
    max_bytes: usize,
}

impl SharedModelPool {
    fn peek(&self, matches: impl Fn(&CompiledPack) -> bool) -> Option<Arc<CompiledPack>> {
        self.lru
            .iter()
            .rev()
            .find(|pack| matches(pack))
            .map(Arc::clone)
            .or_else(|| {
                self.bypass
                    .iter()
                    .filter_map(Weak::upgrade)
                    .find(|pack| matches(pack))
            })
    }

    fn touch(&mut self, pack: &Arc<CompiledPack>) {
        if let Some(pos) = self.lru.iter().position(|held| Arc::ptr_eq(held, pack))
            && let Some(hit) = self.lru.remove(pos)
        {
            self.lru.push_back(hit);
        }
    }

    fn insert(&mut self, pack: &Arc<CompiledPack>) -> Vec<Arc<CompiledPack>> {
        self.bypass.retain(|held| held.strong_count() > 0);
        if self
            .lru
            .iter()
            .any(|held| held.model().shares_compilation(pack.model()))
        {
            self.bypass.push(Arc::downgrade(pack));
            return Vec::new();
        }
        let rows: Vec<_> = self
            .lru
            .iter_mut()
            .map(|held| eviction::Row {
                charge: held.estimated_bytes(),
                owners: CompiledPack::external_owners(held),
            })
            .collect();
        let Some(end) = eviction::plan(&rows, pack.estimated_bytes(), self.max_bytes) else {
            self.bypass.push(Arc::downgrade(pack));
            return Vec::new();
        };
        let mut retired = Vec::new();
        for row in rows.iter().take(end) {
            let Some(held) = self.lru.pop_front() else {
                unreachable!()
            };
            if row.owners == 0 {
                retired.push(held);
            } else {
                self.lru.push_back(held);
            }
        }
        self.lru.rotate_right(end.saturating_sub(retired.len()));
        self.lru.push_back(Arc::clone(pack));
        retired
    }
}

pub struct CompiledPackRegistry {
    state: Mutex<SharedModelPool>,
}

impl CompiledPackRegistry {
    #[must_use]
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(SharedModelPool {
                lru: VecDeque::new(),
                bypass: Vec::new(),
                max_bytes,
            }),
        }
    }

    fn pool(&self) -> std::sync::MutexGuard<'_, SharedModelPool> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn resident_charge(&self) -> usize {
        self.pool().lru.iter().map(|p| p.estimated_bytes()).sum()
    }

    #[must_use]
    pub fn live_bypass_charge(&self) -> usize {
        let live: Vec<_> = self
            .pool()
            .bypass
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        live.iter()
            .fold(0_usize, |sum, p| sum.saturating_add(p.estimated_bytes()))
    }

    pub(crate) fn touch(&self, pack: &Arc<CompiledPack>) {
        self.pool().touch(pack);
    }

    #[must_use]
    pub fn installed(&self, active: &InstalledDefinitionSet) -> Option<Arc<CompiledPack>> {
        active.admission_receipt.as_ref()?;
        self.pool().peek(|pack| {
            pack.receipt_sha256() == active.receipt_sha256 && pack.world.projects(active)
        })
    }

    pub(crate) fn projection(&self, active: &InstalledDefinitionSet) -> Option<Model> {
        active.admission_receipt.as_ref()?;
        self.pool()
            .peek(|pack| pack.world.projects(active))
            .map(|pack| pack.model().clone())
    }

    pub(crate) fn matching(
        &self,
        sources: PackSources<'_>,
        model: &Model,
    ) -> Option<Arc<CompiledPack>> {
        self.pool()
            .peek(|pack| pack.sources() == sources && pack.model().same_definitions(model))
    }

    #[must_use]
    pub fn intern(&self, pack: Arc<CompiledPack>) -> Arc<CompiledPack> {
        let mut pool = self.pool();
        if let Some(existing) = pool.peek(|held| {
            held.key() == pack.key()
                && held.sources() == pack.sources()
                && held.model().same_definitions(pack.model())
        }) {
            pool.touch(&existing);
            return existing;
        }
        let shared = pool.peek(|held| {
            held.world.canonical == pack.world.canonical
                && held.world.registry == pack.world.registry
                && held.model().same_definitions(pack.model())
        });
        let mut displaced = None;
        let mut rebound = None;
        let mut pack = pack;
        if let Some(shared) = shared
            && !Arc::ptr_eq(&shared.world, &pack.world)
        {
            let world = Arc::clone(&shared.world);
            if let Some(candidate) = Arc::get_mut(&mut pack) {
                displaced = Some(std::mem::replace(&mut candidate.world, world));
            } else {
                let overlay = Arc::new(pack.rebind(world));
                rebound = Some(std::mem::replace(&mut pack, overlay));
            }
        }
        let retired = pool.insert(&pack);
        drop(pool);
        drop(retired);
        drop(displaced);
        drop(rebound);
        pack
    }

    pub(crate) fn retire(&self, pack: Arc<CompiledPack>) {
        let mut pool = self.pool();
        let Some(pos) = pool.lru.iter().position(|held| Arc::ptr_eq(held, &pack)) else {
            return;
        };
        drop(pack);
        if pool
            .lru
            .get_mut(pos)
            .is_some_and(|held| CompiledPack::external_owners(held) == 0)
        {
            let retired = pool.lru.remove(pos);
            drop(pool);
            drop(retired);
        }
    }

    pub(crate) fn prepare(
        &self,
        sources: PackSources<'_>,
        model: &Model,
        artifacts: &[ArtifactEnvelope],
    ) -> CompiledPack {
        let shared = self.pool().peek(|pack| {
            pack.world.registry.as_ref() == sources.registry
                && pack.world.canonical.as_ref() == sources.canonical
                && pack.model().same_definitions(model)
        });
        match shared {
            Some(pack) => {
                CompiledPack::overlay(Arc::clone(&pack.world), sources.receipt, artifacts)
            }
            None => CompiledPack::compile(model.clone(), sources, artifacts),
        }
    }

    #[must_use]
    pub(crate) fn get_or_compile(
        &self,
        model: Model,
        set: &InstalledDefinitionSet,
        artifacts: &[ArtifactEnvelope],
    ) -> Arc<CompiledPack> {
        let sources = PackSources::from(set);
        if set.admission_receipt.is_none() {
            return Arc::new(CompiledPack::compile(model, sources, artifacts));
        }
        if let Some(existing) = self.matching(sources, &model) {
            return existing;
        }
        let compiled = self.prepare(sources, &model, artifacts);
        self.intern(Arc::new(compiled))
    }
}

#[must_use]
pub fn global_pack_registry() -> &'static CompiledPackRegistry {
    static REGISTRY: OnceLock<CompiledPackRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| CompiledPackRegistry::with_max_bytes(DEFAULT_REGISTRY_MAX_BYTES))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod key_tests {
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
        assert_eq!(reg.resident_charge(), 0);
        assert_eq!(reg.live_bypass_charge(), 0);
    }
}
