use std::error::Error;

use serde_json::{Value, json};

use super::classification::{object_row, str_at, u64_at};
use super::customization::{
    assert_not_full_grade, check_report, object_preservation, replace_once,
};
use super::text_guards::{assert_proved, assert_unproved};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const PROFILE: &str = "roster.Profile";
const RULE: &str = "roster.profile.display_name_non_blank";
const EDIT_WRITER: &str = "roster.reassess_profile";
const WRITERS: [&str; 3] = ["roster.create_profile", EDIT_WRITER, "roster.set_status"];
const BASE_FIELD: &str = "baseline_amount";
const ADJ_FIELD: &str = "adjusted_amount";
const TIER_FIELD: &str = "change_tier";
const BASE_INPUT: &str = "baseline_draft";
const ADJ_INPUT: &str = "adjusted_draft";
const MARKING: &str = "roster.private_classification";
const TIER_UNCHANGED: &str = "unchanged";
const TIER_INCREASED: &str = "increased";
const TIER_DECREASED: &str = "decreased";
const AMOUNT_TY: &str = r#"T.decimal({ scale: 2, lo: "0.00", hi: "100.00" })"#;
const NAME_GUARD: &str = "E.len(E.trim(ctx.input.display_name)) === 0";
const WEAK_NAME_GUARD: &str = "E.len(ctx.input.display_name) === 0";
const AMOUNT_GUARD: &str = r#"ctx.input.baseline_draft + ctx.input.adjusted_draft < E.dec("0.00")"#;
const DENY_ALL_AMOUNTS: &str =
    r#"ctx.input.baseline_draft + ctx.input.adjusted_draft < E.dec("200.01")"#;
const UNIQUE_AMOUNT_PAIR: &str =
    r#"ctx.input.baseline_draft !== E.dec("0.01") || ctx.input.adjusted_draft !== E.dec("0.00")"#;
const HIDDEN: [&str; 13] = [
    BASE_FIELD,
    ADJ_FIELD,
    TIER_FIELD,
    BASE_INPUT,
    ADJ_INPUT,
    MARKING,
    TIER_UNCHANGED,
    TIER_INCREASED,
    TIER_DECREASED,
    "fuelWitness",
    "0.01",
    "0.00",
    "1.10",
];

pub(super) fn source() -> String {
    format!(
        r#"import {{ E, Norn, T, marking }} from "@norn/authoring/v2"
export const roster = Norn.domain({{ namespace: "roster", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "roster.editor" }})
export const Profile = Norn.object(roster, {{ name: "Profile", extends: "canon.Party", properties: {{ kind: T.enum(["person", "organization", "system"]), display_name: T.named("core.display_name", T.text({{ maxBytes: 128 }})), status: T.enum(["active", "archived"]), {BASE_FIELD}: marking("{MARKING}", {AMOUNT_TY}), {ADJ_FIELD}: marking("{MARKING}", {AMOUNT_TY}), {TIER_FIELD}: marking("{MARKING}", T.enum(["{TIER_UNCHANGED}", "{TIER_INCREASED}", "{TIER_DECREASED}"])) }}, invariants: {{ display_name_non_blank: (p) => E.len(E.trim(p.display_name)) > 0 }} }})
export const BlankName = Norn.refusal(roster, {{ code: "blank_name", status: "precondition" }})
export const InvalidAmount = Norn.refusal(roster, {{ code: "invalid_amount", status: "precondition" }})
export const InactiveProfile = Norn.refusal(roster, {{ code: "inactive_profile", status: "precondition" }})
export const createProfile = Norn.action(roster, {{ id: "create_profile", produces: {{ profile: Profile }}, refusal: [BlankName], input: {{ kind: Profile.properties.kind, display_name: Profile.properties.display_name, status: Profile.properties.status, {BASE_INPUT}: {AMOUNT_TY}, {ADJ_INPUT}: {AMOUNT_TY} }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({NAME_GUARD}, BlankName)], write: {{ profile: {{ kind: ctx.input.kind, display_name: ctx.input.display_name, status: ctx.input.status, {BASE_FIELD}: ctx.input.{BASE_INPUT}, {ADJ_FIELD}: ctx.input.{ADJ_INPUT}, {TIER_FIELD}: "{TIER_UNCHANGED}" }} }} }}) }})
export const setStatus = Norn.action(roster, {{ id: "set_status", pins: {{ profile: Profile }}, input: {{ status: Profile.properties.status }}, decide: (ctx) => ({{ write: {{ profile: {{ status: ctx.input.status }} }} }}) }})
export const reassessProfile = Norn.action(roster, {{ id: "reassess_profile", pins: {{ profile: Profile }}, refusal: [InvalidAmount, InactiveProfile], input: {{ {BASE_INPUT}: {AMOUNT_TY}, {ADJ_INPUT}: {AMOUNT_TY} }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({AMOUNT_GUARD}, InvalidAmount), Norn.refuseIf(ctx.profile.status !== "active", InactiveProfile)], write: {{ profile: {{ {BASE_FIELD}: ctx.input.{BASE_INPUT}, {ADJ_FIELD}: ctx.input.{ADJ_INPUT}, {TIER_FIELD}: ctx.profile.{ADJ_FIELD} < ctx.profile.{BASE_FIELD} ? "{TIER_DECREASED}" : ctx.input.{ADJ_INPUT} > E.round(ctx.input.{BASE_INPUT} * E.dec("1.10"), 2, "half_even") ? "{TIER_INCREASED}" : "{TIER_UNCHANGED}" }} }} }}) }})
export const editor = Norn.access(roster, {{ id: "editor", roles: ["editor"], grants: {{ editor: [createProfile, setStatus, reassessProfile] }} }})"#
    )
}

fn assert_clean_source(src: &str) {
    assert!(!src.contains("reveal"));
    assert!(!src.contains("readSetting"));
    for field in [BASE_FIELD, ADJ_FIELD, TIER_FIELD] {
        assert!(!src.contains(&format!("Profile.properties.{field}")));
    }
}

fn assert_no_disclosures(row: &Value, analysis: &Value, forbid_sample_word: bool) {
    for key in ["fuelWitness", "samples", "witness"] {
        assert!(analysis.get(key).is_none(), "{key} in {analysis}");
    }
    let rendered = row.to_string();
    for hidden in HIDDEN {
        assert!(
            !rendered.contains(hidden),
            "{hidden} leaked into {rendered}"
        );
    }
    if forbid_sample_word {
        assert!(
            !rendered.to_ascii_lowercase().contains("sample"),
            "sample leaked into {rendered}"
        );
    }
}

fn assert_private_proved(src: &str) -> Result<String> {
    assert_clean_source(src);
    let report = check_report(src)?;
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    assert_proved(&report, PROFILE, RULE, &WRITERS)?;
    let row = object_row(&report, PROFILE)?;
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert_eq!(
        u64_at(analysis, "/isolatedFieldCount"),
        Some(3),
        "{analysis}"
    );
    assert_eq!(
        analysis.get("checkedFields"),
        Some(&json!(["display_name"])),
        "{analysis}"
    );
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_no_disclosures(row, analysis, true);
    Ok(str_at(row, &format!("/modelDigests/{RULE}"))
        .ok_or("modelDigest")?
        .to_owned())
}

#[test]
fn extended_party_private_classification_proves_identity_law_and_reaches_all_writers() -> Result<()>
{
    let _ = assert_private_proved(&source())?;
    Ok(())
}

#[test]
fn unique_nonzero_amount_pair_proves_private_classification_without_disclosure() -> Result<()> {
    let base = source();
    let base_digest = assert_private_proved(&base)?;
    let variant = replace_once(&base, AMOUNT_GUARD, UNIQUE_AMOUNT_PAIR);
    let variant_digest = assert_private_proved(&variant)?;
    assert_ne!(variant_digest, base_digest);
    Ok(())
}

#[test]
fn impossible_amount_guard_makes_private_classification_proof_unknown_without_disclosure()
-> Result<()> {
    let variant = replace_once(&source(), AMOUNT_GUARD, DENY_ALL_AMOUNTS);
    assert_clean_source(&variant);
    let report = check_report(&variant)?;
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    let row = object_row(&report, PROFILE)?;
    assert_eq!(str_at(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([RULE])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    let _ = object_preservation(&report, PROFILE)?;
    let analysis = row.get("analysis").ok_or("analysis")?;
    for key in [
        "witnessedWriters",
        "writerCertificates",
        "writeOnlyFieldCount",
        "isolatedFieldCount",
    ] {
        assert!(analysis.get(key).is_none(), "{key} in {analysis}");
    }
    assert!(
        str_at(analysis, "/reason").is_some_and(|why| why.contains(EDIT_WRITER)),
        "{analysis}"
    );
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_no_disclosures(row, analysis, false);
    assert_not_full_grade(&report, RULE)
}

#[test]
fn weakened_public_name_guard_revokes_private_classification_proof_without_disclosure() -> Result<()>
{
    let variant = replace_once(&source(), NAME_GUARD, WEAK_NAME_GUARD);
    assert_clean_source(&variant);
    let report = check_report(&variant)?;
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    assert_unproved(&report, PROFILE, RULE, &WRITERS)?;
    let row = object_row(&report, PROFILE)?;
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert!(analysis.get("writeOnlyFieldCount").is_none(), "{analysis}");
    assert!(analysis.get("isolatedFieldCount").is_none(), "{analysis}");
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_no_disclosures(row, analysis, true);
    Ok(())
}
