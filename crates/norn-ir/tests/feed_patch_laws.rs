use std::cmp::Ordering;
use std::collections::BTreeMap;

use norn_ir::calendar::civil_from_days;
use norn_ir::feed::{
    FieldPatch, LinkPatchOp, SourceVersion, SourceVersionError, VersionKind, compose_field_patch,
    compose_link_patch, compose_object_patches, reduce_field, reduce_link, reduce_object,
};
use norn_ir::{RuntimeObject, RuntimeValue};

fn assert_laws<P: Eq + std::fmt::Debug, S: Eq + std::fmt::Debug>(
    states: &[Option<S>],
    patches: &[P],
    absent: &P,
    compose: impl Fn(&P, &P) -> P,
    reduce: impl Fn(Option<&S>, &P) -> Option<S>,
) {
    for p in patches {
        assert_eq!(compose(absent, p), *p);
        assert_eq!(compose(p, absent), *p);
        assert_eq!(compose(p, p), *p);
        for state in states {
            let once = reduce(state.as_ref(), p);
            assert_eq!(reduce(once.as_ref(), p), once);
        }
        for q in patches {
            let pair = compose(p, q);
            for state in states {
                let first = reduce(state.as_ref(), p);
                assert_eq!(reduce(first.as_ref(), q), reduce(state.as_ref(), &pair));
            }
            for r in patches {
                let triple = compose(p, &compose(q, r));
                assert_eq!(compose(&pair, r), triple);
                for state in states {
                    let first = reduce(state.as_ref(), p);
                    let second = reduce(first.as_ref(), q);
                    assert_eq!(reduce(second.as_ref(), r), reduce(state.as_ref(), &triple));
                }
            }
        }
    }
}

#[test]
fn field_patch_monoid_and_reducer_homomorphism() {
    use hegel::generators as gs;
    crate::assert_hegel(64, |tc| {
        let a = RuntimeValue::from(tc.draw(gs::text().max_size(4)).as_str());
        let b = RuntimeValue::from(tc.draw(gs::integers::<i64>()));
        let states = [
            None,
            Some(RuntimeValue::Null),
            Some(a.clone()),
            Some(b.clone()),
        ];
        let patches = [
            FieldPatch::Absent,
            FieldPatch::ExplicitNull,
            FieldPatch::Value(a.clone()),
            FieldPatch::Value(b.clone()),
        ];
        let reduce = |state: Option<&RuntimeValue>, patch: &FieldPatch<RuntimeValue>| {
            reduce_field(state, patch, RuntimeValue::Null)
        };
        assert_laws(
            &states,
            &patches,
            &FieldPatch::Absent,
            compose_field_patch,
            reduce,
        );
        for state in &states {
            for (patch, expected) in patches.iter().zip([
                state.clone(),
                Some(RuntimeValue::Null),
                Some(a.clone()),
                Some(b.clone()),
            ]) {
                assert_eq!(reduce(state.as_ref(), patch), expected);
            }
        }
    });
}

#[test]
fn link_patch_monoid_and_reducer_homomorphism() {
    crate::assert_hegel(64, |tc| {
        let target = || tc.draw(hegel::generators::from_regex("t[0-9]{1,3}"));
        let (first, second) = (target(), target());
        let states = [None, Some(first.clone()), Some(second.clone())];
        let patches = [
            LinkPatchOp::Absent,
            LinkPatchOp::Clear,
            LinkPatchOp::Target(first.as_str().into()),
            LinkPatchOp::Target(second.as_str().into()),
        ];
        assert_laws(
            &states,
            &patches,
            &LinkPatchOp::Absent,
            compose_link_patch,
            |state, patch| reduce_link(state.map(String::as_str), patch),
        );
    });
}

#[test]
fn object_patch_reducer_matches_composed_patch() {
    crate::check_property(-8_i64..=8, |qty| {
        let prior = RuntimeObject::from([
            ("qty".to_owned(), RuntimeValue::from(100)),
            ("note".to_owned(), RuntimeValue::from("initial")),
            ("loc".to_owned(), RuntimeValue::from("north")),
        ]);
        let patch1 = BTreeMap::from([
            ("qty".to_owned(), FieldPatch::Value(RuntimeValue::from(qty))),
            ("note".to_owned(), FieldPatch::Absent),
        ]);
        let patch2 = BTreeMap::from([
            ("note".to_owned(), FieldPatch::ExplicitNull),
            ("loc".to_owned(), FieldPatch::Absent),
        ]);
        let sequential = reduce_object(Some(&reduce_object(Some(&prior), &patch1)), &patch2);
        let combined = compose_object_patches(&patch1, &patch2);
        let single_shot = reduce_object(Some(&prior), &combined);
        assert_eq!(sequential, single_shot);
        assert_eq!(sequential.get("qty"), Some(&RuntimeValue::from(qty)));
        assert_eq!(sequential.get("note"), Some(&RuntimeValue::Null));
        assert_eq!(sequential.get("loc"), Some(&RuntimeValue::from("north")));
    });
}

#[test]
fn source_version_parsing_and_typed_ordering() {
    crate::check_property(-32_i64..=32, |a| {
        for b in -32_i64..=32 {
            let value =
                |n: i64| SourceVersion::parse(VersionKind::Int64, &n.to_string()).expect("signed");
            assert_eq!(value(a).try_cmp(&value(b)), Ok(a.cmp(&b)));
        }
    });

    let u99 = SourceVersion::parse(VersionKind::Uint64, "99").expect("99");
    let u100 = SourceVersion::parse(VersionKind::Uint64, "100").expect("100");
    assert_eq!(u99.try_cmp(&u100), Ok(Ordering::Less));
    assert!(SourceVersion::parse(VersionKind::Uint64, "-1").is_err());
    assert!(SourceVersion::parse(VersionKind::Uint64, "+1").is_err());
    assert!(SourceVersion::parse(VersionKind::Uint64, "abc").is_err());

    let neg10 = SourceVersion::parse(VersionKind::Int64, "-10").expect("-10");
    let neg2 = SourceVersion::parse(VersionKind::Int64, "-2").expect("-2");
    let pos2 = SourceVersion::parse(VersionKind::Int64, "2").expect("2");
    assert_eq!(neg10.try_cmp(&neg2), Ok(Ordering::Less));
    assert_eq!(neg2.try_cmp(&pos2), Ok(Ordering::Less));
    assert!(SourceVersion::parse(VersionKind::Int64, "+2").is_err());

    let plus2 =
        SourceVersion::parse(VersionKind::Rfc3339, "2026-11-12T10:00:00+02:00").expect("t1");
    let utc = SourceVersion::parse(VersionKind::Rfc3339, "2026-11-12T08:00:00Z").expect("t2");
    let utc_half =
        SourceVersion::parse(VersionKind::Rfc3339, "2026-11-12T08:00:00.5Z").expect("t3");
    let utc_frac =
        SourceVersion::parse(VersionKind::Rfc3339, "2026-11-12T08:00:00.500000000Z").expect("t4");
    let minus5 =
        SourceVersion::parse(VersionKind::Rfc3339, "2026-11-12T03:01:00-05:00").expect("t5");
    assert_eq!(plus2.try_cmp(&utc), Ok(Ordering::Equal));
    assert_eq!(utc.try_cmp(&utc_half), Ok(Ordering::Less));
    assert_eq!(utc_half.try_cmp(&utc_frac), Ok(Ordering::Equal));
    assert_eq!(utc_half.try_cmp(&minus5), Ok(Ordering::Less));

    assert!(SourceVersion::parse(VersionKind::Rfc3339, "2024-02-29T00:00:00Z").is_ok());
    assert!(SourceVersion::parse(VersionKind::Rfc3339, "2025-02-29T00:00:00Z").is_err());
    assert!(SourceVersion::parse(VersionKind::Rfc3339, "2026-11-12 08:00:00").is_err());

    let op_a = SourceVersion::parse(VersionKind::Opaque, "tok-a").expect("opaque");
    let op_b = SourceVersion::parse(VersionKind::Opaque, "tok-b").expect("opaque");
    assert_eq!(
        op_a.try_cmp(&op_b),
        Err(SourceVersionError::UnorderableOpaque)
    );
    assert_eq!(
        u99.try_cmp(&utc),
        Err(SourceVersionError::IncompatibleKinds {
            left: VersionKind::Uint64,
            right: VersionKind::Rfc3339,
        })
    );
}

fn stamp(tc: &hegel::TestCase) -> (String, (i64, u32)) {
    use hegel::generators as gs;
    let instant = tc.draw(
        gs::integers::<i64>()
            .min_value(-6_000_000_000)
            .max_value(6_000_000_000),
    );
    let nanos = tc.draw(gs::integers::<u32>().max_value(999_999_999));
    let offset = tc.draw(gs::integers::<i64>().min_value(-1439).max_value(1439));
    let local = instant.saturating_add(offset.saturating_mul(60));
    let (year, month, day) = civil_from_days(local.div_euclid(86_400)).expect("in range");
    let clock = local.rem_euclid(86_400);
    let (hour, minute) = (
        clock.div_euclid(3_600),
        clock.rem_euclid(3_600).div_euclid(60),
    );
    let fraction = format!(".{nanos:09}");
    let fraction = if nanos == 0 {
        ""
    } else {
        fraction.trim_end_matches('0')
    };
    let (sign, minutes) = (if offset < 0 { '-' } else { '+' }, offset.unsigned_abs());
    let zone = match offset {
        0 => "Z".to_owned(),
        _ => format!(
            "{sign}{:02}:{:02}",
            minutes.div_euclid(60),
            minutes.rem_euclid(60)
        ),
    };
    let second = clock.rem_euclid(60);
    let date = format!("{year:04}-{month:02}-{day:02}");
    let text = format!("{date}T{hour:02}:{minute:02}:{second:02}{fraction}{zone}");
    (text, (instant, nanos))
}

#[test]
fn rfc3339_source_version_total_order_and_nanosecond_boundaries() {
    crate::assert_hegel(256, |tc| {
        let (left, left_key) = stamp(&tc);
        let (right, right_key) = if tc.draw(hegel::generators::booleans()) {
            (left.clone(), left_key)
        } else {
            stamp(&tc)
        };
        let parse = |raw: &str| SourceVersion::parse(VersionKind::Rfc3339, raw).expect("RFC 3339");
        let (a, b) = (parse(&left), parse(&right));
        assert_eq!(a.try_cmp(&a), Ok(Ordering::Equal));
        assert_eq!(
            a.try_cmp(&b),
            Ok(left_key.cmp(&right_key)),
            "{left} vs {right}"
        );
        assert_eq!(
            b.try_cmp(&a),
            Ok(right_key.cmp(&left_key)),
            "{right} vs {left}"
        );
    });
}
