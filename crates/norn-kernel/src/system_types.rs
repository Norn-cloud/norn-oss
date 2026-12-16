#![doc = " Canonical registry of kernel-owned `norn.*` record types."]
#![doc = ""]
#![doc = " Every kernel record type lives in [`KernelRecordKind`]. Exhaustive matching"]
#![doc = " keeps governing-law resolution, reserved-name enforcement, and cell model"]
#![doc = " projection in lockstep whenever a kernel record type is added."]

use crate::action_commit::{ACTION_CALL_TYPE, OWNED_ROWS_TYPE};
use crate::naming_series::NAMING_SERIES_COUNTER_TYPE;

#[doc = " Observed source-delete tombstone record type."]
pub const OBSERVED_TOMBSTONE_TYPE: &str = "norn.ObservedTombstone";

#[doc = " Observed source ownership marker record type."]
pub const SOURCE_OWNERSHIP_TYPE: &str = "norn.ObservedSource";

#[doc = " The object type whose `state` property holds a Function command's"]
#[doc = " reconciliation state, written with its enqueue."]
pub const FUNCTION_COMMAND_TYPE: &str = "norn.FunctionCommand";

#[doc = " The object type holding unresolved cross-bundle links deferred until their"]
#[doc = " target appears."]
pub const PENDING_LINKS_TYPE: &str = "norn.PendingLinks";

#[doc = " Exhaustive set of kernel-owned `norn.*` record types."]
#[doc = ""]
#[doc = " Intentionally exhaustive (no `#[non_exhaustive]`): adding a new kernel"]
#[doc = " record type must update every consumer in lockstep."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KernelRecordKind {
    #[doc = " Action-call idempotency and audit receipt (`norn.ActionCall`)."]
    ActionCall,
    #[doc = " Per-parent ordered child-row manifest (`norn.OwnedRows`)."]
    OwnedRows,
    #[doc = " Function command reconciliation state (`norn.FunctionCommand`)."]
    FunctionCommand,
    #[doc = " Observed source-delete tombstone (`norn.ObservedTombstone`)."]
    ObservedTombstone,
    #[doc = " Observed source ownership marker (`norn.ObservedSource`)."]
    ObservedSource,
    #[doc = " Monotonic naming-series counter (`norn.NamingSeriesCounter`)."]
    NamingSeriesCounter,
    #[doc = " Deferred cross-bundle pending links (`norn.PendingLinks`)."]
    PendingLinks,
}

impl KernelRecordKind {
    #[doc = " Every kernel record kind, in canonical declaration order."]
    pub const ALL: &[Self] = &[
        Self::ActionCall,
        Self::OwnedRows,
        Self::FunctionCommand,
        Self::ObservedTombstone,
        Self::ObservedSource,
        Self::NamingSeriesCounter,
        Self::PendingLinks,
    ];

    #[doc = " Canonical `norn.<Name>` object type name."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ActionCall => ACTION_CALL_TYPE,
            Self::OwnedRows => OWNED_ROWS_TYPE,
            Self::FunctionCommand => FUNCTION_COMMAND_TYPE,
            Self::ObservedTombstone => OBSERVED_TOMBSTONE_TYPE,
            Self::ObservedSource => SOURCE_OWNERSHIP_TYPE,
            Self::NamingSeriesCounter => NAMING_SERIES_COUNTER_TYPE,
            Self::PendingLinks => PENDING_LINKS_TYPE,
        }
    }

    #[doc = " Resolve a `norn.*` type name case-insensitively, matching `SQLite`'s"]
    #[doc = " ASCII table-name comparison."]
    #[must_use]
    pub fn from_name_ignore_ascii_case(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.as_str().eq_ignore_ascii_case(name))
    }

    #[doc = " Resolve an exact canonical `norn.*` type name."]
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.as_str() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::KernelRecordKind;
    use std::collections::BTreeSet;
    #[test]
    fn kernel_record_kind_roundtrip_and_case_folding() {
        let mut names = BTreeSet::new();
        norn_testkit::finite::check_property(KernelRecordKind::ALL, |&k| {
            let n = k.as_str();
            assert!(n.starts_with("norn.") && names.insert(n), "{n}");
            assert_eq!(
                (
                    KernelRecordKind::from_name(n),
                    KernelRecordKind::from_name_ignore_ascii_case(&n.to_ascii_lowercase()),
                    KernelRecordKind::from_name_ignore_ascii_case(&n.to_ascii_uppercase())
                ),
                (Some(k), Some(k), Some(k))
            );
        });
        for u in [
            "",
            "norn.",
            "norn.Unknown",
            "acme.Order",
            "norn.ActionCall ",
        ] {
            assert_eq!(
                (
                    KernelRecordKind::from_name(u),
                    KernelRecordKind::from_name_ignore_ascii_case(u)
                ),
                (None, None),
                "{u}"
            );
        }
    }
}
