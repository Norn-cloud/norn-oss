#![doc = " The concrete four-axis label lattice over [`LabelSet`]: classification"]
#![doc = " level, hierarchical dot-delimited marking compartments, `local_only`"]
#![doc = " residency and integrity."]
#![doc = ""]
#![doc = " A [`LabelCatalog`] compiles the admitted marking catalog once. A marking"]
#![doc = " under the reserved [`UNTRUSTED_MARKING`] id or category stamps"]
#![doc = " [`IntegrityLevel::Untrusted`] and is no compartment, but still raises the"]
#![doc = " label's level and `local_only` residency. The first 64 other"]
#![doc = " marking ids in id order own a bit; the rest live in the label's `overflow`"]
#![doc = " set. An ancestor id sorts before its descendants, so the bitted ids are"]
#![doc = " closed under ancestors and a bitted marking is only ever covered by a"]
#![doc = " bitted grant. Each bit carries the precompiled closure mask of the bits it"]
#![doc = " covers (itself and its descendants), which makes the common `flows_to`"]
#![doc = " check two mask operations."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::integrity::{integrity_flows_to, integrity_join};
use norn_ir::v2::label::{IntegrityLevel, LabelSet, UNTRUSTED_MARKING};
use norn_ir::{MarkingId, MarkingIr, MarkingSeverity};

use crate::ifc::ClassificationLabel;

const BIT_WIDTH: u32 = 64;

#[doc = " A marking a label names that the catalog does not declare."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMarking(pub MarkingId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    level: u8,
    local_only: bool,
    integrity: IntegrityLevel,
    bit: Option<u32>,
}

#[doc = " The admitted marking catalog compiled for [`LabelSet`] lattice operations."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelCatalog {
    entries: BTreeMap<MarkingId, Entry>,
    by_bit: Vec<MarkingId>,
    closure: Vec<u64>,
}

#[doc = " The [`LabelSet::level`] code of a marking severity; `0` is public."]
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

fn covers(parent: &str, child: &str) -> bool {
    parent == child
        || child
            .strip_prefix(parent)
            .is_some_and(|suffix| suffix.starts_with('.'))
}

impl LabelCatalog {
    #[doc = " Compile `markings`; a repeated id keeps its last declaration."]
    #[must_use]
    pub fn new<'a>(markings: impl IntoIterator<Item = &'a MarkingIr>) -> Self {
        let mut entries: BTreeMap<MarkingId, Entry> = markings
            .into_iter()
            .map(|marking| {
                let entry = Entry {
                    level: severity_level(marking.severity),
                    local_only: ClassificationLabel::from_marking(marking).local_only(),
                    integrity: if covers(UNTRUSTED_MARKING, marking.id.as_str())
                        || covers(UNTRUSTED_MARKING, &marking.category)
                    {
                        IntegrityLevel::Untrusted
                    } else {
                        IntegrityLevel::Trusted
                    },
                    bit: None,
                };
                (marking.id.clone(), entry)
            })
            .collect();
        let by_bit: Vec<MarkingId> = entries
            .iter()
            .filter(|(_, entry)| matches!(entry.integrity, IntegrityLevel::Trusted))
            .map(|(id, _)| id)
            .take(usize::try_from(BIT_WIDTH).unwrap_or(usize::MAX))
            .cloned()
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

    #[doc = " The label of a value carrying every one of `ids`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`UnknownMarking`] for the first id the catalog does not declare."]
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

    #[doc = " The least upper bound of both labels."]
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

    #[doc = " Whether `from` may flow to `to` without declassification or"]
    #[doc = " endorsement: no higher level, no `local_only` escape, no untrusted"]
    #[doc = " value into a trusted sink, and every compartment of `from` covered by a"]
    #[doc = " compartment of `to`. A bit the catalog does not own is never covered."]
    #[must_use]
    pub fn flows_to(&self, from: &LabelSet, to: &LabelSet) -> bool {
        from.level <= to.level
            && (!from.local_only || to.local_only)
            && integrity_flows_to(from.integrity, to.integrity)
            && (from.bits & !self.cover_mask(to.bits)) == 0
            && from.overflow.iter().all(|child| {
                self.ids(to)
                    .any(|grant| covers(grant.as_str(), child.as_str()))
            })
    }

    #[doc = " `label` raised to trusted by an approved endorsement; every"]
    #[doc = " confidentiality axis is kept."]
    #[must_use]
    pub fn endorse(label: &LabelSet) -> LabelSet {
        LabelSet {
            integrity: IntegrityLevel::Trusted,
            ..label.clone()
        }
    }

    #[doc = " The marking ids `label` names."]
    pub fn ids<'a>(&'a self, label: &'a LabelSet) -> impl Iterator<Item = &'a MarkingId> + 'a {
        set_bits(label.bits)
            .filter_map(move |bit| self.by_bit.get(usize::try_from(bit).ok()?))
            .chain(&label.overflow)
    }

    #[doc = " Every declared marking id in the catalog, before hierarchical normalization."]
    pub(crate) fn declared_ids(&self) -> impl Iterator<Item = &MarkingId> {
        self.entries.keys()
    }

    fn cover_mask(&self, bits: u64) -> u64 {
        set_bits(bits).fold(0, |mask, bit| {
            let closure = usize::try_from(bit)
                .ok()
                .and_then(|index| self.closure.get(index));
            mask | closure.copied().unwrap_or(0)
        })
    }

    #[doc = " `label` with every compartment strictly covered by another dropped;"]
    #[doc = " level, residency and integrity are kept."]
    #[must_use]
    pub fn normalize(&self, label: &LabelSet) -> LabelSet {
        let ids: BTreeSet<&MarkingId> = self.ids(label).collect();
        let strictly_covered = |child: &MarkingId| {
            ids.iter()
                .any(|parent| *parent != child && covers(parent.as_str(), child.as_str()))
        };
        let bits = set_bits(label.bits).fold(0, |mask, bit| {
            let covered = usize::try_from(bit)
                .ok()
                .and_then(|index| self.by_bit.get(index))
                .is_some_and(&strictly_covered);
            if covered { mask } else { mask | bit_mask(bit) }
        });
        let overflow = label
            .overflow
            .iter()
            .filter(|id| !strictly_covered(id))
            .cloned()
            .collect();
        LabelSet {
            level: label.level,
            bits,
            overflow,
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
            .chain(tail.map(str::to_owned));
        let ids = ids.chain(["zz", "zz.a", "zz.a.b"].map(str::to_owned));
        let severities = [MarkingSeverity::Low, MarkingSeverity::High];
        ids.zip(severities.into_iter().cycle())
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
                let join = |acc: ClassificationLabel, m: &&MarkingIr| {
                    acc.join(&ClassificationLabel::from_marking(m))
                };
                let v1 = chosen.iter().fold(ClassificationLabel::default(), join);
                let compiled = compiled.label(chosen.iter().map(|m| &m.id));
                (v1, compiled.expect("declared"))
            };
            let ((v1_left, left), (v1_right, right)) = (pick(&left), pick(&right));
            let flows = compiled.flows_to(&left, &right);
            assert_eq!(flows, v1_left.flows_to(&v1_right));
            let joined = compiled.join(&left, &right);
            assert!(compiled.flows_to(&left, &joined) && compiled.flows_to(&right, &joined));
            assert_eq!(&joined, &compiled.join(&right, &left));
            let back = compiled.flows_to(&joined, &left);
            assert_eq!(back, v1_left.join(&v1_right).flows_to(&v1_left));
        });
    }
}
