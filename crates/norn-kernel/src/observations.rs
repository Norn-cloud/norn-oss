use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LogicalTime(u64);

impl LogicalTime {
    pub const EPOCH: Self = Self(0);

    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    #[must_use]
    pub const fn checked_add_millis(self, millis: u64) -> Option<Self> {
        match self.0.checked_add(millis) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Entropy([u8; 32]);

impl Entropy {
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorldId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommitId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum World {
    Main,
    Fork { id: WorldId },
    Historical { commit: CommitId },
}

impl World {
    #[must_use]
    pub const fn may_perform(&self) -> bool {
        matches!(self, Self::Main)
    }

    #[must_use]
    pub const fn is_writable(&self) -> bool {
        !matches!(self, Self::Historical { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScenarioClock {
    pub effective: LogicalTime,
    pub recorded: LogicalTime,
}

impl ScenarioClock {
    #[must_use]
    pub const fn new(effective: LogicalTime, recorded: LogicalTime) -> Self {
        Self {
            effective,
            recorded,
        }
    }

    #[must_use]
    pub const fn synchronized(now: LogicalTime) -> Self {
        Self {
            effective: now,
            recorded: now,
        }
    }

    #[must_use]
    pub const fn advance_effective_to(self, effective: LogicalTime) -> Option<Self> {
        if effective.as_millis() < self.effective.as_millis() {
            return None;
        }
        Some(Self {
            effective,
            recorded: self.recorded,
        })
    }

    #[must_use]
    pub const fn advance_recorded_to(self, recorded: LogicalTime) -> Option<Self> {
        if recorded.as_millis() < self.recorded.as_millis() {
            return None;
        }
        Some(Self {
            effective: self.effective,
            recorded,
        })
    }

    #[must_use]
    pub const fn advance_effective_by(self, delta_ms: u64) -> Option<Self> {
        match self.effective.checked_add_millis(delta_ms) {
            Some(effective) => Some(Self {
                effective,
                recorded: self.recorded,
            }),
            None => None,
        }
    }

    #[must_use]
    pub const fn advance_recorded_by(self, delta_ms: u64) -> Option<Self> {
        match self.recorded.checked_add_millis(delta_ms) {
            Some(recorded) => Some(Self {
                effective: self.effective,
                recorded,
            }),
            None => None,
        }
    }

    #[must_use]
    pub const fn advance_both_by(self, delta_ms: u64) -> Option<Self> {
        match (
            self.effective.checked_add_millis(delta_ms),
            self.recorded.checked_add_millis(delta_ms),
        ) {
            (Some(effective), Some(recorded)) => Some(Self {
                effective,
                recorded,
            }),
            (Some(_) | None, None) | (None, Some(_)) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observations {
    pub now: LogicalTime,
    pub entropy: Entropy,
    pub world: World,
}

impl Observations {
    #[must_use]
    pub const fn main(now: LogicalTime, entropy: Entropy) -> Self {
        Self {
            now,
            entropy,
            world: World::Main,
        }
    }

    #[must_use]
    pub const fn fork(id: WorldId, recorded: LogicalTime, entropy: Entropy) -> Self {
        Self {
            now: recorded,
            entropy,
            world: World::Fork { id },
        }
    }

    #[must_use]
    pub const fn historical(commit: CommitId, now: LogicalTime, entropy: Entropy) -> Self {
        Self {
            now,
            entropy,
            world: World::Historical { commit },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScenarioObservations {
    pub clock: ScenarioClock,
    pub entropy: Entropy,
    pub world: World,
}

impl ScenarioObservations {
    #[must_use]
    pub fn as_observations(&self) -> Observations {
        Observations {
            now: self.clock.recorded,
            entropy: self.entropy,
            world: self.world.clone(),
        }
    }
}
