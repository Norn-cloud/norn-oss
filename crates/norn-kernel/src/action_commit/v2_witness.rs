use std::collections::BTreeSet;
use std::marker::PhantomData;

use norn_ir::v2::claims::BindingMode;

use crate::cell_host::FactKey;

use super::v2_claims::ClaimFence;
use super::v2_commit::Publication;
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
    Snap,
    ReplayChecked,
    AuthzProof,
    IfcCleared,
    ClaimsVerified,
    VersionsChecked,
}

#[derive(Debug, PartialEq, Eq)]
struct AdmissionSeal(());

#[derive(Debug)]
pub struct CertifiedParts {
    pub(super) publication: Box<Publication>,
    pub(super) labels: ClearedLabels,
    pub(super) fences: Vec<ClaimFence>,
    pub(super) contract_digest: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct V2Admitted {
    publication: Box<Publication>,
    labels: ClearedLabels,
    fences: Vec<ClaimFence>,
    contract_digest: String,
    _seal: AdmissionSeal,
}

impl V2Admitted {
    pub fn check_publication<E, C, T, X>(
        &self,
        commit: &crate::CellCommit<E, C, T>,
        version: impl FnMut(&FactKey) -> Result<crate::FactVersion, crate::CommitError<X>>,
    ) -> Result<(), crate::CommitError<X>> {
        self.publication.check(commit, version)
    }

    #[must_use]
    pub const fn labels(&self) -> &ClearedLabels {
        &self.labels
    }

    #[must_use]
    pub fn fences(&self) -> &[ClaimFence] {
        &self.fences
    }

    #[must_use]
    pub fn contract_digest(&self) -> &str {
        &self.contract_digest
    }

    pub(super) fn drop_written_pin_fences(
        &mut self,
        catalog: &crate::TypeCatalog<'_>,
        written_keys: &BTreeSet<&FactKey>,
    ) {
        let model = crate::CommitModel::new(catalog);
        let written: BTreeSet<FactKey> = written_keys
            .iter()
            .map(|key| model.canonical(key))
            .collect();
        self.fences.retain(|fence| {
            fence.mode != BindingMode::Pin
                || !written.contains(&model.canonical(&FactKey::new(
                    fence.claim.object_type.as_str(),
                    fence.claim.object_id.clone(),
                )))
        });
    }
}

#[must_use]
pub fn with_snapshot<R>(body: impl for<'id> FnOnce(Snap<'id>) -> R) -> R {
    body(Snap(PhantomData))
}

pub(super) mod sealed {
    pub trait Sealed {}
}

pub trait CommitChecks<'id>: sealed::Sealed {
    type Refusal;
    fn replay(&mut self, snap: Snap<'id>) -> Result<(), Self::Refusal>;
    fn authorize(&mut self, replay: ReplayChecked<'id>) -> Result<(), Self::Refusal>;
    fn clear_ifc(&mut self, authz: AuthzProof<'id>) -> Result<(), Self::Refusal>;
    fn verify_claims(
        &mut self,
        replay: ReplayChecked<'id>,
        ifc: IfcCleared<'id>,
    ) -> Result<(), Self::Refusal>;
    fn check_versions(&mut self, claims: ClaimsVerified<'id>) -> Result<(), Self::Refusal>;
    fn finalize(&mut self, versions: VersionsChecked<'id>)
    -> Result<CertifiedParts, Self::Refusal>;
}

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
        publication: parts.publication,
        labels: parts.labels,
        fences: parts.fences,
        contract_digest: parts.contract_digest,
        _seal: AdmissionSeal(()),
    })
}
