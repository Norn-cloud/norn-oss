use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::super::journal::{find, s};
use super::super::preservation::{check_entry, check_grades};
use super::{Result, check, components::assert_local_grades};

const FIELDS: [&str; 9] = [
    "slot_a", "slot_b", "slot_c", "slot_d", "slot_e", "slot_f", "slot_g", "slot_h", "slot_i",
];

const LAWS: [&str; 9] = [
    "tally.sheet.slot_a_non_negative",
    "tally.sheet.slot_b_non_negative",
    "tally.sheet.slot_c_non_negative",
    "tally.sheet.slot_d_non_negative",
    "tally.sheet.slot_e_non_negative",
    "tally.sheet.slot_f_non_negative",
    "tally.sheet.slot_g_non_negative",
    "tally.sheet.slot_h_non_negative",
    "tally.sheet.slot_i_non_negative",
];

const EDITS: [(&str, &str); 13] = [
    ("edit_01", "slot_a"),
    ("edit_02", "slot_b"),
    ("edit_03", "slot_c"),
    ("edit_04", "slot_d"),
    ("edit_05", "slot_e"),
    ("edit_06", "slot_f"),
    ("edit_07", "slot_g"),
    ("edit_08", "slot_h"),
    ("edit_09", "slot_i"),
    ("edit_10", "slot_a"),
    ("edit_11", "slot_b"),
    ("edit_12", "slot_c"),
    ("edit_13", "slot_d"),
];

const LAST_EDIT_LAW: &str = "tally.sheet.slot_d_non_negative";

const WRITERS: [&str; 14] = [
    "tally.create",
    "tally.edit_01",
    "tally.edit_02",
    "tally.edit_03",
    "tally.edit_04",
    "tally.edit_05",
    "tally.edit_06",
    "tally.edit_07",
    "tally.edit_08",
    "tally.edit_09",
    "tally.edit_10",
    "tally.edit_11",
    "tally.edit_12",
    "tally.edit_13",
];

fn sheet_source(guard_last: bool) -> String {
    let props = FIELDS
        .iter()
        .map(|field| format!("    {field}: T.int({{ lo: -10, hi: 100 }}),"))
        .collect::<Vec<_>>()
        .join("\n");
    let invariants = FIELDS
        .iter()
        .map(|field| format!("    {field}_non_negative: (r) => r.{field} >= 0,"))
        .collect::<Vec<_>>()
        .join("\n");
    let create_inputs = FIELDS
        .iter()
        .map(|field| format!("{field}: Sheet.properties.{field}"))
        .collect::<Vec<_>>()
        .join(", ");
    let create_guards = FIELDS
        .iter()
        .map(|field| format!("Norn.refuseIf(ctx.input.{field} < 0, negative)"))
        .collect::<Vec<_>>()
        .join(", ");
    let create_writes = FIELDS
        .iter()
        .map(|field| format!("{field}: ctx.input.{field}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut actions = Vec::with_capacity(EDITS.len());
    let mut grants = vec!["create"];
    for (idx, &(id, field)) in EDITS.iter().enumerate() {
        grants.push(id);
        let guarded = guard_last || idx.checked_add(1) != Some(EDITS.len());
        let (refusal, refuse) = if guarded {
            (
                " refusal: [negative],",
                " refuse: [Norn.refuseIf(ctx.input.value < 0, negative)],",
            )
        } else {
            ("", "")
        };
        actions.push(format!(
            r#"export const {id} = Norn.action(tally, {{
  id: "{id}", pins: {{ sheet: Sheet }},{refusal}
  input: {{ value: Sheet.properties.{field} }},
  decide: (ctx) => ({{{refuse} write: {{ sheet: {{ {field}: ctx.input.value }} }} }}),
}})"#
        ));
    }
    let edits_src = actions.join("\n");
    let grants_src = grants.join(", ");
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const tally = Norn.domain({{ namespace: "tally", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "tally.access" }})
export const Sheet = Norn.object(tally, {{
  name: "Sheet", implements: ["core.Process"],
  properties: {{
{props}
  }},
  invariants: {{
{invariants}
  }},
}})
export const negative = Norn.refusal(tally, {{ code: "negative", status: "precondition" }})
export const create = Norn.action(tally, {{
  id: "create", produces: {{ sheet: Sheet }}, refusal: [negative],
  input: {{ {create_inputs} }},
  decide: (ctx) => ({{
    refuse: [{create_guards}],
    write: {{ sheet: {{ {create_writes} }} }},
  }}),
}})
{edits_src}
export const access = Norn.access(tally, {{ id: "access", roles: ["editor"], grants: {{ editor: [{grants_src}] }} }})"#
    )
}

fn check_summary(report: &Value, assessments: &Value) -> Result<()> {
    let summary = report.get("obligations").ok_or("missing summary")?;
    assert_eq!(summary.get("truncated"), Some(&json!(true)));
    assert_eq!(summary.get("totalGoals"), Some(&json!(135)));
    assert_eq!(
        summary.get("byKind"),
        Some(&json!({
            "non_vacuity": 9, "initialization": 9, "preservation": 117,
        }))
    );
    assert_eq!(summary.get("byAssessment"), Some(assessments));
    let goals = summary
        .get("goals")
        .and_then(Value::as_array)
        .ok_or("missing goals")?;
    assert_eq!(goals.len(), 64);
    assert!(goals.iter().all(|goal| {
        s(goal, "/subject").is_some_and(|law| LAWS.contains(&law))
            && s(goal, "/assessment").is_some_and(|status| assessments.get(status).is_some())
    }));
    Ok(())
}

fn assert_proved(source: &str) -> Result<()> {
    let report = check(source, true)?;
    check_summary(&report, &json!({"checked-proof":126, "witnessed":9}))?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_eq!(
        report.pointer("/obligations/intent/issues"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "tally.Sheet",
    )?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)));
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing model digests")?;
    assert_eq!(digests.len(), LAWS.len());
    let mut models = BTreeMap::new();
    let mut distinct_models = BTreeSet::new();
    for law in LAWS {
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
    assert_eq!(analysis.get("checkedFields"), Some(&json!(FIELDS)));
    assert_eq!(analysis.get("omittedRefusals"), Some(&json!({})));
    assert!(analysis.get("storageCertificates").is_none());
    let certs = analysis
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writer certificates")?;
    assert!(certs.keys().map(String::as_str).eq(WRITERS));
    let mut seen = BTreeSet::new();
    for writer in WRITERS {
        let by_law = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or("missing writer certificates map")?;
        assert!(by_law.keys().map(String::as_str).eq(LAWS));
        for law in LAWS {
            let cert = by_law.get(law).ok_or("missing law certificate")?;
            let id = s(cert, "/certificate").ok_or("missing certificate digest")?;
            assert!(id.starts_with("sha256:"));
            assert!(
                cert.get("branches")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0)
            );
            assert!(seen.insert(id), "duplicate certificate for {writer}/{law}");
        }
    }
    assert_eq!(Some(seen.len()), WRITERS.len().checked_mul(LAWS.len()));
    assert_local_grades(source, &models)
}

fn assert_unknown(source: &str) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_eq!(
        report.pointer("/obligations/intent/issues"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "tally.Sheet",
    )?;
    assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    assert!(row.pointer("/analysis/writerCertificates").is_none());
    assert!(row.pointer("/analysis/witnessedWriters").is_none());
    assert!(s(row, "/analysis/reason").is_some_and(|why| !why.is_empty()));
    let map = row
        .pointer("/preservation")
        .and_then(Value::as_object)
        .ok_or("missing preservation")?;
    assert_eq!(map.len(), LAWS.len());
    check_summary(&report, &json!({"unknown":135}))?;
    for law in LAWS {
        let preserved = law != LAST_EDIT_LAW;
        let entry = map.get(law).ok_or("missing preservation entry")?;
        assert_eq!(
            check_entry(entry, &WRITERS, preserved)?.is_some(),
            preserved,
            "{law}: {entry}"
        );
    }
    check_grades(source, LAWS.len())
}

#[test]
fn many_guarded_writers_prove_beyond_flat_budget_within_existing_limits() -> Result<()> {
    let source = sheet_source(true);
    assert_proved(&source)
}

#[test]
fn removing_last_writer_guard_revokes_whole_model_credit() -> Result<()> {
    let source = sheet_source(false);
    assert_unknown(&source)
}
