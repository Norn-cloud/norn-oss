use std::collections::BTreeMap;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::calendar::{self, LocalWallTime};
use crate::{Fault, Result};

const PINNED_2025B_BYTES: &[u8] = include_bytes!("../../../crates/norn-expr/data/tzdb/2025b.tzdb");
const PINNED_2025B_RELEASE: &str = "2025b";
const PINNED_2025B_SHA256: [u8; 32] = [
    0x6b, 0x65, 0x14, 0xf7, 0xfe, 0xd8, 0x17, 0xad, 0x3c, 0xf6, 0x16, 0xde, 0x45, 0x32, 0xc6, 0xec,
    0x7d, 0xa8, 0x59, 0x29, 0x33, 0x6b, 0x7a, 0x29, 0x56, 0xb8, 0xf9, 0xf4, 0x0f, 0x5f, 0xbf, 0x59,
];
const BUNDLE_MAGIC: &[u8; 8] = b"NTZDB01\0";
const HEADER_LEN: usize = 24;
const ENTRY_LEN: usize = 16;
const TZIF_HEADER_LEN: usize = 44;
const FORBIDDEN_ZONE: &str = "Factory";

#[derive(Clone, Copy, Debug)]
enum RuleDate {
    MonthWeekDay { month: u8, week: u8, dow: u8 },
    Julian1(u16),
    Julian0(u16),
}

#[derive(Clone, Copy, Debug)]
struct TransitionRule {
    date: RuleDate,
    time_secs: i64,
}

#[derive(Clone, Copy, Debug)]
enum PosixTz {
    Fixed(i64),
    Dst {
        std_offset: i64,
        dst_offset: i64,
        start: TransitionRule,
        end: TransitionRule,
    },
}

#[derive(Debug)]
struct Zone {
    initial_offset: i64,
    transitions: Vec<(i64, i64)>,
    posix: Option<PosixTz>,
}

#[derive(Debug)]
struct Bundle {
    zones: Vec<(String, usize)>,
    parsed: Vec<Zone>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DstPolicy {
    Reject,
    Earlier,
    Later,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LocalOffset {
    Unambiguous(i64),
    Gap,
    Fold { before: i64, after: i64 },
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let arr: [u8; 2] = bytes.get(off..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(arr))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = bytes.get(off..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = bytes.get(off..end)?.try_into().ok()?;
    Some(u32::from_be_bytes(arr))
}

fn read_i32_be(bytes: &[u8], off: usize) -> Option<i32> {
    let end = off.checked_add(4)?;
    let arr: [u8; 4] = bytes.get(off..end)?.try_into().ok()?;
    Some(i32::from_be_bytes(arr))
}

fn read_i64_be(bytes: &[u8], off: usize) -> Option<i64> {
    let end = off.checked_add(8)?;
    let arr: [u8; 8] = bytes.get(off..end)?.try_into().ok()?;
    Some(i64::from_be_bytes(arr))
}

fn skip_desig(bytes: &[u8], mut i: usize) -> Option<usize> {
    if bytes.get(i) == Some(&b'<') {
        i += 1;
        let start = i;
        while let Some(&b) = bytes.get(i) {
            if b == b'>' {
                return (i > start).then_some(i + 1);
            }
            if !b.is_ascii_alphanumeric() && b != b'+' && b != b'-' {
                return None;
            }
            i += 1;
        }
        None
    } else {
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
        }
        (i > start).then_some(i)
    }
}

fn parse_uint(bytes: &[u8], mut i: usize) -> Option<(i64, usize)> {
    let start = i;
    let mut value = 0_i64;
    while let Some(&b) = bytes.get(i) {
        if !b.is_ascii_digit() {
            break;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
        i += 1;
    }
    (i > start).then_some((value, i))
}

fn parse_hms(bytes: &[u8], mut i: usize, invert_sign: bool) -> Option<(i64, usize)> {
    let neg = match bytes.get(i) {
        Some(&b'-') => {
            i += 1;
            true
        }
        Some(&b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let (h, mut i) = parse_uint(bytes, i)?;
    let mut m = 0_i64;
    let mut s = 0_i64;
    if bytes.get(i) == Some(&b':') {
        let (min, next) = parse_uint(bytes, i + 1)?;
        if !(0..=59).contains(&min) {
            return None;
        }
        m = min;
        i = next;
        if bytes.get(i) == Some(&b':') {
            let (sec, next) = parse_uint(bytes, i + 1)?;
            if !(0..=59).contains(&sec) {
                return None;
            }
            s = sec;
            i = next;
        }
    }
    let total = h
        .checked_mul(3_600)?
        .checked_add(m.checked_mul(60)?)?
        .checked_add(s)?;
    let signed = if neg ^ invert_sign {
        total.checked_neg()?
    } else {
        total
    };
    Some((signed, i))
}

fn parse_rule(bytes: &[u8], i: usize) -> Option<(TransitionRule, usize)> {
    let (date, i) = match *bytes.get(i)? {
        b'M' => {
            let (m, i) = parse_uint(bytes, i + 1)?;
            if bytes.get(i) != Some(&b'.') {
                return None;
            }
            let (w, i) = parse_uint(bytes, i + 1)?;
            if bytes.get(i) != Some(&b'.') {
                return None;
            }
            let (d, i) = parse_uint(bytes, i + 1)?;
            if !(1..=12).contains(&m) || !(1..=5).contains(&w) || !(0..=6).contains(&d) {
                return None;
            }
            (
                RuleDate::MonthWeekDay {
                    month: u8::try_from(m).ok()?,
                    week: u8::try_from(w).ok()?,
                    dow: u8::try_from(d).ok()?,
                },
                i,
            )
        }
        b'J' => {
            let (n, i) = parse_uint(bytes, i + 1)?;
            if !(1..=365).contains(&n) {
                return None;
            }
            (RuleDate::Julian1(u16::try_from(n).ok()?), i)
        }
        b'0'..=b'9' => {
            let (n, i) = parse_uint(bytes, i)?;
            if !(0..=365).contains(&n) {
                return None;
            }
            (RuleDate::Julian0(u16::try_from(n).ok()?), i)
        }
        _ => return None,
    };
    let (time_secs, i) = if bytes.get(i) == Some(&b'/') {
        parse_hms(bytes, i + 1, false)?
    } else {
        (7_200, i)
    };
    Some((TransitionRule { date, time_secs }, i))
}

fn parse_posix_tz(text: &str) -> Option<PosixTz> {
    let bytes = text.as_bytes();
    let i = skip_desig(bytes, 0)?;
    let (std_offset, i) = parse_hms(bytes, i, true)?;
    if i == bytes.len() {
        return Some(PosixTz::Fixed(std_offset));
    }
    let i = skip_desig(bytes, i)?;
    let (dst_offset, i) = if bytes.get(i) == Some(&b',') {
        (std_offset.checked_add(3_600)?, i)
    } else {
        parse_hms(bytes, i, true)?
    };
    if bytes.get(i) != Some(&b',') {
        return None;
    }
    let (start, i) = parse_rule(bytes, i + 1)?;
    if bytes.get(i) != Some(&b',') {
        return None;
    }
    let (end, i) = parse_rule(bytes, i + 1)?;
    if i != bytes.len() {
        return None;
    }
    Some(PosixTz::Dst {
        std_offset,
        dst_offset,
        start,
        end,
    })
}

fn parse_tzif_header(bytes: &[u8], start: usize) -> Option<(u8, [usize; 6], usize)> {
    let end = start.checked_add(TZIF_HEADER_LEN)?;
    let header = bytes.get(start..end)?;
    if header.get(..4) != Some(b"TZif".as_slice()) {
        return None;
    }
    let version = *header.get(4)?;
    let mut counts = [0_usize; 6];
    for (slot, offset) in counts.iter_mut().zip([20, 24, 28, 32, 36, 40]) {
        *slot = usize::try_from(read_u32_be(header, offset)?).ok()?;
    }
    Some((version, counts, end))
}

fn parse_tzif(bytes: &[u8]) -> Option<Zone> {
    let (ver1, c1, data1) = parse_tzif_header(bytes, 0)?;
    let v1_body = c1[3]
        .checked_mul(4)?
        .checked_add(c1[3])?
        .checked_add(c1[4].checked_mul(6)?)?
        .checked_add(c1[5])?
        .checked_add(c1[2].checked_mul(8)?)?
        .checked_add(c1[1])?
        .checked_add(c1[0])?;
    let v1_end = data1.checked_add(v1_body)?;
    let (ver2, [isut, isstd, leap, timecnt, typecnt, charcnt], mut pos) =
        parse_tzif_header(bytes, v1_end)?;
    if !matches!(ver2, b'2' | b'3' | b'4') || ver2 != ver1 || typecnt == 0 {
        return None;
    }
    let mut times = Vec::with_capacity(timecnt);
    for _ in 0..timecnt {
        let t = read_i64_be(bytes, pos)?;
        if let Some(&prev) = times.last()
            && t <= prev
        {
            return None;
        }
        times.push(t);
        pos = pos.checked_add(8)?;
    }
    let type_indices_end = pos.checked_add(timecnt)?;
    let type_indices = bytes.get(pos..type_indices_end)?;
    pos = type_indices_end;
    let mut utoffs = Vec::with_capacity(typecnt);
    for _ in 0..typecnt {
        utoffs.push(i64::from(read_i32_be(bytes, pos)?));
        pos = pos.checked_add(6)?;
    }
    let tail_skip = charcnt
        .checked_add(leap.checked_mul(12)?)?
        .checked_add(isstd)?
        .checked_add(isut)?;
    let v2_end = pos.checked_add(tail_skip)?;
    let footer = bytes.get(v2_end..)?;
    if footer.len() < 2 || footer.first() != Some(&b'\n') || footer.last() != Some(&b'\n') {
        return None;
    }
    let interior = std::str::from_utf8(footer.get(1..footer.len() - 1)?).ok()?;
    let posix = if interior.is_empty() {
        None
    } else {
        Some(parse_posix_tz(interior)?)
    };
    let mut transitions = Vec::with_capacity(timecnt);
    for (t, &idx) in times.into_iter().zip(type_indices) {
        let offset = *utoffs.get(usize::from(idx))?;
        transitions.push((t, offset));
    }
    Some(Zone {
        initial_offset: *utoffs.first()?,
        transitions,
        posix,
    })
}

fn rule_utc(year: i64, rule: TransitionRule, offset: i64) -> i64 {
    let day_num = match rule.date {
        RuleDate::MonthWeekDay { month, week, dow } => {
            let month = i64::from(month);
            let week = i64::from(week);
            let dow = i64::from(dow);
            let first_days = calendar::days_from_civil_proleptic(year, month, 1);
            let first_dow = (first_days + 4).rem_euclid(7);
            let mut day = 1 + (dow - first_dow).rem_euclid(7) + (week - 1) * 7;
            if day > calendar::month_len_proleptic(year, month) {
                day -= 7;
            }
            calendar::days_from_civil_proleptic(year, month, day)
        }
        RuleDate::Julian1(n) => {
            let jan1 = calendar::days_from_civil_proleptic(year, 1, 1);
            let n = i64::from(n);
            jan1 + if n <= 59 || !calendar::is_leap_year(year) {
                n - 1
            } else {
                n
            }
        }
        RuleDate::Julian0(n) => calendar::days_from_civil_proleptic(year, 1, 1) + i64::from(n),
    };
    day_num * 86_400 + rule.time_secs - offset
}

impl Zone {
    fn resolve(&self, wall: LocalWallTime) -> LocalOffset {
        let lo_u = wall.local_secs.saturating_sub(172_800);
        let hi_u = wall.local_secs.saturating_add(172_800);
        let mut intervals: Vec<(Option<i64>, Option<i64>, i64)> = Vec::new();
        let t_last = self.transitions.last().map(|&(t, _)| t);
        if !self.transitions.is_empty() {
            let idx = self.transitions.partition_point(|&(t, _)| t <= lo_u);
            let (mut prev_t, mut prev_o) = if idx == 0 {
                (None, self.initial_offset)
            } else if let Some(&(t, o)) = self.transitions.get(idx - 1) {
                (Some(t), o)
            } else {
                (None, self.initial_offset)
            };
            if let Some(tail) = self.transitions.get(idx..) {
                for &(t, o) in tail {
                    intervals.push((prev_t, Some(t), prev_o));
                    prev_t = Some(t);
                    prev_o = o;
                    if t > hi_u {
                        break;
                    }
                }
            }
            if self.posix.is_none() && prev_t.is_none_or(|t| t <= hi_u) {
                intervals.push((prev_t, None, prev_o));
            }
        }
        if let Some(posix) = self.posix
            && t_last.is_none_or(|last| hi_u >= last)
        {
            match posix {
                PosixTz::Fixed(offset) => intervals.push((t_last, None, offset)),
                PosixTz::Dst {
                    std_offset,
                    dst_offset,
                    start,
                    end,
                } => {
                    let mut events = Vec::with_capacity(6);
                    let year = i64::from(wall.year);
                    for yr in [year - 1, year, year + 1] {
                        events.push((rule_utc(yr, start, std_offset), 1_u8, dst_offset));
                        events.push((rule_utc(yr, end, dst_offset), 0_u8, std_offset));
                    }
                    events.sort_unstable();
                    let mut prev_t: Option<i64> = None;
                    let mut prev_o = match events.first() {
                        Some(&(_, 1, _)) => std_offset,
                        _ => dst_offset,
                    };
                    for (t, _, o) in events {
                        let a = match (prev_t, t_last) {
                            (None, None) => None,
                            (Some(p), None) => Some(p),
                            (None, Some(l)) => Some(l),
                            (Some(p), Some(l)) => Some(p.max(l)),
                        };
                        if a.is_none_or(|start_t| start_t < t) {
                            intervals.push((a, Some(t), prev_o));
                        }
                        prev_t = Some(t);
                        prev_o = o;
                    }
                    let tail_start = match (prev_t, t_last) {
                        (None, l) => l,
                        (Some(p), None) => Some(p),
                        (Some(p), Some(l)) => Some(p.max(l)),
                    };
                    intervals.push((tail_start, None, prev_o));
                }
            }
        }
        let mut matches: Vec<i64> = Vec::new();
        for (a, b, offset) in intervals {
            let Some(utc) = wall.local_secs.checked_sub(offset) else {
                continue;
            };
            if a.is_none_or(|start_t| utc >= start_t)
                && b.is_none_or(|end_t| utc < end_t)
                && matches.last().copied() != Some(offset)
            {
                matches.push(offset);
            }
        }
        match (matches.first().copied(), matches.last().copied()) {
            (None, _) => LocalOffset::Gap,
            (Some(before), Some(after)) if before != after => LocalOffset::Fold { before, after },
            (Some(offset), _) => LocalOffset::Unambiguous(offset),
        }
    }
}

impl Bundle {
    fn decode(bytes: &[u8]) -> Result<Self> {
        Self::decode_inner(bytes).ok_or(Fault::Code("tzdb-invalid"))
    }

    fn decode_inner(bytes: &[u8]) -> Option<Self> {
        if Sha256::digest(bytes).as_slice() != PINNED_2025B_SHA256.as_slice() {
            return None;
        }
        let header = bytes.get(..HEADER_LEN)?;
        if header.get(..8) != Some(BUNDLE_MAGIC.as_slice()) {
            return None;
        }
        let release_len = usize::from(read_u16_le(header, 8)?);
        if read_u16_le(header, 10)? != 0 {
            return None;
        }
        let zone_count = usize::try_from(read_u32_le(header, 12)?).ok()?;
        let names_len = usize::try_from(read_u32_le(header, 16)?).ok()?;
        let payload_len = usize::try_from(read_u32_le(header, 20)?).ok()?;
        let release_end = HEADER_LEN.checked_add(release_len)?;
        let index_bytes = zone_count.checked_mul(ENTRY_LEN)?;
        let index_end = release_end.checked_add(index_bytes)?;
        let names_end = index_end.checked_add(names_len)?;
        let payload_end = names_end.checked_add(payload_len)?;
        if zone_count == 0 || payload_end != bytes.len() {
            return None;
        }
        let release = std::str::from_utf8(bytes.get(HEADER_LEN..release_end)?).ok()?;
        if release != PINNED_2025B_RELEASE {
            return None;
        }
        let index_slice = bytes.get(release_end..index_end)?;
        let names_slice = bytes.get(index_end..names_end)?;
        let payload_slice = bytes.get(names_end..payload_end)?;
        let mut zones = Vec::with_capacity(zone_count);
        let mut parsed = Vec::new();
        let mut blobs: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        let mut prev_name: Option<String> = None;
        for i in 0..zone_count {
            let entry_off = i.checked_mul(ENTRY_LEN)?;
            let entry = index_slice.get(entry_off..entry_off.checked_add(ENTRY_LEN)?)?;
            let name_off = usize::try_from(read_u32_le(entry, 0)?).ok()?;
            let name_len = usize::try_from(read_u32_le(entry, 4)?).ok()?;
            let tzif_off = usize::try_from(read_u32_le(entry, 8)?).ok()?;
            let tzif_len = usize::try_from(read_u32_le(entry, 12)?).ok()?;
            let name_end = name_off.checked_add(name_len)?;
            let name = std::str::from_utf8(names_slice.get(name_off..name_end)?).ok()?;
            if name.is_empty() || name == FORBIDDEN_ZONE {
                return None;
            }
            if let Some(prev) = &prev_name
                && name <= prev.as_str()
            {
                return None;
            }
            prev_name = Some(name.to_owned());
            let blob_idx = if let Some(&existing) = blobs.get(&(tzif_off, tzif_len)) {
                existing
            } else {
                let tzif_end = tzif_off.checked_add(tzif_len)?;
                let tzif = payload_slice.get(tzif_off..tzif_end)?;
                let zone = parse_tzif(tzif)?;
                let idx = parsed.len();
                parsed.push(zone);
                blobs.insert((tzif_off, tzif_len), idx);
                idx
            };
            zones.push((name.to_owned(), blob_idx));
        }
        Some(Self { zones, parsed })
    }

    fn zone(&self, name: &str) -> Option<&Zone> {
        if name == FORBIDDEN_ZONE {
            return None;
        }
        let idx = self
            .zones
            .binary_search_by(|(candidate, _)| candidate.as_str().cmp(name))
            .ok()?;
        let &(_, blob_idx) = self.zones.get(idx)?;
        self.parsed.get(blob_idx)
    }
}

fn pinned_2025b() -> Result<&'static Bundle> {
    static BUNDLE: OnceLock<Result<Bundle>> = OnceLock::new();
    match BUNDLE.get_or_init(|| Bundle::decode(PINNED_2025B_BYTES)) {
        Ok(bundle) => Ok(bundle),
        Err(fault) => Err(fault.clone()),
    }
}

fn parse_policy(text: &str) -> Result<DstPolicy> {
    match text {
        "reject" => Ok(DstPolicy::Reject),
        "earlier" => Ok(DstPolicy::Earlier),
        "later" => Ok(DstPolicy::Later),
        _ => Err(Fault::Code("invalid-local-timestamp")),
    }
}

pub(crate) fn is_valid_policy(text: &str) -> bool {
    parse_policy(text).is_ok()
}

pub(crate) fn resolve_local_timestamp(local: &str, zone_name: &str, policy: &str) -> Result<i128> {
    let wall = calendar::parse_local_timestamp(local)?;
    let bundle = pinned_2025b()?;
    let zone = bundle
        .zone(zone_name)
        .ok_or(Fault::Code("invalid-timezone"))?;
    let policy = parse_policy(policy)?;
    let offset = match zone.resolve(wall) {
        LocalOffset::Unambiguous(offset) => offset,
        LocalOffset::Gap => return Err(Fault::Code("nonexistent-local-time")),
        LocalOffset::Fold { before, after } => match policy {
            DstPolicy::Reject => return Err(Fault::Code("ambiguous-local-time")),
            DstPolicy::Earlier => before,
            DstPolicy::Later => after,
        },
    };
    let utc_secs = wall
        .local_secs
        .checked_sub(offset)
        .ok_or(Fault::Code("date-overflow"))?;
    let nanos = i128::from(utc_secs)
        .checked_mul(calendar::SEC_NS)
        .and_then(|s| s.checked_add(i128::from(wall.nanos)))
        .ok_or(Fault::Code("date-overflow"))?;
    if !(calendar::MIN_INSTANT..=calendar::MAX_INSTANT).contains(&nanos) {
        return Err(Fault::Code("date-overflow"));
    }
    Ok(nanos)
}
