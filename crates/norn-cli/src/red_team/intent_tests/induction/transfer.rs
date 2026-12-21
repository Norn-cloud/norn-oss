use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::super::journal::{find, s};
use super::super::preservation::{check_entry, check_grades};
use super::{Result, check, components::assert_local_grades};

const FEE_LAW: &str = "quota.fee_bounded";
const FREE_LAW: &str = "quota.free_bounded";
const SCHEDULED_LAW: &str = "quota.scheduled_bounded";
const USED_LAW: &str = "quota.used_bounded";
const ALL_LAWS: [&str; 4] = [FEE_LAW, FREE_LAW, SCHEDULED_LAW, USED_LAW];
const WRITERS: [&str; 4] = [
    "quota.open",
    "quota.promote",
    "quota.release",
    "quota.schedule",
];

struct BoundSpec {
    has_limit: bool,
    law_bound: &'static str,
    open_bound: &'static str,
    row_bound: &'static str,
}

const SHARED_LIMIT: BoundSpec = BoundSpec {
    has_limit: true,
    law_bound: "r.limit",
    open_bound: "ctx.input.limit",
    row_bound: "ctx.pool.limit",
};

const CONSTANT_CAP: BoundSpec = BoundSpec {
    has_limit: false,
    law_bound: "500",
    open_bound: "500",
    row_bound: "500",
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PoolCase {
    Complete,
    NoScheduledLaw,
    NoUsedLaw,
    NoOpenGuard,
    NoScheduleGuard,
    ReleaseReserve,
    PromoteReserve,
    ShiftedRelease,
}

fn refuse_block(conds: &[String]) -> (&'static str, String) {
    if conds.is_empty() {
        return ("", String::new());
    }
    let list = conds
        .iter()
        .map(|cond| format!("Norn.refuseIf({cond}, overLimit)"))
        .collect::<Vec<_>>()
        .join(", ");
    (" refusal: [overLimit],", format!(" refuse: [{list}],"))
}

fn pool_source(spec: &BoundSpec, cfg: PoolCase) -> String {
    let mut extra_props = String::new();
    let mut open_extra_in = String::new();
    let mut open_extra_wr = String::new();
    if spec.has_limit {
        extra_props.push_str("\n    limit: T.int({ lo: 0, hi: 1000 }),");
        open_extra_in.push_str(", limit: Pool.properties.limit");
        open_extra_wr.push_str(", limit: ctx.input.limit");
    }
    if matches!(cfg, PoolCase::ReleaseReserve | PoolCase::PromoteReserve) {
        extra_props.push_str("\n    reserve: T.int({ lo: 0, hi: 1000 }),");
        open_extra_in.push_str(", reserve: Pool.properties.reserve");
        open_extra_wr.push_str(", reserve: ctx.input.reserve");
    }
    let used_law = if cfg == PoolCase::NoUsedLaw {
        String::new()
    } else {
        format!(
            "\nexport const usedBounded = Norn.law(quota, {{\n  id: \"used_bounded\", on: Pool,\n  invariant: (r) => r.used <= {},\n}})",
            spec.law_bound
        )
    };
    let scheduled_law = if cfg == PoolCase::NoScheduledLaw {
        String::new()
    } else {
        format!(
            "\nexport const scheduledBounded = Norn.law(quota, {{\n  id: \"scheduled_bounded\", on: Pool,\n  invariant: (r) => r.scheduled <= {},\n}})",
            spec.law_bound
        )
    };
    let mut open_guards = vec![
        format!("ctx.input.free > {}", spec.open_bound),
        format!("ctx.input.used > {}", spec.open_bound),
    ];
    if cfg != PoolCase::NoOpenGuard {
        open_guards.push(format!("ctx.input.scheduled > {}", spec.open_bound));
    }
    open_guards.push(r#"ctx.input.fee > E.dec("50.00")"#.to_owned());
    let (or, of) = refuse_block(&open_guards);
    let schedule_guards = if cfg == PoolCase::NoScheduleGuard {
        Vec::new()
    } else {
        vec![format!("ctx.input.scheduled > {}", spec.row_bound)]
    };
    let (sr, sf) = refuse_block(&schedule_guards);
    let (release_input, release_value) = match cfg {
        PoolCase::ReleaseReserve => ("", "ctx.pool.reserve"),
        PoolCase::ShiftedRelease => (
            "input: { step: T.int({ lo: 1, hi: 5 }) },",
            "E.add(ctx.pool.used, ctx.input.step)",
        ),
        _ => ("", "ctx.pool.used"),
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const quota = Norn.domain({{ namespace: "quota", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "quota.access" }})
export const Pool = Norn.object(quota, {{
  name: "Pool", implements: ["core.Process"],
  properties: {{
    free: T.int({{ lo: 0, hi: 1000 }}),
    used: T.int({{ lo: 0, hi: 1000 }}),
    scheduled: T.int({{ lo: 0, hi: 1000 }}),
    fee: T.decimal({{ scale: 2, lo: "0.00", hi: "100.00" }}),{extra_props}
  }},
}})
export const feeBounded = Norn.law(quota, {{
  id: "fee_bounded", on: Pool,
  invariant: (r) => r.fee <= E.dec("50.00"),
}})
export const freeBounded = Norn.law(quota, {{
  id: "free_bounded", on: Pool,
  invariant: (r) => r.free <= {law_bound},
}}){used_law}{scheduled_law}
export const overLimit = Norn.refusal(quota, {{ code: "over_limit", status: "precondition" }})
export const open = Norn.action(quota, {{
  id: "open", produces: {{ pool: Pool }},{or}
  input: {{ free: Pool.properties.free, used: Pool.properties.used, scheduled: Pool.properties.scheduled, fee: Pool.properties.fee{open_extra_in} }},
  decide: (ctx) => ({{{of} write: {{ pool: {{ free: ctx.input.free, used: ctx.input.used, scheduled: ctx.input.scheduled, fee: ctx.input.fee{open_extra_wr} }} }} }}),
}})
export const schedule = Norn.action(quota, {{
  id: "schedule", pins: {{ pool: Pool }},{sr}
  input: {{ scheduled: Pool.properties.scheduled }},
  decide: (ctx) => ({{{sf} write: {{ pool: {{ scheduled: ctx.input.scheduled }} }} }}),
}})
export const promote = Norn.action(quota, {{
  id: "promote", pins: {{ pool: Pool }},
  decide: (ctx) => ({{ write: {{ pool: {{ used: {promote_rhs} }} }} }}),
}})
export const release = Norn.action(quota, {{
  id: "release", pins: {{ pool: Pool }}, {release_input}
  decide: (ctx) => ({{ write: {{ pool: {{ free: {release_value} }} }} }}),
}})
export const access = Norn.access(quota, {{ id: "access", roles: ["editor"], grants: {{ editor: [open, schedule, promote, release] }} }})"#,
        law_bound = spec.law_bound,
        promote_rhs = if cfg == PoolCase::PromoteReserve {
            "ctx.pool.reserve"
        } else {
            "ctx.pool.scheduled"
        },
    )
}

fn cert_id<'a>(certs: &'a Map<String, Value>, writer: &str, law: &str) -> Result<&'a str> {
    certs
        .get(writer)
        .and_then(|by_law| by_law.get(law))
        .and_then(|cert| s(cert, "/certificate"))
        .ok_or_else(|| format!("missing certificate for {writer}/{law}").into())
}

fn assert_proved(source: &str) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "quota.Pool",
    )?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(ALL_LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)));
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing model digests")?;
    assert_eq!(digests.len(), ALL_LAWS.len());
    let mut models = BTreeMap::new();
    let mut distinct_models = BTreeSet::new();
    for law in ALL_LAWS {
        let digest = digests
            .get(law)
            .and_then(Value::as_str)
            .ok_or("missing law model digest")?;
        assert!(digest.starts_with("sha256:"));
        assert!(distinct_models.insert(digest));
        models.insert(law, digest.to_owned());
    }
    let analysis = row.get("analysis").ok_or("missing analysis")?;
    assert_eq!(s(analysis, "/method"), Some("affine-induction"));
    assert_eq!(
        analysis.get("witnessedWriters").and_then(Value::as_u64),
        Some(u64::try_from(WRITERS.len())?)
    );
    let certs = analysis
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writer certificates")?;
    assert!(certs.keys().map(String::as_str).eq(WRITERS));
    for writer in WRITERS {
        let by_law = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or("missing writer certificates map")?;
        assert!(by_law.keys().map(String::as_str).eq(ALL_LAWS));
        let mut per_writer = BTreeSet::new();
        for law in ALL_LAWS {
            let cert = by_law.get(law).ok_or("missing law certificate")?;
            let id = s(cert, "/certificate").ok_or("missing certificate digest")?;
            assert!(id.starts_with("sha256:"));
            assert!(
                cert.get("branches")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0)
            );
            assert!(per_writer.insert(id));
        }
    }
    assert_ne!(
        cert_id(certs, "quota.release", FREE_LAW)?,
        cert_id(certs, "quota.promote", FREE_LAW)?
    );
    assert_ne!(
        cert_id(certs, "quota.promote", USED_LAW)?,
        cert_id(certs, "quota.release", USED_LAW)?
    );
    assert_ne!(
        cert_id(certs, "quota.schedule", SCHEDULED_LAW)?,
        cert_id(certs, "quota.promote", SCHEDULED_LAW)?
    );
    assert_ne!(
        cert_id(certs, "quota.open", FEE_LAW)?,
        cert_id(certs, "quota.release", FEE_LAW)?
    );
    assert_local_grades(source, &models)
}

fn assert_unknown(source: &str, laws: &[&str], preserved: &[&str]) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "quota.Pool",
    )?;
    assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(laws)));
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    let map = row
        .pointer("/preservation")
        .and_then(Value::as_object)
        .ok_or("missing preservation")?;
    assert_eq!(map.len(), laws.len());
    let goals = report
        .pointer("/obligations/goals")
        .and_then(Value::as_array)
        .ok_or("missing goals")?;
    for &law in laws {
        let expected = preserved.contains(&law);
        let entry = map.get(law).ok_or("missing preservation entry")?;
        assert_eq!(
            check_entry(entry, &WRITERS, expected)?.is_some(),
            expected,
            "{law}: {entry}"
        );
        let matched: Vec<_> = goals
            .iter()
            .filter(|goal| s(goal, "/subject") == Some(law))
            .collect();
        assert!(
            !matched.is_empty()
                && matched
                    .iter()
                    .all(|goal| s(goal, "/assessment") == Some("unknown"))
        );
    }
    check_grades(source, laws.len())
}

#[test]
fn transitive_copy_writers_certify_with_prior_row_laws_and_disconnected_decimal_rule() -> Result<()>
{
    for spec in [&SHARED_LIMIT, &CONSTANT_CAP] {
        let source = pool_source(spec, PoolCase::Complete);
        assert_proved(&source)?;
    }
    Ok(())
}

#[test]
fn dropping_required_prior_row_law_denies_transitive_copy_credit() -> Result<()> {
    for spec in [&SHARED_LIMIT, &CONSTANT_CAP] {
        let no_scheduled = pool_source(spec, PoolCase::NoScheduledLaw);
        assert_unknown(&no_scheduled, &[FEE_LAW, FREE_LAW, USED_LAW], &[FEE_LAW])?;

        let no_used = pool_source(spec, PoolCase::NoUsedLaw);
        assert_unknown(
            &no_used,
            &[FEE_LAW, FREE_LAW, SCHEDULED_LAW],
            &[FEE_LAW, SCHEDULED_LAW],
        )?;
    }
    Ok(())
}

#[test]
fn counterexample_on_scheduled_denies_full_credit_across_copy_chain() -> Result<()> {
    for spec in [&SHARED_LIMIT, &CONSTANT_CAP] {
        let unguarded_open = pool_source(spec, PoolCase::NoOpenGuard);
        assert_unknown(&unguarded_open, &ALL_LAWS, &[FEE_LAW])?;

        let unguarded_schedule = pool_source(spec, PoolCase::NoScheduleGuard);
        assert_unknown(&unguarded_schedule, &ALL_LAWS, &[FEE_LAW])?;
    }
    Ok(())
}

#[test]
fn unsafe_copy_variants_deny_full_credit() -> Result<()> {
    for spec in [&SHARED_LIMIT, &CONSTANT_CAP] {
        let release_reserve = pool_source(spec, PoolCase::ReleaseReserve);
        assert_unknown(&release_reserve, &ALL_LAWS, &[FEE_LAW, SCHEDULED_LAW])?;

        let promote_reserve = pool_source(spec, PoolCase::PromoteReserve);
        assert_unknown(&promote_reserve, &ALL_LAWS, &[FEE_LAW, SCHEDULED_LAW])?;

        let shifted_release = pool_source(spec, PoolCase::ShiftedRelease);
        assert_unknown(&shifted_release, &ALL_LAWS, &[FEE_LAW, SCHEDULED_LAW])?;
    }
    Ok(())
}
