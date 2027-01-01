use std::collections::BTreeMap;

use crate::compact::CompactLayout;
use crate::compact_core::read_bits;
use crate::packed::write_bits_in_place;

#[derive(Debug, Clone, Default)]
pub(crate) struct SymmetryPlan {
    groups: Vec<Vec<usize>>,
}

impl SymmetryPlan {
    #[must_use]
    pub(crate) fn from_layout(layout: &CompactLayout, symmetric_types: &[&str]) -> Self {
        let mut by_type: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (obj_id, obj) in layout.objects().iter().enumerate() {
            let ty = obj.claim.object_type.0.as_str();
            if symmetric_types.contains(&ty) {
                by_type.entry(ty).or_default().push(obj_id);
            }
        }
        let groups = by_type
            .into_values()
            .filter(|members| members.len() > 1)
            .collect();
        Self { groups }
    }

    #[must_use]
    pub(crate) fn canonicalize(&self, layout: &CompactLayout, mut words: Vec<u64>) -> Vec<u64> {
        for group in &self.groups {
            let mut tuples: Vec<Vec<u64>> = Vec::with_capacity(group.len());
            for &obj_id in group {
                let Some(frame) = layout.frame(obj_id) else {
                    return words;
                };
                let mut tuple = Vec::with_capacity(frame.slots.len().saturating_add(2));
                tuple.push(read_bits(&words, frame.claim));
                tuple.push(read_bits(&words, frame.clock));
                for slot in &frame.slots {
                    tuple.push(read_bits(&words, slot.span));
                }
                tuples.push(tuple);
            }
            tuples.sort();
            for (&obj_id, tuple) in group.iter().zip(&tuples) {
                let Some(frame) = layout.frame(obj_id) else {
                    return words;
                };
                if let Some(&claim_code) = tuple.first() {
                    write_bits_in_place(&mut words, frame.claim, claim_code);
                }
                if let Some(&clock_code) = tuple.get(1) {
                    write_bits_in_place(&mut words, frame.clock, clock_code);
                }
                for (slot_idx, slot) in frame.slots.iter().enumerate() {
                    if let Some(&val_code) = tuple.get(slot_idx.saturating_add(2)) {
                        write_bits_in_place(&mut words, slot.span, val_code);
                    }
                }
            }
        }
        words
    }
}
