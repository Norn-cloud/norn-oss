//! Typed commit pipeline stages (`Proposed -> Authorized -> Checked -> Committed`)
//! re-exported through [`crate::cell_host`].

use serde::Serialize;

use crate::cell_host::{
    CellCommit, CommitError, CommitReceipt, CommitVersions, OwnedRowsCommitProof,
};
use crate::commit_check::{CommitModel, CommitView, check_commit, check_commit_owned_rows};
use crate::snapshot_observe::ObservationAuthorization;

/// K3: the commit pipeline as types, `Proposed → Authorized → Checked
/// → Committed`. Each stage is reachable only from the previous one, so a host
/// that stores a [`Checked`] commit has run the shared admission check on that
/// exact commit, under the admission its authority selected.
///
/// The stages borrow the commit: hosts build their storage batch from the same
/// value they check.
#[derive(Debug)]
pub struct Proposed<'c, E, C, T> {
    pub(crate) commit: &'c CellCommit<E, C, T>,
}

/// The admission a proposed commit was authorized under.
pub(crate) enum Admission<'c> {
    /// An ordinary commit: [`check_commit`].
    Plain,
    /// A kernel-prepared parent and owned-row commit: [`check_commit_owned_rows`].
    OwnedRows(Box<OwnedRowsCommitProof>),
    /// A sealed observation: [`crate::check_commit_observed`].
    Observed(&'c ObservationAuthorization),
    /// A kernel-prepared governed create: [`crate::check_commit_stamped`].
    Stamped(Box<crate::CreatorStampProof>),
}

/// A proposed commit with the admission its authority selected.
pub struct Authorized<'c, E, C, T> {
    pub(crate) commit: &'c CellCommit<E, C, T>,
    pub(crate) admission: Admission<'c>,
}

/// A commit that passed the shared admission check, with the versions it
/// assigns. Only [`Authorized::check`] constructs one.
#[derive(Debug)]
pub struct Checked<'c, E, C, T> {
    commit: &'c CellCommit<E, C, T>,
    versions: CommitVersions,
}

/// P3 (one write door): proof that [`Authorized::check`] admitted a commit.
///
/// Minted only by [`Checked::seal`], consuming the stage: no public constructor,
/// not `Clone`. A host's write door (`norn-cell`'s guarded commit) demands one
/// from its in-transaction guard, so an unchecked commit cannot be written.
///
/// ```compile_fail,E0451
/// let _ = norn_kernel::cell_host::CommitSeal { _admitted: () };
/// ```
///
/// ```compile_fail,E0451
/// use norn_kernel::{CellCommit, Checked, CommitVersions};
/// fn forge(commit: &CellCommit<(), (), ()>, versions: CommitVersions) -> Checked<'_, (), (), ()> {
///     Checked { commit, versions }
/// }
/// ```
///
/// ```compile_fail,E0599
/// fn twice(seal: norn_kernel::cell_host::CommitSeal) {
///     let _again = seal.clone();
/// }
/// ```
#[derive(Debug)]
#[must_use = "a seal is the proof the write door consumes"]
pub struct CommitSeal {
    _admitted: (),
}

/// A checked commit the host applied, with its receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    receipt: CommitReceipt,
}

impl<'c, E, C, T> Proposed<'c, E, C, T> {
    /// Propose `commit`.
    #[must_use]
    pub const fn new(commit: &'c CellCommit<E, C, T>) -> Self {
        Self { commit }
    }
}

impl<'c, E: 'static, C, T: Serialize> Authorized<'c, E, C, T> {
    /// Run the shared admission check for this commit's admission.
    ///
    /// # Errors
    ///
    /// The first failed check, or [`CommitError::Host`] if a lookup failed.
    pub fn check<V: CommitView + ?Sized>(
        self,
        model: &CommitModel<'_, '_>,
        view: &V,
    ) -> Result<Checked<'c, E, C, T>, CommitError<V::Error>> {
        let versions = match self.admission {
            Admission::Plain => check_commit(self.commit, model, view),
            Admission::OwnedRows(proof) => {
                check_commit_owned_rows(self.commit, model, view, *proof)
            }
            Admission::Observed(authorization) => {
                crate::check_commit_observed(self.commit, model, view, authorization)
            }
            Admission::Stamped(proof) => {
                crate::check_commit_stamped(self.commit, model, view, &proof)
            }
        }?;
        Ok(Checked {
            commit: self.commit,
            versions,
        })
    }
}

impl<'c, E, C, T> Checked<'c, E, C, T> {
    /// The checked commit.
    #[must_use]
    pub const fn commit(&self) -> &'c CellCommit<E, C, T> {
        self.commit
    }

    /// The versions the commit assigns.
    #[must_use]
    pub const fn versions(&self) -> &CommitVersions {
        &self.versions
    }

    /// Assigned versions for a host storing the checked commit.
    #[must_use]
    pub fn into_versions(self) -> CommitVersions {
        self.versions
    }

    /// Consume this stage into the versions the commit assigns and the
    /// [`CommitSeal`] a host's write door demands as proof of admission.
    pub fn seal(self) -> (CommitSeal, CommitVersions) {
        (CommitSeal { _admitted: () }, self.versions)
    }

    /// Record that the host applied this commit with `receipt`.
    #[must_use]
    pub fn committed(self, receipt: CommitReceipt) -> Committed {
        Committed { receipt }
    }
}

impl Committed {
    /// The commit's receipt.
    #[must_use]
    pub const fn receipt(&self) -> &CommitReceipt {
        &self.receipt
    }

    /// The commit's receipt, by value.
    #[must_use]
    pub fn into_receipt(self) -> CommitReceipt {
        self.receipt
    }
}
