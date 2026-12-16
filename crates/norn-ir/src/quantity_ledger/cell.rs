#![doc = " Versioned unit-agnostic quantity commits on the normalized cell path."]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{LedgerPackIr, LedgerParameterValue};

#[doc = " Wire version of the current cell quantity boundary."]
pub const QUANTITY_CELL_VERSION: &str = "norn.quantity.commit/2";

#[doc = " A signed amount selected from one pinned reservation leg."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuantitySlice {
    #[doc = " Identity in the original evaluated vector."]
    pub leg_id: String,
    #[doc = " Canonical signed i128, with the original direction."]
    pub amount_unscaled: String,
}

#[doc = " Exact optimistic fence for one declared balance partition."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuantityBalanceVersion {
    #[doc = " Declared account identity."]
    pub account: String,
    #[doc = " Declared unit identity."]
    pub unit: String,
    #[doc = " Declared conserved layer."]
    pub layer: String,
    #[doc = " Zero denotes a balance with no prior mutation."]
    pub version: u64,
}

#[doc = " Full resolution is a special case of a conserving subset."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuantityResolution {
    #[doc = " Resolve all remaining legs."]
    All,
    #[doc = " Resolve the explicit nonempty conserving subset."]
    Subset { legs: Vec<QuantitySlice> },
}

#[doc = " One bounded, version-fenced quantity operation. The cell supplies scope,"]
#[doc = " idempotency identity and trusted logical time, never the caller's wall clock."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuantityRequest {
    #[doc = " Exact boundary version."]
    pub version: String,
    #[doc = " Cell-local ledger identity; a lot can be an account identity in the pack."]
    pub ledger_id: String,
    #[doc = " Complete balance read set; no ledger-wide optimistic fence."]
    pub balance_versions: Vec<QuantityBalanceVersion>,
    #[doc = " The closed operation, including conserving partial resolution."]
    pub operation: QuantityOperation,
}

#[doc = " Closed quantity operations; costing and currency semantics belong in packs."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuantityOperation {
    #[doc = " Pin an immutable, checker-admitted pack before the first posting."]
    Define {
        #[doc = " Configured maximum declared accounts for this admission."]
        account_limit: u32,
        #[doc = " Exact unit/dimension/precision, account, layer and template definitions."]
        pack: LedgerPackIr,
        #[doc = " Explicit accounts that may have negative available quantity (e.g. issuance)."]
        unrestricted_accounts: Vec<String>,
    },
    #[doc = " Evaluate and append one complete conserved posting."]
    Post {
        #[doc = " Immutable transaction identity."]
        posting_id: String,
        #[doc = " Template in the pinned pack."]
        template_id: String,
        #[doc = " Exact bounded inputs."]
        parameters: Vec<LedgerParameterValue>,
    },
    #[doc = " Hold all negative legs of a complete evaluated vector."]
    Reserve {
        #[doc = " Stable reservation identity."]
        reservation_id: String,
        #[doc = " Template in the pinned pack."]
        template_id: String,
        #[doc = " Exact bounded inputs."]
        parameters: Vec<LedgerParameterValue>,
        #[doc = " Exclusive trusted-time deadline in milliseconds."]
        expires_at: u64,
    },
    #[doc = " Post a conserving subset and retain the funded remainder atomically."]
    PostReservation {
        #[doc = " The open reservation."]
        reservation_id: String,
        #[doc = " Immutable transaction identity."]
        posting_id: String,
        #[doc = " Conserving amounts from the remaining pinned vector."]
        resolution: QuantityResolution,
    },
    #[doc = " Void a conserving subset without posting, before expiry."]
    Void {
        #[doc = " The open reservation."]
        reservation_id: String,
        #[doc = " Conserving amounts from the remaining pinned vector."]
        resolution: QuantityResolution,
    },
    #[doc = " Release all holds at or after the trusted-time deadline."]
    Expire {
        #[doc = " The open reservation."]
        reservation_id: String,
    },
    #[doc = " Append an exact negation linked to one unreversed original posting."]
    Reverse {
        #[doc = " Original, non-reversal transaction."]
        original_id: String,
        #[doc = " New immutable transaction identity."]
        posting_id: String,
    },
}
