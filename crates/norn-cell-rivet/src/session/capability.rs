//! Rivet config helper over [`norn_host::session::capability`].

pub use norn_host::session::capability::{
    CAPABILITY_PREFIX, CapabilityDenied, DEFAULT_CAPABILITY_LIFETIME_MS,
    MAX_CAPABILITY_LIFETIME_MS, MAX_MARKING_CLEARANCE, MIN_SESSION_KEY_BYTES, SessionCapability,
    SessionMode, SessionSigner,
};

use crate::config::{HostConfig, HostProfile};

/// Resolve a [`SessionSigner`] from [`HostConfig`], failing closed in production
/// when `NORN_SESSION_KEY` (and fallback `NORN_LINEAGE_KEY`) are absent.
///
/// # Errors
/// Returns [`CapabilityDenied::KeyUnavailable`] when no valid key is configured.
pub fn signer_from_config(config: &HostConfig) -> Result<SessionSigner, CapabilityDenied> {
    SessionSigner::from_secrets(
        config.storage_secrets.session_key.as_deref(),
        config.storage_secrets.lineage_key.as_deref(),
        config.profile == HostProfile::Standard,
    )
}
