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
        let reduce = |s: Option<&RuntimeValue>, p: &FieldPatch<RuntimeValue>| {
            reduce_field(s, p, RuntimeValue::Null)
        };
        assert_laws(
            &states,
            &patches,
            &FieldPatch::Absent,
            compose_field_patch,
            reduce,
        );
        for state in &states {
            let wants = [
                state.clone(),
                Some(RuntimeValue::Null),
                Some(a.clone()),
                Some(b.clone()),
            ];
            for (patch, expected) in patches.iter().zip(wants) {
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
        let reduce = |s: Option<&String>, p: &LinkPatchOp| reduce_link(s.map(String::as_str), p);
        assert_laws(
            &states,
            &patches,
            &LinkPatchOp::Absent,
            compose_link_patch,
            reduce,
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
    use VersionKind as V;
    fn ok(k: VersionKind, s: &str) -> SourceVersion {
        SourceVersion::parse(k, s).expect(s)
    }
    let p = SourceVersion::parse;
    crate::check_property(-32_i64..=32, |a| {
        for b in -32_i64..=32 {
            let (sa, sb) = (a.to_string(), b.to_string());
            let (va, vb) = (ok(V::Int64, &sa), ok(V::Int64, &sb));
            assert_eq!(va.try_cmp(&vb), Ok(a.cmp(&b)));
        }
    });
    let u99 = ok(V::Uint64, "99");
    assert_eq!(u99.try_cmp(&ok(V::Uint64, "100")), Ok(Ordering::Less));
    for bad in ["-1", "+1", "abc"] {
        assert!(p(V::Uint64, bad).is_err());
    }
    assert_eq!(
        ok(V::Int64, "-10").try_cmp(&ok(V::Int64, "-2")),
        Ok(Ordering::Less)
    );
    assert_eq!(
        ok(V::Int64, "-2").try_cmp(&ok(V::Int64, "2")),
        Ok(Ordering::Less)
    );
    assert!(p(V::Int64, "+2").is_err());
    let utc = ok(V::Rfc3339, "2026-11-12T08:00:00Z");
    let half = ok(V::Rfc3339, "2026-11-12T08:00:00.5Z");
    assert_eq!(
        ok(V::Rfc3339, "2026-11-12T10:00:00+02:00").try_cmp(&utc),
        Ok(Ordering::Equal)
    );
    assert_eq!(utc.try_cmp(&half), Ok(Ordering::Less));
    assert_eq!(
        half.try_cmp(&ok(V::Rfc3339, "2026-11-12T08:00:00.500000000Z")),
        Ok(Ordering::Equal)
    );
    assert_eq!(
        half.try_cmp(&ok(V::Rfc3339, "2026-11-12T03:01:00-05:00")),
        Ok(Ordering::Less)
    );
    assert!(p(V::Rfc3339, "2024-02-29T00:00:00Z").is_ok());
    assert!(p(V::Rfc3339, "2025-02-29T00:00:00Z").is_err());
    assert!(p(V::Rfc3339, "2026-11-12 08:00:00").is_err());
    assert_eq!(
        ok(V::Opaque, "a").try_cmp(&ok(V::Opaque, "b")),
        Err(SourceVersionError::UnorderableOpaque)
    );
    assert_eq!(
        u99.try_cmp(&utc),
        Err(SourceVersionError::IncompatibleKinds {
            left: V::Uint64,
            right: V::Rfc3339
        })
    );
}

#[allow(
    clippy::expect_used,
    reason = "bounded timestamp stays in civil date range"
)]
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
    let (y, mo, d) = civil_from_days(local.div_euclid(86_400)).expect("in range");
    let clk = local.rem_euclid(86_400);
    let (h, mi, s) = (
        clk.div_euclid(3_600),
        clk.rem_euclid(3_600).div_euclid(60),
        clk.rem_euclid(60),
    );
    let frac = format!(".{nanos:09}");
    let frac = if nanos == 0 {
        ""
    } else {
        frac.trim_end_matches('0')
    };
    let (sign, mins) = (if offset < 0 { '-' } else { '+' }, offset.unsigned_abs());
    let zone = if offset == 0 {
        "Z".to_owned()
    } else {
        format!(
            "{sign}{:02}:{:02}",
            mins.div_euclid(60),
            mins.rem_euclid(60)
        )
    };
    (
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{frac}{zone}"),
        (instant, nanos),
    )
}

#[test]
fn rfc3339_source_version_total_order_and_nanosecond_boundaries() {
    crate::assert_hegel(256, |tc| {
        let (left, lk) = stamp(&tc);
        let (right, rk) = if tc.draw(hegel::generators::booleans()) {
            (left.clone(), lk)
        } else {
            stamp(&tc)
        };
        let p = |raw: &str| SourceVersion::parse(VersionKind::Rfc3339, raw).expect("RFC 3339");
        let (a, b) = (p(&left), p(&right));
        assert_eq!(a.try_cmp(&a), Ok(Ordering::Equal));
        assert_eq!(a.try_cmp(&b), Ok(lk.cmp(&rk)), "{left} vs {right}");
        assert_eq!(b.try_cmp(&a), Ok(rk.cmp(&lk)), "{right} vs {left}");
    });
}
