use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::super::journal::{find, s};
use super::super::preservation::{check_entry, check_grades};
use super::{Result, check, components::assert_local_grades};

type Target = (&'static str, &'static str, &'static [&'static str]);

const PEER: Target = (
    "hub.Classification",
    "hub.classification.code_present",
    &["hub.create_class", "hub.set_class_active"],
);
const ASSET: Target = (
    "hub.Asset",
    "hub.asset.within_limit",
    &["hub.adjust_asset", "hub.create_asset"],
);
const ASSET_CUSTOM: Target = (
    "hub.Asset",
    "hub.asset.within_limit",
    &["hub.adjust_asset", "hub.create_asset", "hub.raise_limit"],
);
const QUOTA: Target = ("hub.Quota", "hub.quota.ordered_band", &["hub.create_quota"]);

const SHARED_SOURCE: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const hub = Norn.domain({ namespace: "hub", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "hub.access" })
export const Classification = Norn.object(hub, { name: "Classification", implements: ["core.Process"], properties: { code: T.text({ maxBytes: 48 }), active: T.bool() }, invariants: { code_present: (c) => E.len(E.trim(c.code)) > 0 } })
export const Asset = Norn.object(hub, { name: "Asset", implements: ["core.Process"], properties: { used: T.int({ lo: 0, hi: 1000 }), limit: T.int({ lo: 0, hi: 1000 }) }, links: { category: T.link(Classification, "one") }, invariants: { within_limit: (a) => a.used <= a.limit } })
export const Quota = Norn.object(hub, { name: "Quota", implements: ["core.Process"], properties: { floor: T.int({ lo: 0, hi: 1000 }), ceiling: T.int({ lo: 0, hi: 1000 }) }, links: { category: T.link(Classification, "one") }, invariants: { ordered_band: (q) => q.floor <= q.ceiling } })
export const invalid = Norn.refusal(hub, { code: "invalid", status: "precondition" })
export const inactive = Norn.refusal(hub, { code: "inactive", status: "precondition" })
export const createClass = Norn.action(hub, {
  id: "create_class", produces: { category: Classification }, refusal: [invalid], input: { code: Classification.properties.code, active: Classification.properties.active },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, invalid)], write: { category: { code: ctx.input.code, active: ctx.input.active } } }),
})
export const setClassActive = Norn.action(hub, {
  id: "set_class_active", pins: { category: Classification }, input: { active: Classification.properties.active },
  decide: (ctx) => ({ write: { category: { active: ctx.input.active } } }),
})
export const createAsset = Norn.action(hub, {
  id: "create_asset", pins: { category: Classification }, produces: { asset: Asset }, refusal: [inactive, invalid], input: { used: Asset.properties.used, limit: Asset.properties.limit },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.category.active, inactive), Norn.refuseIf(ctx.input.used > ctx.input.limit, invalid)], write: { asset: { used: ctx.input.used, limit: ctx.input.limit, category: ctx.category } } }),
})
export const adjustAsset = Norn.action(hub, {
  id: "adjust_asset", pins: { asset: Asset, category: Classification }, refusal: [inactive, invalid], input: { used: Asset.properties.used },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.category.active, inactive), Norn.refuseIf(ctx.input.used > ctx.asset.limit, invalid)], write: { asset: { used: ctx.input.used } } }),
})
export const createQuota = Norn.action(hub, {
  id: "create_quota", pins: { category: Classification }, produces: { quota: Quota }, refusal: [inactive, invalid], input: { floor: Quota.properties.floor, ceiling: Quota.properties.ceiling },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.category.active, inactive), Norn.refuseIf(ctx.input.floor > ctx.input.ceiling, invalid)], write: { quota: { floor: ctx.input.floor, ceiling: ctx.input.ceiling, category: ctx.category } } }),
})
export const access = Norn.access(hub, { id: "access", roles: ["editor"], grants: { editor: [createClass, setClassActive, createAsset, adjustAsset, createQuota] } })"#;

const RAISE_LIMIT: &str = r#"export const raiseLimit = Norn.action(hub, {
  id: "raise_limit", pins: { asset: Asset }, refusal: [invalid], input: { limit: Asset.properties.limit },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.asset.used > ctx.input.limit, invalid)], write: { asset: { limit: ctx.input.limit } } }),
})
export const access = "#;

fn rewrite(source: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = source.to_owned();
    for &(from, to) in pairs {
        assert_eq!(out.matches(from).count(), 1, "expected one {from:?}");
        out = out.replacen(from, to, 1);
    }
    out
}

fn drop_dependent_guard(marker: &str, guard: &str) -> String {
    let from = format!("{marker}, refusal: [inactive, invalid],");
    let to = format!("{marker}, refusal: [inactive],");
    rewrite(SHARED_SOURCE, &[(&from, &to), (guard, "")])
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
    digest
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn check_clean(source: &str) -> Result<Value> {
    let report = check(source, true)?;
    let empty = json!([]);
    assert_eq!(report.pointer("/obligations/intent/records"), Some(&empty));
    assert_eq!(report.pointer("/obligations/intent/issues"), Some(&empty));
    Ok(report)
}

fn row_for<'a>(report: &'a Value, (name, law, writers): Target, status: &str) -> Result<&'a Value> {
    let row = find(report, "/obligations/intent/objects", "/objectType", name)?;
    assert_eq!(s(row, "/status"), Some(status), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([law])));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    Ok(row)
}

fn assert_proved(report: &Value, target: Target) -> Result<(String, Option<String>)> {
    let (_, law, writers) = target;
    let row = row_for(report, target, "checked-proof")?;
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
    let Some(pinned) = row.pointer("/analysis/pinnedRecord") else {
        return Ok((digest.to_owned(), None));
    };
    let id = s(pinned, "/bindingDigest").ok_or("bindingDigest")?;
    assert!(is_sha256(id));
    assert_eq!(
        pinned,
        &json!({ "objectType": PEER.0, "link": "category", "bindingDigest": id })
    );
    Ok((digest.to_owned(), Some(id.to_owned())))
}

fn assert_all_proved(source: &str, asset: Target) -> Result<(String, String)> {
    let report = check_clean(source)?;
    let (peer_digest, peer_binding) = assert_proved(&report, PEER)?;
    assert!(peer_binding.is_none());
    let (asset_digest, asset_binding) = assert_proved(&report, asset)?;
    let (quota_digest, quota_binding) = assert_proved(&report, QUOTA)?;
    let shared_binding = asset_binding.ok_or("missing Asset pinnedRecord")?;
    assert_eq!(quota_binding.as_deref(), Some(shared_binding.as_str()));
    assert!(
        peer_digest != asset_digest && peer_digest != quota_digest && asset_digest != quota_digest
    );
    let models = BTreeMap::from([
        (PEER.1, peer_digest),
        (asset.1, asset_digest.clone()),
        (QUOTA.1, quota_digest),
    ]);
    assert_local_grades(source, &models)?;
    Ok((asset_digest, shared_binding))
}

fn assert_unknown(report: &Value, target: Target, preserved: bool) -> Result<()> {
    let (_, law, writers) = target;
    let row = row_for(report, target, "unknown")?;
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    assert!(row.pointer("/analysis/writerCertificates").is_none());
    assert!(row.pointer("/analysis/witnessedWriters").is_none());
    assert!(row.pointer("/analysis/pinnedRecord").is_none());
    assert!(s(row, "/analysis/reason").is_some_and(|why| !why.is_empty()));
    let entry = obj(row, "/preservation")?.get(law).ok_or("preservation")?;
    assert_eq!(
        check_entry(entry, writers, preserved)?.is_some(),
        preserved,
        "{entry}"
    );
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
            && matched
                .iter()
                .all(|g| s(g, "/assessment") == Some("unknown"))
    );
    Ok(())
}

#[test]
fn shared_peer_binding_digest_matches_across_records_and_custom_action() -> Result<()> {
    let (base_asset, shared_binding) = assert_all_proved(SHARED_SOURCE, ASSET)?;
    let custom = rewrite(
        SHARED_SOURCE,
        &[
            ("export const access = ", RAISE_LIMIT),
            ("createQuota]", "raiseLimit, createQuota]"),
        ],
    );
    let (custom_asset, custom_binding) = assert_all_proved(&custom, ASSET_CUSTOM)?;
    assert_eq!(custom_binding, shared_binding);
    assert_ne!(custom_asset, base_asset);
    Ok(())
}

#[test]
fn removing_peer_constructor_guard_prevents_both_dependent_record_proofs() -> Result<()> {
    let guard = "refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, invalid)], ";
    let source = rewrite(SHARED_SOURCE, &[(" refusal: [invalid],", ""), (guard, "")]);
    let report = check_clean(&source)?;
    assert_unknown(&report, PEER, false)?;
    assert_unknown(&report, ASSET, true)?;
    assert_unknown(&report, QUOTA, true)?;
    check_grades(&source, 3)
}

#[test]
fn removing_one_dependent_guard_keeps_shared_peer_and_sibling_proved() -> Result<()> {
    let (_, expected) = assert_all_proved(SHARED_SOURCE, ASSET)?;
    let cases = [
        (
            "Asset, category: Classification }",
            ", Norn.refuseIf(ctx.input.used > ctx.asset.limit, invalid)",
            ASSET,
            QUOTA,
        ),
        (
            "Quota }",
            ", Norn.refuseIf(ctx.input.floor > ctx.input.ceiling, invalid)",
            QUOTA,
            ASSET,
        ),
    ];
    for (marker, guard, dropped, kept) in cases {
        let report = check_clean(&drop_dependent_guard(marker, guard))?;
        assert!(assert_proved(&report, PEER)?.1.is_none());
        let (_, sibling_binding) = assert_proved(&report, kept)?;
        assert_eq!(sibling_binding.as_deref(), Some(expected.as_str()));
        assert_unknown(&report, dropped, false)?;
    }
    Ok(())
}
