//! Stored OAuth refresh states and retry scheduling.

use serde::{Deserialize, Serialize};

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
                Some(Self::RetryAt { at_ms: at_ms.parse().ok()?, attempts: attempts.parse().ok()? })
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
        Self::RetryAt { at_ms: now_ms.saturating_add(delay), attempts }
    }
}

