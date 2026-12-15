//! Thin Rivet gateway bridge adapter over [`norn_host::session::bridge`].

use anyhow::Result;
pub use norn_host::session::bridge::{
    CellActionOutcome, ControlDisposition, DEFAULT_CHECKPOINT_ACTION,
    DEFAULT_CONNECTOR_RECEIVE_ACTION, SESSION_CONTROL_PATH, SESSION_CONTROL_SIG_HEADER,
    SESSION_STATUS_PATH, SessionControlCommand, SessionControlReply,
};
use rivetkit::client::Client;
use serde_json::Value;

use crate::runtime_adapter::RivetDispatcher;

use super::capability::SessionSigner;
use super::frame::SessionAddress;

/// Dispatch an idempotent semantic checkpoint or connector event action to the owning `CellActor`.
///
/// # Errors
/// Returns a transport error if the Rivet gateway call to `CellActor` fails.
pub async fn dispatch_cell_action(
    client: &Client,
    address: &SessionAddress,
    action_id: &str,
    idempotency_key: &str,
    authorization: Option<&str>,
    input: Value,
) -> Result<CellActionOutcome> {
    let dispatcher = RivetDispatcher::new(client.clone());
    norn_host::session::bridge::dispatch_cell_action(
        &dispatcher,
        address,
        action_id,
        idempotency_key,
        authorization,
        input,
    )
    .await
}

/// Send a signed, idempotent outbound control command from `CellActor` to `SessionActor`.
///
/// # Errors
/// Returns a transport or decoding error when `SessionActor` cannot be reached.
pub async fn dispatch_control_to_session(
    client: &Client,
    signer: &SessionSigner,
    address: &SessionAddress,
    command: &SessionControlCommand,
    now_ms: u64,
) -> Result<SessionControlReply> {
    let dispatcher = RivetDispatcher::new(client.clone());
    norn_host::session::bridge::dispatch_control_to_session(
        &dispatcher,
        signer,
        address,
        command,
        now_ms,
    )
    .await
}
