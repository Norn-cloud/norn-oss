#![doc = " Bit-packed flat state representation for `norn-mc`."]
#![doc = ""]
#![doc = " Packs every object's presence + [`ClaimStatus`], bounded lifecycle clock, and"]
#![doc = " bounded fields into a fixed-width `[u64; W]` slice stored contiguously in a"]
#![doc = " single `Vec<u64>` arena. Counterexamples are decoded back to exact [`McState`]"]
#![doc = " values and verified by replay through `norn-core`."]

use std::collections::BTreeMap;

use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;

use crate::model::{FieldDomain, FieldValue, McModel};
use crate::state::{ClaimStatus, Instance, McState};

#[derive(Debug, Clone)]
enum PackedFieldDomain {
    Bool,
    Int { min: i64 },
    Enum { values: Vec<String> },
}

#[derive(Debug, Clone)]
struct PackedField {
    property: PropertyId,
    bit_offset: usize,
    bit_width: u32,
    domain: PackedFieldDomain,
}

#[derive(Debug, Clone)]
struct PackedObject {
    claim: ClaimRef,
    #[doc = " 2 bits: 0 = Absent, 1 = Live, 2 = Pinned, 3 = Consumed."]
    claim_bit_offset: usize,
    clock_bit_offset: usize,
    clock_bit_width: u32,
    fields: Vec<PackedField>,
}

#[doc = " Static bit-packing schema derived once per compiled [`McModel`]."]
#[derive(Debug, Clone)]
pub(crate) struct CompactLayout {
    objects: Vec<PackedObject>,
    object_index: BTreeMap<ClaimRef, usize>,
    words_per_state: usize,
}

const fn bits_for_span(span: u64) -> u32 {
    if span == 0 {
        0
    } else if span == u64::MAX {
        64
    } else {
        64_u32.saturating_sub(span.leading_zeros())
    }
}

fn read_bits(words: &[u64], bit_offset: usize, bit_width: u32) -> u64 {
    if bit_width == 0 {
        return 0;
    }
    let word_idx = bit_offset >> 6;
    let bit_in_word = u32::try_from(bit_offset & 63).unwrap_or(0);
    let mask = if bit_width >= 64 {
        u64::MAX
    } else {
        (1_u64 << bit_width).wrapping_sub(1)
    };
    let low = words.get(word_idx).copied().unwrap_or(0) >> bit_in_word;
    if bit_in_word.saturating_add(bit_width) <= 64 {
        low & mask
    } else {
        let high_shift = 64_u32.saturating_sub(bit_in_word);
        let high = words.get(word_idx.saturating_add(1)).copied().unwrap_or(0);
        (low | (high << high_shift)) & mask
    }
}

fn write_bits(words: &mut [u64], bit_offset: usize, bit_width: u32, value: u64) {
    if bit_width == 0 {
        return;
    }
    let word_idx = bit_offset >> 6;
    let bit_in_word = u32::try_from(bit_offset & 63).unwrap_or(0);
    let mask = if bit_width >= 64 {
        u64::MAX
    } else {
        (1_u64 << bit_width).wrapping_sub(1)
    };
    let v = value & mask;
    if let Some(slot) = words.get_mut(word_idx) {
        *slot &= !(mask << bit_in_word);
        *slot |= v << bit_in_word;
    }
    if bit_in_word.saturating_add(bit_width) > 64 {
        let high_shift = 64_u32.saturating_sub(bit_in_word);
        let high_mask = mask >> high_shift;
        if let Some(slot) = words.get_mut(word_idx.saturating_add(1)) {
            *slot &= !high_mask;
            *slot |= v >> high_shift;
        }
    }
}

impl CompactLayout {
    pub(crate) fn new(model: &McModel, universe: &[ClaimRef]) -> Self {
        let mut cursor = 0_usize;
        let mut objects = Vec::with_capacity(universe.len());
        let mut object_index = BTreeMap::new();

        for (idx, claim) in universe.iter().enumerate() {
            object_index.insert(claim.clone(), idx);
            let claim_bit_offset = cursor;
            cursor = cursor.saturating_add(2);

            let max_timer = model.lifecycle_of(claim).map_or(0_u32, |lc| {
                lc.transitions
                    .iter()
                    .filter_map(|t| t.timer_ticks)
                    .max()
                    .unwrap_or(0)
            });
            let clock_bit_width = bits_for_span(u64::from(max_timer));
            let clock_bit_offset = cursor;
            cursor = cursor.saturating_add(usize::try_from(clock_bit_width).unwrap_or(0));

            let mut fields = Vec::new();
            if let Ok(ty) = model.type_of(claim) {
                for (property, spec) in &ty.fields {
                    let (bit_width, domain) = match &spec.domain {
                        FieldDomain::Bool => (1_u32, PackedFieldDomain::Bool),
                        FieldDomain::Int { lo, hi } => {
                            let span = hi.abs_diff(*lo);
                            (bits_for_span(span), PackedFieldDomain::Int { min: *lo })
                        }
                        FieldDomain::Enum(values) => {
                            let mut vals: Vec<String> = values.iter().cloned().collect();
                            if let Some(lc) = &ty.lifecycle
                                && lc.property == *property
                            {
                                for tr in &lc.transitions {
                                    if !vals.contains(&tr.to) {
                                        vals.push(tr.to.clone());
                                    }
                                }
                            }
                            let span = u64::try_from(vals.len().saturating_sub(1)).unwrap_or(0);
                            (
                                bits_for_span(span),
                                PackedFieldDomain::Enum { values: vals },
                            )
                        }
                    };
                    let bit_offset = cursor;
                    cursor = cursor.saturating_add(usize::try_from(bit_width).unwrap_or(0));
                    fields.push(PackedField {
                        property: property.clone(),
                        bit_offset,
                        bit_width,
                        domain,
                    });
                }
            }

            objects.push(PackedObject {
                claim: claim.clone(),
                claim_bit_offset,
                clock_bit_offset,
                clock_bit_width,
                fields,
            });
        }

        let words_per_state = cursor.div_ceil(64).max(1);
        Self {
            objects,
            object_index,
            words_per_state,
        }
    }

    pub(crate) const fn words_per_state(&self) -> usize {
        self.words_per_state
    }

    pub(crate) fn object_id(&self, claim: &ClaimRef) -> Option<usize> {
        self.object_index.get(claim).copied()
    }

    pub(crate) fn contains_all<'a>(&self, claims: impl IntoIterator<Item = &'a ClaimRef>) -> bool {
        claims
            .into_iter()
            .all(|claim| self.object_index.contains_key(claim))
    }

    #[doc = " Encode `state` into `out` (must have length `words_per_state`)."]
    pub(crate) fn encode(&self, state: &McState, out: &mut [u64]) {
        out.fill(0);
        for obj in &self.objects {
            let Some(instance) = state.instance(&obj.claim) else {
                continue;
            };
            let claim_tag = match instance.claim {
                ClaimStatus::Live => 1_u64,
                ClaimStatus::Pinned => 2_u64,
                ClaimStatus::Consumed => 3_u64,
            };
            write_bits(out, obj.claim_bit_offset, 2, claim_tag);
            write_bits(
                out,
                obj.clock_bit_offset,
                obj.clock_bit_width,
                u64::from(instance.clock),
            );
            for field in &obj.fields {
                let Some(value) = instance.fields.get(&field.property) else {
                    continue;
                };
                let encoded = match (&field.domain, value) {
                    (PackedFieldDomain::Bool, FieldValue::Bool(flag)) => u64::from(*flag),
                    (PackedFieldDomain::Int { min }, FieldValue::Int(number)) => {
                        number.cast_unsigned().wrapping_sub(min.cast_unsigned())
                    }
                    (PackedFieldDomain::Enum { values }, FieldValue::Enum(text)) => values
                        .iter()
                        .position(|candidate| candidate == text)
                        .and_then(|pos| u64::try_from(pos).ok())
                        .unwrap_or(0),
                    _ => 0,
                };
                write_bits(out, field.bit_offset, field.bit_width, encoded);
            }
        }
    }

    #[doc = " Decode a packed `[u64; W]` slice back into an exact [`McState`]."]
    pub(crate) fn decode(&self, words: &[u64]) -> McState {
        let mut state = McState::default();
        for obj in &self.objects {
            let claim_tag = read_bits(words, obj.claim_bit_offset, 2);
            let claim = match claim_tag {
                1 => ClaimStatus::Live,
                2 => ClaimStatus::Pinned,
                3 => ClaimStatus::Consumed,
                _ => continue,
            };
            let clock = u32::try_from(read_bits(words, obj.clock_bit_offset, obj.clock_bit_width))
                .unwrap_or(0);
            let mut fields = BTreeMap::new();
            for field in &obj.fields {
                let raw = read_bits(words, field.bit_offset, field.bit_width);
                let value = match &field.domain {
                    PackedFieldDomain::Bool => FieldValue::Bool(raw != 0),
                    PackedFieldDomain::Int { min } => {
                        FieldValue::Int(min.cast_unsigned().wrapping_add(raw).cast_signed())
                    }
                    PackedFieldDomain::Enum { values } => {
                        let idx = usize::try_from(raw).unwrap_or(0);
                        FieldValue::Enum(values.get(idx).cloned().unwrap_or_default())
                    }
                };
                fields.insert(field.property.clone(), value);
            }
            state.insert(
                &obj.claim,
                Instance {
                    claim,
                    clock,
                    fields,
                },
            );
        }
        state
    }

    #[doc = " O(1) check whether `obj_id` is present and not consumed, without decoding `McState`."]
    pub(crate) fn is_undischarged(&self, words: &[u64], obj_id: usize) -> bool {
        let Some(obj) = self.objects.get(obj_id) else {
            return false;
        };
        let tag = read_bits(words, obj.claim_bit_offset, 2);
        tag == 1 || tag == 2
    }
}

#[doc = " Fast deterministic `SplitMix64` hash over a packed `&[u64]` state slice."]
#[inline]
pub(crate) fn hash_words(words: &[u64]) -> u64 {
    let mut hash = 0x9e37_79b9_7f4a_7c15_u64 ^ u64::try_from(words.len()).unwrap_or(0);
    for &word in words {
        let mut z = word.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        hash ^= z;
        hash = hash.rotate_left(27).wrapping_mul(0x94d0_49bb_1331_11eb);
    }
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^ (hash >> 31)
}
