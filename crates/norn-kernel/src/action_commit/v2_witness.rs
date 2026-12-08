//! Zero-cost, lifetime-branded witnesses for the v2 action commit.
//!
//! [`with_snapshot`] brands one snapshot with a fresh, invariant lifetime
//! `'id`. [`certify`] runs the v2 commit checks in their fixed order and mints
//! each witness only after its check passes, so a witness proves its check ran
//! against that snapshot and no other. Fields are private: only this module
//! mints witnesses. Every witness is a zero-sized type.
//!
//! `v2_commit` is the one implementation; no v1 commit path calls this module.

use std::marker::PhantomData;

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
}

/// Run `checks` in order against `snap`, stopping at the first refusal.
///
/// # Errors
///
/// The first check's refusal.
pub fn certify<'id, C>(snap: Snap<'id>, checks: &mut C) -> Result<VersionsChecked<'id>, C::Refusal>
where
    C: CommitChecks<'id> + ?Sized,
{
    checks.replay(snap)?;
    checks.authorize(ReplayChecked(PhantomData))?;
    checks.clear_ifc(AuthzProof(PhantomData))?;
    checks.verify_claims(ReplayChecked(PhantomData), IfcCleared(PhantomData))?;
    checks.check_versions(ClaimsVerified(PhantomData))?;
    Ok(VersionsChecked(PhantomData))
}
