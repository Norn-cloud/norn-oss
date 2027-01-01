use std::collections::BTreeMap;

use norn_ir::PropertyId;
use norn_ir::v2::claims::ClaimRef;

use crate::compact_core::{
    Domain, Frame, Image, Raw, Shape, Slot, Span, pack, plan, read_bits, unpack,
};
use crate::model::{FieldDomain, FieldValue, McError, McModel};
use crate::state::{ClaimStatus, Instance, McState};

#[derive(Debug, Clone)]
pub(crate) struct PackedObject {
    pub(crate) claim: ClaimRef,
    pub(crate) properties: Vec<PropertyId>,
}

#[derive(Debug, Clone)]
pub(crate) struct CompactLayout {
    objects: Vec<PackedObject>,
    frames: Vec<Frame>,
    object_index: BTreeMap<ClaimRef, usize>,
    words_per_state: usize,
}

const fn claim_tag(claim: ClaimStatus) -> u64 {
    match claim {
        ClaimStatus::Live => 1,
        ClaimStatus::Pinned => 2,
        ClaimStatus::Consumed => 3,
    }
}

const fn claim_status(tag: u64) -> Option<ClaimStatus> {
    match tag {
        1 => Some(ClaimStatus::Live),
        2 => Some(ClaimStatus::Pinned),
        3 => Some(ClaimStatus::Consumed),
        _ => None,
    }
}

fn raw(value: &FieldValue) -> Raw<'_> {
    match value {
        FieldValue::Bool(flag) => Raw::Bool(*flag),
        FieldValue::Int(number) => Raw::Int(*number),
        FieldValue::Enum(text) => Raw::Enum(text),
    }
}

fn owned(value: Raw<'_>) -> FieldValue {
    match value {
        Raw::Bool(flag) => FieldValue::Bool(flag),
        Raw::Int(number) => FieldValue::Int(number),
        Raw::Enum(text) => FieldValue::Enum(text.to_owned()),
    }
}

impl PackedObject {
    fn image<'s>(&self, instance: &'s Instance) -> Option<Image<'s>> {
        if instance.fields.len() != self.properties.len() {
            return None;
        }
        let values = self
            .properties
            .iter()
            .map(|property| instance.fields.get(property).map(raw))
            .collect::<Option<Vec<_>>>()?;
        Some(Image {
            claim: claim_tag(instance.claim),
            clock: instance.clock,
            values,
        })
    }
}

impl CompactLayout {
    pub(crate) fn new(model: &McModel, universe: &[ClaimRef]) -> Result<Self, McError> {
        let mut objects = Vec::with_capacity(universe.len());
        let mut shapes = Vec::with_capacity(universe.len());
        let mut object_index = BTreeMap::new();

        for (idx, claim) in universe.iter().enumerate() {
            object_index.insert(claim.clone(), idx);
            let max_clock = model.lifecycle_of(claim).map_or(0_u32, |lc| {
                lc.transitions
                    .iter()
                    .filter_map(|t| t.timer_ticks)
                    .max()
                    .unwrap_or(0)
            });
            let ty = model.type_of(claim)?;
            let mut domains = Vec::with_capacity(ty.fields.len());
            for spec in ty.fields.values() {
                domains.push(match &spec.domain {
                    FieldDomain::Bool => Domain::Bool,
                    FieldDomain::Int { lo, hi } => Domain::Int { lo: *lo, hi: *hi },
                    FieldDomain::Enum(values) => Domain::Enum {
                        values: values.iter().cloned().collect(),
                    },
                });
            }
            objects.push(PackedObject {
                claim: claim.clone(),
                properties: ty.fields.keys().cloned().collect(),
            });
            shapes.push(Shape { max_clock, domains });
        }

        let (frames, words_per_state) =
            plan(shapes).ok_or_else(|| McError::Invalid("state layout".into()))?;
        Ok(Self {
            objects,
            frames,
            object_index,
            words_per_state,
        })
    }

    pub(crate) const fn words_per_state(&self) -> usize {
        self.words_per_state
    }

    pub(crate) fn object_id(&self, claim: &ClaimRef) -> Option<usize> {
        self.object_index.get(claim).copied()
    }

    pub(crate) fn frame(&self, obj_id: usize) -> Option<&Frame> {
        self.frames.get(obj_id)
    }

    pub(crate) fn frame_for(&self, claim: &ClaimRef) -> Option<(usize, &Frame)> {
        let obj_id = self.object_id(claim)?;
        Some((obj_id, self.frames.get(obj_id)?))
    }

    pub(crate) fn slot(&self, claim: &ClaimRef, property: &PropertyId) -> Option<(Span, &Slot)> {
        let obj_id = self.object_id(claim)?;
        let object = self.objects.get(obj_id)?;
        let frame = self.frames.get(obj_id)?;
        let prop_idx = object.properties.iter().position(|p| p == property)?;
        Some((frame.claim, frame.slots.get(prop_idx)?))
    }

    pub(crate) fn objects(&self) -> &[PackedObject] {
        &self.objects
    }

    pub(crate) fn contains_all<'a>(&self, claims: impl IntoIterator<Item = &'a ClaimRef>) -> bool {
        claims
            .into_iter()
            .all(|claim| self.object_index.contains_key(claim))
    }

    pub(crate) fn encode(&self, state: &McState) -> Result<Vec<u64>, McError> {
        let outside = |claim: &ClaimRef| {
            McError::Invalid(format!("{} is outside its state layout", claim.object_id))
        };
        let mut images = Vec::with_capacity(self.objects.len());
        let mut present = 0_usize;
        for object in &self.objects {
            images.push(match state.instance(&object.claim) {
                Some(instance) => {
                    present = present.saturating_add(1);
                    Some(
                        object
                            .image(instance)
                            .ok_or_else(|| outside(&object.claim))?,
                    )
                }
                None => None,
            });
        }
        if state.objects.values().map(BTreeMap::len).sum::<usize>() != present {
            return Err(McError::Invalid("object outside the state layout".into()));
        }
        if images.len() != self.frames.len() {
            return Err(McError::Invalid("state layout".into()));
        }
        pack(&self.frames, &images, vec![0_u64; self.words_per_state]).map_err(|at| {
            self.objects.get(at).map_or_else(
                || McError::Invalid("state layout".into()),
                |object| outside(&object.claim),
            )
        })
    }

    pub(crate) fn decode(&self, words: &[u64]) -> Result<McState, McError> {
        let corrupt = || McError::Invalid("stored state is outside its layout".into());
        if words.len() != self.words_per_state {
            return Err(corrupt());
        }
        let images = unpack(&self.frames, words).ok_or_else(corrupt)?;
        let mut state = McState::default();
        for (object, image) in self.objects.iter().zip(images) {
            let Some(image) = image else {
                continue;
            };
            state.insert(
                &object.claim,
                Instance {
                    claim: claim_status(image.claim).ok_or_else(corrupt)?,
                    clock: image.clock,
                    fields: object
                        .properties
                        .iter()
                        .cloned()
                        .zip(image.values.into_iter().map(owned))
                        .collect(),
                },
            );
        }
        Ok(state)
    }

    pub(crate) fn is_undischarged(&self, words: &[u64], obj_id: usize) -> bool {
        let Some(frame) = self.frames.get(obj_id) else {
            return false;
        };
        let tag = read_bits(words, frame.claim);
        tag == 1 || tag == 2
    }
}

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
