use anyhow::{Result, anyhow};
use norn_cell::engine::{SqlEngine, SqlValue};
use serde::{Deserialize, Serialize};

use super::{RecordedCall, RemoteScenario};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
/// Durable lifecycle of a scenario child.
pub enum ScenarioChild {
    /// The keyed create was admitted, before the child ID was known.
    Creating {
        /// Earliest time to reconcile ambiguous creation.
        recover_at: u64,
    },
    /// The child adopted its pin and is available.
    Open {
        /// The child actor ID.
        handle: String,
    },
    /// The durable tombstone, retained until the child is destroyed.
    Deleting {
        /// The child actor ID.
        handle: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
/// One durable scenario registry entry.
pub struct ScenarioEntry {
    /// Ownership, visibility, base and call log.
    pub scenario: RemoteScenario,
    /// Child lifecycle and identity.
    pub child: ScenarioChild,
}

/// Durable storage for managed scenario children. The host excludes this
/// table from Cell state and uses it only on the parent actor.
pub struct ScenarioJournal<E>(E);

impl<E: SqlEngine> ScenarioJournal<E> {
    /// Bind the journal to the parent's database.
    #[must_use]
    pub const fn new(engine: E) -> Self {
        Self(engine)
    }

    /// Initialize the journal on an opened database.
    ///
    /// # Errors
    /// The journal cannot be created.
    pub fn init(&self) -> Result<()> {
        self.0.execute_batch(
            "CREATE TABLE IF NOT EXISTS _norn_host_scenario (
                id TEXT PRIMARY KEY NOT NULL,
                entry TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS _norn_host_scenario_call (
                seq INTEGER PRIMARY KEY,
                scenario_id TEXT NOT NULL,
                entry TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS _norn_host_scenario_call_id
                ON _norn_host_scenario_call (scenario_id, seq)",
        )?;
        Ok(())
    }

    /// Insert the reservation before sending a create request.
    ///
    /// # Errors
    /// The key was already reserved or the journal cannot be written.
    pub fn insert(&self, entry: &ScenarioEntry) -> Result<()> {
        self.0.execute(
            "INSERT INTO _norn_host_scenario (id, entry) VALUES (?1, ?2)",
            &[
                entry.scenario.id.as_str().into(),
                serde_json::to_string(entry)?.into(),
            ],
        )?;
        Ok(())
    }

    /// Earliest time to retry pending remote work, at least `retry_at`.
    ///
    /// # Errors
    /// The journal cannot be read or contains malformed data.
    pub fn next_recovery(&self, retry_at: u64) -> Result<Option<u64>> {
        let rows = self.0.query(
            "SELECT MIN(CASE json_extract(entry,'$.child.state')
                WHEN 'creating' THEN json_extract(entry,'$.child.recover_at')
                WHEN 'deleting' THEN ?1 END) FROM _norn_host_scenario",
            &[i64::try_from(retry_at)?.into()],
        )?;
        match rows.first().map(Vec::as_slice) {
            Some([SqlValue::Integer(due)]) => Ok(Some(u64::try_from(*due)?.max(retry_at))),
            Some([SqlValue::Null]) => Ok(None),
            _ => Err(anyhow!("invalid scenario recovery deadline")),
        }
    }

    /// Restore the parent registry and replay its committed call logs.
    ///
    /// # Errors
    /// The journal cannot be read or contains malformed data.
    pub fn entries(&self) -> Result<Vec<ScenarioEntry>> {
        let mut entries: Vec<ScenarioEntry> =
            self.read_entries("SELECT entry FROM _norn_host_scenario ORDER BY id", &[])?;
        for entry in &mut entries {
            if matches!(entry.child, ScenarioChild::Open { .. }) {
                entry.scenario.calls = self.read_entries(
                    "SELECT entry FROM _norn_host_scenario_call WHERE scenario_id=?1 ORDER BY seq",
                    &[entry.scenario.id.as_str().into()],
                )?;
            }
        }
        Ok(entries)
    }

    /// The tombstones and ambiguous creates due for reconciliation.
    ///
    /// # Errors
    /// The journal cannot be read or contains malformed data.
    pub fn due(&self, now: u64) -> Result<Vec<ScenarioEntry>> {
        self.read_entries(
            "SELECT entry FROM _norn_host_scenario
             WHERE json_extract(entry,'$.child.state')='deleting'
                OR json_extract(entry,'$.child.recover_at')<=?1
             ORDER BY json_extract(entry,'$.child.state')='creating', id",
            &[i64::try_from(now)?.into()],
        )
    }

    fn read_entries<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
        params: &[SqlValue],
    ) -> Result<Vec<T>> {
        self.0
            .query(sql, params)?
            .into_iter()
            .map(|row| match row.as_slice() {
                [SqlValue::Text(entry)] => Ok(serde_json::from_str(entry)?),
                _ => Err(anyhow!("invalid scenario registry row")),
            })
            .collect()
    }

    /// Read one durable entry.
    ///
    /// # Errors
    /// The journal cannot be read or contains malformed data.
    pub fn get(&self, id: &str) -> Result<Option<ScenarioEntry>> {
        let rows = self.0.query(
            "SELECT entry FROM _norn_host_scenario WHERE id = ?1",
            &[id.into()],
        )?;
        match rows.as_slice() {
            [] => Ok(None),
            [row] => match row.as_slice() {
                [SqlValue::Text(entry)] => Ok(Some(serde_json::from_str(entry)?)),
                _ => Err(anyhow!("invalid scenario registry row")),
            },
            _ => Err(anyhow!("duplicate scenario registry row")),
        }
    }

    /// Replace the child phase only if the expected entry is still current.
    ///
    /// # Errors
    /// The entry changed or its new phase could not be stored.
    pub fn transition(&self, entry: &ScenarioEntry, child: ScenarioChild) -> Result<ScenarioEntry> {
        let next = ScenarioEntry {
            scenario: entry.scenario.clone(),
            child,
        };
        let rows = self.0.query(
            "UPDATE _norn_host_scenario SET entry = ?1 WHERE id = ?2 AND entry = ?3 RETURNING id",
            &[
                serde_json::to_string(&next)?.into(),
                entry.scenario.id.as_str().into(),
                serde_json::to_string(entry)?.into(),
            ],
        )?;
        if rows.len() != 1 {
            return Err(anyhow!("the scenario changed during its remote operation"));
        }
        Ok(next)
    }

    /// Remove an unchanged entry after it no longer has a remote resource.
    ///
    /// # Errors
    /// The entry changed or could not be removed.
    pub fn remove(&self, entry: &ScenarioEntry) -> Result<()> {
        self.0.transaction(|| {
            let id = entry.scenario.id.as_str();
            let removed = self.0.query(
                "DELETE FROM _norn_host_scenario WHERE id = ?1 AND entry = ?2 RETURNING id",
                &[id.into(), serde_json::to_string(entry)?.into()],
            )?;
            if removed.len() != 1 {
                return Err(anyhow!("the scenario changed during its remote operation"));
            }
            self.0.execute(
                "DELETE FROM _norn_host_scenario_call WHERE scenario_id=?1",
                &[id.into()],
            )?;
            Ok(())
        })
    }

    /// Append to the log for an open scenario.
    ///
    /// # Errors
    /// The scenario is missing or closed, or the call could not be stored.
    pub fn record_call(&self, id: &str, call: &RecordedCall) -> Result<()> {
        let rows = self.0.query(
            "INSERT INTO _norn_host_scenario_call (scenario_id, entry)
             SELECT id, ?2 FROM _norn_host_scenario WHERE id = ?1
                AND json_extract(entry,'$.child.state')='open'
             RETURNING seq",
            &[id.into(), serde_json::to_string(call)?.into()],
        )?;
        if rows.len() != 1 {
            return Err(anyhow!("the scenario changed during its remote operation"));
        }
        Ok(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
#[rustfmt::skip]
fn a_failed_delete_can_retry_after_reopening_the_journal() {
    use norn_testkit::hegel::generators as gs;
    crate::assert_hegel(6, |tc| {
        let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
        let check = || -> Result<()> {
            use crate::scenarios::ScenarioVisibility;
            use norn_cell::{LedgerHead, StoreOptions, engine::NativeEngine};
            let temp = tempfile::tempdir()?;
            let path = temp.path().join("scenario.db");
            let open = || NativeEngine::open(&path, StoreOptions::default()).map(ScenarioJournal::new);
            let id = generated.as_str();
            let handle = "remote-actor-01".to_owned();
            let deleting = ScenarioChild::Deleting { handle: handle.clone() };
            let entry = ScenarioEntry {
                scenario: RemoteScenario {
                    id: id.to_owned(),
                    name: "test scenario".to_owned(),
                    owner: "user:owner".to_owned(),
                    visibility: ScenarioVisibility::Private,
                    base: LedgerHead::genesis(),
                    created_at_ms: 0,
                    calls: Vec::new(),
                },
                child: ScenarioChild::Open { handle },
            };
            let mut fail_next = true;
            let mut delete = |entry: &ScenarioEntry| -> Result<()> {
                assert_eq!(entry.child, deleting);
                anyhow::ensure!(!std::mem::take(&mut fail_next), "injected RPC failure");
                Ok(())
            };
            {
                let journal = open()?;
                journal.init()?;
                journal.insert(&entry)?;
                assert!(delete(&journal.transition(&entry, deleting.clone())?).is_err());
                assert!(journal.remove(&entry).is_err());
            }
            let journal = open()?;
            let tombstone = journal.get(id)?.ok_or_else(|| anyhow!("missing tombstone"))?;
            delete(&tombstone)?;
            journal.remove(&tombstone)?;
            assert_eq!(journal.next_recovery(60_000)?, None);
            Ok(())
        };
        check().expect("boundary law");
    });
}
