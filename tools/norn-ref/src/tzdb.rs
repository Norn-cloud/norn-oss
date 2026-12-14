use std::collections::BTreeMap;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::calendar::{self, LocalWallTime};
use crate::{Fault, Result, ensure};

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

#[derive(Clone, Copy)]
enum RuleDate {
    MonthWeekDay { month: u8, week: u8, dow: u8 },
    Julian1(u16),
    Julian0(u16),
}

#[derive(Clone, Copy)]
struct TransitionRule {
    date: RuleDate,
    time_secs: i64,
}

#[derive(Clone, Copy)]
enum PosixTz {
    Fixed(i64),
    Dst {
        std_offset: i64,
        dst_offset: i64,
        start: TransitionRule,
        end: TransitionRule,
    },
}

struct Zone {
    initial_offset: i64,
    transitions: Vec<(i64, i64)>,
    posix: Option<PosixTz>,
}

struct Bundle {
    zones: Vec<(&'static str, usize)>,
    parsed: Vec<Zone>,
}

enum LocalOffset {
    Unambiguous(i64),
    Gap,
    Fold { before: i64, after: i64 },
}

fn ok(cond: bool) -> Option<()> {
    cond.then_some(())
}

fn read_arr<const N: usize>(bytes: &[u8], off: usize) -> Option<[u8; N]> {
    bytes.get(off..off.checked_add(N)?)?.try_into().ok()
}

fn u32_le(b: &[u8], off: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(read_arr(b, off)?)).ok()
}

struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn eat(&mut self, byte: u8) -> bool {
        self.0.strip_prefix(&[byte]).is_some_and(|r| {
            self.0 = r;
            true
        })
    }

    fn skip_desig(&mut self) -> Option<()> {
        if self.eat(b'<') {
            let len = self.0.iter().position(|&b| b == b'>')?;
            let (inside, rest) = self.0.split_at(len);
            ok(!inside.is_empty()
                && inside
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-')))?;
            self.0 = &rest[1..];
        } else {
            let len = self
                .0
                .iter()
                .take_while(|b| b.is_ascii_alphabetic())
                .count();
            ok(len > 0)?;
            self.0 = &self.0[len..];
        }
        Some(())
    }

    fn uint(&mut self) -> Option<i64> {
        let len = self.0.iter().take_while(|b| b.is_ascii_digit()).count();
        ok(len > 0)?;
        let mut value = 0_i64;
        for &b in &self.0[..len] {
            value = value.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
        }
        self.0 = &self.0[len..];
        Some(value)
    }

    fn uint_in(&mut self, lo: i64, hi: i64) -> Option<i64> {
        let v = self.uint()?;
        (lo..=hi).contains(&v).then_some(v)
    }

    fn hms(&mut self, invert_sign: bool) -> Option<i64> {
        let neg = if self.eat(b'-') {
            true
        } else {
            self.eat(b'+');
            false
        };
        let h = self.uint()?;
        let (mut m, mut s) = (0, 0);
        if self.eat(b':') {
            m = self.uint_in(0, 59)?;
            if self.eat(b':') {
                s = self.uint_in(0, 59)?;
            }
        }
        let total = h.checked_mul(3_600)?.checked_add(m * 60)?.checked_add(s)?;
        if neg ^ invert_sign {
            total.checked_neg()
        } else {
            Some(total)
        }
    }

    fn rule(&mut self) -> Option<TransitionRule> {
        let date = if self.eat(b'M') {
            let m = self.uint_in(1, 12)?;
            ok(self.eat(b'.'))?;
            let w = self.uint_in(1, 5)?;
            ok(self.eat(b'.'))?;
            let d = self.uint_in(0, 6)?;
            RuleDate::MonthWeekDay {
                month: m as u8,
                week: w as u8,
                dow: d as u8,
            }
        } else if self.eat(b'J') {
            RuleDate::Julian1(self.uint_in(1, 365)? as u16)
        } else {
            RuleDate::Julian0(self.uint_in(0, 365)? as u16)
        };
        let time_secs = if self.eat(b'/') {
            self.hms(false)?
        } else {
            7_200
        };
        Some(TransitionRule { date, time_secs })
    }
}

fn parse_posix_tz(text: &str) -> Option<PosixTz> {
    let mut c = Cursor(text.as_bytes());
    c.skip_desig()?;
    let std_offset = c.hms(true)?;
    if c.0.is_empty() {
        return Some(PosixTz::Fixed(std_offset));
    }
    c.skip_desig()?;
    let dst_offset = if c.0.first() == Some(&b',') {
        std_offset.checked_add(3_600)?
    } else {
        c.hms(true)?
    };
    ok(c.eat(b','))?;
    let start = c.rule()?;
    ok(c.eat(b','))?;
    let end = c.rule()?;
    c.0.is_empty().then_some(PosixTz::Dst {
        std_offset,
        dst_offset,
        start,
        end,
    })
}

fn parse_tzif_header(bytes: &[u8], start: usize) -> Option<(u8, [usize; 6], usize)> {
    let end = start.checked_add(TZIF_HEADER_LEN)?;
    let hdr = bytes.get(start..end)?;
    ok(hdr.get(..4) == Some(b"TZif".as_slice()))?;
    let mut counts = [0_usize; 6];
    for (slot, off) in counts.iter_mut().zip([20, 24, 28, 32, 36, 40]) {
        *slot = usize::try_from(u32::from_be_bytes(read_arr(hdr, off)?)).ok()?;
    }
    Some((hdr[4], counts, end))
}

fn parse_tzif(bytes: &[u8]) -> Option<Zone> {
    let (ver1, c1, data1) = parse_tzif_header(bytes, 0)?;
    let v1_body = c1[3]
        .checked_mul(5)?
        .checked_add(c1[4].checked_mul(6)?)?
        .checked_add(c1[5])?
        .checked_add(c1[2].checked_mul(8)?)?
        .checked_add(c1[1])?
        .checked_add(c1[0])?;
    let (ver2, [isut, isstd, leap, timecnt, typecnt, charcnt], mut pos) =
        parse_tzif_header(bytes, data1.checked_add(v1_body)?)?;
    ok(matches!(ver2, b'2' | b'3' | b'4') && ver2 == ver1 && typecnt > 0)?;
    let mut times = Vec::with_capacity(timecnt);
    for _ in 0..timecnt {
        let t = i64::from_be_bytes(read_arr(bytes, pos)?);
        ok(times.last().is_none_or(|&prev| t > prev))?;
        times.push(t);
        pos = pos.checked_add(8)?;
    }
    let type_indices = bytes.get(pos..pos.checked_add(timecnt)?)?;
    pos = pos.checked_add(timecnt)?;
    let mut utoffs = Vec::with_capacity(typecnt);
    for _ in 0..typecnt {
        utoffs.push(i64::from(i32::from_be_bytes(read_arr(bytes, pos)?)));
        pos = pos.checked_add(6)?;
    }
    let skip = charcnt
        .checked_add(leap.checked_mul(12)?)?
        .checked_add(isstd)?
        .checked_add(isut)?;
    let footer = bytes.get(pos.checked_add(skip)?..)?;
    let interior = std::str::from_utf8(footer.strip_prefix(b"\n")?.strip_suffix(b"\n")?).ok()?;
    let posix = if interior.is_empty() {
        None
    } else {
        Some(parse_posix_tz(interior)?)
    };
    let transitions = times
        .into_iter()
        .zip(type_indices)
        .map(|(t, &i)| Some((t, *utoffs.get(usize::from(i))?)))
        .collect::<Option<Vec<_>>>()?;
    Some(Zone {
        initial_offset: utoffs[0],
        transitions,
        posix,
    })
}

fn rule_utc(year: i64, rule: TransitionRule, offset: i64) -> i64 {
    let day_num = match rule.date {
        RuleDate::MonthWeekDay { month, week, dow } => {
            let (m, w, d) = (i64::from(month), i64::from(week), i64::from(dow));
            let first_dow = (calendar::days_from_civil_proleptic(year, m, 1) + 4).rem_euclid(7);
            let mut day = 1 + (d - first_dow).rem_euclid(7) + (w - 1) * 7;
            if day > calendar::month_len_proleptic(year, m) {
                day -= 7;
            }
            calendar::days_from_civil_proleptic(year, m, day)
        }
        RuleDate::Julian1(n) => {
            let n = i64::from(n);
            calendar::days_from_civil_proleptic(year, 1, 1)
                + if n <= 59 || !calendar::is_leap_year(year) {
                    n - 1
                } else {
                    n
                }
        }
        RuleDate::Julian0(n) => calendar::days_from_civil_proleptic(year, 1, 1) + i64::from(n),
    };
    day_num * 86_400 + rule.time_secs - offset
}

fn max_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (x, y) => x.or(y),
    }
}

impl Zone {
    fn resolve(&self, wall: LocalWallTime) -> LocalOffset {
        let (lo_u, hi_u) = (
            wall.local_secs.saturating_sub(172_800),
            wall.local_secs.saturating_add(172_800),
        );
        let (mut first, mut last) = (None, None);
        let mut check = |a: Option<i64>, b: Option<i64>, offset: i64| {
            if let Some(utc) = wall.local_secs.checked_sub(offset)
                && a.is_none_or(|s| utc >= s)
                && b.is_none_or(|e| utc < e)
                && last != Some(offset)
            {
                first.get_or_insert(offset);
                last = Some(offset);
            }
        };
        let t_last = self.transitions.last().map(|&(t, _)| t);
        if !self.transitions.is_empty() {
            let idx = self.transitions.partition_point(|&(t, _)| t <= lo_u);
            let (mut prev_t, mut prev_o) = idx
                .checked_sub(1)
                .and_then(|i| self.transitions.get(i))
                .map_or((None, self.initial_offset), |&(t, o)| (Some(t), o));
            for &(t, o) in &self.transitions[idx..] {
                check(prev_t, Some(t), prev_o);
                (prev_t, prev_o) = (Some(t), o);
                if t > hi_u {
                    break;
                }
            }
            if self.posix.is_none() && prev_t.is_none_or(|t| t <= hi_u) {
                check(prev_t, None, prev_o);
            }
        }
        if let Some(posix) = self.posix
            && t_last.is_none_or(|last_t| hi_u >= last_t)
        {
            match posix {
                PosixTz::Fixed(offset) => check(t_last, None, offset),
                PosixTz::Dst {
                    std_offset,
                    dst_offset,
                    start,
                    end,
                } => {
                    let y = i64::from(wall.year);
                    let mut events = [(0_i64, 0_u8, 0_i64); 6];
                    for (i, yr) in [y - 1, y, y + 1].into_iter().enumerate() {
                        events[i * 2] = (rule_utc(yr, start, std_offset), 1, dst_offset);
                        events[i * 2 + 1] = (rule_utc(yr, end, dst_offset), 0, std_offset);
                    }
                    events.sort_unstable();
                    let (mut prev_t, mut prev_o) = (
                        None,
                        if events[0].1 == 1 {
                            std_offset
                        } else {
                            dst_offset
                        },
                    );
                    for (t, _, o) in events {
                        let a = max_opt(prev_t, t_last);
                        if a.is_none_or(|s| s < t) {
                            check(a, Some(t), prev_o);
                        }
                        (prev_t, prev_o) = (Some(t), o);
                    }
                    check(max_opt(prev_t, t_last), None, prev_o);
                }
            }
        }
        match (first, last) {
            (None, _) => LocalOffset::Gap,
            (Some(before), Some(after)) if before != after => LocalOffset::Fold { before, after },
            (Some(offset), _) => LocalOffset::Unambiguous(offset),
        }
    }
}

impl Bundle {
    fn decode_inner(bytes: &'static [u8]) -> Option<Self> {
        ok(Sha256::digest(bytes).as_slice() == PINNED_2025B_SHA256.as_slice())?;
        let hdr = bytes.get(..HEADER_LEN)?;
        ok(hdr.get(..8) == Some(BUNDLE_MAGIC.as_slice())
            && u16::from_le_bytes(read_arr(hdr, 10)?) == 0)?;
        let release_end =
            HEADER_LEN.checked_add(usize::from(u16::from_le_bytes(read_arr(hdr, 8)?)))?;
        let zone_count = u32_le(hdr, 12)?;
        let index_end = release_end.checked_add(zone_count.checked_mul(ENTRY_LEN)?)?;
        let names_end = index_end.checked_add(u32_le(hdr, 16)?)?;
        let payload_end = names_end.checked_add(u32_le(hdr, 20)?)?;
        ok(zone_count > 0
            && payload_end == bytes.len()
            && std::str::from_utf8(bytes.get(HEADER_LEN..release_end)?).ok()?
                == PINNED_2025B_RELEASE)?;
        let (index, names, payload) = (
            bytes.get(release_end..index_end)?,
            bytes.get(index_end..names_end)?,
            bytes.get(names_end..payload_end)?,
        );
        let (mut zones, mut parsed, mut blobs) =
            (Vec::with_capacity(zone_count), Vec::new(), BTreeMap::new());
        let mut prev: Option<&str> = None;
        for e in index.as_chunks::<ENTRY_LEN>().0 {
            let (no, nl, to, tl) = (u32_le(e, 0)?, u32_le(e, 4)?, u32_le(e, 8)?, u32_le(e, 12)?);
            let name = std::str::from_utf8(names.get(no..no.checked_add(nl)?)?).ok()?;
            ok(!name.is_empty() && name != FORBIDDEN_ZONE && prev.is_none_or(|p| name > p))?;
            prev = Some(name);
            let blob_idx = match blobs.get(&(to, tl)) {
                Some(&idx) => idx,
                None => {
                    let zone = parse_tzif(payload.get(to..to.checked_add(tl)?)?)?;
                    let idx = parsed.len();
                    parsed.push(zone);
                    blobs.insert((to, tl), idx);
                    idx
                }
            };
            zones.push((name, blob_idx));
        }
        Some(Self { zones, parsed })
    }

    fn zone(&self, name: &str) -> Option<&Zone> {
        ok(name != FORBIDDEN_ZONE)?;
        let idx = self.zones.binary_search_by(|&(c, _)| c.cmp(name)).ok()?;
        self.parsed.get(self.zones[idx].1)
    }
}

fn pinned_2025b() -> Result<&'static Bundle> {
    static BUNDLE: OnceLock<Result<Bundle>> = OnceLock::new();
    BUNDLE
        .get_or_init(|| Bundle::decode_inner(PINNED_2025B_BYTES).ok_or(Fault::Code("tzdb-invalid")))
        .as_ref()
        .map_err(Clone::clone)
}

pub(crate) fn is_valid_policy(text: &str) -> bool {
    matches!(text, "reject" | "earlier" | "later")
}

pub(crate) fn resolve_local_timestamp(local: &str, zone_name: &str, policy: &str) -> Result<i128> {
    let wall = calendar::parse_local_timestamp(local)?;
    let zone = pinned_2025b()?
        .zone(zone_name)
        .ok_or(Fault::Code("invalid-timezone"))?;
    ensure(is_valid_policy(policy), "invalid-local-timestamp")?;
    let offset = match (zone.resolve(wall), policy) {
        (LocalOffset::Unambiguous(o), _) => o,
        (LocalOffset::Gap, _) => return Err(Fault::Code("nonexistent-local-time")),
        (LocalOffset::Fold { before, .. }, "earlier") => before,
        (LocalOffset::Fold { after, .. }, "later") => after,
        (LocalOffset::Fold { .. }, _) => return Err(Fault::Code("ambiguous-local-time")),
    };
    let utc = wall
        .local_secs
        .checked_sub(offset)
        .ok_or(Fault::Code("date-overflow"))?;
    let nanos = i128::from(utc)
        .checked_mul(calendar::SEC_NS)
        .and_then(|s| s.checked_add(i128::from(wall.nanos)))
        .ok_or(Fault::Code("date-overflow"))?;
    ensure(
        (calendar::MIN_INSTANT..=calendar::MAX_INSTANT).contains(&nanos),
        "date-overflow",
    )?;
    Ok(nanos)
}
