use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use futures::StreamExt as _;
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

const CURSOR_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_federation_sweep (identity TEXT PRIMARY KEY, after_seq INTEGER NOT NULL CHECK (after_seq >= 0), through_seq INTEGER NOT NULL CHECK (through_seq >= after_seq))";

fn cursor_value(value: Option<&ColumnValue>) -> Option<i64> {
    match value {
        Some(ColumnValue::Integer(value)) => Some(*value),
        Some(
            ColumnValue::Null | ColumnValue::Float(_) | ColumnValue::Text(_) | ColumnValue::Blob(_),
        )
        | None => None,
    }
}

async fn load_cursor<A: rivetkit::Actor>(
    ctx: &Ctx<A>,
    identity: &str,
) -> Result<(u64, Option<u64>)> {
    ctx.sql().exec(CURSOR_SCHEMA).await?;
    let rows = ctx
        .sql()
        .query(
            "SELECT after_seq, through_seq FROM _norn_host_federation_sweep WHERE identity = ?1",
            Some(vec![BindParam::Text(identity.to_owned())]),
        )
        .await?;
    let Some(row) = rows.rows.first() else {
        return Ok((0, None));
    };
    let sequence = |value| -> Result<u64> {
        u64::try_from(cursor_value(value).context("invalid federation sweep")?)
            .context("negative federation sequence")
    };
    let after = sequence(row.first())?;
    let through = sequence(row.get(1))?;
    Ok((after, (after != 0).then_some(through)))
}

async fn save_cursor<A: rivetkit::Actor>(
    ctx: &Ctx<A>,
    identity: &str,
    after: u64,
    through: Option<u64>,
) -> Result<()> {
    let (after, bound) = through.map_or((0, 0), |bound| (after, bound));
    let bound =
        i64::try_from(bound).context("the federation frontier exceeds host cursor range")?;
    let after =
        i64::try_from(after).context("the federation sequence exceeds host cursor range")?;
    ctx.sql()
        .run(
            "INSERT INTO _norn_host_federation_sweep (identity, after_seq, through_seq) VALUES (?1, ?2, ?3) ON CONFLICT (identity) DO UPDATE SET after_seq = excluded.after_seq, through_seq = excluded.through_seq",
            Some(vec![
                BindParam::Text(identity.to_owned()),
                BindParam::Integer(after), BindParam::Integer(bound),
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

/// Eight ordered concurrent sends per group leave half the recovery period
/// for local storage and scheduling on a full page of stalled peers.
const IN_FLIGHT: u16 = 8;

fn reply_limit() -> std::time::Duration {
    let groups = norn_cell_do::federation::PAGE_SIZE.div_ceil(u32::from(IN_FLIGHT));
    let millis = (super::RECOVERY_MS / 2)
        .checked_div(u64::from(groups))
        .unwrap_or_default();
    std::time::Duration::from_millis(millis)
}

async fn bounded_reply<T>(reply: impl Future<Output = Option<T>>) -> Option<T> {
    tokio::time::timeout(reply_limit(), reply)
        .await
        .ok()
        .flatten()
}

#[tokio::test(start_paused = true)]
async fn stalled_delivery_leaves_time_for_recovery() {
    let assert_oracle = async |delay| {
        let mut clock = tokio::time::interval(delay);
        clock.tick().await;
        let reply = async {
            clock.tick().await;
            Some(delay)
        };
        let observed = bounded_reply(reply).await;
        assert_eq!(observed, (delay < reply_limit()).then_some(delay));
    };
    for ms in (1..super::RECOVERY_MS).step_by(101) {
        assert_oracle(std::time::Duration::from_millis(ms)).await;
    }
    let stalled = std::future::pending::<Option<()>>();
    assert_eq!(bounded_reply(stalled).await, None);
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
        let (cursor, through) = load_cursor(ctx, &identity).await?;
        let (requests, resume) = self
            .cell
            .call(move |slot| {
                slot.core
                    .as_mut()
                    .map(|core| core.prepare_federation_dispatch(cursor, through))
            })
            .await?
            .context("the cell closed")?
            .map_err(|error| anyhow!(error))?;
        let mut sweep = Sweep {
            attempted: u32::try_from(requests.len()).unwrap_or(u32::MAX),
            ..Sweep::default()
        };
        let mut after = cursor;
        let mut replies = futures::stream::iter(requests)
            .map(|request| async move {
                let response = bounded_reply(client.post(
                    request.recipient().clone(),
                    norn_cell_do::federation::DELIVER_PATH,
                    request.body().to_owned(),
                ))
                .await;
                (request, response)
            })
            .buffered(usize::from(IN_FLIGHT));
        while let Some((request, response)) = replies.next().await {
            after = request.sequence();
            sweep.after = Some(after);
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
        save_cursor(ctx, &identity, after, resume).await?;
        Ok((sweep, resume.is_some() || cursor != 0))
    }
}
