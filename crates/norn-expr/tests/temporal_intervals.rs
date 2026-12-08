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

//! `norn-zen/7` temporal interval and DST resolution conformance tests,
//! and the Allen-relation and civil-day laws of `verification/owl-time-v1`.

use super::support::{Model, eval, fields, refused, roomy_limits};
use norn_expr::check::codes;
use norn_expr::{
    EvaluationBudget, ExprError, Expression, Number, Type, Value, ZenTypeEnv, check_expression_with,
};
use norn_ir::TimezonePolicy;

const OUTSIDE: &[&str] = &[codes::UNSUPPORTED_CONSTRUCT, codes::SYNTAX];

fn probe_env() -> ZenTypeEnv {
    Model::retail()
        .env()
        .bind_input(fields([(
            "timestamp_utc",
            Type::Timestamp {
                timezone: TimezonePolicy::Utc,
            },
        )]))
        .expect("input")
}

fn num(text: &str) -> Value {
    Value::Number(text.parse::<Number>().unwrap())
}

#[test]
fn zen7_temporal_intervals_dst_resolution_and_no_epoch_builtins() {
    let (env, limits) = (probe_env(), roomy_limits());
    let empty = Value::object([("input", Value::object::<&str>([]))]);
    for (source, ty, val) in [
        (
            "intervals_overlap(timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T18:00:00Z'), timestamp('2025-03-09T16:00:00Z'), timestamp('2025-03-09T20:00:00Z'))",
            Type::Bool,
            Value::Bool(true),
        ),
        (
            "intervals_overlap(timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T16:00:00Z'), timestamp('2025-03-09T16:00:00Z'), timestamp('2025-03-09T18:00:00Z'))",
            Type::Bool,
            Value::Bool(false),
        ),
        (
            "interval_gap_seconds(timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T15:00:00.25Z'), timestamp('2025-03-09T15:00:01.75Z'), timestamp('2025-03-09T16:00:00Z'))",
            Type::Number,
            num("1.5"),
        ),
        (
            "interval_intersection_seconds(timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T18:00:00Z'), timestamp('2025-03-09T16:30:00Z'), timestamp('2025-03-09T20:00:00Z'))",
            Type::Number,
            num("5400"),
        ),
        (
            "resolve_local_timestamp('2025-11-02T01:30:00', 'America/New_York', 'earlier') < resolve_local_timestamp('2025-11-02T01:30:00', 'America/New_York', 'later')",
            Type::Bool,
            Value::Bool(true),
        ),
    ] {
        let expr = Expression::compile(source).expect("compile");
        let checked = check_expression_with(&expr, &env, &ty, &limits)
            .unwrap_or_else(|d| panic!("{source}: {d:?}"));
        let ev = expr
            .evaluate(&empty, EvaluationBudget::new(checked.cost().units()))
            .unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert_eq!(ev.value(), &val, "{source}");
    }
    for failing in [
        "intervals_overlap(timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T15:00:00Z'), timestamp('2025-03-09T16:00:00Z'))",
        "interval_gap_seconds(timestamp('2025-03-09T15:00:00Z'), timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T15:00:00Z'), timestamp('2025-03-09T16:00:00Z'))",
        "interval_intersection_seconds(timestamp('2025-03-09T14:00:00Z'), timestamp('2025-03-09T15:00:00Z'), timestamp('2025-03-09T16:00:00Z'), timestamp('2025-03-09T15:00:00Z'))",
        "resolve_local_timestamp('2025-03-09T02:30:00', 'America/New_York', 'reject')",
        "resolve_local_timestamp('2025-03-09T02:30:00', 'America/New_York', 'earlier')",
        "resolve_local_timestamp('2025-03-09T02:30:00', 'America/New_York', 'later')",
        "resolve_local_timestamp('2025-11-02T01:30:00', 'America/New_York', 'reject')",
    ] {
        assert!(
            matches!(
                eval(failing, Value::object::<&str>([])),
                Err(ExprError::Evaluation { .. })
            ),
            "{failing}"
        );
    }
    for bad in [
        "intervals_overlap(date('2025-03-09'), timestamp('2025-03-09T15:00:00Z'), timestamp('2025-03-09T15:00:00Z'), timestamp('2025-03-09T16:00:00Z'))",
        "intervals_overlap(input.timestamp_utc, input.timestamp_utc, input.timestamp_utc, input.timestamp_utc)",
        "interval_gap_seconds(date('2025-03-09'), date('2025-03-10'), date('2025-03-11'), date('2025-03-12'))",
        "resolve_local_timestamp('2025-01-15T09:00:00Z', 'UTC', 'reject')",
        "resolve_local_timestamp('2025-01-15T09:00:00', 'Mars/Olympus', 'reject')",
        "resolve_local_timestamp('2025-01-15T09:00:00', 'Factory', 'reject')",
        "resolve_local_timestamp('2025-01-15T09:00:00', 'UTC', 'shift')",
    ] {
        refused(&env, bad, &Type::Json, &[codes::TYPE_ERROR]);
    }
    for forbidden in [
        "epoch_seconds(timestamp('2025-03-09T14:00:00Z'))",
        "epoch_millis(timestamp('2025-03-09T14:00:00Z'))",
        "unix_timestamp(timestamp('2025-03-09T14:00:00Z'))",
        "to_epoch(timestamp('2025-03-09T14:00:00Z'))",
        "from_epoch(1741528800)",
    ] {
        refused(&env, forbidden, &Type::Json, OUTSIDE);
    }
}

fn grid_intervals() -> Vec<(u8, u8)> {
    (0..6_u8)
        .flat_map(|s| (s + 1..6).map(move |e| (s, e)))
        .collect()
}

#[test]
fn allen_relations_partition_the_grid_and_agree_with_the_interval_builtins() {
    use norn_expr::temporal::{AllenRelation, AllenRelation::*, allen_relation};
    let intervals = grid_intervals();
    assert_eq!(intervals.len(), 15);
    let mut seen = Vec::new();
    for &(a, b) in &intervals {
        for &(c, d) in &intervals {
            let pair = format!("[{a}, {b}) and [{c}, {d})");
            let rel = allen_relation(&a, &b, &c, &d).expect("proper");
            let holding: Vec<_> = AllenRelation::ALL
                .into_iter()
                .filter(|r| r.holds(&a, &b, &c, &d))
                .collect();
            assert_eq!(holding, vec![rel], "{pair}");
            assert_eq!(
                allen_relation(&c, &d, &a, &b),
                Some(rel.converse()),
                "{pair}"
            );
            for r in AllenRelation::ALL {
                assert_eq!(r.converse().converse(), r);
                assert_eq!(
                    r.holds(&a, &b, &c, &d),
                    r.converse().holds(&c, &d, &a, &b),
                    "{r:?} {pair}"
                );
            }
            let shared = (0..6_u8).any(|t| a <= t && t < b && c <= t && t < d);
            assert_eq!(rel.shares_instant(), shared, "{pair}");
            assert_eq!(
                shared,
                !matches!(rel, Before | After | Meets | MetBy),
                "{pair}"
            );
            let args = [a, b, c, d]
                .map(|s| format!("timestamp('2025-03-09T14:00:0{s}Z')"))
                .join(", ");
            let call = |n: &str| {
                eval(&format!("{n}({args})"), Value::object::<&str>([]))
                    .unwrap_or_else(|e| panic!("{n} {pair}: {e:?}"))
            };
            assert_eq!(call("intervals_overlap"), Value::Bool(shared), "{pair}");
            let gap = (i16::from(c) - i16::from(b))
                .max(i16::from(a) - i16::from(d))
                .max(0);
            assert_eq!(
                call("interval_gap_seconds"),
                num(&gap.to_string()),
                "{pair}"
            );
            assert_eq!(gap > 0, matches!(rel, Before | After), "{pair}");
            let inter = (i16::from(b.min(d)) - i16::from(a.max(c))).max(0);
            assert_eq!(
                call("interval_intersection_seconds"),
                num(&inter.to_string()),
                "{pair}"
            );
            assert_eq!(inter > 0, shared, "{pair}");
            if !seen.contains(&rel) {
                seen.push(rel);
            }
        }
    }
    assert_eq!(seen.len(), AllenRelation::ALL.len());
    assert!(allen_relation(&0, &2, &2, &5) == Some(Meets) && !Meets.shares_instant());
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
            assert_eq!((gm, fm, len), (gap, fold, phys), "{ctx}");
            assert_eq!(len, 86_400 - gap * 60 + fold * 60, "{ctx}");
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
            assert_eq!(
                cairo("2025-04-24T23:59:59", p).as_deref(),
                Ok("2025-04-24T21:59:59Z")
            );
            assert_eq!(
                cairo("2025-04-25T01:00:00", p).as_deref(),
                Ok("2025-04-24T22:00:00Z")
            );
        }
    }
    let empty = || Value::object::<&str>([]);
    let phys = |z: &str, d: &str, n: &str| {
        format!(
            "seconds_between(resolve_local_timestamp('{d}T00:00:00', '{z}', 'reject'), resolve_local_timestamp('{n}T00:00:00', '{z}', 'reject'))"
        )
    };
    for (z, d, n, want) in [
        ("America/New_York", "2025-03-09", "2025-03-10", "82800"),
        ("America/New_York", "2025-06-15", "2025-06-16", "86400"),
        ("America/New_York", "2025-11-02", "2025-11-03", "90000"),
        ("Africa/Cairo", "2025-10-30", "2025-10-31", "90000"),
    ] {
        assert_eq!(
            eval(&format!("days_between(date('{d}'), date('{n}'))"), empty()).unwrap(),
            num("1")
        );
        assert_eq!(eval(&phys(z, d, n), empty()).unwrap(), num(want), "{z} {d}");
    }
    assert_eq!(eval("add_seconds(resolve_local_timestamp('2025-03-09T00:00:00', 'America/New_York', 'reject'), 86400) == resolve_local_timestamp('2025-03-10T01:00:00', 'America/New_York', 'reject')", empty()).unwrap(), Value::Bool(true));
    assert!(matches!(
        eval(&phys("Africa/Cairo", "2025-04-25", "2025-04-26"), empty()),
        Err(ExprError::Evaluation { .. })
    ));
}

#[test]
fn versioned_tzdb_2025b_and_2026c_edmonton_regression_and_isolation()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_expr::temporal::{
        DstPolicy, NamingSeriesDate, TzdbBundle, naming_series_date_at_in,
        resolve_local_timestamp_in,
    };
    use norn_expr::{UnaryTest, check_expression_with_in};
    let (b25, b26, env, limits) = (
        TzdbBundle::v2025b(),
        TzdbBundle::v2026c(),
        probe_env(),
        roomy_limits(),
    );
    let epoch_ms = 1_798_785_000_000_i64;
    for (b, l, (year, month, day)) in [
        (b25, "2026-12-31T23:30:00", (2026, 12, 31)),
        (b26, "2027-01-01T00:30:00", (2027, 1, 1)),
    ] {
        assert_eq!(
            naming_series_date_at_in(epoch_ms, "America/Edmonton", b),
            Ok(NamingSeriesDate { year, month, day })
        );
        assert_eq!(
            resolve_local_timestamp_in(l, "America/Edmonton", DstPolicy::Reject, b).as_deref(),
            Ok("2027-01-01T06:30:00Z")
        );
    }
    let expr = Expression::compile(
        "resolve_local_timestamp('2026-12-31T23:30:00', 'America/Edmonton', 'reject')",
    )?;
    let ts_utc = Type::Timestamp {
        timezone: TimezonePolicy::Utc,
    };
    let c25 = check_expression_with_in(&expr, &env, &ts_utc, &limits, b25)
        .map_err(|d| format!("{d:?}"))?;
    let c26 = check_expression_with_in(&expr, &env, &ts_utc, &limits, b26)
        .map_err(|d| format!("{d:?}"))?;
    let root = Value::object([("input", Value::object(std::iter::empty::<(&str, Value)>()))]);
    for _ in 0..4 {
        assert_eq!(
            expr.evaluate_in(&root, EvaluationBudget::new(c25.cost().units()), b25)?
                .value(),
            &Value::from("2027-01-01T06:30:00Z")
        );
        assert_eq!(
            expr.evaluate_in(&root, EvaluationBudget::new(c26.cost().units()), b26)?
                .value(),
            &Value::from("2027-01-01T05:30:00Z")
        );
    }
    let (p25, p26) = (
        expr.prepare_admitted_in(&env, &ts_utc, b25),
        expr.prepare_admitted_in(&env, &ts_utc, b26),
    );
    for (b, p, want) in [
        (b25, &p25, "2027-01-01T06:30:00Z"),
        (b26, &p26, "2027-01-01T05:30:00Z"),
    ] {
        assert_eq!(p.tzdb_sha256(), b.sha256());
        let ev = expr
            .evaluate_prepared_in(p, &root, EvaluationBudget::default(), &env, &ts_utc, b)
            .result?;
        assert_eq!(ev.value(), &Value::from(want), "{}", b.release());
    }
    assert!(matches!(
        expr.evaluate_prepared_in(&p25, &root, EvaluationBudget::default(), &env, &ts_utc, b26)
            .result,
        Err(ExprError::TzdbMismatch { .. })
    ));
    assert!(matches!(
        expr.evaluate_prepared(&p26, &root, EvaluationBudget::default(), &env, &ts_utc)
            .result,
        Err(ExprError::TzdbMismatch { .. })
    ));
    let unary = UnaryTest::compile(
        "timestamp($) == resolve_local_timestamp('2026-12-31T23:30:00', 'America/Edmonton', 'reject')",
    )?;
    let subj = Value::from("2027-01-01T06:30:00Z");
    assert!(
        unary.evaluate_in(&root, &subj, EvaluationBudget::default(), b25)?
            && !unary.evaluate_in(&root, &subj, EvaluationBudget::default(), b26)?
    );
    let handles: Vec<_> = (0..8)
        .map(|w| {
            let (e, r) = (expr.clone(), root.clone());
            std::thread::spawn(move || -> Result<(), ExprError> {
                let (b, want) = if w % 2 == 1 {
                    (TzdbBundle::v2026c(), Value::from("2027-01-01T05:30:00Z"))
                } else {
                    (TzdbBundle::v2025b(), Value::from("2027-01-01T06:30:00Z"))
                };
                for _ in 0..25 {
                    assert_eq!(
                        e.evaluate_in(&r, EvaluationBudget::default(), b)?.value(),
                        &want
                    );
                }
                Ok(())
            })
        })
        .collect();
    for h in handles {
        h.join().map_err(|_p| "worker thread panicked")??;
    }
    let utc = b25.tzif("UTC").ok_or("missing UTC tzif")?;
    let utc_bundle = TzdbBundle::from_bytes(&encode_tzdb_synthetic("2099u", &[("UTC", utc)])?)?;
    assert!(check_expression_with_in(&expr, &env, &ts_utc, &limits, &utc_bundle).is_err());
    let utc_expr =
        Expression::compile("resolve_local_timestamp('2026-12-31T23:30:00', 'UTC', 'reject')")?;
    assert!(check_expression_with_in(&utc_expr, &env, &ts_utc, &limits, &utc_bundle).is_ok());
    Ok(())
}

fn encode_tzdb_raw(
    release: &str,
    entries: &[(&str, usize, usize)],
    payload: &[u8],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let release_bytes = release.as_bytes();
    let mut names = Vec::new();
    let mut index = Vec::new();
    for &(name, tzif_off, tzif_len) in entries {
        let name_off = u32::try_from(names.len())?;
        let name_len = u32::try_from(name.len())?;
        names.extend_from_slice(name.as_bytes());
        index.extend_from_slice(&name_off.to_le_bytes());
        index.extend_from_slice(&name_len.to_le_bytes());
        index.extend_from_slice(&u32::try_from(tzif_off)?.to_le_bytes());
        index.extend_from_slice(&u32::try_from(tzif_len)?.to_le_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(norn_expr::temporal::TZDB_BUNDLE_MAGIC);
    out.extend_from_slice(&u16::try_from(release_bytes.len())?.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&u32::try_from(entries.len())?.to_le_bytes());
    out.extend_from_slice(&u32::try_from(names.len())?.to_le_bytes());
    out.extend_from_slice(&u32::try_from(payload.len())?.to_le_bytes());
    out.extend_from_slice(release_bytes);
    out.extend_from_slice(&index);
    out.extend_from_slice(&names);
    out.extend_from_slice(payload);
    Ok(out)
}

fn encode_tzdb_synthetic(
    release: &str,
    entries: &[(&str, &[u8])],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut payload = Vec::new();
    let mut indexed = Vec::with_capacity(entries.len());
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

    let b25 = TzdbBundle::v2025b();
    let b26 = TzdbBundle::v2026c();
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
    assert_eq!(catalog.get_verified("2026c", TZDB_SHA256_2026C), Some(b26));
    assert_eq!(catalog.get_verified("2026c", TZDB_SHA256_2025B), None);
    assert_eq!(catalog.get_by_sha256(TZDB_SHA256_2025B), Some(b25));
    assert_eq!(catalog.default_bundle(), b25);
    assert_eq!(
        catalog.clone().with_bundle(b25.clone())?.default_bundle(),
        b25
    );

    let utc_tzif = b25.tzif("UTC").ok_or("missing UTC tzif")?;
    let impostor = TzdbBundle::from_bytes(&encode_tzdb_synthetic("2025b", &[("UTC", utc_tzif)])?)?;
    assert_eq!(
        catalog.clone().with_bundle(impostor),
        Err(TzdbBundleError::DuplicateRelease {
            release: "2025b".into()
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
        let enc = encode_tzdb_synthetic("2099z", &[(pair.0, utc), (pair.1, utc)])?;
        assert_eq!(
            TzdbBundle::from_bytes(&enc),
            Err(UnsortedOrDuplicateZone { index: 1 })
        );
    }
    let factory = encode_tzdb_synthetic("2099z", &[("Factory", utc)])?;
    assert_eq!(
        TzdbBundle::from_bytes(&factory),
        Err(ForbiddenZone {
            name: "Factory".into()
        })
    );
    for payload in [
        b"not-a-valid-tzif-payload".as_slice(),
        &[utc, b"X"].concat(),
        &[utc, b"\n"].concat(),
    ] {
        let enc = encode_tzdb_synthetic("2099z", &[("UTC", payload)])?;
        assert_eq!(
            TzdbBundle::from_bytes(&enc),
            Err(InvalidTzif { zone: "UTC".into() })
        );
    }
    let two = [utc, utc].concat();
    let overlap = encode_tzdb_raw(
        "2099z",
        &[("Etc/UTC", 0, utc.len()), ("UTC", 0, two.len())],
        &two,
    )?;
    assert_eq!(
        TzdbBundle::from_bytes(&overlap),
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
        let v2 = encode_tzdb_synthetic("2099z", &[("Test/Zone", &make_tzif(b'2', footer))])?;
        assert_eq!(
            TzdbBundle::from_bytes(&v2),
            Err(InvalidTzif {
                zone: "Test/Zone".into()
            })
        );
        let v3 = encode_tzdb_synthetic("2099z", &[("Test/Zone", &make_tzif(b'3', footer))])?;
        assert!(TzdbBundle::from_bytes(&v3).is_ok());
    }
    let gap = encode_tzdb_raw("2099z", &[("UTC", 0, utc.len())], &[utc, &[0]].concat())?;
    assert_eq!(
        TzdbBundle::from_bytes(&gap),
        Err(OverlappingOrUnreferencedPayload)
    );
    let mut oob = encode_tzdb_synthetic("2099z", &[("UTC", utc)])?;
    let bad_len = u32::try_from(utc.len())?
        .checked_add(1)
        .ok_or("u32")?
        .to_le_bytes();
    oob.get_mut(41..45).ok_or("slot")?.copy_from_slice(&bad_len);
    assert_eq!(
        TzdbBundle::from_bytes(&oob),
        Err(OutOfBoundsEntry { index: 0 })
    );
    let big = vec![0_u8; MAX_TZDB_BUNDLE_BYTES.checked_add(1).ok_or("size")?];
    let want = Err(TooLarge {
        len: big.len(),
        max: MAX_TZDB_BUNDLE_BYTES,
    });
    assert_eq!(TzdbBundle::from_bytes(&big), want);
    assert_eq!(TzdbBundle::from_bytes_verified(&big, &"0".repeat(64)), want);
    Ok(())
}
