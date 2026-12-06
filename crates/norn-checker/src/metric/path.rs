//! Resolved metric dimension paths and multiplicity classification.

use crate::entity_instance::EffectiveProperty;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PathMultiplicity {
    Single,
    FanOut,
}

impl PathMultiplicity {
    pub(super) const fn from_fan_out(fan_out: bool) -> Self {
        if fan_out { Self::FanOut } else { Self::Single }
    }

    pub(super) const fn is_fan_out(self) -> bool {
        matches!(self, Self::FanOut)
    }
}

pub(super) struct Path<'a> {
    pub(super) properties: Vec<&'a EffectiveProperty>,
    pub(super) multiplicity: PathMultiplicity,
    pub(super) partial: bool,
}

impl Path<'_> {
    pub(super) const fn is_fan_out(&self) -> bool {
        self.multiplicity.is_fan_out()
    }
}
