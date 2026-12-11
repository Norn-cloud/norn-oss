//! Zero-cost, lifetime-branded witnesses for the v2 action commit.
//!
//! [`with_snapshot`] brands one snapshot with a fresh, invariant lifetime
//! `'id`. [`certify`] runs the v2 commit checks in their fixed order and mints
//! each witness only after its check passes, so a witness proves its check ran
//! against that snapshot and no other. Fields are private: only this module
//! mints witnesses and the sealed [`V2Admitted`] token.
//!
//! `v2_commit` is the one implementation; no v1 commit path calls this module.

use std::collections::BTreeSet;
use std::marker::PhantomData;

use norn_ir::v2::claims::BindingMode;

use crate::cell_host::FactKey;

use super::v2_claims::ClaimFence;
use super::v2_labels::ClearedLabels;

type Brand<'id> = PhantomData<fn(&'id ()) -> &'id ()>;

macro_rules! witnesses {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, Copy)]
            pub struct $name<'id>(Brand<'id>);
        )+
    };
}

witnesses! {
    /// The snapshot one v2 commit reads.
    Snap,
    /// The call is not an idempotent replay of a committed call, or replays it exactly.
    ReplayChecked,
    /// The caller is authorized for the call and its proposed state.
    AuthzProof,
    /// Every write and implicit read clears its information-flow label.
    IfcCleared,
    /// The commit's claim delta is admissible against the claims it read.
    ClaimsVerified,
    /// Every read version still holds; the commit may land.
    VersionsChecked,
}

/// Unforgeable private seal minted exclusively by [`certify`].
#[derive(Debug, PartialEq, Eq)]
struct AdmissionSeal(());

/// Certified admission data handed from [`CommitChecks::finalize`] into
/// [`certify`] to mint a sealed [`V2Admitted`].
#[derive(Debug)]
pub struct CertifiedParts {
    pub(super) labels: ClearedLabels,
    pub(super) fences: Vec<ClaimFence>,
    pub(super) contract_digest: String,
}

/// A commit every v2 check admitted: its cleared labels, the claim fences its
/// CAS must hold, and the canonical contract digest binding it to one call and
/// revision.
///
/// Intentionally does not implement `Clone`, `Default`, or `Deserialize`, has
/// no public fields, and can only be constructed by [`certify`].
#[derive(Debug, PartialEq, Eq)]
pub struct V2Admitted {
    labels: ClearedLabels,
    fences: Vec<ClaimFence>,
    contract_digest: String,
    _seal: AdmissionSeal,
}

impl V2Admitted {
    /// Cleared information-flow labels for this admitted call.
    #[must_use]
    pub const fn labels(&self) -> &ClearedLabels {
        &self.labels
    }

    /// Claim CAS fences the commit transaction must hold.
    #[must_use]
    pub fn fences(&self) -> &[ClaimFence] {
        &self.fences
    }

    /// Canonical digest binding this witness to its exact action, revision,
    /// call identity, IFC summary, and claim delta.
    #[must_use]
    pub fn contract_digest(&self) -> &str {
        &self.contract_digest
    }

    /// Drop redundant `Pin` fences for keys already fenced by an explicit
    /// write in the same commit. Restricted to `action_commit`.
    pub(super) fn drop_written_pin_fences(&mut self, written_keys: &BTreeSet<&FactKey>) {
        self.fences.retain(|fence| {
            fence.mode != BindingMode::Pin
                || !written_keys.contains(&FactKey::new(
                    fence.claim.object_type.as_str(),
                    fence.claim.object_id.clone(),
                ))
        });
    }
}

/// Run `body` against a snapshot branded with a lifetime no other call shares.
#[must_use]
pub fn with_snapshot<R>(body: impl for<'id> FnOnce(Snap<'id>) -> R) -> R {
    body(Snap(PhantomData))
}

pub(super) mod sealed {
    pub trait Sealed {}
}

/// The v2 commit checks, each given the witness of the check before it.
///
/// Sealed to `norn-kernel` so external crates cannot implement a no-op
/// pipeline and forge witnesses through [`certify`].
pub trait CommitChecks<'id>: sealed::Sealed {
    /// Why a check refused the commit.
    type Refusal;
    /// Check idempotent replay against the snapshot.
    fn replay(&mut self, snap: Snap<'id>) -> Result<(), Self::Refusal>;
    /// Authorize the call and its proposed state.
    fn authorize(&mut self, replay: ReplayChecked<'id>) -> Result<(), Self::Refusal>;
    /// Clear every write and implicit read against its label.
    fn clear_ifc(&mut self, authz: AuthzProof<'id>) -> Result<(), Self::Refusal>;
    /// Verify the claim delta, holding the replay witness it requires.
    fn verify_claims(
        &mut self,
        replay: ReplayChecked<'id>,
        ifc: IfcCleared<'id>,
    ) -> Result<(), Self::Refusal>;
    /// Check every read version.
    fn check_versions(&mut self, claims: ClaimsVerified<'id>) -> Result<(), Self::Refusal>;
    /// Extract the certified admission payload after all checks have passed.
    fn finalize(&mut self, versions: VersionsChecked<'id>)
    -> Result<CertifiedParts, Self::Refusal>;
}

/// Run `checks` in order against `snap`, stopping at the first refusal, and
/// mint the sealed [`V2Admitted`] token only after every check succeeds.
///
/// # Errors
///
/// The first check's refusal.
pub fn certify<'id, C>(snap: Snap<'id>, checks: &mut C) -> Result<V2Admitted, C::Refusal>
where
    C: CommitChecks<'id> + ?Sized,
{
    checks.replay(snap)?;
    checks.authorize(ReplayChecked(PhantomData))?;
    checks.clear_ifc(AuthzProof(PhantomData))?;
    checks.verify_claims(ReplayChecked(PhantomData), IfcCleared(PhantomData))?;
    checks.check_versions(ClaimsVerified(PhantomData))?;
    let parts = checks.finalize(VersionsChecked(PhantomData))?;
    Ok(V2Admitted {
        labels: parts.labels,
        fences: parts.fences,
        contract_digest: parts.contract_digest,
        _seal: AdmissionSeal(()),
    })
}
