use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::super::journal::{find, s};
use super::super::preservation::check_grades;
use super::components::assert_local_grades;
use super::coupled::rewrite;
use super::{Result, check};

type Spec = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const SHARED: [&str; 2] = ["batch.release", "batch.reserve"];
const PARENT_LAW: [&str; 1] = ["batch.bucket.within_capacity"];
const CHILD_LAWS: [&str; 2] = ["batch.claim.positive_amount", "batch.match_strict"];
const PARENT_W: [&str; 3] = ["batch.create_bucket", "batch.release", "batch.reserve"];
const EDITED_W: [&str; 4] = [
    "batch.create_bucket",
    "batch.release",
    "batch.reserve",
    "batch.touch_strict",
];
const PARENT: Spec = ("batch.Bucket", &PARENT_LAW, &PARENT_W);
const PARENT_EDITED: Spec = ("batch.Bucket", &PARENT_LAW, &EDITED_W);
const CHILD: Spec = ("batch.Claim", &CHILD_LAWS, &SHARED);
const ABSENT: [&str; 4] = [
    "writerCertificates",
    "witnessedWriters",
    "coupledRecord",
    "linkedFields",
];
const TOTAL_LAWS: usize = 3;

const SOURCE: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const batch = Norn.domain({ namespace: "batch", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "batch.access" })
export const Bucket = Norn.object(batch, { name: "Bucket", implements: ["core.Process"], properties: { capacity: T.int({ lo: 1, hi: 1000 }), used: T.int({ lo: 0, hi: 1000 }), strict: T.bool() }, invariants: { within_capacity: (b) => b.used <= b.capacity } })
export const Claim = Norn.object(batch, { name: "Claim", implements: ["core.Process"], properties: { amount: T.int({ lo: 0, hi: 1000 }), active: T.bool(), strict: T.bool() }, links: { bucket: T.link(Bucket, "one") }, invariants: { positive_amount: (c) => c.amount > 0 } })
export const matchStrict = Norn.law(batch, { id: "match_strict", on: Claim, invariant: (c) => c.strict === c.bucket.strict })
export const invalid = Norn.refusal(batch, { code: "invalid", status: "precondition" })
export const inactive = Norn.refusal(batch, { code: "inactive", status: "precondition" })
export const createBucket = Norn.action(batch, { id: "create_bucket", produces: { source: Bucket }, input: { capacity: Bucket.properties.capacity, strict: Bucket.properties.strict }, decide: (ctx) => ({ write: { source: { capacity: ctx.input.capacity, used: 0, strict: ctx.input.strict } } }) })
export const reserve = Norn.action(batch, { id: "reserve", pins: { source: Bucket }, produces: { claim: Claim }, refusal: [invalid], input: { amount: Claim.properties.amount }, decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.input.amount <= 0, invalid), Norn.refuseIf(E.add(ctx.source.used, ctx.input.amount) > ctx.source.capacity, invalid)], write: { source: { used: E.add(ctx.source.used, ctx.input.amount) }, claim: { amount: ctx.input.amount, active: true, strict: ctx.source.strict, bucket: ctx.source } } }) })
export const release = Norn.action(batch, { id: "release", pins: { claim: Claim, source: Bucket }, refusal: [inactive, invalid], decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.claim.active, inactive), Norn.refuseIf(ctx.claim.amount > ctx.source.used, invalid)], write: { claim: { active: false }, source: { used: E.sub(ctx.source.used, ctx.claim.amount) } } }) })
export const access = Norn.access(batch, { id: "access", roles: ["editor"], grants: { editor: [createBucket, reserve, release] } })"#;

fn obj<'a>(v: &'a Value, p: &str) -> Result<&'a Map<String, Value>> {
    v.pointer(p)
        .and_then(Value::as_object)
        .ok_or_else(|| p.into())
}

fn u(v: &Value, p: &str) -> Option<u64> {
    v.pointer(p).and_then(Value::as_u64)
}

fn is_sha256(d: &str) -> bool {
    d.strip_prefix("sha256:")
        .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn check_clean(source: &str) -> Result<Value> {
    let rep = check(source, true)?;
    let empty = json!([]);
    assert_eq!(rep.pointer("/obligations/intent/records"), Some(&empty));
    assert_eq!(rep.pointer("/obligations/intent/issues"), Some(&empty));
    Ok(rep)
}

fn row_for<'a>(rep: &'a Value, (name, laws, writers): Spec) -> Result<&'a Value> {
    let row = find(rep, "/obligations/intent/objects", "/objectType", name)?;
    assert_eq!(row.get("laws"), Some(&json!(laws)));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    Ok(row)
}

fn goals_for<'a>(rep: &'a Value, law: &str) -> Result<Vec<&'a Value>> {
    let all = rep.pointer("/obligations/goals").and_then(Value::as_array);
    let hit = |g: &&Value| s(g, "/subject") == Some(law);
    Ok(all.ok_or("goals")?.iter().filter(hit).collect())
}

fn assert_proved(
    rep: &Value,
    spec: Spec,
    linked: Option<&[&str]>,
    models: &mut BTreeMap<&'static str, String>,
) -> Result<String> {
    let (_, laws, writers) = spec;
    let row = row_for(rep, spec)?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let a = row.get("analysis").ok_or("analysis")?;
    let want_linked = linked.map(|f| json!(f));
    assert_eq!(a.get("linkedFields"), want_linked.as_ref(), "{row}");
    assert_eq!(obj(row, "/modelDigests")?.len(), laws.len(), "{row}");
    for &law in laws {
        let d = s(row, &format!("/modelDigests/{law}")).ok_or("digest")?;
        assert!(is_sha256(d), "{row}");
        models.insert(law, d.to_owned());
    }
    let n = writers.len();
    assert_eq!(s(a, "/method"), Some("affine-induction"));
    assert_eq!(u(a, "/witnessedWriters"), Some(u64::try_from(n)?));
    let certs = obj(a, "/writerCertificates")?;
    assert!(certs.keys().map(String::as_str).eq(writers.iter().copied()));
    for &w in writers {
        let by_law = obj(a, &format!("/writerCertificates/{w}"))?;
        assert!(by_law.keys().map(String::as_str).eq(laws.iter().copied()));
        for &law in laws {
            let c = by_law.get(law).ok_or("law cert")?;
            let ok = s(c, "/certificate").is_some_and(is_sha256);
            assert!(ok && u(c, "/branches").is_some_and(|b| b > 0), "{c}");
        }
    }
    let coupled = a.get("coupledRecord").ok_or("coupled")?;
    let id = s(coupled, "/bindingDigest").ok_or("bindingDigest")?;
    let want = json!({ "source": CHILD.0, "target": PARENT.0, "link": "bucket", "writers": SHARED, "bindingDigest": id });
    assert!(is_sha256(id) && coupled == &want, "{coupled}");
    for &law in laws {
        let m = goals_for(rep, law)?;
        assert_eq!(m.len(), n.saturating_add(1), "{m:?}");
        let has = |k, st| {
            m.iter()
                .filter(|g| s(g, "/kind") == Some(k) && s(g, "/assessment") == Some(st))
                .count()
        };
        let got = (
            has("non_vacuity", "witnessed"),
            has("initialization", "checked-proof"),
            has("preservation", "checked-proof"),
        );
        assert_eq!(got, (1, 1, n.saturating_sub(1)), "{m:?}");
    }
    Ok(id.to_owned())
}

fn assert_unproved_pair(source: &str, parent: Spec) -> Result<()> {
    let rep = check_clean(source)?;
    for spec in [parent, CHILD] {
        let row = row_for(&rep, spec)?;
        let a = row.get("analysis").ok_or("analysis")?;
        assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
        assert_eq!(row.get("modelDigests"), Some(&json!({})));
        assert!(ABSENT.iter().all(|k| a.get(*k).is_none()), "{row}");
        assert!(s(a, "/reason").is_some_and(|w| !w.trim().is_empty()));
        for &law in spec.1 {
            let m = goals_for(&rep, law)?;
            assert!(!m.is_empty() && m.iter().all(|g| s(g, "/assessment") == Some("unknown")));
        }
    }
    check_grades(source, TOTAL_LAWS)
}

#[test]
fn coupled_linked_identity_proves_both_rows_and_records_linked_fields() -> Result<()> {
    let rep = check_clean(SOURCE)?;
    let mut models = BTreeMap::new();
    let parent_binding = assert_proved(&rep, PARENT, None, &mut models)?;
    let child_binding = assert_proved(&rep, CHILD, Some(&["strict"]), &mut models)?;
    assert_eq!(parent_binding, child_binding);
    assert_eq!(models.len(), TOTAL_LAWS);
    assert_eq!(models.values().collect::<BTreeSet<_>>().len(), TOTAL_LAWS);
    assert_local_grades(SOURCE, &models)
}

#[test]
fn mutating_child_copied_field_to_opposite_value_denies_coupled_proof() -> Result<()> {
    let flip = ("strict: ctx.source.strict", "strict: !ctx.source.strict");
    assert_unproved_pair(&rewrite(SOURCE, &[flip]), PARENT)
}

#[test]
fn extra_authorized_parent_edit_blocks_coupled_proof_even_for_same_value() -> Result<()> {
    for expr in ["ctx.source.strict", "!ctx.source.strict"] {
        let act = format!(
            "export const touchStrict = Norn.action(batch, {{ id: \"touch_strict\", pins: {{ source: Bucket }}, decide: (ctx) => ({{ write: {{ source: {{ strict: {expr} }} }} }}) }})\nexport const access = "
        );
        let edits = [
            ("export const access = ", act.as_str()),
            ("reserve, release]", "reserve, release, touchStrict]"),
        ];
        assert_unproved_pair(&rewrite(SOURCE, &edits), PARENT_EDITED)?;
    }
    Ok(())
}
