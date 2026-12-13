#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    missing_docs,
    reason = "integration-test crate"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! Typed Core temporal interval, DST resolution, Allen-relation, wire-literal,
//! and versioned tzdb bundle tests.
use std::collections::BTreeMap;

use norn_core::persisted::parse_instant_nanos;
use norn_core::{
    CoreEnv, EvalExit, Totality, ValidatedInputs, Value as CoreValue, admit_core, eval,
};
use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, Param, TrapKind};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};

fn overlap_program() -> CoreProgram {
    let mut params = IdxVec::new();
    for name in ["a0", "a1", "b0", "b1"] {
        params
            .push(Param {
                name: name.to_owned(),
                ty: CoreType::Instant,
            })
            .expect("param");
    }
    CoreProgram {
        params,
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Instant,
                    op: Op::Param {
                        param: ParamId::from_raw(0),
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: CoreType::Instant,
                    op: Op::Param {
                        param: ParamId::from_raw(1),
                    },
                },
                Let {
                    id: ValueId::from_raw(2),
                    ty: CoreType::Instant,
                    op: Op::Param {
                        param: ParamId::from_raw(2),
                    },
                },
                Let {
                    id: ValueId::from_raw(3),
                    ty: CoreType::Instant,
                    op: Op::Param {
                        param: ParamId::from_raw(3),
                    },
                },
                Let {
                    id: ValueId::from_raw(4),
                    ty: CoreType::Bool,
                    op: Op::IntervalsOverlap {
                        a_start: ValueId::from_raw(0),
                        a_end: ValueId::from_raw(1),
                        b_start: ValueId::from_raw(2),
                        b_end: ValueId::from_raw(3),
                    },
                },
            ],
            result: ValueId::from_raw(4),
        },
    }
}

fn core_env() -> CoreEnv {
    CoreEnv {
        aliases: BTreeMap::new(),
        budget: 10_000,
    }
}

fn eval_overlap(a0: &str, a1: &str, b0: &str, b1: &str) -> EvalExit {
    let admitted = admit_core(overlap_program(), &core_env()).expect("admit overlap");
    let params = [a0, a1, b0, b1]
        .into_iter()
        .map(|ts| CoreValue::Instant(parse_instant_nanos(ts).expect("instant")))
        .collect();
    let inputs = ValidatedInputs::new(&admitted, params, BTreeMap::new()).expect("inputs");
    eval(&admitted, &inputs).expect("eval").exit
}

#[test]
fn core_temporal_intervals_and_trap_admission() {
    assert_eq!(
        eval_overlap(
            "2025-03-09T14:00:00Z",
            "2025-03-09T18:00:00Z",
            "2025-03-09T16:00:00Z",
            "2025-03-09T20:00:00Z",
        ),
        EvalExit::Value(CoreValue::Bool(true))
    );
    assert_eq!(
        eval_overlap(
            "2025-03-09T14:00:00Z",
            "2025-03-09T16:00:00Z",
            "2025-03-09T16:00:00Z",
            "2025-03-09T18:00:00Z",
        ),
        EvalExit::Value(CoreValue::Bool(false))
    );
    for (a0, a1, b0, b1) in [
        (
            "2025-03-09T14:00:00Z",
            "2025-03-09T14:00:00Z",
            "2025-03-09T15:00:00Z",
            "2025-03-09T16:00:00Z",
        ),
        (
            "2025-03-09T15:00:00Z",
            "2025-03-09T14:00:00Z",
            "2025-03-09T15:00:00Z",
            "2025-03-09T16:00:00Z",
        ),
    ] {
        assert!(matches!(
            eval_overlap(a0, a1, b0, b1),
            EvalExit::Trap(site) if site.kind == TrapKind::InvalidInterval
        ));
    }

    let text_ty = CoreType::Text { max_bytes: 64 };
    let resolve_prog = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: text_ty.clone(),
                    op: Op::Const {
                        value: Literal::Text("2025-11-02T01:30:00".to_owned()),
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: text_ty.clone(),
                    op: Op::Const {
                        value: Literal::Text("America/New_York".to_owned()),
                    },
                },
                Let {
                    id: ValueId::from_raw(2),
                    ty: text_ty,
                    op: Op::Const {
                        value: Literal::Text("reject".to_owned()),
                    },
                },
                Let {
                    id: ValueId::from_raw(3),
                    ty: CoreType::Instant,
                    op: Op::ResolveLocalTimestamp {
                        local: ValueId::from_raw(0),
                        zone: ValueId::from_raw(1),
                        policy: ValueId::from_raw(2),
                    },
                },
            ],
            result: ValueId::from_raw(3),
        },
    };
    let admitted = admit_core(resolve_prog, &core_env()).expect("admit resolve");
    assert!(matches!(
        admitted.totality(),
        Totality::Fallible { kinds, over_budget: false }
            if kinds.contains(&TrapKind::NonexistentLocalTime)
                && kinds.contains(&TrapKind::AmbiguousLocalTime)
                && kinds.contains(&TrapKind::InvalidTimezone)
    ));

    let days_prog = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Date,
                    op: Op::Const {
                        value: Literal::Date("2025-03-09".to_owned()),
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: CoreType::Date,
                    op: Op::Const {
                        value: Literal::Date("2025-03-10".to_owned()),
                    },
                },
                Let {
                    id: ValueId::from_raw(2),
                    ty: CoreType::Int(IntRange { lo: -10, hi: 10 }),
                    op: Op::DaysBetween {
                        from: ValueId::from_raw(0),
                        to: ValueId::from_raw(1),
                    },
                },
            ],
            result: ValueId::from_raw(2),
        },
    };
    let admitted_days = admit_core(days_prog, &core_env()).expect("admit days_between");
    assert_eq!(admitted_days.totality(), Totality::Total);
}

#[test]
fn temporal_literals_match_wire_validation() {
    use norn_expr::temporal::{canonical_timestamp, timestamp_ordering_key, validate_date};

    for source in [include_str!("fixtures/temporal_literals.txt")] {
        for line in source.lines() {
            let (input, expected) = line.split_once('|').expect("literal|expected");
            if input.contains('T') {
                let key = timestamp_ordering_key(input).ok();
                assert_eq!(key.is_some(), !expected.is_empty(), "{input}");
                if let Some(key) = key {
                    assert_eq!(timestamp_ordering_key(expected), Ok(key), "{input}");
                }
                if expected.is_empty() {
                    assert!(canonical_timestamp(input).is_err(), "{input}");
                } else {
                    assert_eq!(
                        canonical_timestamp(input).as_deref(),
                        Ok(expected),
                        "{input}"
                    );
                }
            } else if expected.is_empty() {
                assert!(validate_date(input).is_err(), "{input}");
            } else {
                assert!(validate_date(input).is_ok(), "{input}");
            }
        }
    }
}

fn grid_intervals() -> Vec<(u8, u8)> {
    (0..6_u8)
        .flat_map(|s| (s + 1..6).map(move |e| (s, e)))
        .collect()
}

#[test]
fn allen_relations_partition_the_grid_and_agree_with_core_intervals_overlap() {
    use norn_expr::temporal::{AllenRelation, AllenRelation::*, allen_relation};
    let intervals = grid_intervals();
    assert_eq!(intervals.len(), 15);
    let admitted = admit_core(overlap_program(), &core_env()).expect("admit overlap");
    let mut seen = Vec::new();
    for &(a, b) in &intervals {
        for &(c, d) in &intervals {
            let pair = format!("[{a}, {b}) and [{c}, {d})");
            let rel = allen_relation(&a, &b, &c, &d).expect("proper");
            assert_eq!(
                AllenRelation::ALL
                    .into_iter()
                    .filter(|r| r.holds(&a, &b, &c, &d))
                    .collect::<Vec<_>>(),
                vec![rel],
                "{pair}"
            );
            assert_eq!(
                allen_relation(&c, &d, &a, &b),
                Some(rel.converse()),
                "{pair}"
            );
            for r in AllenRelation::ALL {
                assert!(
                    r.converse().converse() == r
                        && r.holds(&a, &b, &c, &d) == r.converse().holds(&c, &d, &a, &b),
                    "{r:?} {pair}"
                );
            }
            let shared = (0..6_u8).any(|t| a <= t && t < b && c <= t && t < d);
            assert!(
                rel.shares_instant() == shared
                    && shared == !matches!(rel, Before | After | Meets | MetBy),
                "{pair}"
            );
            let params = [a, b, c, d]
                .into_iter()
                .map(|s| {
                    let ts = format!("2025-03-09T14:00:0{s}Z");
                    CoreValue::Instant(parse_instant_nanos(&ts).expect("instant"))
                })
                .collect();
            let inputs = ValidatedInputs::new(&admitted, params, BTreeMap::new()).expect("inputs");
            let exit = eval(&admitted, &inputs).expect("eval").exit;
            assert_eq!(exit, EvalExit::Value(CoreValue::Bool(shared)), "{pair}");
            if !seen.contains(&rel) {
                seen.push(rel);
            }
        }
    }
    assert!(
        seen.len() == AllenRelation::ALL.len()
            && allen_relation(&0, &2, &2, &5) == Some(Meets)
            && !Meets.shares_instant()
    );
    const COMP: [(AllenRelation, AllenRelation, AllenRelation); 9] = [
        (Before, Before, Before),
        (After, After, After),
        (During, During, During),
        (Contains, Contains, Contains),
        (Equals, Equals, Equals),
        (Meets, Meets, Before),
        (Before, Meets, Before),
        (Meets, Before, Before),
        (During, Before, Before),
    ];
    let relate = |x: (u8, u8), y: (u8, u8)| allen_relation(&x.0, &x.1, &y.0, &y.1);
    let mut reached = [0_u32; COMP.len()];
    for &x in &intervals {
        for &y in &intervals {
            for &z in &intervals {
                let (r1, r2) = (relate(x, y), relate(y, z));
                for (i, (g, t, want)) in COMP.into_iter().enumerate() {
                    if r1 == Some(g) && r2 == Some(t) {
                        assert_eq!(relate(x, z), Some(want), "{x:?} {y:?} {z:?}");
                        reached[i] += 1;
                    }
                }
            }
        }
    }
    assert!(reached.iter().all(|c| *c > 0), "{reached:?}");
    for (a, b, c, d) in [(3, 3, 0, 1), (4, 2, 0, 1), (0, 1, 5, 5)] {
        assert!(
            allen_relation(&a, &b, &c, &d).is_none()
                && AllenRelation::ALL
                    .into_iter()
                    .all(|r| !r.holds(&a, &b, &c, &d))
        );
    }
}

#[test]
fn civil_days_keep_their_physical_length_and_dst_gaps_fail_closed() {
    use norn_expr::temporal::{
        DstPolicy, TemporalError, TzdbBundle, resolve_local_timestamp_in, timestamp_ordering_key,
    };
    const POLICIES: [DstPolicy; 3] = [DstPolicy::Reject, DstPolicy::Earlier, DstPolicy::Later];
    const DAYS: [(&str, &str, &str, i64, i64, i64); 8] = [
        (
            "America/New_York",
            "2025-03-09",
            "2025-03-10",
            60,
            0,
            82_800,
        ),
        ("America/New_York", "2025-06-15", "2025-06-16", 0, 0, 86_400),
        (
            "America/New_York",
            "2025-11-02",
            "2025-11-03",
            0,
            60,
            90_000,
        ),
        ("Africa/Cairo", "2025-04-25", "2025-04-26", 60, 0, 82_800),
        ("Africa/Cairo", "2025-07-01", "2025-07-02", 0, 0, 86_400),
        ("Africa/Cairo", "2025-10-30", "2025-10-31", 0, 60, 90_000),
        (
            "Australia/Lord_Howe",
            "2025-10-05",
            "2025-10-06",
            30,
            0,
            84_600,
        ),
        (
            "Australia/Lord_Howe",
            "2025-04-06",
            "2025-04-07",
            0,
            30,
            88_200,
        ),
    ];
    let secs = |u: &str| timestamp_ordering_key(u).expect("utc").0;
    for bundle in [TzdbBundle::v2025b(), TzdbBundle::v2026c()] {
        for (zone, day, next, gap, fold, phys) in DAYS {
            let ctx = format!("{zone} {day} ({})", bundle.release());
            let res = |l: &str, p| resolve_local_timestamp_in(l, zone, p, bundle);
            let first = |d: &str| {
                (0..1_440)
                    .find_map(|m| {
                        res(
                            &format!("{d}T{:02}:{:02}:00", m / 60, m % 60),
                            DstPolicy::Earlier,
                        )
                        .ok()
                    })
                    .map(|u| secs(&u))
                    .expect("day")
            };
            let (mut gm, mut fm) = (0_i64, 0_i64);
            for m in 0..1_440 {
                let l = format!("{day}T{:02}:{:02}:00", m / 60, m % 60);
                let [r, e, la] = POLICIES.map(|p| res(&l, p));
                match r {
                    Ok(_) => assert!(e == r && la == r, "{ctx} {l}"),
                    Err(TemporalError::NonexistentLocalTime) => {
                        gm += 1;
                        assert!(e == r && la == r, "{ctx} {l}");
                    }
                    Err(TemporalError::AmbiguousLocalTime) => {
                        fm += 1;
                        assert_eq!(
                            secs(&la.expect("l")) - secs(&e.expect("e")),
                            fold * 60,
                            "{ctx} {l}"
                        );
                    }
                    Err(other) => panic!("{ctx} {l}: {other:?}"),
                }
            }
            let len = first(next) - first(day);
            assert!(
                gm == gap && fm == fold && len == phys && len == 86_400 - gap * 60 + fold * 60,
                "{ctx}"
            );
        }
        let cairo = |l: &str, p| resolve_local_timestamp_in(l, "Africa/Cairo", p, bundle);
        for p in POLICIES {
            for m in [
                "2025-04-25T00:00:00",
                "2025-04-25T00:30:00",
                "2025-04-25T00:59:59.999999999",
            ] {
                assert_eq!(
                    cairo(m, p),
                    Err(TemporalError::NonexistentLocalTime),
                    "{m} {p:?}"
                );
            }
            assert!(
                cairo("2025-04-24T23:59:59", p).as_deref() == Ok("2025-04-24T21:59:59Z")
                    && cairo("2025-04-25T01:00:00", p).as_deref() == Ok("2025-04-24T22:00:00Z")
            );
        }
    }
}

#[test]
fn versioned_tzdb_2025b_and_2026c_edmonton_regression_and_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_expr::temporal::{
        DstPolicy, NamingSeriesDate, TzdbBundle, naming_series_date_at_in,
        resolve_local_timestamp_in,
    };
    let (b25, b26) = (TzdbBundle::v2025b(), TzdbBundle::v2026c());
    for (b, l, (year, month, day)) in [
        (b25, "2026-12-31T23:30:00", (2026, 12, 31)),
        (b26, "2027-01-01T00:30:00", (2027, 1, 1)),
    ] {
        assert_eq!(
            naming_series_date_at_in(1_798_785_000_000_i64, "America/Edmonton", b),
            Ok(NamingSeriesDate { year, month, day })
        );
        assert_eq!(
            resolve_local_timestamp_in(l, "America/Edmonton", DstPolicy::Reject, b).as_deref(),
            Ok("2027-01-01T06:30:00Z")
        );
    }
    let handles: Vec<_> = (0..8)
        .map(|w| {
            std::thread::spawn(move || {
                let (b, want) = if w % 2 == 1 {
                    (TzdbBundle::v2026c(), "2027-01-01T05:30:00Z")
                } else {
                    (TzdbBundle::v2025b(), "2027-01-01T06:30:00Z")
                };
                for _ in 0..25 {
                    assert_eq!(
                        resolve_local_timestamp_in(
                            "2026-12-31T23:30:00",
                            "America/Edmonton",
                            DstPolicy::Reject,
                            b,
                        )
                        .as_deref(),
                        Ok(want)
                    );
                }
            })
        })
        .collect();
    for h in handles {
        h.join().map_err(|_p| "worker thread panicked")?;
    }
    let utc = b25.tzif("UTC").ok_or("missing UTC tzif")?;
    let utc_bundle = TzdbBundle::from_bytes(&encode_tzdb_synthetic("2099u", &[("UTC", utc)])?)?;
    assert!(
        resolve_local_timestamp_in(
            "2026-12-31T23:30:00",
            "America/Edmonton",
            DstPolicy::Reject,
            &utc_bundle,
        )
        .is_err()
    );
    assert_eq!(
        resolve_local_timestamp_in("2026-12-31T23:30:00", "UTC", DstPolicy::Reject, &utc_bundle,)
            .as_deref(),
        Ok("2026-12-31T23:30:00Z")
    );
    Ok(())
}

fn encode_tzdb_raw(
    release: &str,
    entries: &[(&str, usize, usize)],
    payload: &[u8],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let (release_bytes, mut names, mut index) = (release.as_bytes(), Vec::new(), Vec::new());
    for &(name, tzif_off, tzif_len) in entries {
        let (name_off, name_len) = (u32::try_from(names.len())?, u32::try_from(name.len())?);
        names.extend_from_slice(name.as_bytes());
        for v in [
            name_off,
            name_len,
            u32::try_from(tzif_off)?,
            u32::try_from(tzif_len)?,
        ] {
            index.extend_from_slice(&v.to_le_bytes());
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(norn_expr::temporal::TZDB_BUNDLE_MAGIC);
    out.extend_from_slice(&u16::try_from(release_bytes.len())?.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    for v in [entries.len(), names.len(), payload.len()] {
        out.extend_from_slice(&u32::try_from(v)?.to_le_bytes());
    }
    for part in [release_bytes, &index, &names, payload] {
        out.extend_from_slice(part);
    }
    Ok(out)
}

fn encode_tzdb_synthetic(
    release: &str,
    entries: &[(&str, &[u8])],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let (mut payload, mut indexed) = (Vec::new(), Vec::with_capacity(entries.len()));
    for &(name, tzif) in entries {
        let off = payload.len();
        payload.extend_from_slice(tzif);
        indexed.push((name, off, tzif.len()));
    }
    encode_tzdb_raw(release, &indexed, &payload)
}

#[test]
fn tzdb_bundles_decode_and_catalog_enforces_immutable_releases()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_expr::temporal::{
        TZDB_RELEASE_2025B, TZDB_RELEASE_2026C, TZDB_SHA256_2025B, TZDB_SHA256_2026C, TzdbBundle,
        TzdbBundleError, TzdbCatalog,
    };
    let (b25, b26) = (TzdbBundle::v2025b(), TzdbBundle::v2026c());
    for (b, rel, hash, raw) in [
        (
            b25,
            TZDB_RELEASE_2025B,
            TZDB_SHA256_2025B,
            include_bytes!("../data/tzdb/2025b.tzdb").as_slice(),
        ),
        (
            b26,
            TZDB_RELEASE_2026C,
            TZDB_SHA256_2026C,
            include_bytes!("../data/tzdb/2026c.tzdb").as_slice(),
        ),
    ] {
        assert_eq!(
            (
                b.release(),
                b.sha256(),
                b.zone_count(),
                b.contains_zone("Factory")
            ),
            (rel, hash, 597, false)
        );
        assert_eq!(&TzdbBundle::from_bytes_verified(raw, hash)?, b, "{rel}");
    }
    let catalog = TzdbCatalog::builtin();
    assert_eq!(
        catalog.releases().collect::<Vec<_>>(),
        vec!["2025b", "2026c"]
    );
    assert!(
        catalog.get_verified("2026c", TZDB_SHA256_2026C) == Some(b26)
            && catalog.get_verified("2026c", TZDB_SHA256_2025B).is_none()
            && catalog.get_by_sha256(TZDB_SHA256_2025B) == Some(b25)
            && catalog.default_bundle() == b25
    );
    assert_eq!(
        catalog.clone().with_bundle(b25.clone())?.default_bundle(),
        b25
    );
    let utc_tzif = b25.tzif("UTC").ok_or("missing UTC tzif")?;
    let impostor = TzdbBundle::from_bytes(&encode_tzdb_synthetic("2025b", &[("UTC", utc_tzif)])?)?;
    assert_eq!(
        catalog.clone().with_bundle(impostor),
        Err(TzdbBundleError::DuplicateRelease {
            release: "2025b".into(),
        })
    );
    let custom = TzdbBundle::from_bytes(&encode_tzdb_synthetic("2099z", &[("UTC", utc_tzif)])?)?;
    let extended = catalog.with_bundle(custom.clone())?;
    assert_eq!(
        (extended.get("2099z"), extended.default_bundle()),
        (Some(&custom), b25)
    );
    Ok(())
}

#[test]
fn tzdb_decoder_rejects_malformed_overlapping_trailing_and_oversized_bundles()
-> Result<(), Box<dyn std::error::Error>> {
    use TzdbBundleError::{
        DigestMismatch, ForbiddenZone, InvalidMagic, InvalidTzif, LengthMismatch, NonZeroReserved,
        OutOfBoundsEntry, OverlappingOrUnreferencedPayload, TooLarge, TruncatedHeader,
        UnsortedOrDuplicateZone,
    };
    use norn_expr::temporal::{MAX_TZDB_BUNDLE_BYTES, TzdbBundle, TzdbBundleError};
    let utc = TzdbBundle::v2025b().tzif("UTC").ok_or("missing UTC tzif")?;
    let valid = encode_tzdb_raw(
        "2099z",
        &[("Etc/UTC", 0, utc.len()), ("UTC", 0, utc.len())],
        utc,
    )?;
    assert_eq!(TzdbBundle::from_bytes(&valid)?.zone_count(), 2);
    assert!(matches!(
        TzdbBundle::from_bytes_verified(&valid, &"0".repeat(64)),
        Err(DigestMismatch { .. })
    ));
    for (offset, byte, expected) in [(0, b'X', InvalidMagic), (10, 1, NonZeroReserved)] {
        let mut bad = valid.clone();
        *bad.get_mut(offset).ok_or("header byte")? = byte;
        assert_eq!(TzdbBundle::from_bytes(&bad), Err(expected));
    }
    assert_eq!(TzdbBundle::from_bytes(b"NTZDB01"), Err(TruncatedHeader));
    let mut trailing = valid;
    trailing.push(0);
    assert!(matches!(
        TzdbBundle::from_bytes(&trailing),
        Err(LengthMismatch { .. })
    ));
    for pair in [("UTC", "Etc/UTC"), ("UTC", "UTC")] {
        assert_eq!(
            TzdbBundle::from_bytes(&encode_tzdb_synthetic(
                "2099z",
                &[(pair.0, utc), (pair.1, utc)]
            )?),
            Err(UnsortedOrDuplicateZone { index: 1 })
        );
    }
    assert_eq!(
        TzdbBundle::from_bytes(&encode_tzdb_synthetic("2099z", &[("Factory", utc)])?),
        Err(ForbiddenZone {
            name: "Factory".into(),
        })
    );
    for payload in [
        b"not-a-valid-tzif-payload".as_slice(),
        &[utc, b"X"].concat(),
        &[utc, b"\n"].concat(),
    ] {
        assert_eq!(
            TzdbBundle::from_bytes(&encode_tzdb_synthetic("2099z", &[("UTC", payload)])?),
            Err(InvalidTzif { zone: "UTC".into() })
        );
    }
    let two = [utc, utc].concat();
    assert_eq!(
        TzdbBundle::from_bytes(&encode_tzdb_raw(
            "2099z",
            &[("Etc/UTC", 0, utc.len()), ("UTC", 0, two.len())],
            &two,
        )?),
        Err(OverlappingOrUnreferencedPayload)
    );
    let make_tzif = |ver: u8, footer: &str| {
        let mut blob = Vec::new();
        for _ in 0..2 {
            blob.extend_from_slice(b"TZif");
            blob.push(ver);
            blob.extend_from_slice(&[0_u8; 15]);
            for c in [0_u32, 0, 0, 0, 1, 4] {
                blob.extend_from_slice(&c.to_be_bytes());
            }
            blob.extend_from_slice(&[0_u8; 6]);
            blob.extend_from_slice(b"UTC\0");
        }
        blob.extend_from_slice(format!("\n{footer}\n").as_bytes());
        blob
    };
    for footer in [
        "EST5EDT,M3.2.0/26,M11.1.0/2",
        "EST5EDT,M3.2.0/-1,M11.1.0/2",
        "EST5EDT,M3.2.0/+2,M11.1.0/2",
    ] {
        assert_eq!(
            TzdbBundle::from_bytes(&encode_tzdb_synthetic(
                "2099z",
                &[("Test/Zone", &make_tzif(b'2', footer))],
            )?),
            Err(InvalidTzif {
                zone: "Test/Zone".into(),
            })
        );
        assert!(
            TzdbBundle::from_bytes(&encode_tzdb_synthetic(
                "2099z",
                &[("Test/Zone", &make_tzif(b'3', footer))],
            )?)
            .is_ok()
        );
    }
    assert_eq!(
        TzdbBundle::from_bytes(&encode_tzdb_raw(
            "2099z",
            &[("UTC", 0, utc.len())],
            &[utc, &[0]].concat(),
        )?),
        Err(OverlappingOrUnreferencedPayload)
    );
    let mut oob = encode_tzdb_synthetic("2099z", &[("UTC", utc)])?;
    oob.get_mut(41..45).ok_or("slot")?.copy_from_slice(
        &u32::try_from(utc.len())?
            .checked_add(1)
            .ok_or("u32")?
            .to_le_bytes(),
    );
    assert_eq!(
        TzdbBundle::from_bytes(&oob),
        Err(OutOfBoundsEntry { index: 0 })
    );
    let big = vec![0_u8; MAX_TZDB_BUNDLE_BYTES.checked_add(1).ok_or("size")?];
    let want = Err(TooLarge {
        len: big.len(),
        max: MAX_TZDB_BUNDLE_BYTES,
    });
    assert!(
        TzdbBundle::from_bytes(&big) == want
            && TzdbBundle::from_bytes_verified(&big, &"0".repeat(64)) == want
    );
    Ok(())
}
