use super::types::ActionRefusal;
use super::v2_commit::V2Stop;
use super::v2_labels::LabelRefusal;

pub(super) fn refusal<X>(stop: V2Stop<X>) -> ActionRefusal<X> {
    match stop {
        V2Stop::Host(error) => super::host_failure(error),
        V2Stop::Labels(refusal) => {
            if let LabelRefusal::Host(error) = *refusal {
                super::host_failure(error)
            } else {
                ActionRefusal::TargetNotFound
            }
        }
        V2Stop::StaleRead { key, .. } => ActionRefusal::StalePreconditionRead { key, link: None },
        V2Stop::Unwired => v2_refused("the host does not enforce v2 commits"),
        V2Stop::Replayed(_) | V2Stop::ReplayMismatch => {
            v2_refused("the call slot is already recorded")
        }
        V2Stop::DeltaDigestUnbound => v2_refused("the record does not bind the claim delta"),
        V2Stop::Unauthorized(reason) => ActionRefusal::V2Refused { reason },
        V2Stop::Claims(claims) => ActionRefusal::V2Refused {
            reason: format!("{claims:?}"),
        },
        V2Stop::Law { law, admission } => ActionRefusal::V2Refused {
            reason: format!("write law {law}: {admission:?}"),
        },
    }
}

fn v2_refused<X>(reason: &str) -> ActionRefusal<X> {
    ActionRefusal::V2Refused {
        reason: reason.to_owned(),
    }
}
