use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::integrity::{integrity_flows_to, integrity_join};
use norn_ir::v2::label::{IntegrityLevel, LabelSet, UNTRUSTED_MARKING};
use norn_ir::{MarkingId, MarkingIr, MarkingSeverity};

use crate::ifc::{ClassificationLabel, flow_core};

const BIT_WIDTH: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMarking(pub MarkingId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    level: u8,
    local_only: bool,
    integrity: IntegrityLevel,
    bit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelCatalog {
    entries: BTreeMap<MarkingId, Entry>,
    by_bit: Vec<MarkingId>,
    closure: Vec<u64>,
}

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
    #[must_use]
    pub fn new<'a>(markings: impl IntoIterator<Item = &'a MarkingIr>) -> Self {
        let mut entries: BTreeMap<MarkingId, Entry> = markings
            .into_iter()
            .map(|marking| {
                let entry = Entry {
                    level: severity_level(marking.severity),
                    local_only: ClassificationLabel::from_marking(marking).local_only(),
                    integrity: if flow_core::covers(UNTRUSTED_MARKING, marking.id.as_str())
                        || flow_core::covers(UNTRUSTED_MARKING, &marking.category)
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
        let bit_paths: Vec<&str> = by_bit.iter().map(MarkingId::as_str).collect();
        let closure = flow_core::closure_rows(&bit_paths);
        Self {
            entries,
            by_bit,
            closure,
        }
    }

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

    pub fn reading_label<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a MarkingId>,
    ) -> Result<LabelSet, UnknownMarking> {
        let ids: BTreeSet<&MarkingId> = ids.into_iter().collect();
        let mut label = self.label(ids.iter().copied())?;
        let untrusted = ids.into_iter().filter(|id| self.untrusted(id));
        label.overflow.extend(untrusted.cloned());
        Ok(self.normalize(&label))
    }

    pub fn clearance_label<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a MarkingId>,
    ) -> Result<LabelSet, UnknownMarking> {
        Ok(LabelSet {
            integrity: IntegrityLevel::Untrusted,
            ..self.reading_label(ids)?
        })
    }

    #[must_use]
    pub fn writing_label(&self, label: &LabelSet) -> LabelSet {
        let mut written = label.clone();
        written.overflow.retain(|id| !self.untrusted(id));
        written
    }

    #[must_use]
    pub fn closed_label<'a>(&self, ids: impl IntoIterator<Item = &'a MarkingId>) -> LabelSet {
        let (known, unknown): (Vec<_>, Vec<_>) = ids
            .into_iter()
            .partition(|id| self.entries.contains_key(*id));
        let mut label = self.reading_label(known).unwrap_or_default();
        label.overflow.extend(unknown.into_iter().cloned());
        label
    }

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

    #[must_use]
    pub fn flows_to(&self, from: &LabelSet, to: &LabelSet) -> bool {
        from.level <= to.level
            && (!from.local_only || to.local_only)
            && integrity_flows_to(from.integrity, to.integrity)
            && super::coverage_core::covers_bits(from.bits, to.bits, &self.closure)
            && from
                .overflow
                .iter()
                .all(|child| self.ids(to).any(|grant| self.covers(grant, child)))
    }

    fn untrusted(&self, id: &MarkingId) -> bool {
        self.entries
            .get(id)
            .is_some_and(|entry| matches!(entry.integrity, IntegrityLevel::Untrusted))
    }

    fn covers(&self, grant: &MarkingId, child: &MarkingId) -> bool {
        flow_core::covers(grant.as_str(), child.as_str())
            && (self.untrusted(child) || !self.untrusted(grant))
    }

    #[must_use]
    pub fn endorse(label: &LabelSet) -> LabelSet {
        LabelSet {
            integrity: IntegrityLevel::Trusted,
            ..label.clone()
        }
    }

    pub fn ids<'a>(&'a self, label: &'a LabelSet) -> impl Iterator<Item = &'a MarkingId> + 'a {
        set_bits(label.bits)
            .filter_map(move |bit| self.by_bit.get(usize::try_from(bit).ok()?))
            .chain(&label.overflow)
    }

    pub fn declared_ids(&self) -> impl Iterator<Item = &MarkingId> {
        self.entries.keys()
    }

    #[must_use]
    pub fn normalize(&self, label: &LabelSet) -> LabelSet {
        if label.overflow.is_empty() {
            return LabelSet {
                bits: if label.bits.count_ones() < 2 {
                    label.bits
                } else {
                    super::normalize_core::normalize_bits(label.bits, &self.closure)
                },
                level: label.level,
                overflow: BTreeSet::new(),
                local_only: label.local_only,
                integrity: label.integrity,
            };
        }
        let ids: BTreeSet<&MarkingId> = self.ids(label).collect();
        let strictly_covered = |child: &MarkingId| {
            ids.iter()
                .any(|parent| *parent != child && self.covers(parent, child))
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

    #[test]
    fn normalization_keeps_exactly_the_uncovered_paths() {
        let names = ["a", "a.b", "a.b.c", "a.bc", "x.child", "資料", "資料.住所"];
        let marks = names.map(|name| marking(name, MarkingSeverity::Low));
        let catalog = LabelCatalog::new(&marks);
        norn_testkit::finite::check_property(0_u64..128, |selected| {
            for high in [0_u64, 1_u64 << 63] {
                for spill in [None, Some("x"), Some("a.b.c.other"), Some("資料室")] {
                    let mut label = super::LabelSet {
                        bits: selected | high,
                        level: 4,
                        local_only: true,
                        integrity: super::IntegrityLevel::Untrusted,
                        ..super::LabelSet::default()
                    };
                    if let Some(name) = spill {
                        label.overflow.insert(MarkingId(name.into()));
                    }
                    let chosen = names
                        .iter()
                        .copied()
                        .enumerate()
                        .filter(|(index, _)| selected & (1_u64 << index) != 0)
                        .map(|(_, name)| name);
                    let covered = |child: &str| {
                        chosen.clone().chain(spill).any(|parent| {
                            child
                                .strip_prefix(parent)
                                .is_some_and(|tail| tail.starts_with('.'))
                        })
                    };
                    let mut expected = label.clone();
                    for (index, child) in names.iter().enumerate() {
                        if covered(child) {
                            expected.bits &= !(1_u64 << index);
                        }
                    }
                    expected.overflow.retain(|name| !covered(name.as_str()));
                    let normalized = catalog.normalize(&label);
                    assert_eq!(normalized, expected);
                    assert_eq!(catalog.normalize(&normalized), expected);
                }
            }
        });
    }

    #[test]
    fn an_inline_child_in_the_high_bit_keeps_its_classification() {
        let marks: Vec<_> = (0..62)
            .map(|id| marking(&format!("a{id:02}"), MarkingSeverity::Low))
            .chain([
                marking("z", MarkingSeverity::Low),
                marking("z.child", MarkingSeverity::Critical),
            ])
            .collect();
        let catalog = LabelCatalog::new(&marks);
        norn_testkit::finite::check_property([false, true], |select_parent| {
            let child = MarkingId("z.child".into());
            let parent = MarkingId("z".into());
            let ids = std::iter::once(&child).chain(select_parent.then_some(&parent));
            let label = catalog.label(ids).unwrap();
            assert_eq!(
                label.bits,
                if select_parent {
                    1_u64 << 62
                } else {
                    1_u64 << 63
                }
            );
            assert_eq!(label.level, 4);
            assert!(label.overflow.is_empty());
        });
    }

    #[test]
    fn a_reading_label_follows_name_severity_trust_and_place() {
        let declared = [
            ("pii", "desk", MarkingSeverity::Critical, false, false),
            ("pii.phone", "local_only", MarkingSeverity::Low, false, true),
            ("pii.raw", "untrusted", MarkingSeverity::Low, true, false),
            ("local_only.note", "desk", MarkingSeverity::Low, false, true),
            ("untrusted.a", "desk", MarkingSeverity::Low, true, false),
            ("untrusted.a.x", "desk", MarkingSeverity::High, true, false),
            ("yard", "untrusted", MarkingSeverity::High, true, false),
            ("yard.c", "desk", MarkingSeverity::Low, false, false),
        ];
        let named = declared.map(|(id, category, severity, _, _)| MarkingIr {
            category: category.to_owned(),
            ..marking(id, severity)
        });
        let filler = (0..64).map(|n| marking(&format!("a{n:02}"), MarkingSeverity::Low));
        let wide: Vec<_> = filler.chain(named.clone()).collect();
        let catalogs = [LabelCatalog::new(&named), LabelCatalog::new(&wide)];
        let chosen = |selected: u8| {
            declared
                .into_iter()
                .enumerate()
                .filter(move |(index, _)| selected & (1_u8 << index) != 0)
                .map(|(_, entry)| entry)
        };
        let under = |parent: &str, child: &str| {
            child
                .strip_prefix(parent)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('.'))
        };
        let opens = |needed: u8, held: u8| {
            chosen(needed).all(|(id, _, severity, untrusted, local)| {
                chosen(held)
                    .any(|(grant, _, _, other, _)| under(grant, id) && (untrusted || !other))
                    && chosen(held).any(|(_, _, most, _, _)| most >= severity)
                    && (!untrusted || chosen(held).any(|(_, _, _, other, _)| other))
                    && (!local || chosen(held).any(|(_, _, _, _, other)| other))
            })
        };
        let ids = |selected: u8| -> Vec<MarkingId> {
            chosen(selected)
                .map(|(id, ..)| MarkingId(id.to_owned()))
                .collect()
        };
        let plains = catalogs.each_ref().map(|catalog| -> Vec<_> {
            (0_u8..=255)
                .map(|selected| catalog.label(&ids(selected)).expect("declared"))
                .collect()
        });
        norn_testkit::finite::check_property(0_u8..=255, |needed| {
            for (catalog, plain) in catalogs.iter().zip(&plains) {
                let read = |selected: u8| catalog.reading_label(&ids(selected)).expect("declared");
                let field = read(needed);
                let written = catalog.writing_label(&field);
                assert_eq!(catalog.normalize(&field), field);
                for (held, closed) in (0_u8..=255).zip(plain) {
                    let rights = read(held);
                    assert_eq!(
                        catalog.flows_to(&field, &rights),
                        opens(needed, held),
                        "{needed:08b} {held:08b}"
                    );
                    let both = catalog.join(&field, &rights);
                    assert_eq!(both, read(needed | held));
                    assert_eq!(
                        catalog.writing_label(&both),
                        plain[usize::from(needed | held)]
                    );
                    assert_eq!(
                        catalog.flows_to(&written, &rights),
                        catalog.flows_to(&plain[usize::from(needed)], closed)
                    );
                }
            }
        });
    }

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

    fn marking(id: &str, severity: MarkingSeverity) -> MarkingIr {
        MarkingIr {
            category: id.split('.').next().unwrap_or_default().to_owned(),
            id: MarkingId(id.to_owned()),
            label: id.to_owned(),
            severity,
            mask: MaskPolicy::Null {},
        }
    }

    #[test]
    fn dotted_hierarchy_requires_a_segment_boundary_for_unicode_ids() {
        let parent = "資料.顧客";
        let child = "資料.顧客.住所";
        let sibling = "資料.顧客情報";
        let marks = [
            marking(parent, MarkingSeverity::Low),
            marking(child, MarkingSeverity::Low),
            marking(sibling, MarkingSeverity::Low),
        ];
        let catalog = LabelCatalog::new(&marks);
        let label = |id: &str| catalog.label([&MarkingId(id.to_owned())]);

        assert!(catalog.flows_to(&label(child).unwrap(), &label(parent).unwrap()));
        assert!(!catalog.flows_to(&label(sibling).unwrap(), &label(parent).unwrap()));

        let v1_parent = ClassificationLabel::new(
            crate::ifc::ClassificationLevel::Low,
            [parent.to_owned()],
            false,
        );
        let v1_child = ClassificationLabel::new(
            crate::ifc::ClassificationLevel::Low,
            [child.to_owned()],
            false,
        );
        let v1_sibling = ClassificationLabel::new(
            crate::ifc::ClassificationLevel::Low,
            [sibling.to_owned()],
            false,
        );
        assert!(v1_child.flows_to(&v1_parent));
        assert!(!v1_sibling.flows_to(&v1_parent));
    }

    #[test]
    fn every_child_compartment_must_have_a_grant() {
        let marks = [
            marking("α.個人", MarkingSeverity::Low),
            marking("β.医療", MarkingSeverity::Low),
            marking("α", MarkingSeverity::Low),
            marking("β", MarkingSeverity::Low),
        ];
        let catalog = LabelCatalog::new(&marks);
        let label = |ids: &[&str]| {
            let ids: Vec<_> = ids.iter().map(|id| MarkingId((*id).to_owned())).collect();
            catalog.label(ids.iter())
        };

        assert!(catalog.flows_to(
            &label(&["α.個人", "β.医療"]).unwrap(),
            &label(&["α", "β"]).unwrap(),
        ));
        assert!(!catalog.flows_to(
            &label(&["α.個人", "β.医療"]).unwrap(),
            &label(&["α"]).unwrap(),
        ));
    }

    #[test]
    fn duplicate_markings_normalize_and_level_locality_and_exact_grants_are_enforced() {
        let marks = [
            marking("local_only.secret", MarkingSeverity::Low),
            marking("local_only.secrets", MarkingSeverity::Low),
        ];
        let catalog = LabelCatalog::new(&marks);
        let id = MarkingId("local_only.secret".to_owned());
        let once = catalog.label([&id]).unwrap();
        let repeated = catalog.label([&id, &id]).unwrap();
        assert_eq!(once, repeated);

        let mut high_local_grant = once.clone();
        high_local_grant.level = 4;
        assert!(catalog.flows_to(&once, &high_local_grant));
        assert!(!catalog.flows_to(&high_local_grant, &once));

        let mut non_local_grant = high_local_grant;
        non_local_grant.local_only = false;
        assert!(!catalog.flows_to(&once, &non_local_grant));

        let sibling = catalog
            .label([&MarkingId("local_only.secrets".to_owned())])
            .unwrap();
        assert!(!catalog.flows_to(&once, &sibling));
    }

    #[test]
    fn hierarchy_is_preserved_across_the_compiled_mask_boundary() {
        let marks: Vec<_> = (0..63)
            .map(|index| marking(&format!("a{index:02}"), MarkingSeverity::Low))
            .chain([
                marking("m", MarkingSeverity::Low),
                marking("m.子", MarkingSeverity::Low),
                marking("族.親X", MarkingSeverity::Low),
                marking("族.親", MarkingSeverity::Low),
                marking("族.親.子", MarkingSeverity::Low),
            ])
            .collect();
        let catalog = LabelCatalog::new(&marks);
        let label = |id: &str| catalog.label([&MarkingId(id.to_owned())]).unwrap();

        let parent = label("m");
        let child = label("m.子");
        assert_eq!(parent.bits, 1_u64 << 63);
        assert!(child.overflow.contains(&MarkingId("m.子".to_owned())));
        assert!(catalog.flows_to(&child, &parent));
        assert!(catalog.flows_to(&label("族.親.子"), &label("族.親")));
        assert!(!catalog.flows_to(&label("族.親.子"), &label("族.親X")));
    }
}
