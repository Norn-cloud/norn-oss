use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use norn_cell_do::federation::{CellId, DispatchResponse, Sweep};
use rivetkit::{BindParam, ColumnValue, Ctx};

use super::CellActor;

/// Trusted host integration for opt-in cell federation.
///
/// Implementations load placement, keys, peer routing and lease assumptions
/// from host-controlled configuration. They never accept topology or peer
/// credentials from a cell request. Mounting runs on the serialized cell
/// thread before the cell begins serving.
pub trait FederationHost: FederationPeerClient {
    /// Mount the reviewed actor state for this scope when configured.
    ///
    /// The provider must verify the installed and proposed placement, bind the
    /// store to the owner identity, and supply a separately retained recovery
    /// checkpoint when restoring. Exclusive writer fencing remains the host's
    /// responsibility. The provider must open its dedicated store from its
    /// own configured storage source; it must not reuse the tenant actor's SQL
    /// database.
    /// # Errors
    /// Return an error to abort startup if the reviewed configuration, dedicated
    /// store, exclusive lease or recovery checkpoint cannot be established.
    fn mount(
        &self,
        scope: &norn_api::scope::CellScope,
        core: &mut crate::core::CellCore,
    ) -> std::result::Result<(), String>;
}

const CURSOR_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_federation_cursor (identity TEXT PRIMARY KEY, after_seq INTEGER NOT NULL CHECK (after_seq >= 0))";

fn cursor_value(value: Option<&ColumnValue>) -> Option<i64> {
    match value {
        Some(ColumnValue::Integer(value)) => Some(*value),
        Some(
            ColumnValue::Null | ColumnValue::Float(_) | ColumnValue::Text(_) | ColumnValue::Blob(_),
        )
        | None => None,
    }
}

async fn load_cursor<A: rivetkit::Actor>(ctx: &Ctx<A>, identity: &str) -> Result<u64> {
    ctx.sql().exec(CURSOR_SCHEMA).await?;
    let rows = ctx
        .sql()
        .query(
            "SELECT after_seq FROM _norn_host_federation_cursor WHERE identity = ?1",
            Some(vec![BindParam::Text(identity.to_owned())]),
        )
        .await?;
    let Some(value) = cursor_value(rows.rows.first().and_then(|row| row.first())) else {
        return Ok(0);
    };
    u64::try_from(value).context("the persisted federation cursor is negative")
}

async fn save_cursor<A: rivetkit::Actor>(ctx: &Ctx<A>, identity: &str, after: u64) -> Result<()> {
    let after =
        i64::try_from(after).context("the federation sequence exceeds host cursor range")?;
    ctx.sql()
        .run(
            "INSERT INTO _norn_host_federation_cursor (identity, after_seq) VALUES (?1, ?2) ON CONFLICT (identity) DO UPDATE SET after_seq = excluded.after_seq",
            Some(vec![
                BindParam::Text(identity.to_owned()),
                BindParam::Integer(after),
            ]),
        )
        .await?;
    Ok(())
}

/// Host-owned mapping from logical cell identities to its trusted internal
/// transport. The host chooses the destination and enforces a finite timeout.
/// A lost or failed reply must resolve to `None`, leaving the durable outbox
/// row available for the next alarm.
pub trait FederationPeerClient: Send + Sync {
    /// Send one signed request to the configured peer for `recipient`.
    fn post<'a>(
        &'a self,
        recipient: CellId,
        path: &'static str,
        body: String,
    ) -> Pin<Box<dyn Future<Output = Option<DispatchResponse>> + Send + 'a>>;
}

impl CellActor {
    /// The alarm's trigger fired at `now` (Unix ms): the `WakeNow` handler.
    /// A refused cell's actor does not start, so this is not reached for
    /// one; checked again, the wake writes nothing for a cell restamped
    /// while its actor runs.
    pub(crate) async fn wake(self: &Arc<Self>, ctx: &Ctx<Self>, now: i64) -> Result<()> {
        if !self.storage_admitted().await? {
            return Ok(());
        }
        let actor = Arc::clone(self);
        let woken = ctx.clone();
        let client = self.config.federation_host.clone();
        self.alarm
            .fire(ctx, now, move |_delivery| async move {
                actor
                    .alarm_run(
                        &woken,
                        client
                            .as_deref()
                            .map(|host| -> &dyn FederationPeerClient { host }),
                    )
                    .await
            })
            .await
    }

    /// Run the durable alarm with a host-provided internal peer transport.
    /// The client must resolve logical cell IDs from trusted host configuration
    /// and return `None` for failures or lost replies. No transport is installed
    /// by default, so existing actors retain their current behavior. A
    /// durable per-mount cursor advances across bounded pages even when every
    /// peer on a page fails, then wraps to zero so failures are retried.
    ///
    /// # Errors
    /// Returns storage, actor, or delivery errors so the alarm can retry.
    pub async fn wake_with_federation_client(
        self: &Arc<Self>,
        ctx: &Ctx<Self>,
        now: i64,
        client: &dyn FederationPeerClient,
    ) -> Result<()> {
        if !self.storage_admitted().await? {
            return Ok(());
        }
        let actor = Arc::clone(self);
        let woken = ctx.clone();
        self.alarm
            .fire(ctx, now, |_delivery| async move {
                actor.alarm_run(&woken, Some(client)).await
            })
            .await
    }

    pub(super) async fn dispatch_federation_page(
        &self,
        ctx: &Ctx<Self>,
        now: u64,
        client: &dyn FederationPeerClient,
    ) -> Result<(Sweep, bool)> {
        let identity = self
            .cell
            .call(|slot| {
                slot.core
                    .as_ref()
                    .map(crate::core::CellCore::federation_dispatch_identity)
            })
            .await?
            .context("the cell closed")?
            .map_err(|error| anyhow!(error))?;
        let Some(identity) = identity else {
            return Ok((Sweep::default(), false));
        };
        let cursor = load_cursor(ctx, &identity).await?;
        let requests = self
            .cell
            .call(move |slot| {
                slot.core
                    .as_mut()
                    .map(|core| core.prepare_federation_dispatch(now, cursor))
            })
            .await?
            .context("the cell closed")?
            .map_err(|error| anyhow!(error))?;
        let page_size = usize::try_from(norn_cell_do::federation::PAGE_SIZE)
            .context("the federation page size does not fit usize")?;
        let full_page = requests.len() == page_size;
        let mut sweep = Sweep {
            attempted: u32::try_from(requests.len()).unwrap_or(u32::MAX),
            ..Sweep::default()
        };
        let mut after = cursor;
        for request in requests {
            after = request.sequence();
            sweep.after = Some(after);
            let response = client
                .post(
                    request.recipient().clone(),
                    norn_cell_do::federation::DELIVER_PATH,
                    request.body().to_owned(),
                )
                .await;
            let acknowledged = self
                .cell
                .call(move |slot| {
                    slot.core
                        .as_mut()
                        .map(|core| core.acknowledge_federation_dispatch(now, &request, response))
                })
                .await?
                .context("the cell closed")?
                .map_err(|error| anyhow!(error))?;
            if acknowledged {
                sweep.acknowledged = sweep.acknowledged.saturating_add(1);
            }
        }
        let has_more = if full_page {
            let remaining = self
                .cell
                .call(move |slot| {
                    slot.core
                        .as_mut()
                        .map(|core| core.prepare_federation_dispatch(now, after))
                })
                .await?
                .context("the cell closed")?
                .map_err(|error| anyhow!(error))?;
            !remaining.is_empty()
        } else {
            false
        };
        let unfinished_sweep = cursor != 0;
        save_cursor(ctx, &identity, if has_more { after } else { 0 }).await?;
        Ok((sweep, has_more || unfinished_sweep))
    }
}
