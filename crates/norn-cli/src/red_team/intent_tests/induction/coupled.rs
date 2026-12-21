mod consumer;

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::super::journal::{find, s};
use super::super::preservation::check_grades;
use super::{Result, check, components::assert_local_grades};

pub(super) type Target = (&'static str, &'static str, &'static [&'static str]);

const POOL: Target = (
    "alloc.QuantityPool",
    "alloc.quantity_pool.within_capacity",
    &["alloc.create_pool", "alloc.release", "alloc.reserve"],
);
const POOL_CUSTOM: Target = (
    "alloc.QuantityPool",
    "alloc.quantity_pool.within_capacity",
    &[
        "alloc.create_pool",
        "alloc.release",
        "alloc.reserve",
        "alloc.set_capacity",
    ],
);
const RESERVATION: Target = (
    "alloc.Reservation",
    "alloc.reservation.positive_amount",
    &["alloc.release", "alloc.reserve"],
);
pub(super) struct Family {
    pub(super) root: Target,
    pub(super) child: Target,
    pub(super) link: &'static str,
    pub(super) shared: &'static [&'static str],
}

pub(super) const CAPACITY: Family = Family {
    root: POOL,
    child: RESERVATION,
    link: "pool",
    shared: &["alloc.release", "alloc.reserve"],
};

pub(super) const COUPLED_SOURCE: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const alloc = Norn.domain({ namespace: "alloc", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "alloc.access" })
export const QuantityPool = Norn.object(alloc, { name: "QuantityPool", implements: ["core.Process"], properties: { capacity: T.int({ lo: 1, hi: 1000 }), used: T.int({ lo: 0, hi: 1000 }) }, invariants: { within_capacity: (p) => p.used <= p.capacity } })
export const Reservation = Norn.object(alloc, { name: "Reservation", implements: ["core.Process"], properties: { amount: T.int({ lo: 0, hi: 1000 }), active: T.bool() }, links: { pool: T.link(QuantityPool, "one") }, invariants: { positive_amount: (r) => r.amount > 0 } })
export const invalid = Norn.refusal(alloc, { code: "invalid", status: "precondition" })
export const inactive = Norn.refusal(alloc, { code: "inactive", status: "precondition" })
export const createPool = Norn.action(alloc, {
  id: "create_pool", produces: { pool: QuantityPool }, input: { capacity: QuantityPool.properties.capacity },
  decide: (ctx) => ({ write: { pool: { capacity: ctx.input.capacity, used: 0 } } }),
})
export const reserve = Norn.action(alloc, {
  id: "reserve", pins: { pool: QuantityPool }, produces: { reservation: Reservation }, refusal: [invalid], input: { amount: Reservation.properties.amount },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.input.amount <= 0, invalid), Norn.refuseIf(E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity, invalid)], write: { pool: { used: E.add(ctx.pool.used, ctx.input.amount) }, reservation: { amount: ctx.input.amount, active: true, pool: ctx.pool } } }),
})
export const release = Norn.action(alloc, {
  id: "release", pins: { reservation: Reservation, pool: QuantityPool }, refusal: [inactive, invalid],
  decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.reservation.active, inactive), Norn.refuseIf(ctx.reservation.amount > ctx.pool.used, invalid)], write: { reservation: { active: false }, pool: { used: E.sub(ctx.pool.used, ctx.reservation.amount) } } }),
})
export const access = Norn.access(alloc, { id: "access", roles: ["editor"], grants: { editor: [createPool, reserve, release] } })"#;

const SET_CAPACITY: &str = r#"export const setCapacity = Norn.action(alloc, {
  id: "set_capacity", pins: { pool: QuantityPool }, refusal: [invalid], input: { capacity: QuantityPool.properties.capacity },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.pool.used > ctx.input.capacity, invalid)], write: { pool: { capacity: ctx.input.capacity } } }),
})
export const access = "#;

pub(super) fn rewrite(source: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = source.to_owned();
    for &(from, to) in pairs {
        assert_eq!(out.matches(from).count(), 1, "expected one {from:?}");
        out = out.replacen(from, to, 1);
    }
    out
}

fn obj<'a>(v: &'a Value, p: &str) -> Result<&'a Map<String, Value>> {
    v.pointer(p)
        .and_then(Value::as_object)
        .ok_or_else(|| p.into())
}

fn u(v: &Value, p: &str) -> Option<u64> {
    v.pointer(p).and_then(Value::as_u64)
}

fn is_sha256(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn is_proven_status(status: Option<&str>) -> bool {
    matches!(status, Some("exhaustive-finite" | "checked-proof"))
}

fn check_clean(source: &str) -> Result<Value> {
    let report = check(source, true)?;
    let empty = json!([]);
    assert_eq!(report.pointer("/obligations/intent/records"), Some(&empty));
    assert_eq!(report.pointer("/obligations/intent/issues"), Some(&empty));
    Ok(report)
}

fn row_for(report: &Value, (name, law, writers): Target) -> Result<&Value> {
    let row = find(report, "/obligations/intent/objects", "/objectType", name)?;
    assert_eq!(row.get("laws"), Some(&json!([law])));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    Ok(row)
}

fn assert_proved(report: &Value, target: Target, pair: &Family) -> Result<(String, String)> {
    let (_, law, writers) = target;
    let row = row_for(report, target)?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = obj(row, "/modelDigests")?;
    let digest = digests
        .get(law)
        .and_then(Value::as_str)
        .ok_or("model digest")?;
    assert!(digests.len() == 1 && is_sha256(digest), "{row}");
    assert_eq!(s(row, "/analysis/method"), Some("affine-induction"));
    assert_eq!(
        u(row, "/analysis/witnessedWriters"),
        Some(u64::try_from(writers.len())?)
    );
    let certs = obj(row, "/analysis/writerCertificates")?;
    assert!(certs.keys().map(String::as_str).eq(writers.iter().copied()));
    for &writer in writers {
        let cert = certs
            .get(writer)
            .and_then(|m| m.get(law))
            .ok_or("law cert")?;
        assert!(
            s(cert, "/certificate").is_some_and(is_sha256)
                && u(cert, "/branches").is_some_and(|n| n > 0)
        );
    }
    let coupled = row
        .pointer("/analysis/coupledRecord")
        .ok_or("missing coupledRecord")?;
    let id = s(coupled, "/bindingDigest").ok_or("bindingDigest")?;
    assert!(is_sha256(id));
    assert_eq!(
        coupled,
        &json!({
            "source": pair.child.0,
            "target": pair.root.0,
            "link": pair.link,
            "writers": pair.shared,
            "bindingDigest": id,
        })
    );
    let goals = report
        .pointer("/obligations/goals")
        .and_then(Value::as_array)
        .ok_or("goals")?;
    let matched: Vec<&Value> = goals
        .iter()
        .filter(|g| s(g, "/subject") == Some(law))
        .collect();
    assert_eq!(
        matched.len(),
        writers.len().saturating_add(1),
        "{matched:?}"
    );
    assert_eq!(
        matched
            .iter()
            .filter(|g| {
                s(g, "/kind") == Some("non_vacuity") && s(g, "/assessment") == Some("witnessed")
            })
            .count(),
        1,
        "{matched:?}"
    );
    for (kind, count) in [
        ("initialization", 1),
        ("preservation", writers.len().saturating_sub(1)),
    ] {
        assert_eq!(
            matched
                .iter()
                .filter(|g| {
                    s(g, "/kind") == Some(kind) && s(g, "/assessment") == Some("checked-proof")
                })
                .count(),
            count,
            "{matched:?}"
        );
    }
    Ok((digest.to_owned(), id.to_owned()))
}

pub(super) fn assert_all_proved(source: &str, pair: &Family) -> Result<(String, String, String)> {
    let report = check_clean(source)?;
    let (parent, binding) = assert_proved(&report, pair.root, pair)?;
    let (child, peer_binding) = assert_proved(&report, pair.child, pair)?;
    assert_eq!(binding, peer_binding);
    assert_ne!(parent, child);
    let models = BTreeMap::from([(pair.root.1, parent.clone()), (pair.child.1, child.clone())]);
    assert_local_grades(source, &models)?;
    Ok((parent, child, binding))
}

fn assert_unproved(report: &Value, target: Target) -> Result<()> {
    let (_, law, _) = target;
    let row = row_for(report, target)?;
    assert!(!is_proven_status(s(row, "/status")), "{row}");
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    assert!(row.pointer("/analysis/writerCertificates").is_none());
    assert!(row.pointer("/analysis/witnessedWriters").is_none());
    assert!(row.pointer("/analysis/coupledRecord").is_none());
    let goals = report
        .pointer("/obligations/goals")
        .and_then(Value::as_array)
        .ok_or("goals")?;
    let matched: Vec<&Value> = goals
        .iter()
        .filter(|g| s(g, "/subject") == Some(law))
        .collect();
    assert!(
        !matched.is_empty()
            && matched.iter().all(|g| {
                let status = s(g, "/assessment");
                !is_proven_status(status) && status != Some("witnessed")
            })
    );
    Ok(())
}

pub(super) fn assert_unproved_pair(source: &str, pair: &Family) -> Result<()> {
    let report = check_clean(source)?;
    assert_unproved(&report, pair.root)?;
    assert_unproved(&report, pair.child)?;
    check_grades(source, 2)
}

#[test]
fn coupled_records_prove_both_rows_and_rebind_on_safe_root_extension() -> Result<()> {
    let (base_pool, base_reservation, base_binding) = assert_all_proved(COUPLED_SOURCE, &CAPACITY)?;
    let custom = rewrite(
        COUPLED_SOURCE,
        &[
            ("export const access = ", SET_CAPACITY),
            ("reserve, release]", "reserve, release, setCapacity]"),
        ],
    );
    let (custom_pool, custom_reservation, custom_binding) = assert_all_proved(
        &custom,
        &Family {
            root: POOL_CUSTOM,
            ..CAPACITY
        },
    )?;
    assert_ne!(custom_pool, base_pool);
    assert_ne!(custom_reservation, base_reservation);
    assert_ne!(custom_binding, base_binding);
    Ok(())
}

#[test]
fn removing_reserve_capacity_guard_denies_coupled_proof_for_both() -> Result<()> {
    let source = rewrite(
        COUPLED_SOURCE,
        &[(
            ", Norn.refuseIf(E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity, invalid)",
            "",
        )],
    );
    assert_unproved_pair(&source, &CAPACITY)
}

#[test]
fn removing_positive_amount_guard_denies_coupled_proof_for_both() -> Result<()> {
    let source = rewrite(
        COUPLED_SOURCE,
        &[("Norn.refuseIf(ctx.input.amount <= 0, invalid), ", "")],
    );
    assert_unproved_pair(&source, &CAPACITY)
}

#[test]
fn unwitnessable_release_denies_coupled_proof_for_both() -> Result<()> {
    let source = rewrite(
        COUPLED_SOURCE,
        &[(
            "Norn.refuseIf(!ctx.reservation.active, inactive),",
            "Norn.refuseIf(!ctx.reservation.active, inactive), Norn.refuseIf(ctx.reservation.active, inactive),",
        )],
    );
    assert_unproved_pair(&source, &CAPACITY)
}
