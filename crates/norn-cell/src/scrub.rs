use crate::error::CellError;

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
