//! Concrete four-axis label lattice over [`LabelSet`]: level, hierarchical
//! compartments, `local_only` residency and integrity.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::integrity::{integrity_flows_to, integrity_join};
use norn_ir::v2::label::{IntegrityLevel, LabelSet, UNTRUSTED_MARKING};
use norn_ir::{MarkingId, MarkingIr, MarkingSeverity};

use crate::ifc::ClassificationLabel;
use crate::ifc::label::covers;

const BIT_WIDTH: u32 = 64;

/// A marking a label names that the catalog does not declare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMarking(pub MarkingId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    level: u8,
    local_only: bool,
    integrity: IntegrityLevel,
    bit: Option<u32>,
}

/// The admitted marking catalog compiled for [`LabelSet`] lattice operations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelCatalog {
    entries: BTreeMap<MarkingId, Entry>,
    by_bit: Vec<MarkingId>,
    closure: Vec<u64>,
}

/// The [`LabelSet::level`] code of a marking severity; `0` is public.
#[must_use]
pub const fn severity_level(severity: MarkingSeverity) -> u8 {
    match severity {
        MarkingSeverity::Low => 1,
        MarkingSeverity::Moderate => 2,
        MarkingSeverity::High => 3,
        MarkingSeverity::Critical => 4,
    }
}

fn bit_mask(bit: u32) -> u64 {
    1_u64.checked_shl(bit).unwrap_or(0)
}

fn set_bits(mask: u64) -> impl Iterator<Item = u32> {
    (0..BIT_WIDTH).filter(move |bit| mask & bit_mask(*bit) != 0)
}

impl LabelCatalog {
    /// Compile `markings`; a repeated id keeps its last declaration.
    #[must_use]
    pub fn new<'a>(markings: impl IntoIterator<Item = &'a MarkingIr>) -> Self {
        let mut entries: BTreeMap<MarkingId, Entry> = markings
            .into_iter()
            .map(|m| {
                let integrity = if covers(UNTRUSTED_MARKING, m.id.as_str())
                    || covers(UNTRUSTED_MARKING, &m.category)
                {
                    IntegrityLevel::Untrusted
                } else {
                    IntegrityLevel::Trusted
                };
                (
                    m.id.clone(),
                    Entry {
                        level: severity_level(m.severity),
                        local_only: ClassificationLabel::from_marking(m).local_only(),
                        integrity,
                        bit: None,
                    },
                )
            })
            .collect();
        let by_bit: Vec<MarkingId> = entries
            .iter()
            .filter(|(_, e)| matches!(e.integrity, IntegrityLevel::Trusted))
            .map(|(id, _)| id.clone())
            .take(usize::try_from(BIT_WIDTH).unwrap_or(usize::MAX))
            .collect();
        for (bit, id) in (0..BIT_WIDTH).zip(&by_bit) {
            if let Some(entry) = entries.get_mut(id) {
                entry.bit = Some(bit);
            }
        }
        let closure = by_bit
            .iter()
            .map(|parent| {
                (0..BIT_WIDTH)
                    .zip(&by_bit)
                    .filter(|(_, child)| covers(parent.as_str(), child.as_str()))
                    .fold(0, |mask, (bit, _)| mask | bit_mask(bit))
            })
            .collect();
        Self {
            entries,
            by_bit,
            closure,
        }
    }

    /// The label of a value carrying every one of `ids`.
    ///
    /// # Errors
    /// [`UnknownMarking`] for the first id the catalog does not declare.
    pub fn label<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a MarkingId>,
    ) -> Result<LabelSet, UnknownMarking> {
        let mut label = LabelSet::default();
        for id in ids {
            let entry = self
                .entries
                .get(id)
                .ok_or_else(|| UnknownMarking(id.clone()))?;
            label.level = label.level.max(entry.level);
            label.local_only |= entry.local_only;
            match (entry.integrity, entry.bit) {
                (IntegrityLevel::Untrusted, _) => label.integrity = IntegrityLevel::Untrusted,
                (IntegrityLevel::Trusted, Some(bit)) => label.bits |= bit_mask(bit),
                (IntegrityLevel::Trusted, None) => {
                    label.overflow.insert(id.clone());
                }
            }
        }
        Ok(self.normalize(&label))
    }

    /// The least upper bound of both labels.
    #[must_use]
    pub fn join(&self, left: &LabelSet, right: &LabelSet) -> LabelSet {
        self.normalize(&LabelSet {
            level: left.level.max(right.level),
            bits: left.bits | right.bits,
            overflow: left.overflow.union(&right.overflow).cloned().collect(),
            local_only: left.local_only || right.local_only,
            integrity: integrity_join(left.integrity, right.integrity),
        })
    }

    /// Whether `from` may flow to `to` without declassification or endorsement.
    #[must_use]
    pub fn flows_to(&self, from: &LabelSet, to: &LabelSet) -> bool {
        from.level <= to.level
            && (!from.local_only || to.local_only)
            && integrity_flows_to(from.integrity, to.integrity)
            && (from.bits & !self.cover_mask(to.bits)) == 0
            && from
                .overflow
                .iter()
                .all(|child| self.ids(to).any(|g| covers(g.as_str(), child.as_str())))
    }

    /// `label` raised to trusted by an approved endorsement; confidentiality kept.
    #[must_use]
    pub fn endorse(label: &LabelSet) -> LabelSet {
        LabelSet {
            integrity: IntegrityLevel::Trusted,
            ..label.clone()
        }
    }

    /// The marking ids `label` names.
    pub fn ids<'a>(&'a self, label: &'a LabelSet) -> impl Iterator<Item = &'a MarkingId> + 'a {
        set_bits(label.bits)
            .filter_map(move |bit| self.by_bit.get(usize::try_from(bit).ok()?))
            .chain(&label.overflow)
    }

    pub(crate) fn declared_ids(&self) -> impl Iterator<Item = &MarkingId> {
        self.entries.keys()
    }

    fn cover_mask(&self, bits: u64) -> u64 {
        set_bits(bits).fold(0, |mask, bit| {
            let closure = usize::try_from(bit).ok().and_then(|i| self.closure.get(i));
            mask | closure.copied().unwrap_or(0)
        })
    }

    /// `label` with every compartment strictly covered by another dropped.
    #[must_use]
    pub fn normalize(&self, label: &LabelSet) -> LabelSet {
        let ids: BTreeSet<&MarkingId> = self.ids(label).collect();
        let covered = |child: &MarkingId| {
            ids.iter()
                .any(|p| *p != child && covers(p.as_str(), child.as_str()))
        };
        let bits = set_bits(label.bits).fold(0, |mask, bit| {
            let drop_bit = usize::try_from(bit)
                .ok()
                .and_then(|i| self.by_bit.get(i))
                .is_some_and(covered);
            if drop_bit { mask } else { mask | bit_mask(bit) }
        });
        LabelSet {
            level: label.level,
            bits,
            overflow: label
                .overflow
                .iter()
                .filter(|id| !covered(id))
                .cloned()
                .collect(),
            local_only: label.local_only,
            integrity: label.integrity,
        }
    }
}

#[cfg(test)]
mod tests {
    use norn_ir::{MarkingId, MarkingIr, MarkingSeverity, MaskPolicy};
    use norn_testkit::hegel::generators as gs;

    use super::LabelCatalog;
    use crate::ifc::ClassificationLabel;

    fn catalog() -> Vec<MarkingIr> {
        let tail = ["pii", "pii.contact", "pii.contact.phone", "local_only.ssn"];
        let ids = (0..62)
            .map(|n| format!("a{n:02}"))
            .chain(tail.map(str::to_owned))
            .chain(["zz", "zz.a", "zz.a.b"].map(str::to_owned));
        ids.zip(
            [MarkingSeverity::Low, MarkingSeverity::High]
                .into_iter()
                .cycle(),
        )
        .map(|(id, severity)| MarkingIr {
            category: id.split('.').next().unwrap_or_default().to_owned(),
            id: MarkingId(id.clone()),
            label: id,
            severity,
            mask: MaskPolicy::Null {},
        })
        .collect()
    }

    #[test]
    fn lattice_agrees_with_the_v1_label_order_and_joins_least_upper_bounds() {
        crate::hegel(256, |tc| {
            let marks = || gs::btree_sets(crate::ints(0_usize, 68)).max_size(4);
            let (left, right) = (tc.draw(marks()), tc.draw(marks()));
            let markings = catalog();
            let compiled = LabelCatalog::new(&markings);
            let pick = |set: &std::collections::BTreeSet<usize>| {
                let chosen: Vec<&MarkingIr> = set.iter().map(|i| &markings[*i]).collect();
                let v1 = chosen
                    .iter()
                    .fold(ClassificationLabel::default(), |acc, m| {
                        acc.join(&ClassificationLabel::from_marking(m))
                    });
                (
                    v1,
                    compiled
                        .label(chosen.iter().map(|m| &m.id))
                        .expect("declared"),
                )
            };
            let ((v1_left, left), (v1_right, right)) = (pick(&left), pick(&right));
            assert_eq!(
                compiled.flows_to(&left, &right),
                v1_left.flows_to(&v1_right)
            );
            let joined = compiled.join(&left, &right);
            assert!(compiled.flows_to(&left, &joined) && compiled.flows_to(&right, &joined));
            assert_eq!(&joined, &compiled.join(&right, &left));
            assert_eq!(
                compiled.flows_to(&joined, &left),
                v1_left.join(&v1_right).flows_to(&v1_left)
            );
        });
    }
}
