#![doc = " Offline IANA timezone resolver contract and pinned `2025b` default database"]
#![doc = " for deterministic Ring-0 evaluation (`norn-core`)."]
#![doc = ""]
#![doc = " [`PinnedTzdb::v2025b`] reads only the compiled-in `NTZDB01\\0` bundle bytes"]
#![doc = " verified against the pinned SHA-256 digest and pre-parses every distinct"]
#![doc = " `TZif` blob once via [`OnceLock`]. Never consults ZEN, host zoneinfo, `TZ`,"]
#![doc = " clocks, or IO, and stays `wasm32`-clean."]

use std::collections::BTreeMap;
use std::sync::OnceLock;

use jiff::tz::TimeZone;
use norn_canonical::HashProfile;

#[doc = " Built-in IANA tzdb `2025b` release identifier."]
pub const TZDB_RELEASE_2025B: &str = "2025b";

#[doc = " Exact SHA-256 digest of the compiled-in `2025b` bundle bytes."]
pub const TZDB_SHA256_2025B: &str =
    "6b6514f7fed817ad3cf616de4532c6ec7da85929336b7a2956b8f9f40f5fbf59";

const TZDB_BUNDLE_MAGIC: &[u8; 8] = b"NTZDB01\0";
const MAX_TZDB_BUNDLE_BYTES: usize = 4_194_304;
const MAX_TZDB_ZONE_BLOB_BYTES: usize = 65_536;
const MAX_TZDB_ZONES: usize = 4_096;
const MAX_TZDB_RELEASE_LEN: usize = 64;
const MAX_TZDB_ZONE_NAME_LEN: usize = 255;
const HEADER_LEN: usize = 24;
const ENTRY_LEN: usize = 16;
const TZIF_HEADER_LEN: usize = 44;
pub(crate) const FORBIDDEN_FACTORY_ZONE: &str = "Factory";

const BUILTIN_2025B_BYTES: &[u8] = include_bytes!("../../norn-expr/data/tzdb/2025b.tzdb");

#[doc = " Verified offline IANA timezone lookup bound to a bundle SHA-256 digest."]
#[doc = ""]
#[doc = " [`crate::eval_with_budget_in`] queries [`Self::timezone`] for every"]
#[doc = " `ResolveLocalTimestamp` operation (including nested branches, match arms,"]
#[doc = " guards, and folds) with no fallback to [`PinnedTzdb::v2025b`] or any host"]
#[doc = " timezone source. Callers that pin a specific bundle (for example decision"]
#[doc = " replay) check [`Self::sha256`] separately."]
pub trait TimeZoneResolver {
    #[doc = " Looks up a pre-parsed timezone by exact case-sensitive IANA identifier."]
    #[doc = ""]
    #[doc = " Returns `None` for unknown names, case mismatches, and forbidden"]
    #[doc = " non-IANA zones such as `Factory`."]
    fn timezone(&self, name: &str) -> Option<&TimeZone>;

    #[doc = " Returns the lowercase hexadecimal SHA-256 digest of the backing bundle."]
    fn sha256(&self) -> &str;
}

#[derive(Debug, PartialEq, Eq)]
struct ZoneEntry {
    name: String,
    blob_index: usize,
}

#[doc = " Immutable, pre-parsed offline IANA timezone database pinned to `2025b`."]
#[derive(Debug)]
pub struct PinnedTzdb {
    release: String,
    sha256: String,
    zones: Vec<ZoneEntry>,
    parsed: Vec<TimeZone>,
}

impl PinnedTzdb {
    #[doc = " Returns the compiled-in, digest-verified IANA tzdb `2025b` database."]
    #[must_use]
    pub fn v2025b() -> &'static Self {
        static BUNDLE: OnceLock<PinnedTzdb> = OnceLock::new();
        BUNDLE.get_or_init(|| {
            Self::decode_verified(BUILTIN_2025B_BYTES, TZDB_RELEASE_2025B, TZDB_SHA256_2025B)
                .unwrap_or_else(Self::fail_closed_empty)
        })
    }

    #[doc = " Returns the embedded IANA release identifier (`\"2025b\"`)."]
    #[must_use]
    pub fn release(&self) -> &str {
        &self.release
    }

    #[doc = " Returns the lowercase hexadecimal SHA-256 digest of the bundle bytes."]
    #[must_use]
    #[allow(
        clippy::same_name_method,
        reason = "inherent digest accessor predates TimeZoneResolver"
    )]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    #[doc = " Returns the number of admitted IANA zone identifiers."]
    #[must_use]
    pub fn zone_count(&self) -> usize {
        self.zones.len()
    }

    #[doc = " Returns whether `name` is an exact case-sensitive admitted IANA zone."]
    #[must_use]
    pub fn contains_zone(&self, name: &str) -> bool {
        self.zone_entry(name).is_some()
    }

    fn zone_entry(&self, name: &str) -> Option<&ZoneEntry> {
        if name == FORBIDDEN_FACTORY_ZONE {
            return None;
        }
        let idx = self
            .zones
            .binary_search_by(|entry| entry.name.as_str().cmp(name))
            .ok()?;
        self.zones.get(idx)
    }

    fn fail_closed_empty() -> Self {
        Self {
            release: String::new(),
            sha256: String::new(),
            zones: Vec::new(),
            parsed: Vec::new(),
        }
    }

    fn decode_verified(
        bytes: &[u8],
        expected_release: &str,
        expected_sha256: &str,
    ) -> Option<Self> {
        if bytes.len() > MAX_TZDB_BUNDLE_BYTES {
            return None;
        }
        let actual = HashProfile::Legacy0.hash_canonical_bytes(bytes);
        if actual != expected_sha256 {
            return None;
        }
        let sections = parse_sections(bytes)?;
        if sections.release != expected_release {
            return None;
        }
        let (zones, parsed) = parse_zone_entries(&sections)?;
        Some(Self {
            release: sections.release.to_owned(),
            sha256: actual,
            zones,
            parsed,
        })
    }
}

impl TimeZoneResolver for PinnedTzdb {
    fn timezone(&self, name: &str) -> Option<&TimeZone> {
        let entry = self.zone_entry(name)?;
        self.parsed.get(entry.blob_index)
    }

    fn sha256(&self) -> &str {
        &self.sha256
    }
}

#[doc = " Zero-sized lazy proxy for [`PinnedTzdb::v2025b`]: avoids hashing 221 KB and"]
#[doc = " parsing 340 `TZif` blobs during cold non-temporal evaluations, initializing"]
#[doc = " the pinned `OnceLock` bundle only when a temporal op actually resolves a"]
#[doc = " timezone."]
pub(crate) struct LazyDefaultTzdb;

impl TimeZoneResolver for LazyDefaultTzdb {
    fn timezone(&self, name: &str) -> Option<&TimeZone> {
        PinnedTzdb::v2025b().timezone(name)
    }

    fn sha256(&self) -> &str {
        TZDB_SHA256_2025B
    }
}

struct ParsedSections<'a> {
    release: &'a str,
    zone_count: usize,
    index_slice: &'a [u8],
    names_slice: &'a [u8],
    payload_slice: &'a [u8],
}

fn parse_sections(bytes: &[u8]) -> Option<ParsedSections<'_>> {
    let header = bytes.get(..HEADER_LEN)?;
    if header.get(..8) != Some(TZDB_BUNDLE_MAGIC.as_slice()) {
        return None;
    }
    let release_len = usize::from(read_u16_le(header, 8)?);
    if read_u16_le(header, 10)? != 0 {
        return None;
    }
    let zone_count = usize::try_from(read_u32_le(header, 12)?).ok()?;
    let names_len = usize::try_from(read_u32_le(header, 16)?).ok()?;
    let payload_len = usize::try_from(read_u32_le(header, 20)?).ok()?;

    if release_len == 0
        || release_len > MAX_TZDB_RELEASE_LEN
        || zone_count == 0
        || zone_count > MAX_TZDB_ZONES
    {
        return None;
    }

    let release_end = HEADER_LEN.checked_add(release_len)?;
    let index_bytes = zone_count.checked_mul(ENTRY_LEN)?;
    let index_end = release_end.checked_add(index_bytes)?;
    let names_end = index_end.checked_add(names_len)?;
    let payload_end = names_end.checked_add(payload_len)?;
    if payload_end != bytes.len() {
        return None;
    }

    let release = std::str::from_utf8(bytes.get(HEADER_LEN..release_end)?).ok()?;
    if !is_valid_ascii_token(release) {
        return None;
    }

    Some(ParsedSections {
        release,
        zone_count,
        index_slice: bytes.get(release_end..index_end)?,
        names_slice: bytes.get(index_end..names_end)?,
        payload_slice: bytes.get(names_end..payload_end)?,
    })
}

fn parse_zone_entries(sections: &ParsedSections<'_>) -> Option<(Vec<ZoneEntry>, Vec<TimeZone>)> {
    let mut zones = Vec::with_capacity(sections.zone_count);
    let mut blob_slots: BTreeMap<(usize, usize), (usize, &str)> = BTreeMap::new();
    let mut previous_name: Option<&str> = None;

    for index in 0..sections.zone_count {
        let entry_start = index.checked_mul(ENTRY_LEN)?;
        let entry_end = entry_start.checked_add(ENTRY_LEN)?;
        let entry = sections.index_slice.get(entry_start..entry_end)?;

        let name_offset = usize::try_from(read_u32_le(entry, 0)?).ok()?;
        let name_len = usize::try_from(read_u32_le(entry, 4)?).ok()?;
        let tzif_offset = usize::try_from(read_u32_le(entry, 8)?).ok()?;
        let tzif_len = usize::try_from(read_u32_le(entry, 12)?).ok()?;

        let name = decode_zone_name(sections.names_slice, name_offset, name_len)?;
        if let Some(prev) = previous_name
            && name <= prev
        {
            return None;
        }
        previous_name = Some(name);

        if tzif_len == 0 || tzif_len > MAX_TZDB_ZONE_BLOB_BYTES {
            return None;
        }
        let tzif_end = tzif_offset.checked_add(tzif_len)?;
        sections.payload_slice.get(tzif_offset..tzif_end)?;

        let blob_index = if let Some(&(existing, _)) = blob_slots.get(&(tzif_offset, tzif_len)) {
            existing
        } else {
            let next_idx = blob_slots.len();
            blob_slots.insert((tzif_offset, tzif_len), (next_idx, name));
            next_idx
        };

        zones.push(ZoneEntry {
            name: name.to_owned(),
            blob_index,
        });
    }

    verify_exact_payload_partition(&blob_slots, sections.payload_slice.len())?;
    let parsed_zones = parse_distinct_tzif_blobs(&blob_slots, sections.payload_slice)?;
    Some((zones, parsed_zones))
}

fn decode_zone_name(names_slice: &[u8], name_offset: usize, name_len: usize) -> Option<&str> {
    if name_len == 0 || name_len > MAX_TZDB_ZONE_NAME_LEN {
        return None;
    }
    let name_end = name_offset.checked_add(name_len)?;
    let name = std::str::from_utf8(names_slice.get(name_offset..name_end)?).ok()?;
    if !is_valid_ascii_token(name) || name == FORBIDDEN_FACTORY_ZONE {
        return None;
    }
    Some(name)
}

fn verify_exact_payload_partition<V>(
    blob_slots: &BTreeMap<(usize, usize), V>,
    payload_len: usize,
) -> Option<()> {
    let mut cursor = 0_usize;
    for &(offset, len) in blob_slots.keys() {
        if offset != cursor {
            return None;
        }
        cursor = cursor.checked_add(len)?;
    }
    (cursor == payload_len).then_some(())
}

fn parse_distinct_tzif_blobs(
    blob_slots: &BTreeMap<(usize, usize), (usize, &str)>,
    payload_slice: &[u8],
) -> Option<Vec<TimeZone>> {
    let mut parsed_slots: Vec<Option<TimeZone>> = vec![None; blob_slots.len()];
    for (&(tzif_offset, tzif_len), &(blob_index, zone_name)) in blob_slots {
        let tzif_end = tzif_offset.checked_add(tzif_len)?;
        let tzif_bytes = payload_slice.get(tzif_offset..tzif_end)?;
        if !validate_tzif_exact_framing(tzif_bytes) {
            return None;
        }
        let tz = TimeZone::tzif(zone_name, tzif_bytes).ok()?;
        let slot = parsed_slots.get_mut(blob_index)?;
        *slot = Some(tz);
    }
    parsed_slots.into_iter().collect()
}

fn validate_tzif_exact_framing(data: &[u8]) -> bool {
    let Some((ver, v1_end)) = parse_tzif_block(data, 0, false) else {
        return false;
    };
    if ver == 0 {
        return v1_end == data.len();
    }
    let Some((ver2, v2_end)) = parse_tzif_block(data, v1_end, true) else {
        return false;
    };
    if ver2 != ver {
        return false;
    }
    let Some(footer) = data.get(v2_end..) else {
        return false;
    };
    if footer.len() < 2 || footer.first() != Some(&b'\n') || footer.last() != Some(&b'\n') {
        return false;
    }
    let Some(interior_end) = footer.len().checked_sub(1) else {
        return false;
    };
    let Some(interior) = footer.get(1..interior_end) else {
        return false;
    };
    if interior.contains(&b'\n') || interior.contains(&0) {
        return false;
    }
    if ver == b'2' && !interior.is_empty() {
        let Ok(footer_str) = std::str::from_utf8(interior) else {
            return false;
        };
        if !validate_v2_posix_tz_footer(footer_str) {
            return false;
        }
    }
    true
}

fn validate_v2_posix_tz_footer(footer: &str) -> bool {
    for rule in footer.split(',').skip(1) {
        if let Some((_, time_part)) = rule.split_once('/') {
            let hour_str = time_part.split(':').next().unwrap_or("");
            if hour_str.is_empty() || !hour_str.bytes().all(|byte| byte.is_ascii_digit()) {
                return false;
            }
            let Ok(hour) = hour_str.parse::<u16>() else {
                return false;
            };
            if hour > 24 {
                return false;
            }
        }
    }
    true
}

fn parse_tzif_block(data: &[u8], start: usize, v2: bool) -> Option<(u8, usize)> {
    let header_end = start.checked_add(TZIF_HEADER_LEN)?;
    let header = data.get(start..header_end)?;
    if header.get(..4) != Some(b"TZif".as_slice()) {
        return None;
    }
    let version = *header.get(4)?;
    if !matches!(version, 0 | b'2' | b'3' | b'4') {
        return None;
    }
    let isut = usize::try_from(read_u32_be(header, 20)?).ok()?;
    let isstd = usize::try_from(read_u32_be(header, 24)?).ok()?;
    let leap = usize::try_from(read_u32_be(header, 28)?).ok()?;
    let time_cnt = usize::try_from(read_u32_be(header, 32)?).ok()?;
    let type_cnt = usize::try_from(read_u32_be(header, 36)?).ok()?;
    let char_cnt = usize::try_from(read_u32_be(header, 40)?).ok()?;
    if type_cnt == 0 {
        return None;
    }
    let time_bytes = time_cnt.checked_mul(if v2 { 8 } else { 4 })?;
    let leap_bytes = leap.checked_mul(if v2 { 12 } else { 8 })?;
    let type_bytes = type_cnt.checked_mul(6)?;
    let block_end = header_end
        .checked_add(time_bytes)?
        .checked_add(time_cnt)?
        .checked_add(type_bytes)?
        .checked_add(char_cnt)?
        .checked_add(leap_bytes)?
        .checked_add(isstd)?
        .checked_add(isut)?;
    (block_end <= data.len()).then_some((version, block_end))
}

fn read_u16_le(slice: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let bytes: [u8; 2] = slice.get(offset..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(slice: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = slice.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u32_be(slice: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes: [u8; 4] = slice.get(offset..end)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn is_valid_ascii_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !byte.is_ascii_whitespace())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "pinned test vectors fail loudly"
)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::tz::TimeZone;
    use norn_ir::v2::core::{TrapKind, TrapSite};
    use norn_ir::v2::idx::{Idx, ValueId};

    use super::{PinnedTzdb, TZDB_SHA256_2025B, TimeZoneResolver};
    use crate::persisted::parse_instant_nanos;
    use crate::{
        AdmittedCore, ContractError, CoreEnv, EvalExit, ValidatedInputs, Value, admit_core, eval,
        eval_elided, eval_with_budget, eval_with_budget_in,
    };

    const BUILTIN_2026C_BYTES: &[u8] = include_bytes!("../../norn-expr/data/tzdb/2026c.tzdb");
    const TZDB_SHA256_2026C: &str =
        "e0cda9ad9e465ee416b473b0e2e8686a468c8c66a6f279b9c7379c5650b38018";
    const CORE_VECTORS: &str = include_str!("../../../fixtures/v2_conformance/core-vectors.json");

    struct CustomTzdb<'a>(BTreeMap<&'static str, &'a TimeZone>, &'static str);

    impl TimeZoneResolver for CustomTzdb<'_> {
        fn timezone(&self, name: &str) -> Option<&TimeZone> {
            self.0.get(name).copied()
        }

        fn sha256(&self) -> &str {
            self.1
        }
    }

    fn load_program(name: &str, budget: u64) -> AdmittedCore {
        let root: serde_json::Value = serde_json::from_str(CORE_VECTORS).unwrap();
        let prog = serde_json::from_value(root["programs"][name].clone()).unwrap();
        let aliases = BTreeMap::new();
        admit_core(prog, &CoreEnv { aliases, budget }).unwrap()
    }

    #[test]
    fn eval_with_budget_in_uses_selected_resolver_across_nested_ops_without_fallback() {
        let v25 = PinnedTzdb::v2025b();
        let v26 =
            PinnedTzdb::decode_verified(BUILTIN_2026C_BYTES, "2026c", TZDB_SHA256_2026C).unwrap();
        let (r25, r26): (&dyn TimeZoneResolver, &dyn TimeZoneResolver) = (v25, &v26);
        assert_eq!(
            (r25.sha256(), r26.sha256()),
            (TZDB_SHA256_2025B, TZDB_SHA256_2026C)
        );
        assert!(r25.timezone("America/Edmonton").is_some() && r25.timezone("Factory").is_none());

        let (core, ed, local) = (
            load_program("tzdb_nested", 100_000),
            "America/Edmonton",
            "2026-12-31T23:30:00",
        );
        let w25 = parse_instant_nanos("2027-01-01T06:30:00Z").unwrap();
        let w26 = parse_instant_nanos("2027-01-01T05:30:00Z").unwrap();
        assert_ne!(w25, w26);
        let mk = |prog: &AdmittedCore, mode, zone: &str, want| {
            let args = vec![
                Value::Int(mode),
                Value::Text(local.into()),
                Value::Text(zone.into()),
                Value::Instant(want),
                Value::List(vec![Value::Int(0)]),
            ];
            ValidatedInputs::new(prog, args, BTreeMap::new()).unwrap()
        };
        let run = |prog: &AdmittedCore, inp: &ValidatedInputs, lim, tz: &dyn TimeZoneResolver| {
            eval_with_budget_in(prog, inp, lim, tz).unwrap().exit
        };
        let inst = |nanos| EvalExit::Value(Value::Instant(nanos));

        let m0 = mk(&core, 0, ed, w25);
        let base = eval(&core, &m0).unwrap();
        assert_eq!(base.exit, inst(w25));
        assert_eq!(eval_with_budget(&core, &m0, u64::MAX).unwrap(), base);
        assert_eq!(
            eval_elided(&core, &m0, &core.elision_certificate()).unwrap(),
            base
        );

        let utc_tz = r25.timezone("UTC").unwrap();
        let empty = PinnedTzdb::fail_closed_empty();
        let utc_only = CustomTzdb(BTreeMap::from([("UTC", utc_tz)]), "utc");
        let sneaky = CustomTzdb(BTreeMap::from([("Factory", utc_tz)]), "fac");
        norn_testkit::finite::check_property([(0, 10_u32), (1, 12), (2, 18)], |(mode, at)| {
            let (i25, i26) = (mk(&core, mode, ed, w25), mk(&core, mode, ed, w26));
            let (at, kind) = (ValueId::from_raw(at), TrapKind::InvalidTimezone);
            let inv = EvalExit::Trap(TrapSite { at, kind });
            assert_eq!(run(&core, &i25, u64::MAX, r25), inst(w25));
            assert_eq!(run(&core, &i26, u64::MAX, r26), inst(w26));
            assert_eq!(run(&core, &i25, u64::MAX, &empty), inv);
            assert_eq!(run(&core, &i25, u64::MAX, &utc_only), inv);
            let fac = mk(&core, mode, "Factory", w25);
            assert_eq!(run(&core, &fac, u64::MAX, &sneaky), inv);
        });
        let guard_fallback = w26.checked_add(1_000_000_000).unwrap();
        let m1_miss = mk(&core, 1, ed, w26);
        assert_eq!(run(&core, &m1_miss, u64::MAX, r25), inst(guard_fallback));
        let utc_in = mk(&core, 0, "UTC", w25);
        let utc_want = parse_instant_nanos("2026-12-31T23:30:00Z").unwrap();
        assert_eq!(run(&core, &utc_in, u64::MAX, &utc_only), inst(utc_want));

        let rep26 = eval_with_budget_in(&core, &m0, u64::MAX, r26).unwrap();
        let less = rep26.fuel_used.saturating_sub(1);
        assert_eq!(rep26.exit, inst(w26));
        assert_eq!(run(&core, &m0, 0, r26), EvalExit::OutOfFuel);
        assert_eq!(run(&core, &m0, less, r26), EvalExit::OutOfFuel);
        assert_eq!(
            eval_with_budget_in(&core, &m0, rep26.fuel_used, r26),
            Ok(rep26)
        );
        let tight = load_program("tzdb_nested", 1);
        let tight_in = mk(&tight, 0, ed, w26);
        assert_eq!(run(&tight, &tight_in, u64::MAX, r26), EvalExit::OutOfFuel);
        let other = load_program("tzdb_other", 100);
        let mismatch = eval_with_budget_in(&other, &m0, u64::MAX, r26);
        assert_eq!(mismatch, Err(ContractError::ProgramMismatch));
    }
}
