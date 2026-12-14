//! Bounded deterministic exploration over an isolated scenario cell.

mod candidates;
mod diff;
mod frontier;
mod search;
mod session;

use std::collections::VecDeque;

use crate::refusal::Refusal;

pub(crate) use diff::{ObjectRow, Snapshot};
pub use session::{ExploreRunner, ExploreSession, ExportMode, StepOutcome, WorldId};

pub const MAX_SESSIONS: usize = 8;
pub const MAX_WORLDS_PER_SESSION: usize = 256;

/// Owns the exploration sessions for a single MCP connection.
#[derive(Default)]
pub struct ExploreManager {
    next_id: u64,
    sessions: VecDeque<(u64, ExploreSession)>,
}

impl ExploreManager {
    pub fn open(&mut self, session: ExploreSession) -> Result<u64, Refusal> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| Refusal::invalid("exploration session IDs exhausted"))?;
        if self.sessions.len() == MAX_SESSIONS {
            let _evicted = self.sessions.pop_front();
        }
        self.sessions.push_back((self.next_id, session));
        Ok(self.next_id)
    }

    pub fn session(&mut self, id: u64) -> Result<&mut ExploreSession, Refusal> {
        let missing = || Refusal::invalid("unknown or evicted exploration session");
        let index = self
            .sessions
            .iter()
            .position(|(key, _)| *key == id)
            .ok_or_else(missing)?;
        let entry = self.sessions.remove(index).ok_or_else(missing)?;
        self.sessions.push_back(entry);
        self.sessions
            .back_mut()
            .map(|(_, session)| session)
            .ok_or_else(missing)
    }
}

pub(crate) fn invariant_holds(
    snapshot: &Snapshot,
    program: &norn_ir::v2::core::CoreProgram,
    object_type: Option<&str>,
) -> Result<bool, Refusal> {
    let candidate = norn_kernel::governing_laws::CandidatePredicate::admit(program)
        .map_err(Refusal::invalid)?;
    search::violating_row(snapshot, &candidate, object_type).map(|witness| witness.is_none())
}

fn wire(value: &(impl serde::Serialize + ?Sized)) -> Result<norn_ir::RuntimeValue, Refusal> {
    norn_ir::runtime::encode(value).map_err(Refusal::host)
}
