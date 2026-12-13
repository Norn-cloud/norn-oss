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
#[rustfmt::skip]
mod tests {
    use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};
    use norn_cell::{HostStore, InstalledDefinitionInput, InstalledDefinitionSet, StoreOptions, classification::ClassificationLabel, disclosure::{AuthorityGrants, DisclosureError, DisclosureRole}, engine::{NativeEngine, SqlEngine as _, SqlValue}};
    use crate::{action_admission::Serving, host::{DevHost, PackSeal, reopen_model}, scope::CellScope};

    fn item_set(names: &[&str]) -> String {
        let items: Vec<String> = names.iter().map(|n| format!(r#"{{"artifactId":"{n}.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"{n}","namespace":"cache","provenance":{{"source":"system","sourcePath":"t"}},"scope":{{}},"version":"1.0.0","payload":{{"entityVersion":"2.0","objectType":{{"identity":[{{"name":"primary","properties":["id"]}}],"links":[],"name":"{n}","properties":[{{"id":"id","type":{{"kind":"text"}}}}]}}}}}}"#)).collect();
        format!("[{}]", items.join(","))
    }

    fn def_input(canonical_set: String, receipt: &str, installed_at: u64) -> InstalledDefinitionInput {
        InstalledDefinitionInput { canonical_set, registry: Vec::new(), receipt_sha256: receipt.to_owned(), admission_receipt: None, readmission: None, diff: serde_json::json!({}), installed_at, layout: None }
    }

    fn open_host(path: &std::path::Path, scope: &CellScope, set: &str, receipt: &str, seal: Option<&PackSeal>) -> Result<DevHost<NativeEngine>, Box<dyn std::error::Error>> {
        let mut input = def_input(set.to_owned(), receipt, 1);
        if let Some(pin) = seal { input.diff = serde_json::json!({ "packSealPolicy": pin.fingerprint().map_err(|e| e.message)? }); }
        DevHost::from_store(HostStore::provision_definitions(NativeEngine::open(path, StoreOptions::default())?, reopen_model(set, Serving::ACTIONS).map_err(|e| e.message)?, &input, &scope.key())?, scope.clone(), |c| c.payload.clone()).map_err(|e| e.message.into())
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn protected_install_requires_exact_root_review(generated in "law_[a-z]{4,10}") {
            let check = || -> Result<(), Box<dyn std::error::Error>> {
                    use ed25519_dalek::{Signer as _, SigningKey};
                    let (dir, scope) = (tempfile::tempdir()?, CellScope { org_id: generated.as_str().into(), environment_id: "dev".into() });
                    let original = item_set(&["cache.Item", "cache.Unit"]).replacen(r#""dependencies":[]"#, r#""dependencies":[{"artifactId":"cache.Unit.entity","version":"1.0.0","kind":"entity","required":true}]"#, 1);
                    let drift = original.replace(r#""name":"cache.Unit","namespace""#, r#""name":"Updated Unit","namespace""#);
                    let changed = drift.replace(r#""name":"cache.Item","namespace""#, r#""name":"Updated Item","namespace""#);
                    let model = |set: &str| reopen_model(set, Serving::ACTIONS).map_err(|e| e.message);
                    let (root, ids, sealed) = (SigningKey::from_bytes(&[7; 32]), BTreeSet::from(["cache.Item.entity".to_owned()]), dir.path().join("sealed.sqlite"));
                    let seal_with = |byte: u8| PackSeal::new(SigningKey::from_bytes(&[byte; 32]).verifying_key().to_bytes(), &original, &ids).map_err(|e| e.message);
                    let mut host = open_host(&sealed, &scope, &original, "v1", Some(&seal_with(7)?))?;
                    let (active, cell_id, reason) = (host.active_definitions().map_err(|e| e.message)?.ok_or("missing active definitions")?, host.cell().map_err(|e| e.message)?.owner().cell_id()?.ok_or("missing cell ID")?, "reviewed cafe\u{301}");
                    assert_eq!(seal_with(7)?.review_bytes(&scope, &cell_id, &InstalledDefinitionSet { version: 0, ..active.clone() }, &changed, "zero").err().ok_or("version zero accepted")?.code, "defs.sealed");
                    #[cfg(feature = "native")]
                    {
                        use crate::local_cell::{LocalCell, LocalCellPacks};
                        let (path, base) = (dir.path().join("bootstrap.sqlite"), serde_json::from_str::<Vec<_>>(&original)?);
                        for (base_artifacts, sealed, allowed) in [(&[][..], Some(seal_with(7)?), false), (&base[..], Some(seal_with(7)?), true), (&[][..], None, false), (&[][..], Some(seal_with(8)?), false), (&[][..], Some(seal_with(7)?), true)] {
                            let packs = LocalCellPacks { base_artifacts, app_artifacts: &[] };
                            let result = sealed.map_or_else(|| LocalCell::open_wal_file(&path, scope.clone(), 1, &packs), |pin| LocalCell::open_sealed_wal_file(&path, scope.clone(), 1, &packs, pin));
                            if allowed { let cell = result.map_err(|e| e.message)?; assert_eq!(cell.pack_seal_deviations().map_err(|e| e.message)?, Some(vec![])); assert!(cell.pack_seal_review_bytes(1, &changed, reason).is_ok()); }
                            else { assert_eq!(result.err().ok_or("unprotected boot")?.code, "defs.sealed"); }
                        }
                        let alter = |sql| NativeEngine::open(&path, StoreOptions { journal_mode: norn_cell::JournalMode::Wal, ..StoreOptions::default() }).and_then(|raw| raw.definition_writes(|| raw.execute_batch(sql)));
                        alter("UPDATE _norn_meta SET key='lost' WHERE key='binding:packSealPolicy'")?;
                        assert!(LocalCell::open_wal_file(&path, scope.clone(), 2, &LocalCellPacks::default()).err().and_then(|e| e.extra?.cause).is_some_and(|c| c.contains("pack seal binding disagrees")));
                        alter("UPDATE _norn_meta SET key='binding:packSealPolicy' WHERE key='lost'; UPDATE _norn_export_journal SET record='{}' WHERE commit_seq IN (SELECT commit_seq FROM _norn_definition_version)")?;
                        assert!(LocalCell::open_sealed_wal_file(&path, scope.clone(), 2, &LocalCellPacks::default(), seal_with(7)?).is_err());
                    }
                    let late = open_host(&dir.path().join("late.sqlite"), &scope, &original, "late", None)?.with_pack_seal(seal_with(7)?);
                    assert!(late.pack_seal_deviations().is_err());
                    for target in [&late, &host] {
                        let attempts = [target.install_definitions(model(&original)?, def_input(original.clone(), "v2", 2), Some(1)), target.install_definitions_with_backfill(model(&original)?, &def_input(original.clone(), "v2", 2), Some(1), &[])];
                        assert_eq!(attempts.each_ref().map(|r| r.as_ref().err().map(|e| e.code.as_str())), [Some("defs.migration_refused"); 2]);
                    }
                    for (pin, expected) in [(None, Some("defs.sealed")), (Some(seal_with(8)?), Some("defs.sealed")), (Some(seal_with(7)?), None)] {
                        host.pack_seal = pin; assert_eq!(host.check_pack_seal(&active, &original).err().map(|e| e.code), expected.map(str::to_owned));
                    }
                    let unsigned = host.install_definitions(model(&drift)?, def_input(drift, "v2", 2), Some(1)); assert_eq!(unsigned.err().ok_or("missing approval accepted")?.code, "defs.sealed");
                    let (mut v2_commit, foreign, other_cell) = (0_u64, CellScope { environment_id: "other".into(), ..scope.clone() }, norn_ir::cell_id::CellId::try_from("f".repeat(32))?);
                    let review_at = |env: &str| seal_with(7)?.review_bytes(&CellScope { environment_id: env.into(), ..scope.clone() }, &cell_id, &active, &changed, reason).map_err(|e| e.message);
                    assert_ne!(review_at("caf\u{e9}")?, review_at("cafe\u{301}")?);
                    for (key, rationale, signed_scope, signed_cell, proposal, ok) in [
                        (8, reason, &scope, &cell_id, &changed, false), (7, "different", &scope, &cell_id, &changed, false), (7, "reviewed caf\u{e9}", &scope, &cell_id, &changed, false),
                        (7, reason, &foreign, &cell_id, &changed, false), (7, reason, &scope, &other_cell, &changed, false),
                        (7, reason, &scope, &cell_id, &original, false), (7, reason, &scope, &cell_id, &changed, true),
                    ] {
                        let review = seal_with(7)?.review_bytes(signed_scope, signed_cell, &active, proposal, reason).map_err(|e| e.message)?;
                        host = host.with_pack_seal(seal_with(7)?.with_approval(rationale.into(), SigningKey::from_bytes(&[key; 32]).sign(&review).to_bytes()));
                        assert_eq!(host.check_pack_seal(&active, &changed).is_ok(), ok);
                        let result = host.install_definitions(model(&changed)?, def_input(changed.clone(), "v2", 2), Some(1));
                        if ok { v2_commit = result.map_err(|e| e.message)?.commit_seq; } else { assert_eq!(result.err().ok_or("unsigned change installed")?.code, "defs.sealed"); }
                        assert_eq!(host.pack_seal_deviations().map_err(|e| e.message)?.ok_or("no seal")?, if ok { vec!["cache.Item.entity", "cache.Unit.entity"] } else { vec![] });
                    }
                    assert_eq!(host.install_definitions(model(&original)?, def_input(original.clone(), "v3", 3), Some(2)).err().ok_or("replay installed")?.code, "defs.sealed");
                    let rollback = host.pack_seal_review_bytes(2, &original, "restore").map_err(|e| e.message)?; assert_eq!(host.pack_seal_review_bytes(1, &original, "restore").err().ok_or("stale review")?.code, "defs.stale");
                    let prior = host.pack_seal.replace(seal_with(7)?.with_approval("restore".into(), root.sign(&rollback).to_bytes())).ok_or("missing original approval")?;
                    host.install_definitions_with_backfill(model(&original)?, &def_input(original.clone(), "v3", 3), Some(2), &[]).map_err(|e| e.message)?;
                    host = host.with_pack_seal(prior);
                    assert_eq!(host.install_definitions(model(&changed)?, def_input(changed.clone(), "v4", 4), Some(3)).err().ok_or("approval reused after rollback")?.code, "defs.sealed");
                    let saved_prior = host.pack_seal.replace(seal_with(7)?).ok_or("missing prior approval")?;
                    assert_eq!(host.pack_seal_deviations().map_err(|e| e.message)?, Some(vec![]));
                    assert_eq!([1, 2, 3, 4].map(|v| host.audit_pack_seal(v).ok()), [Some(None), Some(Some(reason.to_owned())), Some(Some("restore".to_owned())), None]);
                    let raw = NativeEngine::open(&sealed, StoreOptions::default())?;
                    let tamper_fails = |h: &DevHost<NativeEngine>, rev_ver: u64| h.pack_seal_deviations().is_err() && h.pack_seal_review_bytes(rev_ver, &changed, reason).is_err() && [1, 2, 3].into_iter().all(|v| h.audit_pack_seal(v).is_err());
                    for (sql, rev_ver) in [
                        ("UPDATE _norn_meta SET key='lost' WHERE key='binding:packSealPolicy'", 3),
                        ("UPDATE _norn_meta SET key='binding:packSealPolicy' WHERE key='lost'; UPDATE _norn_definition_active SET version=1", 1),
                        ("UPDATE _norn_definition_active SET version=3; UPDATE _norn_definition_version SET installed_at=42 WHERE version=1", 3),
                    ] { raw.definition_writes(|| raw.execute_batch(sql))?; assert!(tamper_fails(&host, rev_ver)); }
                    raw.definition_writes(|| raw.execute_batch("UPDATE _norn_definition_version SET installed_at=1 WHERE version=1"))?;
                    let forged_override = seal_with(7)?.review(&scope, &cell_id, Some(&active), &changed, Some(&("approved B".to_owned(), root.sign(&seal_with(7)?.review_bytes(&scope, &cell_id, &active, &changed, "approved B").map_err(|e| e.message)?)))).map_err(|e| e.message)?.ok_or("missing forged override")?;
                    let mut forged = host.cell().map_err(|e| e.message)?.owner().export_record(v2_commit)?.ok_or("missing v2 export")?;
                    forged.definition_install.as_mut().and_then(|i| i.diff.as_object_mut()).ok_or("missing diff")?.insert("packSealOverride".into(), forged_override);
                    let (f_hash, f_json, v2_seq) = (forged.hash()?, serde_json::to_string(&forged)?, i64::try_from(v2_commit)?);
                    raw.definition_writes(|| raw.execute(r#"UPDATE "_norn_export_journal" SET "hash"=?1,"record"=?2 WHERE "commit_seq"=?3"#, &[SqlValue::Text(f_hash), SqlValue::Text(f_json), SqlValue::Integer(v2_seq)]))?;
                    assert!(tamper_fails(&host, 3));
                    raw.definition_writes(|| raw.execute_batch("UPDATE _norn_definition_active SET version=1; DELETE FROM _norn_definition_version WHERE version>1"))?;
                    let signed = host.with_pack_seal(saved_prior);
                    assert!(tamper_fails(&signed, 1) && signed.check_pack_seal(&active, &changed).is_err());
                    assert!(signed.install_definitions(model(&changed)?, def_input(changed, "v2b", 4), Some(1)).is_err() && signed.install_definitions(model(&original)?, def_input(original, "v2c", 4), Some(1)).is_err());
                    Ok(())
                };
            check().expect("boundary law");
        }
        #[test]
        fn view_index_and_disclosure_catalog_cache_and_invalidate(generated in "law_[a-z]{4,10}") {
            let check = || -> Result<(), Box<dyn std::error::Error>> {
                    let (dir, scope) = (tempfile::tempdir()?, CellScope { org_id: generated.as_str().into(), environment_id: "dev".into() });
                    let (path, v1_set) = (dir.path().join("cache.sqlite"), item_set(&["cache.Item"]));
                    let seal = PackSeal::new(ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes(), &v1_set, &BTreeSet::from(["cache.Item.entity".to_owned()])).map_err(|e| e.message)?;
                    let host = open_host(&path, &scope, &v1_set, "r-v1", Some(&seal))?.with_pack_seal(seal);
                    let mut prev = host.view_index().map_err(|e| e.message)?.ok_or("missing v1")?;
                    let list_once = || -> Result<usize, DisclosureError> {
                        let cell = host.cell().map_err(|_err| DisclosureError::Unavailable)?;
                        let auth = cell.owner().issue_caller_authority(AuthorityGrants { principal: "reader".into(), clearance: ClassificationLabel::default(), roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([scope.key()]))]), declassifications: BTreeSet::new() });
                        Ok(cell.store().read(&auth).list("cache.Item", None, 10)?.len())
                    };
                    assert_eq!(list_once()?, 0);
                    let v1_key = [1_u8; 32];
                    host.cache_view_rows(v1_key, &[serde_json::Map::new()]).map_err(|e| e.message)?;
                    let cached = || host.cached_view_rows(&v1_key).map_err(|e| e.message)?.ok_or_else(|| "missing cached view rows".to_owned());
                    assert!(Arc::ptr_eq(&cached()?, &cached()?), "view result cache hit");
                    host.cache_view_rows([2_u8; 32], &vec![serde_json::Map::new(); super::MAX_CACHED_VIEW_ROWS.saturating_add(1)]).map_err(|e| e.message)?;
                    assert!(host.cached_view_rows(&[2_u8; 32]).map_err(|e| e.message)?.is_none(), "oversize view skipped");
                    for i in 0_u8..=u8::try_from(super::MAX_CACHED_VIEW_RESULTS)? { host.cache_view_rows([i.saturating_add(10); 32], &[]).map_err(|e| e.message)?; }
                    assert!(host.cached_view_rows(&v1_key).map_err(|e| e.message)?.is_none(), "fifo eviction");
                    host.cache_view_rows(v1_key, &[serde_json::Map::new()]).map_err(|e| e.message)?;
                    for (step, expect_hit, expect_err) in [("repeat", true, false), ("install_v2", false, false), ("external_tamper", false, true)] {
                        if step == "install_v2" {
                            let v2_set = item_set(&["cache.Item", "cache.Extra"]);
                            host.install_definitions(reopen_model(&v2_set, Serving::ACTIONS).map_err(|e| e.message)?, def_input(v2_set, "r-v2", 2), Some(1)).map_err(|e| e.message)?;
                            assert!(host.cached_view_rows(&v1_key).map_err(|e| e.message)?.is_none(), "install clears view results");
                            host.cell().map_err(|e| e.message)?.owner().shrink_memory();
                        } else if step == "external_tamper" {
                            let raw = NativeEngine::open(&path, StoreOptions::default())?;
                            raw.definition_writes(|| raw.execute("UPDATE \"_norn_definition_version\" SET \"canonical_set\" = 'bad' WHERE \"version\" = 2", &[]))?;
                        }
                        let (view_res, disc_res) = (host.view_index(), list_once());
                        assert_eq!((view_res.is_err(), disc_res.is_err()), (expect_err, expect_err), "{step}");
                        if let Ok(Some(cur)) = view_res { assert_eq!(Arc::ptr_eq(&prev, &cur), expect_hit, "{step} ptr_eq"); prev = cur; }
                    }
                    Ok(())
                };
            check().expect("boundary law");
        }
    }
}
