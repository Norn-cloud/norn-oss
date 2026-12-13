//! Exhaustive-finite algebraic laws for `FieldPatch` / `LinkPatchOp` pure
//! observation reduction and typed `SourceVersion` parsing/ordering (`FEED-MODE-1` / B4).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use norn_ir::feed::{
    FEED_EXTENSION_KEY, FeedContract, FeedDeclaration, FeedMode, FieldPatch, LinkPatchOp,
    SourceVersion, SourceVersionError, VersionKind, compose_field_patch, compose_link_patch,
    compose_object_patches, reduce_field, reduce_link, reduce_object,
};
use norn_ir::{RuntimeObject, RuntimeValue};
use serde_json::json;

/// Check the finite monoid and reducer laws, including the three-patch fold.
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
fn field_patch_monoid_and_reducer_homomorphism_exhaustive_finite() {
    let a = RuntimeValue::from("a");
    let b = RuntimeValue::from("b");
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
}

#[test]
fn link_patch_monoid_and_reducer_homomorphism_exhaustive_finite() {
    let states = [None, Some("t1".to_owned()), Some("t2".to_owned())];
    let patches = [
        LinkPatchOp::Absent,
        LinkPatchOp::Clear,
        LinkPatchOp::Target("t1".into()),
        LinkPatchOp::Target("t2".into()),
    ];
    assert_laws(
        &states,
        &patches,
        &LinkPatchOp::Absent,
        compose_link_patch,
        |state, patch| reduce_link(state.map(String::as_str), patch),
    );
}

/// Object-level reducer homomorphism across multi-field tri-state patches.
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

/// Typed `SourceVersion` parsing and ordering for `Uint64`, `Int64`, `Rfc3339`,
/// `Lexicographical`, and `Opaque`.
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

/// `FeedContract` omits default fields on the wire and round-trips `Patch` +
/// typed `VersionKind` declarations cleanly.
#[test]
fn feed_declaration_defaults_and_roundtrip() {
    crate::check_property(["Warehouse Lot Balance", "Stock", "Inventory"], |feed| {
        let default_contract = FeedContract::default();
        assert_eq!(
            serde_json::to_value(default_contract).expect("json"),
            json!({})
        );

        let ext: norn_ir::rule::JsonObject = serde_json::from_value(json!({
            FEED_EXTENSION_KEY: {
                "feeds": {
                    (feed): {
                        "mode": "patch",
                        "versionKind": "rfc3339"
                    }
                }
            }
        }))
        .expect("json object");
        let decl = FeedDeclaration::from_extensions(Some(&ext))
            .expect("parse")
            .expect("present");
        assert_eq!(decl.mode_for(feed), FeedMode::Patch);
        assert_eq!(decl.mode_for("Item"), FeedMode::FullSnapshot);
        assert_eq!(
            decl.feeds.get(feed).map(|c| c.version_kind),
            Some(VersionKind::Rfc3339)
        );
    });
}

/// Antisymmetry, transitivity, and nanosecond-boundary strict total order of
/// RFC 3339 `SourceVersion` comparison (including pre-1970 instants).
#[test]
fn rfc3339_source_version_total_order_and_nanosecond_boundaries() {
    let ordered = [
        "1969-12-31T23:59:59.000000000Z",
        "1969-12-31T23:59:59.999999999Z",
        "1970-01-01T00:00:00Z",
        "1970-01-01T00:00:00.000000001Z",
        "2026-11-12T08:00:00Z",
        "2026-11-12T08:00:00.5Z",
        "2026-11-12T10:01:00+02:00",
    ]
    .map(|raw| SourceVersion::parse(VersionKind::Rfc3339, raw).expect("valid RFC 3339"));

    crate::check_property(ordered.iter().enumerate(), |(i, a)| {
        assert_eq!(a.try_cmp(a), Ok(Ordering::Equal));
        for (j, b) in ordered.iter().enumerate() {
            let expected = i.cmp(&j);
            assert_eq!(a.try_cmp(b), Ok(expected));
            assert_eq!(b.try_cmp(a), Ok(expected.reverse()));
        }
    });
}
