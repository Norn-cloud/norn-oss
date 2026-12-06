//! Stored OAuth refresh states and retry scheduling.

use oauth2::RequestTokenError;
use oauth2::basic::BasicErrorResponseType;
use serde::{Deserialize, Serialize};

use super::{ConnError, EgressError};

/// A connection's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Credentials are stored and usable.
    Connected,
    /// A failed refresh may be attempted again after its backoff.
    RetryAt {
        /// Earliest retry time in Unix milliseconds.
        at_ms: u64,
        /// Consecutive failures used to calculate the next delay.
        attempts: u32,
    },
    /// The refresh credential is absent or invalid; a person must reconnect.
    ReconnectNeeded,
}

impl State {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Connected | Self::RetryAt { .. } => "connected",
            Self::ReconnectNeeded => "reconnect_needed",
        }
    }

    pub(super) fn from_storage(stored: &str) -> Option<Self> {
        match stored {
            "connected" => Some(Self::Connected),
            "reconnect_needed" => Some(Self::ReconnectNeeded),
            retry => {
                let (at_ms, attempts) = retry.strip_prefix("retry_at:")?.split_once(':')?;
                Some(Self::RetryAt {
                    at_ms: at_ms.parse().ok()?,
                    attempts: attempts.parse().ok()?,
                })
            }
        }
    }

    pub(super) fn storage(self) -> String {
        match self {
            Self::Connected | Self::ReconnectNeeded => self.as_str().to_owned(),
            Self::RetryAt { at_ms, attempts } => format!("retry_at:{at_ms}:{attempts}"),
        }
    }

    pub(super) fn after_failure(self, now_ms: u64) -> Self {
        let attempts = match self {
            Self::Connected | Self::ReconnectNeeded => 1,
            Self::RetryAt { attempts, .. } => attempts.saturating_add(1).min(7),
        };
        let delay = (1_000_u64 << attempts.saturating_sub(1)).min(60_000);
        Self::RetryAt {
            at_ms: now_ms.saturating_add(delay),
            attempts,
        }
    }
}

/// RFC 6749 section 5.2's error codes; anything else is `provider_error`
/// (CONN-ERROR-1).
const fn oauth_code(kind: &BasicErrorResponseType) -> &'static str {
    match kind {
        BasicErrorResponseType::InvalidClient => "invalid_client",
        BasicErrorResponseType::InvalidGrant => "invalid_grant",
        BasicErrorResponseType::InvalidRequest => "invalid_request",
        BasicErrorResponseType::InvalidScope => "invalid_scope",
        BasicErrorResponseType::UnauthorizedClient => "unauthorized_client",
        BasicErrorResponseType::UnsupportedGrantType => "unsupported_grant_type",
        BasicErrorResponseType::Extension(_) => "provider_error",
    }
}

pub(super) fn oauth_error(
    error: RequestTokenError<EgressError, oauth2::basic::BasicErrorResponse>,
) -> ConnError {
    match error {
        RequestTokenError::ServerResponse(response) => {
            ConnError::Provider(oauth_code(response.error()))
        }
        RequestTokenError::Request(egress) => ConnError::Egress(egress),
        RequestTokenError::Parse(_, _) => ConnError::Provider("unreadable_token_response"),
        RequestTokenError::Other(_) => ConnError::Provider("token_request_failed"),
    }
}

/// An egress failure's fixed code (CONN-ERROR-1).
pub(super) const fn egress_code(error: &EgressError) -> &'static str {
    match error {
        EgressError::Forbidden(_) => "egress_forbidden",
        EgressError::Unresolved(_) => "egress_unresolved",
        EgressError::Redirect(_) => "egress_redirect",
        EgressError::Deadline => "egress_deadline",
        EgressError::Transport(_) | EgressError::Config(_) => "egress_failed",
    }
}

/// A failure's fixed code for status and audit (CONN-ERROR-1).
#[must_use]
pub const fn failure_code(error: &ConnError) -> &'static str {
    match error {
        ConnError::Provider(code) => code,
        ConnError::Egress(error) => egress_code(error),
        ConnError::ReconnectNeeded => "reconnect_needed",
        ConnError::Invalid(_)
        | ConnError::NotFound
        | ConnError::Unsupported(_)
        | ConnError::Conflict
        | ConnError::BadState
        | ConnError::Unavailable(_)
        | ConnError::Vault(_) => "failed",
    }
}
