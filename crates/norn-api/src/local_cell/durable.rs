//! Durable self-hosted lifecycle of a file-backed [`LocalCell`]: a WAL-mode
//! open, governed definition staging, online backups and the shutdown
//! checkpoint.

use std::path::Path;

use norn_cell::engine::NativeEngine;
use norn_cell::{JournalMode, StoreOptions};

use super::policy::with_actor;
use super::{LocalActor, LocalCell, LocalCellPacks, echo_payload};
use crate::definition_staging::{StageRoute, dispatch, parse_stage_route};
use crate::refusal::Refusal;
use crate::scope::{CellScope, ScopeQuery};

/// The definitions version a fresh cell's boot provisioning installs.
const PROVISIONED_DEFINITIONS_VERSION: u64 = 1;

impl LocalCell {
    /// Boot or reopen a file-backed local cell at `db_path` in `SQLite` WAL
    /// mode with `synchronous = FULL`, so a committed write survives a crash.
    ///
    /// # Errors
    /// As [`LocalCell::open_file`].
    pub fn open_wal_file(
        db_path: &Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        Self::open_wal_with_policy(db_path, scope, clock_ms, packs, None)
    }

    /// Enforce an operator seal before provisioning and on every subsequent install.
    /// The initial base must contain the protected release. Supply the policy on
    /// every writer and reopen. A prior authorized deviation survives restart.
    ///
    /// # Errors
    /// As [`Self::open_wal_file`], including refusal of a mismatched base.
    pub fn open_sealed_wal_file(
        db_path: &Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        policy: crate::host::PackSeal,
    ) -> Result<Self, Refusal> {
        Self::open_wal_with_policy(db_path, scope, clock_ms, packs, Some(policy))
    }

    /// Prepare operator review bytes for an independently admitted canonical
    /// set. No signing key is needed and the cell remains unchanged.
    /// # Errors
    /// See [`crate::host::DevHost::pack_seal_review_bytes`].
    pub fn pack_seal_review_bytes(
        &self,
        expected_version: u64,
        proposed: &str,
        reason: &str,
    ) -> Result<Vec<u8>, Refusal> {
        self.host
            .pack_seal_review_bytes(expected_version, proposed, reason)
    }

    /// Protected IDs diverging from the configured baseline, or no seal.
    /// # Errors
    /// Missing or unreadable installed definitions.
    pub fn pack_seal_deviations(&self) -> Result<Option<Vec<String>>, Refusal> {
        self.host.pack_seal_deviations()
    }

    /// Audit one retained definition revision using the mounted seal. Returns
    /// the signed rationale only when this transition changed protected content.
    /// # Errors
    /// Missing policy, unavailable history or an invalid override receipt.
    pub fn audit_pack_seal(&self, version: u64) -> Result<Option<String>, Refusal> {
        self.host.audit_pack_seal(version)
    }

    fn open_wal_with_policy(
        db_path: &Path,
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
        policy: Option<crate::host::PackSeal>,
    ) -> Result<Self, Refusal> {
        let options = StoreOptions {
            journal_mode: JournalMode::Wal,
            ..StoreOptions::default()
        };
        let engine = NativeEngine::open(db_path, options).map_err(Refusal::host)?;
        Self::open_engine(engine, scope, clock_ms, packs, echo_payload, false, policy)
    }

    /// Serve one `/v1/definitions:stage*` request through the shared governed
    /// staging service, refreshing the authorization snapshot after an install
    /// under the same exclusive definitions epoch.
    ///
    /// # Errors
    /// Unknown route, method, scope, authorization, staging cap, digest,
    /// checker or live-law refusal.
    pub fn stage_definitions(
        &self,
        (method, path): (&str, &str),
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<String, Refusal> {
        let route = parse_stage_route(path).ok_or_else(|| {
            Refusal::new(
                http::StatusCode::NOT_FOUND,
                "route.not_found",
                "unknown route",
                "expected a /v1/definitions:stage route",
            )
        })?;
        let installs = matches!(route, StageRoute::Install(_));
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        let now_ms = self.clock_ms();
        let staged = with_actor(actor, || {
            dispatch(
                Some(&self.host),
                None,
                &self.kinds,
                actor_id,
                route,
                (method, scope, body, now_ms),
            )
        })?;
        if installs {
            self.refresh_policies()?;
        }
        Ok(staged)
    }

    /// The active definitions version once anything beyond boot provisioning
    /// is installed: provisioning writes version 1 (the
    /// `--base` layer, possibly empty), and every app pack, apply or
    /// staged install after it moves past that version.
    ///
    /// # Errors
    /// Store or synchronization failure.
    pub fn installed_app_definitions_version(&self) -> Result<Option<u64>, Refusal> {
        Ok(self
            .active_definitions_version()?
            .filter(|version| *version > PROVISIONED_DEFINITIONS_VERSION))
    }

    /// Fold the write-ahead log into `cell.db` and truncate it, for a clean
    /// shutdown after the last request has drained.
    ///
    /// # Errors
    /// An open transaction, a blocking reader, or a `SQLite` failure.
    pub fn checkpoint_wal(&self) -> Result<(), Refusal> {
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        let cell = self.host.cell()?;
        cell.owner().checkpoint_wal().map_err(Refusal::host)
    }

    /// Copy the committed state of the cell file at `src` to a standalone
    /// `SQLite` file at `dest` with the online backup API, while a server may
    /// keep writing `src`.
    ///
    /// # Errors
    /// `src` cannot be opened read-only, or the backup copy fails.
    pub fn backup_file(src: &Path, dest: &Path) -> Result<(), Refusal> {
        let engine = NativeEngine::open_read_only(src).map_err(Refusal::host)?;
        engine.backup_to_file(dest).map_err(Refusal::host)
    }
}
