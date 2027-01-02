use std::cmp::Ordering;
use std::collections::BTreeSet;

use norn_ir::v2::idx::{ArmId, Idx};
use norn_ir::v2::matching::{MatchTable, Pat};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};

use crate::decimal::{Round, format_units, midpoint, rescale_exact, to_units, to_units_exact};
use crate::{MatchError, MatchScrutinee, Value};

const EMPTY_RANGE: (u32, u32) = (1, 0);
const STRING_LINEAR_CUTOFF: usize = 4;
const STRING_MAX_PROBE_LEN: usize = 32;
const SPLIT_BINARY_SEARCH_CUTOFF: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
enum AtomRanges {
    Inline([(u32, u32); 2]),
    Many(Vec<(u32, u32)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AtomSet(AtomRanges);

impl Default for AtomSet {
    #[inline]
    fn default() -> Self {
        Self(AtomRanges::Inline([EMPTY_RANGE, EMPTY_RANGE]))
    }
}

impl PartialOrd for AtomSet {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AtomSet {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.ranges().cmp(other.ranges())
    }
}

pub(crate) enum SplitResult {
    Disjoint,
    Subset,
    Both(AtomSet, AtomSet),
}

enum AtomSetBuilder {
    Inline { arr: [(u32, u32); 2], len: u8 },
    Many(Vec<(u32, u32)>),
}

impl AtomSetBuilder {
    #[inline]
    fn new() -> Self {
        Self::Inline {
            arr: [EMPTY_RANGE, EMPTY_RANGE],
            len: 0,
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        match self {
            Self::Inline { len, .. } => *len == 0,
            Self::Many(vec) => vec.is_empty(),
        }
    }

    #[inline]
    fn push_range(&mut self, lo: u32, hi: u32) {
        if lo > hi {
            return;
        }
        match self {
            Self::Inline { arr, len } => match *len {
                0 => {
                    if let Some(slot) = arr.first_mut() {
                        *slot = (lo, hi);
                    }
                    *len = 1;
                }
                1 => {
                    if let Some(first) = arr.first_mut()
                        && lo <= first.1.saturating_add(1)
                    {
                        if hi > first.1 {
                            first.1 = hi;
                        }
                        return;
                    }
                    if let Some(slot) = arr.get_mut(1) {
                        *slot = (lo, hi);
                    }
                    *len = 2;
                }
                _ => {
                    if let Some(second) = arr.get_mut(1)
                        && lo <= second.1.saturating_add(1)
                    {
                        if hi > second.1 {
                            second.1 = hi;
                        }
                        return;
                    }
                    let mut vec = Vec::with_capacity(4);
                    vec.extend_from_slice(arr);
                    vec.push((lo, hi));
                    *self = Self::Many(vec);
                }
            },
            Self::Many(vec) => {
                if let Some(last) = vec.last_mut()
                    && lo <= last.1.saturating_add(1)
                {
                    if hi > last.1 {
                        last.1 = hi;
                    }
                } else {
                    vec.push((lo, hi));
                }
            }
        }
    }

    #[inline]
    fn finish(self) -> AtomSet {
        match self {
            Self::Inline { arr: [r0, r1], len } => match len {
                0 => AtomSet::default(),
                1 => AtomSet(AtomRanges::Inline([r0, EMPTY_RANGE])),
                _ => AtomSet(AtomRanges::Inline([r0, r1])),
            },
            Self::Many(vec) => AtomSet(AtomRanges::Many(vec)),
        }
    }
}

impl AtomSet {
    #[inline]
    fn range(lo: u32, hi: u32) -> Self {
        if lo <= hi {
            Self(AtomRanges::Inline([(lo, hi), EMPTY_RANGE]))
        } else {
            Self::default()
        }
    }

    #[inline]
    pub(crate) fn full(len: u32) -> Self {
        len.checked_sub(1)
            .map_or_else(Self::default, |last| Self::range(0, last))
    }

    pub(crate) fn from_atoms(atoms: impl IntoIterator<Item = u32>) -> Self {
        let mut builder = AtomSetBuilder::new();
        for atom in atoms {
            builder.push_range(atom, atom);
        }
        builder.finish()
    }

    #[inline]
    pub(crate) fn is_singleton(&self) -> bool {
        matches!(&self.0, AtomRanges::Inline([r0, r1]) if r0.0 == r0.1 && r1.0 > r1.1)
    }

    #[inline]
    pub(crate) fn first(&self) -> Option<u32> {
        match &self.0 {
            AtomRanges::Inline([r0, _]) => (r0.0 <= r0.1).then_some(r0.0),
            AtomRanges::Many(vec) => vec.first().map(|range| range.0),
        }
    }

    #[inline]
    pub(crate) fn last(&self) -> Option<u32> {
        match &self.0 {
            AtomRanges::Inline([r0, r1]) => {
                if r1.0 <= r1.1 {
                    Some(r1.1)
                } else if r0.0 <= r0.1 {
                    Some(r0.1)
                } else {
                    None
                }
            }
            AtomRanges::Many(vec) => vec.last().map(|range| range.1),
        }
    }

    #[inline]
    pub(crate) fn atom_count(&self) -> u64 {
        let mut total = 0_u64;
        for &(lo, hi) in self.ranges() {
            let span = u64::from(hi.wrapping_sub(lo)).saturating_add(1);
            total = total.saturating_add(span);
        }
        total
    }

    #[inline]
    pub(crate) fn holds(&self, atom: u32) -> bool {
        match &self.0 {
            AtomRanges::Inline([r0, r1]) => {
                (r0.0 <= atom && atom <= r0.1) || (r1.0 <= atom && atom <= r1.1)
            }
            AtomRanges::Many(ranges) => {
                let at = ranges.partition_point(|range| range.1 < atom);
                ranges.get(at).is_some_and(|range| range.0 <= atom)
            }
        }
    }

    #[inline]
    pub(crate) fn atoms(&self) -> impl Iterator<Item = u32> + '_ {
        self.ranges().iter().flat_map(|range| range.0..=range.1)
    }

    #[inline]
    pub(crate) fn range_count(&self) -> usize {
        match &self.0 {
            AtomRanges::Inline([r0, r1]) => {
                usize::from(r0.0 <= r0.1).saturating_add(usize::from(r1.0 <= r1.1))
            }
            AtomRanges::Many(vec) => vec.len(),
        }
    }

    #[inline]
    pub(crate) fn intersects(&self, other: &Self) -> bool {
        if let (AtomRanges::Inline([a0, a1]), AtomRanges::Inline([b0, b1])) = (&self.0, &other.0)
            && a0.0 <= a0.1
            && a1.0 > a1.1
            && b0.0 <= b0.1
            && b1.0 > b1.1
        {
            return crate::soundness::intervals_overlap(*a0, *b0);
        }
        let a = self.ranges();
        let b = other.ranges();
        let (mut i, mut j) = (0_usize, 0_usize);
        while let (Some(&mine), Some(&theirs)) = (a.get(i), b.get(j)) {
            if crate::soundness::intervals_overlap(mine, theirs) {
                return true;
            }
            if mine.1 < theirs.0 {
                i = i.saturating_add(1);
            } else {
                j = j.saturating_add(1);
            }
        }
        false
    }

    #[inline]
    pub(crate) fn is_subset(&self, other: &Self) -> bool {
        if let (AtomRanges::Inline([a0, a1]), AtomRanges::Inline([b0, b1])) = (&self.0, &other.0)
            && a0.0 <= a0.1
            && a1.0 > a1.1
            && b0.0 <= b0.1
            && b1.0 > b1.1
        {
            return b0.0 <= a0.0 && a0.1 <= b0.1;
        }
        let a = self.ranges();
        let b = other.ranges();
        let (Some(a_first), Some(a_last)) = (a.first(), a.last()) else {
            return true;
        };
        let (Some(b_first), Some(b_last)) = (b.first(), b.last()) else {
            return false;
        };
        if a_first.0 < b_first.0 || a_last.1 > b_last.1 {
            return false;
        }
        let (mut i, mut j) = (0_usize, 0_usize);
        while let Some(&mine) = a.get(i) {
            let Some(&theirs) = b.get(j) else {
                return false;
            };
            if theirs.1 < mine.0 {
                j = j.saturating_add(1);
            } else if theirs.0 <= mine.0 && mine.1 <= theirs.1 {
                i = i.saturating_add(1);
            } else {
                return false;
            }
        }
        true
    }

    #[inline]
    pub(crate) fn ranges(&self) -> &[(u32, u32)] {
        match &self.0 {
            AtomRanges::Inline(arr) => {
                let [r0, r1] = *arr;
                if r0.0 > r0.1 {
                    &[]
                } else if r1.0 > r1.1 {
                    arr.get(..1).unwrap_or(&[])
                } else {
                    arr.as_slice()
                }
            }
            AtomRanges::Many(vec) => vec.as_slice(),
        }
    }

    #[inline]
    pub(crate) fn split_by(&self, mask: &Self) -> SplitResult {
        if let (AtomRanges::Inline([a0, a1]), AtomRanges::Inline([b0, b1])) = (&self.0, &mask.0)
            && a0.0 <= a0.1
            && a1.0 > a1.1
            && b0.0 <= b0.1
            && b1.0 > b1.1
        {
            if a0.1 < b0.0 || b0.1 < a0.0 {
                return SplitResult::Disjoint;
            }
            if b0.0 <= a0.0 && a0.1 <= b0.1 {
                return SplitResult::Subset;
            }
            let inside = Self::range(a0.0.max(b0.0), a0.1.min(b0.1));
            let outside = if a0.0 < b0.0 && b0.1 < a0.1 {
                Self(AtomRanges::Inline([
                    (a0.0, b0.0.saturating_sub(1)),
                    (b0.1.saturating_add(1), a0.1),
                ]))
            } else if a0.0 < b0.0 {
                Self::range(a0.0, b0.0.saturating_sub(1))
            } else {
                Self::range(b0.1.saturating_add(1), a0.1)
            };
            return SplitResult::Both(inside, outside);
        }
        let a = self.ranges();
        let b = mask.ranges();
        let (Some(a_first), Some(a_last)) = (a.first(), a.last()) else {
            return SplitResult::Disjoint;
        };
        let (Some(b_first), Some(b_last)) = (b.first(), b.last()) else {
            return SplitResult::Disjoint;
        };
        if a_last.1 < b_first.0 || b_last.1 < a_first.0 {
            return SplitResult::Disjoint;
        }
        if let [b0] = b
            && b0.0 <= a_first.0
            && a_last.1 <= b0.1
        {
            return SplitResult::Subset;
        }
        let mut inside = AtomSetBuilder::new();
        let mut outside = AtomSetBuilder::new();
        let mut j = b.partition_point(|range| range.1 < a_first.0);
        for &(a_lo, a_hi) in a {
            let mut cur = a_lo;
            if b.get(j).is_some_and(|range| range.1 < cur) {
                j = j.saturating_add(1);
                if b.get(j).is_some_and(|range| range.1 < cur) {
                    if b.len().saturating_sub(j) > SPLIT_BINARY_SEARCH_CUTOFF {
                        let skip = b
                            .get(j..)
                            .map_or(0, |tail| tail.partition_point(|range| range.1 < cur));
                        j = j.saturating_add(skip);
                    } else {
                        while b.get(j).is_some_and(|range| range.1 < cur) {
                            j = j.saturating_add(1);
                        }
                    }
                }
            }
            let mut done = false;
            while !done {
                let Some(&(b_lo, b_hi)) = b.get(j) else {
                    outside.push_range(cur, a_hi);
                    break;
                };
                if b_hi < cur {
                    j = j.saturating_add(1);
                    continue;
                }
                if b_lo > a_hi {
                    outside.push_range(cur, a_hi);
                    break;
                }
                if cur < b_lo {
                    outside.push_range(cur, b_lo.saturating_sub(1));
                }
                let hit_lo = cur.max(b_lo);
                let hit_hi = a_hi.min(b_hi);
                inside.push_range(hit_lo, hit_hi);
                if hit_hi == a_hi {
                    done = true;
                } else {
                    cur = hit_hi.saturating_add(1);
                    j = j.saturating_add(1);
                }
            }
        }
        if inside.is_empty() {
            SplitResult::Disjoint
        } else if outside.is_empty() {
            SplitResult::Subset
        } else {
            SplitResult::Both(inside.finish(), outside.finish())
        }
    }

    fn shifted(&self) -> Self {
        let mut builder = AtomSetBuilder::new();
        for &(lo, hi) in self.ranges() {
            if let (Some(nlo), Some(nhi)) = (lo.checked_add(1), hi.checked_add(1)) {
                builder.push_range(nlo, nhi);
            }
        }
        builder.finish()
    }
}

#[inline]
pub(crate) fn mix64(mut x: u64) -> u64 {
    x ^= x.wrapping_shr(33);
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x.wrapping_shr(33);
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ x.wrapping_shr(33)
}

#[inline]
fn tail_word(rem: &[u8]) -> u64 {
    let len = rem.len();
    if len >= 4 {
        let lo = rem
            .get(..4)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .map_or(0, u32::from_le_bytes);
        let hi = rem
            .get(len.saturating_sub(4)..)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .map_or(0, u32::from_le_bytes);
        (u64::from(hi).wrapping_shl(32)) | u64::from(lo)
    } else {
        let b0 = rem.first().copied().unwrap_or(0);
        let b1 = rem.get(len.wrapping_shr(1)).copied().unwrap_or(0);
        let b2 = rem.last().copied().unwrap_or(0);
        u64::from(b0) | (u64::from(b1).wrapping_shl(8)) | (u64::from(b2).wrapping_shl(16))
    }
}

#[inline]
fn hash_bytes(bytes: &[u8]) -> usize {
    let mut h: u64 = 0x9e37_79b9_7f4a_7c15 ^ u64::try_from(bytes.len()).unwrap_or(0);
    let (chunks, rem) = bytes.as_chunks::<8>();
    for &arr in chunks {
        h = (h ^ u64::from_le_bytes(arr)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    if !rem.is_empty() {
        h = (h ^ tail_word(rem)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    h ^= h.wrapping_shr(32);
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h.wrapping_shr(32);
    usize::try_from(h & 0xffff_ffff).unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CompactSlot {
    start: u32,
    len: u16,
    atom: u16,
}

impl CompactSlot {
    const EMPTY: Self = Self {
        start: 0,
        len: 0,
        atom: u16::MAX,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WideSlot {
    start: usize,
    len: usize,
    atom: u32,
}

impl WideSlot {
    const EMPTY: Self = Self {
        start: 0,
        len: 0,
        atom: u32::MAX,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SlotStore {
    Linear,
    Compact(Box<[CompactSlot]>),
    Wide(Box<[WideSlot]>),
    BinarySearch,
}

fn exceeds_max_cluster<T>(slots: &[T], is_occupied: impl Fn(&T) -> bool) -> bool {
    let mut run = 0_usize;
    let mut lead = 0_usize;
    let mut leading = true;
    for slot in slots {
        if is_occupied(slot) {
            run = run.saturating_add(1);
            if run > STRING_MAX_PROBE_LEN {
                return true;
            }
            if leading {
                lead = run;
            }
        } else {
            leading = false;
            run = 0;
        }
    }
    !leading && run.saturating_add(lead) > STRING_MAX_PROBE_LEN
}

fn build_compact_store(
    blob: &[u8],
    spans: &[(usize, usize)],
    cap: usize,
    mask: usize,
) -> SlotStore {
    let mut table = vec![CompactSlot::EMPTY; cap];
    for (idx, &(start, slen)) in spans.iter().enumerate() {
        let end = start.saturating_add(slen);
        let bytes = blob.get(start..end).unwrap_or(&[]);
        let mut pos = hash_bytes(bytes) & mask;
        let slot_val = CompactSlot {
            start: u32::try_from(start).unwrap_or(0),
            len: u16::try_from(slen).unwrap_or(0),
            atom: u16::try_from(idx).unwrap_or(u16::MAX),
        };
        let mut placed = false;
        for _ in 0..STRING_MAX_PROBE_LEN {
            if let Some(slot) = table.get_mut(pos)
                && slot.atom == u16::MAX
            {
                *slot = slot_val;
                placed = true;
                break;
            }
            pos = pos.wrapping_add(1) & mask;
        }
        if !placed {
            return SlotStore::BinarySearch;
        }
    }
    if exceeds_max_cluster(&table, |slot| slot.atom != u16::MAX) {
        return SlotStore::BinarySearch;
    }
    SlotStore::Compact(table.into_boxed_slice())
}

fn build_wide_store(blob: &[u8], spans: &[(usize, usize)], cap: usize, mask: usize) -> SlotStore {
    let mut table = vec![WideSlot::EMPTY; cap];
    for (idx, &(start, slen)) in spans.iter().enumerate() {
        let end = start.saturating_add(slen);
        let bytes = blob.get(start..end).unwrap_or(&[]);
        let mut pos = hash_bytes(bytes) & mask;
        let mut placed = false;
        for _ in 0..STRING_MAX_PROBE_LEN {
            if let Some(slot) = table.get_mut(pos)
                && slot.atom == u32::MAX
            {
                *slot = WideSlot {
                    start,
                    len: slen,
                    atom: count(idx),
                };
                placed = true;
                break;
            }
            pos = pos.wrapping_add(1) & mask;
        }
        if !placed {
            return SlotStore::BinarySearch;
        }
    }
    if exceeds_max_cluster(&table, |slot| slot.atom != u32::MAX) {
        return SlotStore::BinarySearch;
    }
    SlotStore::Wide(table.into_boxed_slice())
}

fn build_slot_store(
    blob: &[u8],
    spans: &[(usize, usize)],
    max_entry_len: usize,
) -> (SlotStore, usize) {
    let len = spans.len();
    if len <= STRING_LINEAR_CUTOFF {
        return (SlotStore::Linear, 0);
    }
    let Some(cap) = len
        .checked_mul(3)
        .and_then(usize::checked_next_power_of_two)
    else {
        return (SlotStore::BinarySearch, 0);
    };
    let cap = cap.max(16);
    let mask = cap.saturating_sub(1);
    let fits_compact = u32::try_from(blob.len()).is_ok()
        && u16::try_from(max_entry_len).is_ok()
        && len < usize::from(u16::MAX);
    let store = if fits_compact {
        build_compact_store(blob, spans, cap, mask)
    } else {
        build_wide_store(blob, spans, cap, mask)
    };
    let used_mask = if matches!(store, SlotStore::BinarySearch) {
        0
    } else {
        mask
    };
    (store, used_mask)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StringTable {
    blob: Box<[u8]>,
    spans: Box<[(usize, usize)]>,
    slots: SlotStore,
    mask: usize,
}

impl StringTable {
    fn from_sorted<'a>(entries: impl ExactSizeIterator<Item = &'a str> + Clone) -> Self {
        let len = entries.len();
        let total_bytes: usize = entries.clone().map(str::len).sum();
        let mut blob = Vec::with_capacity(total_bytes);
        let mut spans = Vec::with_capacity(len);
        let mut max_entry_len = 0_usize;
        for entry in entries {
            let start = blob.len();
            blob.extend_from_slice(entry.as_bytes());
            max_entry_len = max_entry_len.max(entry.len());
            spans.push((start, entry.len()));
        }
        let (slots, mask) = build_slot_store(&blob, &spans, max_entry_len);
        Self {
            blob: blob.into_boxed_slice(),
            spans: spans.into_boxed_slice(),
            slots,
            mask,
        }
    }

    #[inline]
    fn len(&self) -> u32 {
        count(self.spans.len())
    }

    #[inline]
    fn entry_bytes(&self, idx: usize) -> Option<&[u8]> {
        let &(start, len) = self.spans.get(idx)?;
        let end = start.checked_add(len)?;
        self.blob.get(start..end)
    }

    #[inline]
    fn lookup(&self, key: &str) -> Option<u32> {
        let needle = key.as_bytes();
        match &self.slots {
            SlotStore::Linear => {
                for (idx, &(start, len)) in self.spans.iter().enumerate() {
                    if len == needle.len()
                        && self.blob.get(start..start.wrapping_add(len)) == Some(needle)
                    {
                        return u32::try_from(idx).ok();
                    }
                }
                None
            }
            SlotStore::Compact(table) => {
                let mut pos = hash_bytes(needle) & self.mask;
                for _ in 0..table.len() {
                    let slot = table.get(pos).copied().unwrap_or(CompactSlot::EMPTY);
                    if slot.atom == u16::MAX {
                        return None;
                    }
                    if usize::from(slot.len) == needle.len() {
                        let start = usize::try_from(slot.start).unwrap_or(usize::MAX);
                        let end = start.wrapping_add(usize::from(slot.len));
                        if self.blob.get(start..end) == Some(needle) {
                            return Some(u32::from(slot.atom));
                        }
                    }
                    pos = pos.wrapping_add(1) & self.mask;
                }
                None
            }
            SlotStore::Wide(table) => {
                let mut pos = hash_bytes(needle) & self.mask;
                for _ in 0..table.len() {
                    let slot = table.get(pos).copied().unwrap_or(WideSlot::EMPTY);
                    if slot.atom == u32::MAX {
                        return None;
                    }
                    if slot.len == needle.len()
                        && self.blob.get(slot.start..slot.start.wrapping_add(slot.len))
                            == Some(needle)
                    {
                        return Some(slot.atom);
                    }
                    pos = pos.wrapping_add(1) & self.mask;
                }
                None
            }
            SlotStore::BinarySearch => self
                .spans
                .binary_search_by(|&(start, len)| {
                    self.blob
                        .get(start..start.wrapping_add(len))
                        .unwrap_or(&[])
                        .cmp(needle)
                })
                .ok()
                .and_then(|idx| u32::try_from(idx).ok()),
        }
    }

    fn get_string(&self, idx: usize) -> Option<String> {
        self.entry_bytes(idx)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(str::to_owned)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Dom {
    Bool,
    Int {
        lo: i64,
        hi: i64,
        unit_step: bool,
        ends: Box<[i64]>,
    },
    Num64 {
        scale: u8,
        lo: i64,
        hi: i64,
        ends: Box<[i64]>,
    },
    Num128 {
        scale: u8,
        lo: i128,
        hi: i128,
        ends: Box<[i128]>,
    },
    Enum(StringTable),
    Text {
        lits: StringTable,
        fresh: Option<Box<str>>,
        max_bytes: u32,
    },
    Opt(Box<Dom>),
}

#[inline]
fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

impl Dom {
    #[inline]
    pub(crate) fn len(&self) -> u32 {
        match self {
            Self::Bool => 2,
            Self::Int { ends, .. } | Self::Num64 { ends, .. } => count(ends.len()),
            Self::Num128 { ends, .. } => count(ends.len()),
            Self::Enum(values) => values.len(),
            Self::Text { lits, fresh, .. } => lits.len().saturating_add(u32::from(fresh.is_some())),
            Self::Opt(inner) => inner.len().saturating_add(1),
        }
    }

    fn set_dec_range_i64(dom_lo: i64, dom_hi: i64, ends: &[i64], lo: i128, hi: i128) -> AtomSet {
        let dom_lo_128 = i128::from(dom_lo);
        let dom_hi_128 = i128::from(dom_hi);
        if ends.is_empty() || lo > hi || hi < dom_lo_128 || lo > dom_hi_128 {
            return AtomSet::default();
        }
        let clamped_lo = i64::try_from(lo.max(dom_lo_128)).unwrap_or(dom_lo);
        let clamped_hi = i64::try_from(hi.min(dom_hi_128)).unwrap_or(dom_hi);
        let mut first = ends.partition_point(|end| *end < clamped_lo);
        if first < ends.len() {
            let start = first
                .checked_sub(1)
                .and_then(|prev| ends.get(prev))
                .and_then(|prev_end| prev_end.checked_add(1))
                .unwrap_or(dom_lo);
            if start < clamped_lo {
                first = first.saturating_add(1);
            }
        }
        let end = ends.partition_point(|end| *end <= clamped_hi);
        match end.checked_sub(1) {
            Some(last) if first <= last => AtomSet::range(count(first), count(last)),
            Some(_) | None => AtomSet::default(),
        }
    }

    fn set_dec_range_i128(
        dom_lo: i128,
        dom_hi: i128,
        ends: &[i128],
        lo: i128,
        hi: i128,
    ) -> AtomSet {
        if ends.is_empty() || lo > hi || hi < dom_lo || lo > dom_hi {
            return AtomSet::default();
        }
        let mut first = ends.partition_point(|end| *end < lo);
        if first < ends.len() {
            let start = first
                .checked_sub(1)
                .and_then(|prev| ends.get(prev))
                .and_then(|prev_end| prev_end.checked_add(1))
                .unwrap_or(dom_lo);
            if start < lo {
                first = first.saturating_add(1);
            }
        }
        let end = ends.partition_point(|end| *end <= hi);
        match end.checked_sub(1) {
            Some(last) if first <= last => AtomSet::range(count(first), count(last)),
            Some(_) | None => AtomSet::default(),
        }
    }

    pub(crate) fn set(&self, pat: &Pat) -> AtomSet {
        match (self, pat) {
            (_, Pat::Wild) => AtomSet::full(self.len()),
            (Self::Bool, Pat::Bool { value }) => {
                let bit = u32::from(*value);
                AtomSet::range(bit, bit)
            }
            (Self::Int { lo, hi, ends, .. }, Pat::IntRange(range)) => {
                if ends.is_empty() || range.lo > range.hi || range.hi < *lo || range.lo > *hi {
                    return AtomSet::default();
                }
                let mut first = ends.partition_point(|end| *end < range.lo);
                if first < ends.len() {
                    let start = first
                        .checked_sub(1)
                        .and_then(|prev| ends.get(prev))
                        .and_then(|prev_end| prev_end.checked_add(1))
                        .unwrap_or(*lo);
                    if start < range.lo {
                        first = first.saturating_add(1);
                    }
                }
                let end = ends.partition_point(|end| *end <= range.hi);
                match end.checked_sub(1) {
                    Some(last) if first <= last => AtomSet::range(count(first), count(last)),
                    Some(_) | None => AtomSet::default(),
                }
            }
            (
                Self::Num64 {
                    scale,
                    lo: dom_lo,
                    hi: dom_hi,
                    ends,
                },
                Pat::DecInterval { .. },
            ) => {
                let Some((lo, hi)) = dec_pat_bounds(*scale, pat) else {
                    return AtomSet::default();
                };
                Self::set_dec_range_i64(*dom_lo, *dom_hi, ends, lo, hi)
            }
            (
                Self::Num128 {
                    scale,
                    lo: dom_lo,
                    hi: dom_hi,
                    ends,
                },
                Pat::DecInterval { .. },
            ) => {
                let Some((lo, hi)) = dec_pat_bounds(*scale, pat) else {
                    return AtomSet::default();
                };
                Self::set_dec_range_i128(*dom_lo, *dom_hi, ends, lo, hi)
            }
            (Self::Enum(values), Pat::EnumIn { values: wanted })
            | (Self::Text { lits: values, .. }, Pat::TextIn { values: wanted }) => {
                AtomSet::from_atoms(wanted.iter().filter_map(|value| values.lookup(value)))
            }
            (Self::Opt(_), Pat::None) => AtomSet::range(0, 0),
            (Self::Opt(inner), Pat::Some { inner: pat }) => inner.set(pat).shifted(),
            (
                Self::Bool
                | Self::Int { .. }
                | Self::Num64 { .. }
                | Self::Num128 { .. }
                | Self::Enum(_)
                | Self::Text { .. }
                | Self::Opt(_),
                Pat::Bool { .. }
                | Pat::IntRange(_)
                | Pat::DecInterval { .. }
                | Pat::EnumIn { .. }
                | Pat::TextIn { .. }
                | Pat::None
                | Pat::Some { .. },
            ) => AtomSet::default(),
        }
    }

    #[inline]
    pub(crate) fn atom_of(&self, value: &Value) -> Option<u32> {
        match (self, value) {
            (Self::Bool, Value::Bool(flag)) => Some(u32::from(*flag)),
            (Self::Int { .. }, Value::Int(int)) => self.atom_of_int(*int),
            (
                Self::Num64 {
                    scale,
                    lo,
                    hi,
                    ends,
                },
                Value::Decimal(literal),
            ) => {
                let units = to_units_exact(literal.as_str(), *scale)?;
                let val = i64::try_from(units).ok()?;
                if val < *lo || val > *hi || ends.is_empty() {
                    return None;
                }
                let at = ends.partition_point(|end| *end < val);
                (at < ends.len()).then(|| count(at))
            }
            (
                Self::Num128 {
                    scale,
                    lo,
                    hi,
                    ends,
                },
                Value::Decimal(literal),
            ) => {
                let units = to_units_exact(literal.as_str(), *scale)?;
                if units < *lo || units > *hi || ends.is_empty() {
                    return None;
                }
                let at = ends.partition_point(|end| *end < units);
                (at < ends.len()).then(|| count(at))
            }
            (Self::Enum(values), Value::Enum(name)) => values.lookup(name.as_str()),
            (
                Self::Text {
                    lits,
                    fresh,
                    max_bytes,
                },
                Value::Text(text),
            ) => {
                if !usize::try_from(*max_bytes).is_ok_and(|max| text.len() <= max) {
                    return None;
                }
                lits.lookup(text.as_str())
                    .or_else(|| fresh.as_ref().map(|_| lits.len()))
            }
            (Self::Opt(_), Value::Absent) => Some(0),
            (Self::Opt(inner), Value::Present(value)) => inner.atom_of(value)?.checked_add(1),
            (
                Self::Bool
                | Self::Int { .. }
                | Self::Num64 { .. }
                | Self::Num128 { .. }
                | Self::Enum(_)
                | Self::Text { .. }
                | Self::Opt(_),
                Value::Bool(_)
                | Value::Int(_)
                | Value::Decimal(_)
                | Value::Enum(_)
                | Value::Text(_)
                | Value::Absent
                | Value::Present(_),
            ) => None,
        }
    }

    #[inline]
    pub(crate) fn atom_of_scrutinee(&self, value: &MatchScrutinee<'_>) -> Option<u32> {
        match (self, value) {
            (Self::Bool, MatchScrutinee::Bool(flag)) => Some(u32::from(*flag)),
            (Self::Int { .. }, MatchScrutinee::Int(int)) => self.atom_of_int(*int),
            (
                Self::Num64 { .. } | Self::Num128 { .. },
                MatchScrutinee::Dec(mantissa, value_scale),
            ) => self.atom_of_dec(*mantissa, *value_scale),
            (Self::Enum(values), MatchScrutinee::Enum(name)) => values.lookup(name),
            (Self::Text { .. }, MatchScrutinee::Text(text)) => self.atom_of_text(text),
            (Self::Opt(_), MatchScrutinee::Absent) => Some(0),
            (Self::Opt(inner), MatchScrutinee::Present(inner_val)) => {
                inner.atom_of_scrutinee(inner_val)?.checked_add(1)
            }
            (
                Self::Bool
                | Self::Int { .. }
                | Self::Num64 { .. }
                | Self::Num128 { .. }
                | Self::Enum(_)
                | Self::Text { .. }
                | Self::Opt(_),
                MatchScrutinee::Bool(_)
                | MatchScrutinee::Int(_)
                | MatchScrutinee::Dec(_, _)
                | MatchScrutinee::Enum(_)
                | MatchScrutinee::Text(_)
                | MatchScrutinee::Absent
                | MatchScrutinee::Present(_),
            ) => None,
        }
    }

    #[inline]
    pub(crate) fn atom_of_bool(&self, flag: bool) -> Option<u32> {
        matches!(self, Self::Bool).then(|| u32::from(flag))
    }

    #[inline]
    pub(crate) fn atom_of_int(&self, int: i64) -> Option<u32> {
        let Self::Int {
            lo,
            hi,
            unit_step,
            ends,
        } = self
        else {
            return None;
        };
        if int < *lo || int > *hi || ends.is_empty() {
            return None;
        }
        if *unit_step {
            return u32::try_from(int.abs_diff(*lo)).ok();
        }
        let at = ends.partition_point(|end| *end < int);
        (at < ends.len()).then(|| count(at))
    }

    #[inline]
    pub(crate) fn atom_of_dec(&self, mantissa: i128, value_scale: u8) -> Option<u32> {
        match self {
            Self::Num64 {
                scale,
                lo,
                hi,
                ends,
            } => {
                let units = rescale_exact(mantissa, value_scale, *scale)?;
                let val = i64::try_from(units).ok()?;
                if val < *lo || val > *hi || ends.is_empty() {
                    return None;
                }
                let at = ends.partition_point(|end| *end < val);
                (at < ends.len()).then(|| count(at))
            }
            Self::Num128 {
                scale,
                lo,
                hi,
                ends,
            } => {
                let units = rescale_exact(mantissa, value_scale, *scale)?;
                if units < *lo || units > *hi || ends.is_empty() {
                    return None;
                }
                let at = ends.partition_point(|end| *end < units);
                (at < ends.len()).then(|| count(at))
            }
            Self::Bool | Self::Int { .. } | Self::Enum(_) | Self::Text { .. } | Self::Opt(_) => {
                None
            }
        }
    }

    #[inline]
    pub(crate) fn atom_of_enum(&self, name: &str) -> Option<u32> {
        let Self::Enum(values) = self else {
            return None;
        };
        values.lookup(name)
    }

    #[inline]
    pub(crate) fn atom_of_text(&self, text: &str) -> Option<u32> {
        let Self::Text {
            lits,
            fresh,
            max_bytes,
        } = self
        else {
            return None;
        };
        if !usize::try_from(*max_bytes).is_ok_and(|max| text.len() <= max) {
            return None;
        }
        lits.lookup(text)
            .or_else(|| fresh.as_ref().map(|_| lits.len()))
    }

    #[inline]
    pub(crate) fn opt_inner(&self) -> Option<&Self> {
        match self {
            Self::Opt(inner) => Some(inner),
            Self::Bool
            | Self::Int { .. }
            | Self::Num64 { .. }
            | Self::Num128 { .. }
            | Self::Enum(_)
            | Self::Text { .. } => None,
        }
    }

    pub(crate) fn witness(&self, atom: u32) -> Pat {
        let at = usize::try_from(atom).unwrap_or(usize::MAX);
        match self {
            Self::Bool => Pat::Bool { value: atom == 1 },
            Self::Int { lo, ends, .. } => ends.get(at).map_or(Pat::Wild, |end| {
                let start = at
                    .checked_sub(1)
                    .and_then(|prev| ends.get(prev))
                    .and_then(|prev_end| prev_end.checked_add(1))
                    .unwrap_or(*lo);
                let point =
                    i64::try_from(midpoint(i128::from(start), i128::from(*end))).unwrap_or(start);
                Pat::IntRange(IntRange {
                    lo: point,
                    hi: point,
                })
            }),
            Self::Num64 {
                scale, lo, ends, ..
            } => ends.get(at).map_or(Pat::Wild, |end| {
                let start = at
                    .checked_sub(1)
                    .and_then(|prev| ends.get(prev))
                    .and_then(|prev_end| prev_end.checked_add(1))
                    .unwrap_or(*lo);
                let point = midpoint(i128::from(start), i128::from(*end));
                Pat::DecInterval {
                    scale: *scale,
                    lo: format_units(point, *scale),
                    hi: format_units(point, *scale),
                }
            }),
            Self::Num128 {
                scale, lo, ends, ..
            } => ends.get(at).map_or(Pat::Wild, |end| {
                let start = at
                    .checked_sub(1)
                    .and_then(|prev| ends.get(prev))
                    .and_then(|prev_end| prev_end.checked_add(1))
                    .unwrap_or(*lo);
                let point = midpoint(start, *end);
                Pat::DecInterval {
                    scale: *scale,
                    lo: format_units(point, *scale),
                    hi: format_units(point, *scale),
                }
            }),
            Self::Enum(values) => values
                .get_string(at)
                .map_or(Pat::Wild, |value| Pat::EnumIn {
                    values: BTreeSet::from([value]),
                }),
            Self::Text { lits, fresh, .. } => lits
                .get_string(at)
                .or_else(|| fresh.as_deref().map(str::to_owned))
                .map_or(Pat::Wild, |text| Pat::TextIn {
                    values: BTreeSet::from([text]),
                }),
            Self::Opt(inner) => atom
                .checked_sub(1)
                .map_or(Pat::None, |inner_atom| Pat::Some {
                    inner: Box::new(inner.witness(inner_atom)),
                }),
        }
    }
}

fn dec_pat_bounds(scale: u8, pat: &Pat) -> Option<(i128, i128)> {
    match pat {
        Pat::DecInterval { lo, hi, .. } => Some((
            to_units(lo.as_str(), scale, Round::Ceil)?,
            to_units(hi.as_str(), scale, Round::Floor)?,
        )),
        Pat::Bool { .. }
        | Pat::IntRange(_)
        | Pat::EnumIn { .. }
        | Pat::TextIn { .. }
        | Pat::None
        | Pat::Some { .. }
        | Pat::Wild => None,
    }
}

fn split_int(lo: i64, hi: i64, patterns: &[(ArmId, &Pat)]) -> Dom {
    if lo > hi {
        return Dom::Int {
            lo,
            hi,
            unit_step: false,
            ends: Box::new([]),
        };
    }
    let mut starts = Vec::with_capacity(patterns.len().saturating_mul(2).saturating_add(1));
    starts.push(lo);
    for (_, pat) in patterns {
        let Pat::IntRange(range) = pat else {
            continue;
        };
        let (from, to) = (range.lo.max(lo), range.hi.min(hi));
        if from <= to {
            starts.push(from);
            if let Some(next) = to.checked_add(1).filter(|_| to < hi) {
                starts.push(next);
            }
        }
    }
    starts.sort_unstable();
    starts.dedup();
    let mut ends = Vec::with_capacity(starts.len());
    for next_start in starts.iter().skip(1) {
        if let Some(end) = next_start.checked_sub(1) {
            ends.push(end);
        }
    }
    ends.push(hi);
    let unit_step = hi
        .abs_diff(lo)
        .checked_add(1)
        .is_some_and(|span| u64::try_from(ends.len()).ok() == Some(span));
    Dom::Int {
        lo,
        hi,
        unit_step,
        ends: ends.into_boxed_slice(),
    }
}

fn split_dec(scale: u8, (lo, hi): (i128, i128), parsed: &[Option<(i128, i128)>]) -> Dom {
    if lo > hi {
        return Dom::Num128 {
            scale,
            lo,
            hi,
            ends: Box::new([]),
        };
    }
    let mut starts = Vec::with_capacity(parsed.len().saturating_mul(2).saturating_add(1));
    starts.push(lo);
    for &bounds in parsed {
        let Some((from, to)) = bounds else {
            continue;
        };
        let (from, to) = (from.max(lo), to.min(hi));
        if from <= to {
            starts.push(from);
            if let Some(next) = to.checked_add(1).filter(|_| to < hi) {
                starts.push(next);
            }
        }
    }
    starts.sort_unstable();
    starts.dedup();
    if let (Ok(lo64), Ok(hi64)) = (i64::try_from(lo), i64::try_from(hi)) {
        let mut out = Vec::with_capacity(starts.len());
        for next_start in starts.iter().skip(1) {
            if let Some(end) = next_start
                .checked_sub(1)
                .and_then(|v| i64::try_from(v).ok())
            {
                out.push(end);
            }
        }
        out.push(hi64);
        Dom::Num64 {
            scale,
            lo: lo64,
            hi: hi64,
            ends: out.into_boxed_slice(),
        }
    } else {
        let mut out = Vec::with_capacity(starts.len());
        for next_start in starts.iter().skip(1) {
            if let Some(end) = next_start.checked_sub(1) {
                out.push(end);
            }
        }
        out.push(hi);
        Dom::Num128 {
            scale,
            lo,
            hi,
            ends: out.into_boxed_slice(),
        }
    }
}

fn shortlex(index: usize) -> String {
    let mut rest = index;
    let mut bytes = Vec::new();
    while let Some(next) = rest.checked_sub(1) {
        let digit = next.checked_rem(128).unwrap_or(0);
        let rotated = digit.checked_add(97).and_then(|byte| byte.checked_rem(128));
        bytes.push(
            rotated
                .and_then(|byte| u8::try_from(byte).ok())
                .unwrap_or(b'a'),
        );
        rest = next.checked_div(128).unwrap_or(0);
    }
    bytes.reverse();
    String::from_utf8(bytes).unwrap_or_default()
}

fn fresh_text(
    lits: &[String],
    max_bytes: u32,
    column: usize,
) -> Result<Option<String>, MatchError> {
    let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    for at in 0..=lits.len() {
        let candidate = shortlex(at);
        if candidate.len() > max {
            break;
        }
        if lits.binary_search(&candidate).is_err() {
            return Ok(Some(candidate));
        }
    }
    if max_bytes <= 1 {
        Ok(None)
    } else {
        Err(MatchError::TextDomain { column })
    }
}

fn decimal_bounds(ty: &DecimalTy, column: usize) -> Result<(u8, (i128, i128)), MatchError> {
    let lo = to_units(ty.lo.as_str(), ty.scale, Round::Ceil);
    let hi = to_units(ty.hi.as_str(), ty.scale, Round::Floor);
    lo.zip(hi)
        .map(|bounds| (ty.scale, bounds))
        .ok_or(MatchError::BadDecimal { column })
}

type DecBoundsCache = Vec<Option<(i128, i128)>>;

struct BuiltColumn {
    dom: Dom,
    dec_cache: Option<DecBoundsCache>,
}

fn build_decimal(
    scale: u8,
    range: (i128, i128),
    patterns: &[(ArmId, &Pat)],
    column: usize,
) -> Result<BuiltColumn, MatchError> {
    let mut parsed = Vec::with_capacity(patterns.len());
    for (arm, pat) in patterns {
        if matches!(pat, Pat::Wild) {
            parsed.push(None);
        } else if let Some(bounds) = dec_pat_bounds(scale, pat) {
            parsed.push(Some(bounds));
        } else {
            return Err(mismatch_or_decimal(*arm, column, pat));
        }
    }
    let dom = split_dec(scale, range, &parsed);
    Ok(BuiltColumn {
        dom,
        dec_cache: Some(parsed),
    })
}

fn build(
    ty: &CoreType,
    patterns: &[(ArmId, &Pat)],
    column: usize,
) -> Result<BuiltColumn, MatchError> {
    let plain = |dom| BuiltColumn {
        dom,
        dec_cache: None,
    };
    match ty {
        CoreType::Bool => {
            admit(patterns, column, |pat| matches!(pat, Pat::Bool { .. }))?;
            Ok(plain(Dom::Bool))
        }
        CoreType::Int(range) => {
            admit(patterns, column, |pat| matches!(pat, Pat::IntRange(_)))?;
            Ok(plain(split_int(range.lo, range.hi, patterns)))
        }
        CoreType::Decimal(dec) => {
            let (scale, range) = decimal_bounds(dec, column)?;
            build_decimal(scale, range, patterns, column)
        }
        CoreType::Quantity(quantity) => {
            let (scale, range) = decimal_bounds(&quantity.amount, column)?;
            build_decimal(scale, range, patterns, column)
        }
        CoreType::Enum { values } => {
            admit(patterns, column, |pat| matches!(pat, Pat::EnumIn { .. }))?;
            for (arm, pat) in patterns {
                let unknown = match pat {
                    Pat::EnumIn { values: wanted } => wanted.difference(values).next(),
                    Pat::Bool { .. }
                    | Pat::IntRange(_)
                    | Pat::DecInterval { .. }
                    | Pat::TextIn { .. }
                    | Pat::None
                    | Pat::Some { .. }
                    | Pat::Wild => None,
                };
                if let Some(variant) = unknown {
                    return Err(MatchError::UnknownVariant {
                        arm: *arm,
                        column,
                        variant: variant.clone(),
                    });
                }
            }
            let table = StringTable::from_sorted(values.iter().map(String::as_str));
            Ok(plain(Dom::Enum(table)))
        }
        CoreType::Text { max_bytes } => Ok(plain(text(*max_bytes, patterns, column)?)),
        CoreType::Option { inner } => {
            admit(patterns, column, |pat| {
                matches!(pat, Pat::None | Pat::Some { .. })
            })?;
            let nested: Vec<(ArmId, &Pat)> = patterns
                .iter()
                .filter_map(|(arm, pat)| match pat {
                    Pat::Some { inner } => Some((*arm, &**inner)),
                    Pat::Bool { .. }
                    | Pat::IntRange(_)
                    | Pat::DecInterval { .. }
                    | Pat::EnumIn { .. }
                    | Pat::TextIn { .. }
                    | Pat::None
                    | Pat::Wild => None,
                })
                .collect();
            let built_inner = build(inner, &nested, column)?;
            Ok(plain(Dom::Opt(Box::new(built_inner.dom))))
        }
        CoreType::Currency
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err(MatchError::UnsupportedColumn { column }),
    }
}

fn text(max_bytes: u32, patterns: &[(ArmId, &Pat)], column: usize) -> Result<Dom, MatchError> {
    admit(patterns, column, |pat| matches!(pat, Pat::TextIn { .. }))?;
    let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let mut lits: Vec<String> = patterns
        .iter()
        .filter_map(|(_, pat)| match pat {
            Pat::TextIn { values } => Some(values.iter()),
            Pat::Bool { .. }
            | Pat::IntRange(_)
            | Pat::DecInterval { .. }
            | Pat::EnumIn { .. }
            | Pat::None
            | Pat::Some { .. }
            | Pat::Wild => None,
        })
        .flatten()
        .filter(|lit| lit.len() <= max)
        .cloned()
        .collect();
    lits.sort_unstable();
    lits.dedup();
    let fresh = fresh_text(&lits, max_bytes, column)?.map(String::into_boxed_str);
    let table = StringTable::from_sorted(lits.iter().map(String::as_str));
    Ok(Dom::Text {
        lits: table,
        fresh,
        max_bytes,
    })
}

fn mismatch_or_decimal(arm: ArmId, column: usize, pat: &Pat) -> MatchError {
    match pat {
        Pat::DecInterval { .. } => MatchError::BadDecimal { column },
        Pat::Bool { .. }
        | Pat::IntRange(_)
        | Pat::EnumIn { .. }
        | Pat::TextIn { .. }
        | Pat::None
        | Pat::Some { .. }
        | Pat::Wild => MatchError::PatternType { arm, column },
    }
}

fn admit(
    patterns: &[(ArmId, &Pat)],
    column: usize,
    fits: impl Fn(&Pat) -> bool,
) -> Result<(), MatchError> {
    patterns
        .iter()
        .find(|(_, pat)| !matches!(pat, Pat::Wild) && !fits(pat))
        .map_or(Ok(()), |(arm, _)| {
            Err(MatchError::PatternType { arm: *arm, column })
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Matrix {
    pub(crate) doms: Vec<Dom>,
    pub(crate) rows: Vec<Vec<AtomSet>>,
    pub(crate) guarded: Vec<bool>,
}

pub(crate) fn arm_id(at: usize) -> ArmId {
    ArmId::from_raw(u32::try_from(at).unwrap_or(u32::MAX))
}

impl Matrix {
    pub(crate) fn new(table: &MatchTable) -> Result<Self, MatchError> {
        let width = table.columns.len();
        let arm_count = table.arms.len();
        let mut by_column: Vec<Vec<(ArmId, &Pat)>> =
            (0..width).map(|_| Vec::with_capacity(arm_count)).collect();
        for (at, arm) in table.arms.iter().enumerate() {
            if arm.pats.len() != width {
                return Err(MatchError::Arity { arm: arm_id(at) });
            }
            let aid = arm_id(at);
            for (pat, col_vec) in arm.pats.iter().zip(&mut by_column) {
                col_vec.push((aid, pat));
            }
        }
        let mut doms = Vec::with_capacity(width);
        let mut dec_caches: Vec<Option<DecBoundsCache>> = Vec::with_capacity(width);
        for (column, ty) in table.columns.iter().enumerate() {
            let patterns = by_column.get(column).map_or(&[][..], Vec::as_slice);
            let built = build(ty, patterns, column)?;
            doms.push(built.dom);
            dec_caches.push(built.dec_cache);
        }
        let full_sets: Vec<AtomSet> = doms.iter().map(|dom| AtomSet::full(dom.len())).collect();
        let rows = table
            .arms
            .iter()
            .enumerate()
            .map(|(at, arm)| {
                doms.iter()
                    .enumerate()
                    .zip(&arm.pats)
                    .map(|((col, dom), pat)| {
                        if matches!(pat, Pat::Wild) {
                            return full_sets.get(col).cloned().unwrap_or_default();
                        }
                        if let Some(Some(cache)) = dec_caches.get(col)
                            && let Some(Some((lo, hi))) = cache.get(at)
                        {
                            match dom {
                                Dom::Num64 {
                                    lo: dom_lo,
                                    hi: dom_hi,
                                    ends,
                                    ..
                                } => {
                                    return Dom::set_dec_range_i64(
                                        *dom_lo, *dom_hi, ends, *lo, *hi,
                                    );
                                }
                                Dom::Num128 {
                                    lo: dom_lo,
                                    hi: dom_hi,
                                    ends,
                                    ..
                                } => {
                                    return Dom::set_dec_range_i128(
                                        *dom_lo, *dom_hi, ends, *lo, *hi,
                                    );
                                }
                                Dom::Bool
                                | Dom::Int { .. }
                                | Dom::Enum(_)
                                | Dom::Text { .. }
                                | Dom::Opt(_) => {}
                            }
                        }
                        dom.set(pat)
                    })
                    .collect()
            })
            .collect();
        let guarded = table.arms.iter().map(|arm| arm.guard.is_some()).collect();
        Ok(Self {
            doms,
            rows,
            guarded,
        })
    }

    pub(crate) fn full(&self) -> Vec<AtomSet> {
        self.doms
            .iter()
            .map(|dom| AtomSet::full(dom.len()))
            .collect()
    }

    pub(crate) fn witness(&self, atoms: &[u32]) -> Vec<Pat> {
        self.doms
            .iter()
            .zip(atoms)
            .map(|(dom, atom)| dom.witness(*atom))
            .collect()
    }
}
