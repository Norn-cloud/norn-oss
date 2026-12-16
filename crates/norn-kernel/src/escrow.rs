use std::collections::BTreeMap;

use norn_ir::cell_id::CellId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EscrowId(String);

impl EscrowId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for EscrowId {
    type Error = EscrowError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value))
        } else {
            Err(EscrowError::InvalidBudget)
        }
    }
}

impl From<EscrowId> for String {
    fn from(value: EscrowId) -> Self {
        value.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EscrowBudget {
    name: String,
    global_cap: u64,
    allocations: BTreeMap<CellId, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "AllocationWire")]
pub struct EscrowAllocation {
    allocated: u64,
    used: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AllocationWire {
    allocated: u64,
    used: u64,
}

impl TryFrom<AllocationWire> for EscrowAllocation {
    type Error = EscrowError;

    fn try_from(value: AllocationWire) -> Result<Self, Self::Error> {
        if value.used > value.allocated {
            return Err(EscrowError::InsufficientSlack);
        }
        Ok(Self {
            allocated: value.allocated,
            used: value.used,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EscrowError {
    #[error("invalid initial quota allocations")]
    InvalidBudget,
    #[error("insufficient local escrow slack")]
    InsufficientSlack,
    #[error("escrow amount must be positive")]
    ZeroAmount,
    #[error("escrow allocation overflow")]
    Overflow,
}

impl EscrowBudget {
    pub fn new(
        name: String,
        global_cap: u64,
        allocations: BTreeMap<CellId, u64>,
    ) -> Result<Self, EscrowError> {
        if name.trim().is_empty()
            || allocations.is_empty()
            || allocations
                .values()
                .try_fold(global_cap, |remaining, amount| {
                    remaining.checked_sub(*amount)
                })
                .is_none()
        {
            return Err(EscrowError::InvalidBudget);
        }
        Ok(Self {
            name,
            global_cap,
            allocations,
        })
    }

    #[must_use]
    pub const fn global_cap(&self) -> u64 {
        self.global_cap
    }

    #[must_use]
    pub const fn allocations(&self) -> &BTreeMap<CellId, u64> {
        &self.allocations
    }

    pub fn id(&self) -> Result<EscrowId, norn_ir::canonical::CanonicalJsonError> {
        norn_ir::canonical::domain_hash_hex(b"norn.escrow.budget.v1\0", self).map(EscrowId)
    }

    #[must_use]
    pub fn conserves<'a>(
        &self,
        observed: impl IntoIterator<Item = &'a EscrowAllocation>,
        in_flight: u128,
    ) -> bool {
        let cap = u128::from(self.global_cap);
        let mut total_allocated = in_flight;
        let mut total_used = 0_u128;
        for allocation in observed {
            if allocation.used > allocation.allocated {
                return false;
            }
            let allocated = u128::from(allocation.allocated);
            let used = u128::from(allocation.used);
            let Some(next_allocated) = total_allocated.checked_add(allocated) else {
                return false;
            };
            let Some(next_used) = total_used.checked_add(used) else {
                return false;
            };
            total_allocated = next_allocated;
            total_used = next_used;
        }
        total_allocated <= cap && total_used <= cap
    }
}

impl EscrowAllocation {
    #[must_use]
    pub const fn new(allocated: u64) -> Self {
        Self { allocated, used: 0 }
    }

    #[must_use]
    pub const fn allocated(self) -> u64 {
        self.allocated
    }

    #[must_use]
    pub const fn used(self) -> u64 {
        self.used
    }

    #[must_use]
    pub const fn local_slack(self) -> u64 {
        self.allocated.saturating_sub(self.used)
    }

    pub fn spend(&mut self, amount: u64) -> Result<(), EscrowError> {
        self.require_slack(amount)?;
        self.used = self.used.checked_add(amount).ok_or(EscrowError::Overflow)?;
        Ok(())
    }

    pub fn transfer_escrow(&mut self, amount: u64) -> Result<(), EscrowError> {
        self.require_slack(amount)?;
        self.allocated = self
            .allocated
            .checked_sub(amount)
            .ok_or(EscrowError::InsufficientSlack)?;
        Ok(())
    }

    pub fn settle_transfer(&mut self, amount: u64) -> Result<(), EscrowError> {
        if amount == 0 {
            return Err(EscrowError::ZeroAmount);
        }
        self.allocated = self
            .allocated
            .checked_add(amount)
            .ok_or(EscrowError::Overflow)?;
        Ok(())
    }

    fn require_slack(self, amount: u64) -> Result<(), EscrowError> {
        if amount == 0 {
            return Err(EscrowError::ZeroAmount);
        }
        if amount > self.local_slack() {
            return Err(EscrowError::InsufficientSlack);
        }
        Ok(())
    }
}
