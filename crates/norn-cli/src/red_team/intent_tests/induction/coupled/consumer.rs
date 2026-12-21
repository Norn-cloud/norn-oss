use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::super::super::{check_with_red_team, journal::s, preservation::check_grades};
use super::super::{Result, components::assert_local_grades, context, fixture_envelopes};
use super::{
    CAPACITY, COUPLED_SOURCE, Family, Target, assert_proved, assert_unproved, check_clean,
    is_sha256, obj, rewrite, row_for, u,
};
use crate::authoring::base_packs::strip_shadowed_v2_interface_stubs;

const LAW: &str = "consume.quota.ordered_band";
const QUOTA: Target = ("consume.Quota", LAW, &["consume.create_quota"]);
const CHILD_CUSTOM: Target = (
    "alloc.Reservation",
    "alloc.reservation.positive_amount",
    &["alloc.adjust_reservation", "alloc.release", "alloc.reserve"],
);
const DROP_POSITIVE: (&str, &str) = ("Norn.refuseIf(ctx.input.amount <= 0, invalid), ", "");
const CERT: &str = "/analysis/writerCertificates/consume.create_quota/consume.quota.ordered_band";
const POOL_REF: (&str, &str, &str) = (
    "pool",
    "QuantityPool",
    "ctx.input.ceiling > ctx.pool.capacity",
);
const CHILD_REF: (&str, &str, &str) = ("reservation", "Reservation", "!ctx.reservation.active");

fn consumer_src(to_pool: bool) -> String {
    let (l, t, guard) = if to_pool { POOL_REF } else { CHILD_REF };
    format!(
        r#"{COUPLED_SOURCE}
export const consume = Norn.domain({{ namespace: "consume", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "consume.access" }})
export const Quota = Norn.object(consume, {{ name: "Quota", implements: ["core.Process"], properties: {{ floor: T.int({{ lo: 0, hi: 1000 }}), ceiling: T.int({{ lo: 0, hi: 1000 }}) }}, links: {{ {l}: T.link({t}, "one") }}, invariants: {{ ordered_band: (q) => q.floor <= q.ceiling }} }})
export const overCap = Norn.refusal(consume, {{ code: "over_cap", status: "precondition" }})
export const createQuota = Norn.action(consume, {{ id: "create_quota", pins: {{ {l}: {t} }}, produces: {{ quota: Quota }}, refusal: [overCap], input: {{ floor: Quota.properties.floor, ceiling: Quota.properties.ceiling }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({guard}, overCap), Norn.refuseIf(ctx.input.floor > ctx.input.ceiling, overCap)], write: {{ quota: {{ floor: ctx.input.floor, ceiling: ctx.input.ceiling, {l}: ctx.{l} }} }} }}) }})
export const consumeAccess = Norn.access(consume, {{ id: "access", roles: ["editor"], grants: {{ editor: [createQuota] }} }})"#
    )
}

fn with_child_writer(src: &str, guarded: bool) -> String {
    let decl = if guarded { " refusal: [invalid]," } else { "" };
    let guard = " refuse: [Norn.refuseIf(ctx.input.amount <= 0, invalid)],";
    let check = if guarded { guard } else { "" };
    let act = format!(
        r#"export const adjustReservation = Norn.action(alloc, {{ id: "adjust_reservation", pins: {{ reservation: Reservation }},{decl} input: {{ amount: Reservation.properties.amount }}, decide: (ctx) => ({{{check} write: {{ reservation: {{ amount: ctx.input.amount }} }} }}) }})
export const access = "#
    );
    let tail = ("reserve, release]", "reserve, release, adjustReservation]");
    rewrite(src, &[("export const access = ", &act), tail])
}

fn assert_consumer_proved(report: &Value) -> Result<(String, String)> {
    let row = row_for(report, QUOTA)?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert!(row.get("preservation").is_none() && row.pointer("/analysis/coupledRecord").is_none());
    let d = s(row, "/modelDigests/consume.quota.ordered_band").ok_or("digest")?;
    let ok_d = obj(row, "/modelDigests")?.len() == 1 && is_sha256(d);
    assert!(ok_d, "{row}");
    let m = s(row, "/analysis/method") == Some("affine-induction");
    assert!(m && u(row, "/analysis/witnessedWriters") == Some(1));
    assert_eq!(obj(row, "/analysis/writerCertificates")?.len(), 1);
    let cert = row.pointer(CERT).ok_or("cert")?;
    let ok_c = s(cert, "/certificate").is_some_and(is_sha256);
    assert!(ok_c && u(cert, "/branches").is_some_and(|n| n > 0));
    let pin = row.pointer("/analysis/pinnedRecord").ok_or("pinned")?;
    let id = s(pin, "/bindingDigest").ok_or("bindingDigest")?;
    let want = json!({ "objectType": CAPACITY.root.0, "link": CAPACITY.link, "bindingDigest": id });
    assert!(is_sha256(id) && pin == &want, "{pin}");
    Ok((d.to_owned(), id.to_owned()))
}

fn assert_all(source: &str, pair: &Family) -> Result<(String, String, String)> {
    let report = check_clean(source)?;
    let (pool, binding) = assert_proved(&report, pair.root, pair)?;
    let (res, peer) = assert_proved(&report, pair.child, pair)?;
    assert_eq!(binding, peer);
    let (q, pin) = assert_consumer_proved(&report)?;
    assert!(pool != res && pool != q && res != q);
    let rows = [(pair.root.1, pool), (pair.child.1, res), (LAW, q.clone())];
    assert_local_grades(source, &BTreeMap::from(rows))?;
    Ok((q, binding, pin))
}

fn assert_consumer_unproved(report: &Value) -> Result<&Value> {
    assert_unproved(report, QUOTA)?;
    let row = row_for(report, QUOTA)?;
    assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
    assert!(row.pointer("/analysis/pinnedRecord").is_none(), "{row}");
    Ok(row)
}

fn check_installed_pair(source: &str) -> Result<Value> {
    let base_ctx = context();
    let raw = strip_shadowed_v2_interface_stubs(&fixture_envelopes("book.ts", source)?, &base_ctx)?;
    let all: Vec<Value> = serde_json::from_str(&raw)?;
    let is_alloc = |a: &Value| s(a, "/namespace") == Some("alloc");
    let (base, mut cand): (Vec<_>, Vec<_>) = all.into_iter().partition(is_alloc);
    let only_consume = cand.iter().all(|a| s(a, "/namespace") == Some("consume"));
    assert!(!base.is_empty() && !cand.is_empty() && only_consume);
    let dep = json!([{ "artifactId": "alloc.QuantityPool.entity", "kind": "entity", "version": "1.0.0", "required": true }]);
    for id in ["consume.Quota.entity", "consume.create_quota.action"] {
        let hit = |a: &&mut Value| s(a, "/artifactId") == Some(id);
        let entry = cand.iter_mut().find(hit).and_then(Value::as_object_mut);
        entry.ok_or(id)?.insert("dependencies".into(), dep.clone());
    }
    let mut ctx: Value = serde_json::from_str(&base_ctx)?;
    let base_arr = ctx.get_mut("base").and_then(Value::as_array_mut);
    base_arr.ok_or("base")?.extend(base);
    let (rep, ok) = check_with_red_team(&serde_json::to_string(&cand)?, &ctx.to_string())?;
    let report: Value = serde_json::from_str(&rep)?;
    let empty = json!([]);
    assert!(ok, "{:?}", report.get("diagnostics"));
    assert_eq!(report.pointer("/obligations/intent/records"), Some(&empty));
    assert_eq!(report.pointer("/obligations/intent/issues"), Some(&empty));
    Ok(report)
}

#[test]
fn coupled_parent_consumer_proves_and_rebinds_on_safe_child_writer() -> Result<()> {
    let base = consumer_src(true);
    let (q0, c0, p0) = assert_all(&base, &CAPACITY)?;
    let mut edited = CAPACITY;
    edited.child = CHILD_CUSTOM;
    let (q1, c1, p1) = assert_all(&with_child_writer(&base, true), &edited)?;
    assert!(q1 != q0 && c1 != c0 && p1 != p0);
    Ok(())
}

#[test]
fn invalid_coupled_child_denies_consumer_whole_proof() -> Result<()> {
    let base = consumer_src(true);
    let cases = [
        (rewrite(&base, &[DROP_POSITIVE]), CAPACITY.child),
        (with_child_writer(&base, false), CHILD_CUSTOM),
    ];
    for (src, child) in cases {
        let report = check_clean(&src)?;
        assert_unproved(&report, CAPACITY.root)?;
        assert_unproved(&report, child)?;
        assert_consumer_unproved(&report)?;
        check_grades(&src, 3)?;
    }
    Ok(())
}

#[test]
fn reading_coupled_child_directly_cannot_get_pinned_proof() -> Result<()> {
    let report = check_clean(&consumer_src(false))?;
    let (_, binding) = assert_proved(&report, CAPACITY.root, &CAPACITY)?;
    let (_, peer) = assert_proved(&report, CAPACITY.child, &CAPACITY)?;
    assert_eq!(binding, peer);
    let row = assert_consumer_unproved(&report)?;
    let why = s(row, "/analysis/reason");
    assert!(why.is_some_and(|m| m.contains("coupled child")), "{row}");
    Ok(())
}

#[test]
fn installed_coupled_pair_proves_sole_candidate_consumer_and_tracks_child() -> Result<()> {
    let base = consumer_src(true);
    let (_, all_pin) = assert_consumer_proved(&check_clean(&base)?)?;
    let installed = check_installed_pair(&base)?;
    let (q0, p0) = assert_consumer_proved(&installed)?;
    assert_eq!(p0, all_pin);
    let pool = row_for(&installed, CAPACITY.root)?;
    let reservation = row_for(&installed, CAPACITY.child)?;
    let evidence = "/analysis/coupledRecord";
    assert!(pool.pointer(evidence).is_some());
    assert_eq!(pool.pointer(evidence), reservation.pointer(evidence));
    for row in [pool, reservation] {
        assert_eq!(s(row, "/status"), Some("checked-proof"));
    }
    let (q1, p1) = assert_consumer_proved(&check_installed_pair(&with_child_writer(&base, true))?)?;
    assert!(q1 != q0 && p1 != p0);
    assert_consumer_unproved(&check_installed_pair(&rewrite(&base, &[DROP_POSITIVE]))?)?;
    Ok(())
}
