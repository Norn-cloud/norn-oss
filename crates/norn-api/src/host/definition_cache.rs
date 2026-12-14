//! Verified definitions work shared by hosts and their committed copies.

use std::collections::VecDeque;
use std::sync::Arc;

use norn_cell::{HostReader, HostStore, engine::SqlEngine};
use norn_ir::RuntimeObject;
use norn_kernel::Command;

use crate::{action_admission::RetainedActions, refusal::Refusal};

use super::DevHost;

/// The definitions identity and its verified retained actions.
type Retained = ((u64, String), Arc<RetainedActions>);
pub(super) struct CachedRetained {
    foreign: u64,
    receipt: String,
    actions: Arc<RetainedActions>,
}

pub(super) struct CachedCatalog {
    receipt: Option<String>,
    foreign: u64,
    declared: crate::privacy::MarkingCatalog,
    /// When no markings are declared, whether any stored version has labels.
    stored: Option<(u64, bool)>,
}

pub(super) struct CachedViews {
    version: u64,
    foreign: u64,
    receipt: String,
    index: Arc<crate::view_routes::ViewIndex>,
}

const MAX_CACHED_VIEW_RESULTS: usize = 32;
const MAX_CACHED_VIEW_ROWS: usize = 256;

pub(crate) type LoadedViewIndex = (Option<u64>, Arc<crate::view_routes::ViewIndex>);

pub(crate) type ViewResultRows = Arc<[serde_json::Map<String, serde_json::Value>]>;

#[derive(Default)]
pub(super) struct CachedViewResults {
    entries: VecDeque<([u8; 32], ViewResultRows)>,
}

impl CachedViewResults {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

impl<E: SqlEngine> DevHost<E> {
    /// Make a committed copy while the caller holds the parent cell.
    pub(crate) fn scenario_host(
        &self,
        parent: &HostReader<'_, E>,
        copy: impl FnOnce() -> Result<HostStore<E>, Refusal>,
        responder: impl FnMut(&Command<RuntimeObject>) -> RuntimeObject + Send + 'static,
    ) -> Result<Self, Refusal> {
        let parent_revision = parent.database_revision().map_err(Refusal::host)?;
        let mut host = Self::from_store(copy()?, self.scope.clone(), responder)?;
        self.share_definition_caches(parent, parent_revision, &host)?;
        host.rebind_authorizer(Arc::clone(&self.authorizer));
        host.pseudonyms.clone_from(&self.pseudonyms);
        host.source_acl.clone_from(&self.source_acl);
        Ok(host)
    }
    fn share_definition_caches(
        &self,
        parent: &HostReader<'_, E>,
        parent_revision: Option<(u64, u64)>,
        child: &Self,
    ) -> Result<(), Refusal> {
        let cell = child.cell()?;
        let reader = cell.owner().read();
        let identity = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        let revision = reader.database_revision().map_err(Refusal::host)?;
        if let (Some((child_local, child_foreign)), Some((parent_local, parent_foreign))) =
            (revision, parent_revision)
            && identity
                == parent
                    .active_definitions_identity()
                    .map_err(Refusal::host)?
            && parent.database_revision().map_err(Refusal::host)? == parent_revision
        {
            let receipt = identity.as_ref().map(|(_, digest)| digest);
            let retained = self.retained.lock().map_err(Refusal::host)?;
            if let Some(cached) = retained.as_ref()
                && cached.foreign == parent_foreign
                && Some(&cached.receipt) == receipt
            {
                *child.retained.lock().map_err(Refusal::host)? = Some(CachedRetained {
                    foreign: child_foreign,
                    receipt: cached.receipt.clone(),
                    actions: Arc::clone(&cached.actions),
                });
            }
            let markings = self.markings.lock().map_err(Refusal::host)?;
            if let Some(cached) = markings.as_ref()
                && cached.foreign == parent_foreign
                && cached.receipt.as_ref() == receipt
            {
                *child.markings.lock().map_err(Refusal::host)? = Some(CachedCatalog {
                    receipt: cached.receipt.clone(),
                    foreign: child_foreign,
                    declared: Arc::clone(&cached.declared),
                    stored: cached.stored.and_then(|(local, present)| {
                        (local == parent_local).then_some((child_local, present))
                    }),
                });
            }
            let views = self.views.lock().map_err(Refusal::host)?;
            if let Some(cached) = views.as_ref()
                && let Some((version, digest)) = identity.as_ref()
                && cached.foreign == parent_foreign
                && cached.version == *version
                && cached.receipt == *digest
            {
                *child.views.lock().map_err(Refusal::host)? = Some(CachedViews {
                    version: cached.version,
                    foreign: child_foreign,
                    receipt: cached.receipt.clone(),
                    index: Arc::clone(&cached.index),
                });
            }
        }
        Ok(())
    }

    /// The marking catalog of the active definitions `reader` sees, with the
    /// kernel's own markings, reused under the same definitions identity and
    /// foreign-write revision as [`Self::retained`].
    ///
    /// Empty only when nothing needs projecting: the definitions declare no
    /// marking and no object version, current or past, holds a label (one
    /// bounded probe of each partial index). A cell that declares none but
    /// holds labels (a `norn.RuleRun`'s kernel label, a declassified field's
    /// earlier versions) gets the kernel's markings, so every read projects
    /// and a label the catalog does not resolve withholds its field instead
    /// of refusing the read (S2, S3).
    ///
    /// # Errors
    /// A store failure.
    pub(crate) fn marking_catalog(
        &self,
        reader: &HostReader<'_, E>,
    ) -> Result<crate::privacy::MarkingCatalog, Refusal> {
        let revision = reader.database_revision().map_err(Refusal::host)?;
        let receipt = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?
            .map(|(_, digest)| digest);
        let mut cache = self.markings.lock().map_err(Refusal::host)?;
        let (local, foreign) = revision.unwrap_or_default();
        let mut cached = match cache.take() {
            Some(cached)
                if revision.is_some() && cached.receipt == receipt && cached.foreign == foreign =>
            {
                cached
            }
            _ => CachedCatalog {
                receipt,
                foreign,
                declared: crate::privacy::catalog_of(reader)?.1,
                stored: None,
            },
        };
        let mut catalog = Arc::clone(&cached.declared);
        if catalog.is_empty() {
            let present = match cached.stored {
                Some((at, present)) if at == local => present,
                _ => reader.stores_markings().map_err(Refusal::host)?,
            };
            cached.stored = Some((local, present));
            if present {
                catalog = crate::privacy::built_in_catalog();
            }
        }
        if revision.is_some() {
            *cache = Some(cached);
        }
        Ok(catalog)
    }
    /// ADMIT-CACHE-1: the verified retained actions of the active
    /// definitions `reader` sees, with their identity, or `None` with nothing
    /// installed. The receipt is verified against the retained set once per
    /// admission receipt digest and foreign-write revision in this process.
    /// A call under the same receipt and revision
    /// reuses that verification, and a refused verification is never kept,
    /// so the next call verifies again.
    ///
    /// The revision is the engine's count of commits by any other connection
    /// or process (`PRAGMA data_version` on native SQLite; constant on an
    /// engine that is its database's only writer), read before anything it
    /// covers. This connection writes the retained tables only by an install,
    /// which clears the cache ([`Self::model_changed`]). So an in-place edit
    /// of the retained set or its receipt, with the digest column held
    /// constant, misses here and is verified, and refused, exactly as a fresh
    /// host would. An engine that offers no revision (inside a transaction)
    /// verifies on every call and keeps nothing.
    /// # Errors
    /// The retained set does not verify, or a store failure.
    pub(crate) fn retained(&self, reader: &HostReader<'_, E>) -> Result<Option<Retained>, Refusal> {
        let foreign = reader
            .database_revision()
            .map_err(Refusal::host)?
            .map(|(_local, foreign)| foreign);
        let Some(identity) = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?
        else {
            return Ok(None);
        };
        let mut cached = self.retained.lock().map_err(Refusal::host)?;
        if let (Some(foreign), Some(cached)) = (foreign, cached.as_ref())
            && cached.receipt == identity.1
            && cached.foreign == foreign
        {
            return Ok(Some((identity, Arc::clone(&cached.actions))));
        }
        *cached = None;
        let installed = reader
            .installed_definitions(Some(identity.0))
            .map_err(Refusal::host)?
            .ok_or_else(|| Refusal::host("the active definitions are not retained"))?;
        if installed.version != identity.0 || installed.receipt_sha256 != identity.1 {
            return Err(Refusal::host("the active definitions changed while read"));
        }
        let actions = Arc::new(RetainedActions::load(&installed, self.scope())?);
        if let Some(foreign) = foreign {
            *cached = Some(CachedRetained {
                foreign,
                receipt: identity.1.clone(),
                actions: Arc::clone(&actions),
            });
        }
        Ok(Some((identity, actions)))
    }

    /// Cached `Norn.view` index for the active definitions, read under a fresh
    /// definition read epoch.
    ///
    /// # Errors
    /// Poisoned synchronization, invalid JSON, or a store failure.
    pub(crate) fn view_index(&self) -> Result<Option<Arc<crate::view_routes::ViewIndex>>, Refusal> {
        let _epoch = self.definition_read()?;
        Ok(self.view_index_under_epoch()?.map(|(_, index)| index))
    }

    /// Cached `Norn.view` index and observed foreign-write revision when the
    /// caller already holds a definition read epoch, keyed by active
    /// definitions identity and foreign-write revision.
    ///
    /// # Errors
    /// Poisoned synchronization, invalid JSON, or a store failure.
    pub(crate) fn view_index_under_epoch(&self) -> Result<Option<LoadedViewIndex>, Refusal> {
        let cell = self.cell()?;
        let reader = cell.owner().read();
        let foreign = reader
            .database_revision()
            .map_err(Refusal::host)?
            .map(|(_local, foreign)| foreign);
        let Some(identity) = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?
        else {
            *self.views.lock().map_err(Refusal::host)? = None;
            return Ok(None);
        };
        let mut cache = self.views.lock().map_err(Refusal::host)?;
        if let (Some(foreign), Some(cached)) = (foreign, cache.as_ref())
            && cached.version == identity.0
            && cached.receipt == identity.1
            && cached.foreign == foreign
        {
            return Ok(Some((Some(foreign), Arc::clone(&cached.index))));
        }
        *cache = None;
        let installed = reader
            .installed_definitions(Some(identity.0))
            .map_err(Refusal::host)?
            .ok_or_else(|| Refusal::host("the active definitions are not retained"))?;
        if installed.version != identity.0 || installed.receipt_sha256 != identity.1 {
            return Err(Refusal::host("the active definitions changed while read"));
        }
        let index = Arc::new(crate::view_routes::ViewIndex::from_canonical_set(
            identity.0,
            identity.1.clone(),
            &installed.canonical_set,
        )?);
        if let Some(foreign) = foreign {
            *cache = Some(CachedViews {
                version: identity.0,
                foreign,
                receipt: identity.1,
                index: Arc::clone(&index),
            });
        }
        Ok(Some((foreign, index)))
    }

    /// Look up previously answered `Norn.view` rows by exact snapshot/clearance
    /// digest.
    ///
    /// # Errors
    /// Poisoned cache lock.
    pub(crate) fn cached_view_rows(
        &self,
        key: &[u8; 32],
    ) -> Result<Option<ViewResultRows>, Refusal> {
        let cache = self.view_results.lock().map_err(Refusal::host)?;
        Ok(cache
            .entries
            .iter()
            .find(|(cached_key, _)| cached_key == key)
            .map(|(_, rows)| Arc::clone(rows)))
    }

    /// Store answered `Norn.view` rows in the bounded FIFO cache unless the
    /// result exceeds [`MAX_CACHED_VIEW_ROWS`].
    ///
    /// # Errors
    /// Poisoned cache lock.
    pub(crate) fn cache_view_rows(
        &self,
        key: [u8; 32],
        rows: &[serde_json::Map<String, serde_json::Value>],
    ) -> Result<(), Refusal> {
        if rows.len() > MAX_CACHED_VIEW_ROWS {
            return Ok(());
        }
        let mut cache = self.view_results.lock().map_err(Refusal::host)?;
        cache.entries.retain(|(cached_key, _)| cached_key != &key);
        if cache.entries.len() >= MAX_CACHED_VIEW_RESULTS {
            cache.entries.pop_front();
        }
        cache.entries.push_back((key, Arc::from(rows)));
        Ok(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use crate::{
        action_admission::Serving,
        host::{DevHost, PackSeal, reopen_model},
        refusal::Refusal,
        scope::CellScope,
    };
    use ed25519_dalek::{Signer as _, SigningKey};
    use hegel::generators as gs;
    use norn_cell::{
        HostStore, InstalledDefinitionInput, InstalledDefinitionSet, Model, StoreOptions,
        engine::{NativeEngine, SqlEngine as _, SqlValue},
    };
    use norn_ir::cell_id::CellId;
    use std::{collections::BTreeSet, path::Path};

    type Host = DevHost<NativeEngine>;
    type Installed = Result<InstalledDefinitionSet, Refusal>;
    type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const REASON: &str = "reviewed cafe\u{301}";

    fn ref_err<T>(result: Result<T, Refusal>) -> Check<T> {
        result.map_err(|e| e.message.into())
    }

    fn item_set(names: &[&str]) -> String {
        let items: Vec<String> = names.iter().map(|n| format!(r#"{{"artifactId":"{n}.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"{n}","namespace":"cache","provenance":{{"source":"system","sourcePath":"t"}},"scope":{{}},"version":"1.0.0","payload":{{"entityVersion":"2.0","objectType":{{"identity":[{{"name":"primary","properties":["id"]}}],"links":[],"name":"{n}","properties":[{{"id":"id","type":{{"kind":"text"}}}}]}}}}}}"#)).collect();
        format!("[{}]", items.join(","))
    }

    fn def_input(set: &str, receipt: &str, installed_at: u64) -> InstalledDefinitionInput {
        InstalledDefinitionInput {
            canonical_set: set.to_owned(),
            registry: Vec::new(),
            receipt_sha256: receipt.to_owned(),
            admission_receipt: None,
            readmission: None,
            diff: serde_json::json!({}),
            installed_at,
            layout: None,
        }
    }

    fn model(set: &str) -> Check<Model> {
        ref_err(reopen_model(set, Serving::ACTIONS))
    }

    fn seal(byte: u8, set: &str) -> Check<PackSeal> {
        let key = SigningKey::from_bytes(&[byte; 32]);
        let root = key.verifying_key().to_bytes();
        ref_err(PackSeal::new(
            root,
            set,
            &BTreeSet::from(["cache.Item.entity".to_owned()]),
        ))
    }

    fn open_host(
        path: &Path,
        scope: &CellScope,
        set: &str,
        receipt: &str,
        pin: bool,
    ) -> Check<Host> {
        let mut input = def_input(set, receipt, 1);
        if pin {
            input.diff =
                serde_json::json!({ "packSealPolicy": ref_err(seal(7, set)?.fingerprint())? });
        }
        let engine = NativeEngine::open(path, StoreOptions::default())?;
        let store = HostStore::provision_definitions(engine, model(set)?, &input, &scope.key())?;
        ref_err(DevHost::from_store(store, scope.clone(), |c| {
            c.payload.clone()
        }))
    }

    fn install(h: &Host, set: &str, receipt: &str, at: u64, prior: u64) -> Check<Installed> {
        Ok(h.install_definitions(model(set)?, def_input(set, receipt, at), Some(prior)))
    }

    fn backfill(h: &Host, set: &str, receipt: &str, at: u64, prior: u64) -> Check<Installed> {
        let input = def_input(set, receipt, at);
        Ok(h.install_definitions_with_backfill(model(set)?, &input, Some(prior), &[]))
    }

    fn code<T>(result: &Result<T, Refusal>) -> &str {
        result.as_ref().err().map_or("", |e| e.code.as_str())
    }

    fn sealed<T>(result: &Result<T, Refusal>) -> bool {
        code(result) == "defs.sealed"
    }

    #[cfg(feature = "native")]
    fn local_cell_boots_only_sealed(
        path: &Path,
        scope: &CellScope,
        original: &str,
        changed: &str,
    ) -> Check {
        use crate::local_cell::{LocalCell, LocalCellPacks};
        let base = serde_json::from_str::<Vec<_>>(original)?;
        for (base_artifacts, policy, allowed) in [
            (&[][..], Some(seal(7, original)?), false),
            (&base[..], Some(seal(7, original)?), true),
            (&[][..], None, false),
            (&[][..], Some(seal(8, original)?), false),
            (&[][..], Some(seal(7, original)?), true),
        ] {
            let packs = LocalCellPacks {
                base_artifacts,
                app_artifacts: &[],
            };
            let result = policy.map_or_else(
                || LocalCell::open_wal_file(path, scope.clone(), 1, &packs),
                |p| LocalCell::open_sealed_wal_file(path, scope.clone(), 1, &packs, p),
            );
            assert_eq!(code(&result), if allowed { "" } else { "defs.sealed" });
            if let Ok(cell) = result {
                assert_eq!(ref_err(cell.pack_seal_deviations())?, Some(vec![]));
                assert!(cell.pack_seal_review_bytes(1, changed, REASON).is_ok());
            }
        }
        let alter = |sql| -> Check {
            let wal = StoreOptions {
                journal_mode: norn_cell::JournalMode::Wal,
                ..StoreOptions::default()
            };
            let raw = NativeEngine::open(path, wal)?;
            raw.definition_writes(|| raw.execute_batch(sql))?;
            Ok(())
        };
        let packs = LocalCellPacks::default();
        alter("UPDATE _norn_meta SET key='lost' WHERE key='binding:packSealPolicy'")?;
        let unbound = LocalCell::open_wal_file(path, scope.clone(), 2, &packs).err();
        assert!(
            unbound
                .and_then(|e| e.extra?.cause)
                .is_some_and(|c| c.contains("pack seal binding disagrees"))
        );
        alter(
            "UPDATE _norn_meta SET key='binding:packSealPolicy' WHERE key='lost'; UPDATE _norn_export_journal SET record='{}' WHERE commit_seq IN (SELECT commit_seq FROM _norn_definition_version)",
        )?;
        let pin = seal(7, original)?;
        assert!(LocalCell::open_sealed_wal_file(path, scope.clone(), 2, &packs, pin).is_err());
        Ok(())
    }

    fn approve(host: Host, original: &str, key: u8, why: &str, bytes: &[u8]) -> Check<Host> {
        let signature = SigningKey::from_bytes(&[key; 32]).sign(bytes).to_bytes();
        Ok(host.with_pack_seal(seal(7, original)?.with_approval(why.into(), signature)))
    }

    fn tampering_fails_closed(
        host: Host,
        prior: PackSeal,
        db: &Path,
        [original, changed]: [&str; 2],
        (active, cell_id, v2): (&InstalledDefinitionSet, &CellId, u64),
    ) -> Check {
        let raw = NativeEngine::open(db, StoreOptions::default())?;
        let exec = |sql: &str| -> Check {
            raw.definition_writes(|| raw.execute_batch(sql))?;
            Ok(())
        };
        let fails = |h: &Host, at: u64| {
            h.pack_seal_deviations().is_err()
                && h.pack_seal_review_bytes(at, changed, REASON).is_err()
                && [1, 2, 3].into_iter().all(|v| h.audit_pack_seal(v).is_err())
        };
        let tampers = [
            "UPDATE _norn_meta SET key='lost' WHERE key='binding:packSealPolicy'",
            "UPDATE _norn_meta SET key='binding:packSealPolicy' WHERE key='lost'; UPDATE _norn_definition_active SET version=1",
            "UPDATE _norn_definition_active SET version=3; UPDATE _norn_definition_version SET installed_at=42 WHERE version=1",
        ];
        for (sql, at) in tampers.into_iter().zip([3, 1, 3]) {
            exec(sql)?;
            assert!(fails(&host, at));
        }
        exec("UPDATE _norn_definition_version SET installed_at=1 WHERE version=1")?;
        let (root, why) = (SigningKey::from_bytes(&[7; 32]), "approved B".to_owned());
        let (scope, pin) = (host.scope(), seal(7, original)?);
        let review = ref_err(pin.review_bytes(scope, cell_id, active, changed, &why))?;
        let approval = (why, root.sign(&review));
        let over = ref_err(pin.review(scope, cell_id, Some(active), changed, Some(&approval)))?
            .ok_or("missing override")?;
        let mut forged = ref_err(host.cell())?
            .owner()
            .export_record(v2)?
            .ok_or("missing export record")?;
        let def = forged
            .definition_install
            .as_mut()
            .ok_or("missing definition install")?;
        let diff = def.diff.as_object_mut().ok_or("diff must be object")?;
        diff.insert("packSealOverride".into(), over);
        let params = [
            SqlValue::Text(forged.hash()?),
            SqlValue::Text(serde_json::to_string(&forged)?),
            SqlValue::Integer(i64::try_from(v2)?),
        ];
        let journal =
            r#"UPDATE "_norn_export_journal" SET "hash"=?1,"record"=?2 WHERE "commit_seq"=?3"#;
        raw.definition_writes(|| raw.execute(journal, &params))?;
        assert!(fails(&host, 3));
        exec(
            "UPDATE _norn_definition_active SET version=1; DELETE FROM _norn_definition_version WHERE version>1",
        )?;
        let signed = host.with_pack_seal(prior);
        assert!(fails(&signed, 1) && signed.check_pack_seal(active, changed).is_err());
        assert!(install(&signed, changed, "v2b", 4, 1)?.is_err());
        assert!(install(&signed, original, "v2c", 4, 1)?.is_err());
        Ok(())
    }

    fn check_root_review(
        key: u8,
        rationale: usize,
        [foreign, other_cell, stale_proposal]: [bool; 3],
    ) -> Check {
        let dir = tempfile::tempdir()?;
        let file = |name: &str| dir.path().join(name);
        let scope = CellScope {
            org_id: "org".into(),
            environment_id: "dev".into(),
        };
        let original = item_set(&["cache.Item", "cache.Unit"]).replacen(r#""dependencies":[]"#, r#""dependencies":[{"artifactId":"cache.Unit.entity","version":"1.0.0","kind":"entity","required":true}]"#, 1);
        let drift = original.replace(r#"cache.Unit","namespace"#, r#"Updated Unit","namespace"#);
        let changed = drift.replace(r#"cache.Item","namespace"#, r#"Updated Item","namespace"#);
        let db = file("sealed");
        let mut host = open_host(&db, &scope, &original, "v1", true)?;
        let active = ref_err(host.active_definitions())?.ok_or("missing active")?;
        let cell_id = ref_err(host.cell())?
            .owner()
            .cell_id()?
            .ok_or("missing cell id")?;
        let at_env = |env: &str| CellScope {
            environment_id: env.into(),
            ..scope.clone()
        };
        let review = |s: &CellScope, c: &CellId, set: &InstalledDefinitionSet, p: &str, r: &str| {
            Ok::<_, Box<dyn std::error::Error>>(seal(7, &original)?.review_bytes(s, c, set, p, r))
        };
        let mut unversioned = active.clone();
        unversioned.version = 0;
        assert!(sealed(&review(
            &scope,
            &cell_id,
            &unversioned,
            &changed,
            "zero"
        )?));
        #[cfg(feature = "native")]
        local_cell_boots_only_sealed(&file("boot"), &scope, &original, &changed)?;
        let late = open_host(&file("late"), &scope, &original, "late", false)?;
        let late = late.with_pack_seal(seal(7, &original)?);
        assert!(late.pack_seal_deviations().is_err());
        for target in [&late, &host] {
            let attempts = [
                install(target, &original, "v2", 2, 1)?,
                backfill(target, &original, "v2", 2, 1)?,
            ];
            assert!(attempts.iter().all(|r| code(r) == "defs.migration_refused"));
        }
        for (pin, ok) in [(None, false), (Some(8), false), (Some(7), true)] {
            host.pack_seal = pin.map(|byte| seal(byte, &original)).transpose()?;
            assert_eq!(sealed(&host.check_pack_seal(&active, &original)), !ok);
        }
        assert!(sealed(&install(&host, &drift, "v2", 2, 1)?));
        let signable = |s: &CellScope, set: &InstalledDefinitionSet| {
            ref_err(review(s, &cell_id, set, &changed, REASON)?)
        };
        let exact = signable(&scope, &active)?;
        let mut alternate = active.clone();
        alternate.canonical_set.clone_from(&drift);
        let mut other_org = scope.clone();
        other_org.org_id = "other".into();
        assert_ne!(exact, signable(&scope, &alternate)?);
        assert_ne!(exact, signable(&other_org, &active)?);
        assert_ne!(
            signable(&at_env("cafe\u{301}"), &active)?,
            signable(&at_env("caf\u{e9}"), &active)?
        );
        let other = CellId::try_from("f".repeat(32))?;
        let signed_scope = at_env(if foreign { "other" } else { "dev" });
        let signed_cell = if other_cell { &other } else { &cell_id };
        let proposal = if stale_proposal { &original } else { &changed };
        let ok = key == 7 && rationale == 0 && !foreign && !other_cell && !stale_proposal;
        let why = match rationale {
            0 => REASON,
            1 => "different",
            _ => "reviewed caf\u{e9}",
        };
        let drawn = ref_err(review(
            &signed_scope,
            signed_cell,
            &active,
            proposal,
            REASON,
        )?)?;
        host = approve(host, &original, key, why, &drawn)?;
        assert_eq!(host.check_pack_seal(&active, &changed).is_ok(), ok);
        let attempt = install(&host, &changed, "v2", 2, 1)?;
        assert_eq!(code(&attempt), if ok { "" } else { "defs.sealed" });
        let deviations = || -> Check<Vec<String>> {
            ref_err(host.pack_seal_deviations())?.ok_or_else(|| "missing deviations".into())
        };
        assert_eq!(deviations()?.is_empty(), !ok);
        let v2 = if let Ok(set) = attempt {
            set.commit_seq
        } else {
            host = approve(host, &original, 7, REASON, &exact)?;
            ref_err(install(&host, &changed, "v2", 2, 1)?)?.commit_seq
        };
        let deviations = ref_err(host.pack_seal_deviations())?.ok_or("missing deviations")?;
        assert_eq!(deviations, ["cache.Item.entity", "cache.Unit.entity"]);
        verify_rollback_and_audit(host, &db, [&original, &changed], (&active, &cell_id, v2))
    }

    fn verify_rollback_and_audit(
        mut host: Host,
        db: &Path,
        [original, changed]: [&str; 2],
        pinned: (&InstalledDefinitionSet, &CellId, u64),
    ) -> Check {
        assert!(sealed(&install(&host, original, "v3", 3, 2)?));
        let rollback = ref_err(host.pack_seal_review_bytes(2, original, "restore"))?;
        let stale = host.pack_seal_review_bytes(1, original, "restore");
        assert_eq!(code(&stale), "defs.stale");
        let prior = host.pack_seal.take().ok_or("missing pack seal")?;
        host = approve(host, original, 7, "restore", &rollback)?;
        ref_err(backfill(&host, original, "v3", 3, 2)?)?;
        host = host.with_pack_seal(prior);
        assert!(sealed(&install(&host, changed, "v4", 4, 3)?));
        let signed = host
            .pack_seal
            .replace(seal(7, original)?)
            .ok_or("missing pack seal")?;
        assert_eq!(ref_err(host.pack_seal_deviations())?, Some(vec![]));
        let audits = [1, 2, 3, 4].map(|v| host.audit_pack_seal(v).ok());
        let (restore, signed_off) = (Some("restore".to_owned()), Some(REASON.to_owned()));
        assert_eq!(audits, [Some(None), Some(signed_off), Some(restore), None]);
        tampering_fails_closed(host, signed, db, [original, changed], pinned)
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn protected_install_requires_exact_root_review(tc: hegel::TestCase) {
        let key = tc.draw(crate::ints::<u8>(6, 8));
        let rationale = tc.draw(crate::ints::<usize>(0, 2));
        let flags = [(); 3].map(|()| tc.draw(gs::booleans()));
        let outcome = check_root_review(key, rationale, flags);
        assert!(outcome.is_ok(), "{outcome:?}");
    }
}
