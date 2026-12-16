#![doc = " Minimal scrub status type and no-op handle gate retained for host/due-retry compatibility."]

use crate::error::CellError;

#[doc = " Handle-level status of history verification."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrubStatus {
    Idle,
    Verifying {
        phase: &'static str,
        verified: u64,
        target: u64,
        history_ready: bool,
    },
    Fenced {
        finding: String,
    },
}

#[derive(Debug, Default)]
pub(crate) struct Scrub;

impl Scrub {
    #[allow(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "called by SHA-256 pinned due_retry.rs"
    )]
    pub(crate) const fn refuse_fenced(&self) -> Result<(), CellError> {
        Ok(())
    }

    #[allow(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "called by SHA-256 pinned due_retry.rs"
    )]
    pub(crate) const fn refuse_fork(&self) -> Result<(), CellError> {
        Ok(())
    }
}
