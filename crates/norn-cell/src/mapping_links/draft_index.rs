//! The draft's membership index while a mapping commit is prepared.
use super::MappingCommit;
use norn_kernel::{CommitModel, FactExpectation, FactKey};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ClaimOrigin {
    Retained,
    Fresh,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DisputeState {
    Clear,
    Disputed,
}

impl DisputeState {
    pub(super) const fn from_disputed(disputed: bool) -> Self {
        if disputed {
            Self::Disputed
        } else {
            Self::Clear
        }
    }
}

#[derive(Default)]
pub(super) struct DraftIndex {
    pub(super) writes: HashSet<FactKey>,
    pub(super) canonical_writes: HashSet<FactKey>,
    pub(super) read_keys: HashSet<FactKey>,
    pub(super) reads: HashSet<FactExpectation>,
}

impl DraftIndex {
    pub(super) fn extend(&mut self, model: CommitModel<'_, '_>, part: &MappingCommit) {
        for write in &part.writes {
            self.writes.insert(write.key.clone());
            self.canonical_writes.insert(model.canonical(&write.key));
        }
        for read in &part.reads {
            self.read_keys.insert(read.key.clone());
            self.reads.insert(read.clone());
        }
    }

    pub(super) fn add_read(&mut self, commit: &mut MappingCommit, read: FactExpectation) {
        if self.reads.insert(read.clone()) {
            self.read_keys.insert(read.key.clone());
            commit.reads.push(read);
        }
    }
}
