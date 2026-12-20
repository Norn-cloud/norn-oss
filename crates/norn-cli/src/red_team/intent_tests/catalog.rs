use serde_json::{Map, Value, json};

use super::{Result, check, context, fixture_envelopes};

const WEIGHT_GUARD: &str = r#"Norn.refuseIf(ctx.input.alpha + ctx.input.beta + ctx.input.gamma !== E.dec("1.00"), badWeights)"#;
const BOUND_GUARD: &str = "Norn.refuseIf(ctx.input.lower >= ctx.input.upper, badBounds)";
const SHIFT: &str = r#"export const shift = Norn.action(mix, { id: "shift", pins: { blend: Blend }, input: { lower: Blend.properties.lower, upper: Blend.properties.upper }, decide: (ctx) => ({ write: { blend: { lower: ctx.input.lower, upper: ctx.input.upper } } }) })"#;

use super::journal::s;

fn u(v: &Value, p: &str) -> Option<u64> {
    v.pointer(p).and_then(Value::as_u64)
}

fn obj<'a>(v: &'a Value, p: &str) -> Result<&'a Map<String, Value>> {
    v.pointer(p)
        .and_then(Value::as_object)
        .ok_or_else(|| p.into())
}

fn arr<'a>(v: &'a Value, p: &str) -> Result<&'a [Value]> {
    v.pointer(p)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| p.into())
}

fn blend_source(weight_guard: bool, extra: Option<(&str, &str)>) -> String {
    let (extra_refusal, refusals, guards) = if weight_guard {
        (
            "\nexport const badWeights = Norn.refusal(mix, { code: \"bad_weights\", status: \"precondition\" })",
            "badWeights, badBounds",
            format!("{WEIGHT_GUARD}, {BOUND_GUARD}"),
        )
    } else {
        ("", "badBounds", BOUND_GUARD.to_owned())
    };
    let (extra_decl, grants) = extra.map_or_else(
        || (String::new(), "save".to_owned()),
        |(name, body)| (format!("\n{body}"), format!("save, {name}")),
    );
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const mix = Norn.domain({{ namespace: "mix", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "mix.access" }})
const weight = T.decimal({{ scale: 2, lo: "0.00", hi: "1.00" }})
export const Blend = Norn.object(mix, {{
  name: "Blend", implements: ["canon.Catalog"], unique: [["id"], ["code"]],
  properties: {{
    id: T.text({{ maxBytes: 48 }}), code: T.text({{ maxBytes: 64 }}), label: T.text({{ maxBytes: 128 }}), tier: T.enum(["standard", "custom"]),
    alpha: weight, beta: weight, gamma: weight,
    lower: T.decimal({{ scale: 2, lo: "0.00", hi: "99.00" }}), upper: T.decimal({{ scale: 2, lo: "1.00", hi: "100.00" }}),
  }},
  invariants: {{
    weights_sum: (b) => b.alpha + b.beta + b.gamma === E.dec("1.00"),
    band_order: (b) => b.lower < b.upper,
  }},
}}){extra_refusal}
export const badBounds = Norn.refusal(mix, {{ code: "bad_bounds", status: "precondition" }})
export const save = Norn.action(mix, {{
  id: "save", produces: {{ blend: Blend }}, refusal: [{refusals}],
  input: {{ id: Blend.properties.id, code: Blend.properties.code, label: Blend.properties.label, tier: Blend.properties.tier, alpha: Blend.properties.alpha, beta: Blend.properties.beta, gamma: Blend.properties.gamma, lower: Blend.properties.lower, upper: Blend.properties.upper }},
  decide: (ctx) => ({{ refuse: [{guards}], write: {{ blend: {{ id: ctx.input.id, code: ctx.input.code, label: ctx.input.label, tier: ctx.input.tier, alpha: ctx.input.alpha, beta: ctx.input.beta, gamma: ctx.input.gamma, lower: ctx.input.lower, upper: ctx.input.upper }} }} }}),
}}){extra_decl}
export const access = Norn.access(mix, {{ id: "access", roles: ["editor"], grants: {{ editor: [{grants}] }} }})"#,
    )
}

fn blend_row(report: &Value) -> Result<(&Value, Vec<&str>)> {
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = arr(report, "/obligations/intent/objects")?
        .iter()
        .find(|entry| s(entry, "/objectType") == Some("mix.Blend"))
        .ok_or("mix.Blend")?;
    let raw = arr(row, "/laws")?;
    let ids: Vec<&str> = raw.iter().filter_map(Value::as_str).collect();
    assert_eq!((ids.len(), raw.len()), (2, 2));
    assert!(ids.iter().any(|id| id.ends_with(".weights_sum")));
    assert!(ids.iter().any(|id| id.ends_with(".band_order")));
    Ok((row, ids))
}

#[test]
fn editable_catalog_inline_invariants_prove_with_checked_proof() -> Result<()> {
    let report = check(&blend_source(true, None), true)?;
    let (row, laws) = blend_row(&report)?;
    let [l1, l2] = laws.as_slice() else {
        return Err("two laws".into());
    };
    assert_eq!(s(row, "/status"), Some("checked-proof"));
    assert_eq!(row.get("writers"), Some(&json!(["mix.save"])));
    let digests = obj(row, "/modelDigests")?;
    let d1 = digests.get(*l1).and_then(Value::as_str).ok_or("d1")?;
    let d2 = digests.get(*l2).and_then(Value::as_str).ok_or("d2")?;
    assert!(
        digests.len() == 2 && d1.starts_with("sha256:") && d2.starts_with("sha256:") && d1 != d2
    );
    assert_eq!(s(row, "/analysis/method"), Some("affine-induction"));
    assert_eq!(u(row, "/analysis/witnessedWriters"), Some(1));
    assert_eq!(
        row.pointer("/analysis/checkedFields"),
        Some(&json!(["alpha", "beta", "gamma", "lower", "upper"]))
    );
    assert!(
        arr(row, "/analysis/checkedFields")?
            .iter()
            .all(|v| !matches!(v.as_str(), Some("id" | "code" | "label" | "tier")))
    );
    let certs = obj(row, "/analysis/writerCertificates")?;
    let save = obj(row, "/analysis/writerCertificates/mix.save")?;
    assert_eq!((certs.len(), save.len()), (1, 2));
    for law in laws {
        let cert = save.get(law).ok_or("law cert")?;
        assert!(s(cert, "/certificate").is_some_and(|v| v.starts_with("sha256:")));
        assert!(u(cert, "/branches").is_some_and(|n| n > 0));
    }
    Ok(())
}

#[test]
fn a_different_key_contract_cannot_reuse_the_row_proof() -> Result<()> {
    let compiled = fixture_envelopes("mix.ts", &blend_source(true, None))?;
    let source =
        crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&compiled, &context())?;
    for case in [
        "missing",
        "unknown",
        "repeated_member",
        "series",
        "rule",
        "duplicate",
    ] {
        let mut defs: Vec<Value> = serde_json::from_str(&source)?;
        let record = defs
            .iter_mut()
            .find(|r| s(r, "/payload/objectType/name") == Some("mix.Blend"))
            .ok_or("record")?
            .get_mut("payload")
            .ok_or("payload")?;
        let key = "/objectType/identity/0";
        let prop = "/extensions/norn.v2~11.0.0/object/unique/0";
        match case {
            "missing" => {
                *record
                    .pointer_mut("/objectType/identity")
                    .ok_or("identity")? = json!([]);
            }
            "unknown" | "duplicate" => {
                let v = if case == "duplicate" {
                    "code"
                } else {
                    "absent"
                };
                *record.pointer_mut(prop).ok_or("key")? = json!([v]);
                *record.pointer_mut(key).ok_or("index")? =
                    json!({"name":"unique_0","properties":[v]});
            }
            "repeated_member" => *record.pointer_mut(prop).ok_or("key")? = json!(["id", "id"]),
            _ => {
                let entry = record
                    .pointer_mut(key)
                    .and_then(Value::as_object_mut)
                    .ok_or("index")?;
                let name = if case == "rule" {
                    "rule"
                } else {
                    "namingSeries"
                };
                entry.insert(name.to_owned(), json!({}));
            }
        }
        let summary = super::super::obligation_summary(&serde_json::to_string(&defs)?, &context());
        let row = super::journal::find(&summary, "/intent/objects", "/objectType", "mix.Blend")?;
        assert_eq!(s(row, "/status"), Some("unknown"), "{case}");
        assert_eq!(row.get("modelDigests"), Some(&json!({})), "{case}");
    }
    Ok(())
}

#[test]
fn unguarded_catalog_writers_keep_structural_admission_without_local_credit() -> Result<()> {
    for (weight_guard, extra) in [(false, None), (true, Some(("shift", SHIFT)))] {
        let report = check(&blend_source(weight_guard, extra), true)?;
        let (row, laws) = blend_row(&report)?;
        assert_eq!(s(row, "/status"), Some("unknown"));
        assert_eq!(row.get("modelDigests"), Some(&json!({})));
        assert!(row.pointer("/analysis/writerCertificates").is_none());
        assert!(row.pointer("/analysis/witnessedWriters").is_none());
        assert!(s(row, "/analysis/reason").is_some());
        let goals: Vec<_> = arr(&report, "/obligations/goals")?
            .iter()
            .filter(|g| s(g, "/subject").is_some_and(|id| laws.contains(&id)))
            .collect();
        assert!(!goals.is_empty() && goals.iter().all(|g| s(g, "/assessment") == Some("unknown")));
    }
    Ok(())
}
