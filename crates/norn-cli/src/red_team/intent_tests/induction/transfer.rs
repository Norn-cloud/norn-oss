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

#[derive(Clone, Copy)]
enum ReleaseKind {
    Used,
    Reserve,
    Shifted,
}

#[derive(Clone, Copy)]
struct PoolConfig {
    open_guard_scheduled: bool,
    schedule_guard: bool,
    include_used_law: bool,
    include_scheduled_law: bool,
    with_reserve: bool,
    promote_rhs: &'static str,
    release: ReleaseKind,
}

impl PoolConfig {
    const fn valid() -> Self {
        Self {
            open_guard_scheduled: true,
            schedule_guard: true,
            include_used_law: true,
            include_scheduled_law: true,
            with_reserve: false,
            promote_rhs: "ctx.pool.scheduled",
            release: ReleaseKind::Used,
        }
    }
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

fn pool_source(spec: &BoundSpec, cfg: PoolConfig) -> String {
    let mut extra_props = String::new();
    let mut open_extra_in = String::new();
    let mut open_extra_wr = String::new();
    if spec.has_limit {
        extra_props.push_str("\n    limit: T.int({ lo: 0, hi: 1000 }),");
        open_extra_in.push_str(", limit: Pool.properties.limit");
        open_extra_wr.push_str(", limit: ctx.input.limit");
    }
    if cfg.with_reserve {
        extra_props.push_str("\n    reserve: T.int({ lo: 0, hi: 1000 }),");
        open_extra_in.push_str(", reserve: Pool.properties.reserve");
        open_extra_wr.push_str(", reserve: ctx.input.reserve");
    }
    let used_law = if cfg.include_used_law {
        format!(
            "\nexport const usedBounded = Norn.law(quota, {{\n  id: \"used_bounded\", on: Pool,\n  invariant: (r) => r.used <= {},\n}})",
            spec.law_bound
        )
    } else {
        String::new()
    };
    let scheduled_law = if cfg.include_scheduled_law {
        format!(
            "\nexport const scheduledBounded = Norn.law(quota, {{\n  id: \"scheduled_bounded\", on: Pool,\n  invariant: (r) => r.scheduled <= {},\n}})",
            spec.law_bound
        )
    } else {
        String::new()
    };
    let mut open_guards = vec![
        format!("ctx.input.free > {}", spec.open_bound),
        format!("ctx.input.used > {}", spec.open_bound),
    ];
    if cfg.open_guard_scheduled {
        open_guards.push(format!("ctx.input.scheduled > {}", spec.open_bound));
    }
    open_guards.push(r#"ctx.input.fee > E.dec("50.00")"#.to_owned());
    let (or, of) = refuse_block(&open_guards);
    let schedule_guards = if cfg.schedule_guard {
        vec![format!("ctx.input.scheduled > {}", spec.row_bound)]
    } else {
        Vec::new()
    };
    let (sr, sf) = refuse_block(&schedule_guards);
    let release_decl = match cfg.release {
        ReleaseKind::Used => r#"export const release = Norn.action(quota, {
  id: "release", pins: { pool: Pool },
  decide: (ctx) => ({ write: { pool: { free: ctx.pool.used } } }),
})"#
        .to_owned(),
        ReleaseKind::Reserve => r#"export const release = Norn.action(quota, {
  id: "release", pins: { pool: Pool },
  decide: (ctx) => ({ write: { pool: { free: ctx.pool.reserve } } }),
})"#
        .to_owned(),
        ReleaseKind::Shifted => r#"export const release = Norn.action(quota, {
  id: "release", pins: { pool: Pool },
  input: { step: T.int({ lo: 1, hi: 5 }) },
  decide: (ctx) => ({ write: { pool: { free: E.add(ctx.pool.used, ctx.input.step) } } }),
})"#
        .to_owned(),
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
{release_decl}
export const access = Norn.access(quota, {{ id: "access", roles: ["editor"], grants: {{ editor: [open, schedule, promote, release] }} }})"#,
        law_bound = spec.law_bound,
        promote_rhs = cfg.promote_rhs,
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
        let source = pool_source(spec, PoolConfig::valid());
        assert_proved(&source)?;
    }
    Ok(())
}

#[test]
fn dropping_required_prior_row_law_denies_transitive_copy_credit() -> Result<()> {
    for spec in [&SHARED_LIMIT, &CONSTANT_CAP] {
        let no_scheduled = pool_source(
            spec,
            PoolConfig {
                include_scheduled_law: false,
                ..PoolConfig::valid()
            },
        );
        assert_unknown(&no_scheduled, &[FEE_LAW, FREE_LAW, USED_LAW], &[FEE_LAW])?;

        let no_used = pool_source(
            spec,
            PoolConfig {
                include_used_law: false,
                ..PoolConfig::valid()
            },
        );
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
        let unguarded_open = pool_source(
            spec,
            PoolConfig {
                open_guard_scheduled: false,
                ..PoolConfig::valid()
            },
        );
        assert_unknown(&unguarded_open, &ALL_LAWS, &[FEE_LAW])?;

        let unguarded_schedule = pool_source(
            spec,
            PoolConfig {
                schedule_guard: false,
                ..PoolConfig::valid()
            },
        );
        assert_unknown(&unguarded_schedule, &ALL_LAWS, &[FEE_LAW])?;
    }
    Ok(())
}

#[test]
fn unsafe_copy_variants_deny_full_credit() -> Result<()> {
    for spec in [&SHARED_LIMIT, &CONSTANT_CAP] {
        let release_reserve = pool_source(
            spec,
            PoolConfig {
                with_reserve: true,
                release: ReleaseKind::Reserve,
                ..PoolConfig::valid()
            },
        );
        assert_unknown(&release_reserve, &ALL_LAWS, &[FEE_LAW, SCHEDULED_LAW])?;

        let promote_reserve = pool_source(
            spec,
            PoolConfig {
                with_reserve: true,
                promote_rhs: "ctx.pool.reserve",
                ..PoolConfig::valid()
            },
        );
        assert_unknown(&promote_reserve, &ALL_LAWS, &[FEE_LAW, SCHEDULED_LAW])?;

        let shifted_release = pool_source(
            spec,
            PoolConfig {
                release: ReleaseKind::Shifted,
                ..PoolConfig::valid()
            },
        );
        assert_unknown(&shifted_release, &ALL_LAWS, &[FEE_LAW, SCHEDULED_LAW])?;
    }
    Ok(())
}
