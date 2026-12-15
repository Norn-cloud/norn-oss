//! Thread-local coverage counters recorded while a machine runs.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;

use norn_kernel::EnvelopeKind;

use crate::model::Outcome;

thread_local! {
    static COUNTS: RefCell<BTreeMap<String, u64>> = const { RefCell::new(BTreeMap::new()) };
}

/// Labels for every kernel outcome.
pub const KERNEL_OUTCOMES: &[&str] = &[
    Outcome::Accepted.label(),
    Outcome::Rejected.label(),
    Outcome::ReadOnlyWorld.label(),
    Outcome::PerformOutsideMain.label(),
    Outcome::EnvelopeExceeded(EnvelopeKind::Events).label(),
    Outcome::EnvelopeExceeded(EnvelopeKind::Commands).label(),
    Outcome::EnvelopeExceeded(EnvelopeKind::Timers).label(),
];

pub(crate) fn hit(label: &str) {
    COUNTS.with(|c| {
        let mut counts = c.borrow_mut();
        if let Some(slot) = counts.get_mut(label) {
            *slot = slot.saturating_add(1);
        } else {
            counts.insert(label.to_owned(), 1);
        }
    });
}

pub(crate) fn hit_prefixed(prefix: &str, label: &str) {
    hit(&format!("{prefix}:{label}"));
}

pub(crate) fn reset() {
    COUNTS.with(|c| c.borrow_mut().clear());
}

pub(crate) fn take() -> Coverage {
    Coverage {
        counts: COUNTS.with(|c| std::mem::take(&mut *c.borrow_mut())),
    }
}

/// Label hit counts collected during one [`run`](crate::run).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    counts: BTreeMap<String, u64>,
}

impl Coverage {
    #[must_use]
    pub fn count(&self, label: &str) -> u64 {
        self.counts.get(label).copied().unwrap_or(0)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, u64)> {
        self.counts.iter().map(|(l, c)| (l.as_str(), *c))
    }

    #[must_use]
    pub fn missing<'a>(&self, required: &[&'a str]) -> Vec<&'a str> {
        required
            .iter()
            .copied()
            .filter(|l| self.count(l) == 0)
            .collect()
    }

    /// # Panics
    /// Panics listing any missing labels and the full counter table.
    #[track_caller]
    pub fn assert_covered(&self, required: &[&str]) {
        let missing = self.missing(required);
        assert_eq!(
            missing.len(),
            0,
            "coverage gap: {missing:?} never exercised; raise cases or reweight generators\n{self}"
        );
    }
}

impl fmt::Display for Coverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (label, count) in &self.counts {
            writeln!(f, "{count:>8}  {label}")?;
        }
        Ok(())
    }
}
