use std::error::Error;

use serde_json::{Value, json};

use super::catalog_proof::{LinkedProof, assert_linked_proof};
use super::classification::{arr_at, assert_sha256, object_row, str_at, u64_at};
use super::customization::{
    assert_not_full_grade, check_modules, object_preservation, replace_once,
};
use super::organization::{
    EditWriter, FULL_GUARD, RULE as UNIT_IDENTITY, UNIT, WRITERS as UNIT_WRITERS,
    WRITERS_WITH_EDIT, edit_source,
};
use super::private_classification::source as private_profile_source;
use super::text_guards::assert_proved;
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const PROFILE: &str = "roster.Profile";
const PROFILE_LAW: &str = "roster.profile.display_name_non_blank";
const OWNER_CODE: &str = "structure.owner_code_matches";
const UNIT_LAWS: [&str; 2] = [OWNER_CODE, UNIT_IDENTITY];
const HIDDEN: &str = "baseline_amount,adjusted_amount,change_tier,baseline_draft,adjusted_draft,roster.private_classification,unchanged,increased,decreased,fuelWitness";
const UNIT_ABS: &str = "isolatedFieldCount,writeOnlyFieldCount,fuelWitness,samples,witness";

fn roster_source(rekey: bool) -> String {
    let mut source = private_profile_source();
    let mut add = |before: &str, suffix: &str| {
        source = replace_once(&source, before, &format!("{before}{suffix}"))
    };
    let property = " external_code: T.text({ maxBytes: 64 }),";
    let input = " external_code: Profile.properties.external_code,";
    let guard = ", Norn.refuseIf(E.len(E.trim(ctx.input.external_code)) === 0, BlankName)";
    let assignment = " external_code: ctx.input.external_code,";
    add(r#"status: T.enum(["active", "archived"]),"#, property);
    add("status: Profile.properties.status,", input);
    add("display_name)) === 0, BlankName)", guard);
    add("status: ctx.input.status,", assignment);
    if rekey {
        let act = "export const rekeyProfile = Norn.action(roster, { id: \"rekey_profile\", pins: { profile: Profile }, refusal: [BlankName], input: { external_code: Profile.properties.external_code }, decide: (ctx) => ({ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.external_code)) === 0, BlankName)], write: { profile: { external_code: ctx.input.external_code } } }) })\nexport const editor = ";
        source = replace_once(&source, "export const editor = ", act);
        source = replace_once(
            &source,
            "reassessProfile]",
            "reassessProfile, rekeyProfile]",
        );
    }
    source
}

fn unit_source(edit: EditWriter) -> String {
    let (edit_def, grants) = edit_source(edit);
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
import {{ Profile }} from "./roster"
export const structure = Norn.domain({{ namespace: "structure", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "structure.unit_editor" }})
export const Unit = Norn.object(structure, {{ name: "Unit", extends: "org.OrgUnit", properties: {{ id: T.text({{ maxBytes: 64 }}), display_name: T.named("core.display_name", T.text({{ maxBytes: 128 }})), kind: T.enum(["organization"]), unit_code: T.named("core.code", T.text({{ maxBytes: 64 }})), active: T.bool(), owner_code: T.text({{ maxBytes: 64 }}) }}, links: {{ owner: T.link(Profile, "one") }}, invariants: {{ identity_non_blank: (u) => E.len(E.trim(u.display_name)) > 0 && E.len(E.trim(u.unit_code)) > 0 }} }})
export const ownerCodeMatches = Norn.law(structure, {{ id: "owner_code_matches", on: Unit, invariant: (u) => u.owner.kind === "organization" && u.owner_code === u.owner.external_code }})
export const BlankIdentity = Norn.refusal(structure, {{ code: "blank_identity", status: "precondition" }})
export const NonOrgOwner = Norn.refusal(structure, {{ code: "non_org_owner", status: "precondition" }})
export const createUnit = Norn.action(structure, {{ id: "create_unit", pins: {{ owner: Profile }}, produces: {{ unit: Unit }}, refusal: [BlankIdentity, NonOrgOwner], input: {{ id: Unit.properties.id, display_name: Unit.properties.display_name, unit_code: Unit.properties.unit_code, active: Unit.properties.active }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf({FULL_GUARD}, BlankIdentity), Norn.refuseIf(ctx.owner.kind !== "organization", NonOrgOwner)], write: {{ unit: {{ id: ctx.input.id, display_name: ctx.input.display_name, kind: "organization", unit_code: ctx.input.unit_code, active: ctx.input.active, owner_code: ctx.owner.external_code, owner: ctx.owner }} }} }}) }})
export const setActive = Norn.action(structure, {{ id: "set_active", pins: {{ unit: Unit }}, input: {{ active: Unit.properties.active }}, decide: (ctx) => ({{ write: {{ unit: {{ active: ctx.input.active }} }} }}) }}){edit_def}
export const unitEditor = Norn.access(structure, {{ id: "unit_editor", roles: ["unit_editor"], grants: {{ unit_editor: [{grants}] }} }})"#
    )
}

fn assert_clean(rep: &Value, row: &Value, downstream: bool, absent: &str) -> Result<()> {
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(absent.split(',').all(|k| a.get(k).is_none()), "{row}");
    let mut ev = vec![row];
    if downstream {
        let (g, m) = ("/obligations/goals", "/grades/grades");
        for (p, k) in [(g, "/subject"), (m, "/member")] {
            let hit = |v: &&Value| str_at(v, k).is_some_and(|s| UNIT_LAWS.contains(&s));
            ev.extend(arr_at(rep, p)?.iter().filter(hit));
        }
    }
    let s = json!(ev).to_string();
    assert!(HIDDEN.split(',').all(|h| !s.contains(h)), "{s}");
    Ok(())
}

fn check_with_profile(rekey: bool, edit: EditWriter) -> Result<(Value, String)> {
    let (roster, unit) = (roster_source(rekey), unit_source(edit));
    let rep = check_modules(&[("roster.ts", &roster), ("structure.ts", &unit)])?;
    assert_eq!(rep.get("admitted"), Some(&json!(true)), "{rep}");
    assert_eq!(rep.pointer("/obligations/intent/records"), Some(&json!([])));
    let create = "roster.create_profile";
    let reassess = "roster.reassess_profile";
    let status = "roster.set_status";
    let writers: &[&str] = if rekey {
        &[create, reassess, "roster.rekey_profile", status]
    } else {
        &[create, reassess, status]
    };
    assert_proved(&rep, PROFILE, PROFILE_LAW, writers)?;
    let row = object_row(&rep, PROFILE)?;
    assert_eq!(u64_at(row, "/analysis/isolatedFieldCount"), Some(3));
    let checked = json!(["display_name"]);
    assert_eq!(row.pointer("/analysis/checkedFields"), Some(&checked));
    let abs = "pinnedRecord,linkedFields,fuelWitness,samples,witness";
    assert_clean(&rep, row, false, abs)?;
    let digest = str_at(row, &format!("/modelDigests/{PROFILE_LAW}"))
        .ok_or("digest")?
        .to_owned();
    Ok((rep, digest))
}

fn assert_unit(rep: &Value, writers: &[&str], parent: &str) -> Result<LinkedProof> {
    let (link, trim) = (("owner", PROFILE), Some(UNIT_IDENTITY));
    let p = assert_linked_proof(rep, UNIT, writers, &UNIT_LAWS, link, trim)?;
    assert!(p.model_digests.values().all(|d| d.as_str() != parent));
    let row = object_row(rep, UNIT)?;
    let want = json!(["external_code", "kind"]);
    assert_eq!(row.pointer("/analysis/linkedFields"), Some(&want), "{row}");
    assert_clean(rep, row, true, UNIT_ABS)?;
    Ok(p)
}

#[test]
fn party_profile_owner_proves_org_unit_workflow_without_private_disclosure() -> Result<()> {
    let (base, bp) = check_with_profile(false, EditWriter::Absent)?;
    let bu = assert_unit(&base, &UNIT_WRITERS, &bp)?;
    let (ed, ep) = check_with_profile(false, EditWriter::Guarded(FULL_GUARD))?;
    let eu = assert_unit(&ed, &WRITERS_WITH_EDIT, &ep)?;
    assert!(ep != bp && eu.binding_digest == bu.binding_digest);
    let diff = |l: &&str| eu.model_digests.get(*l) != bu.model_digests.get(*l);
    assert!(UNIT_LAWS.iter().all(diff));
    Ok(())
}

#[test]
fn mutating_profile_public_code_keeps_parent_identity_and_evicts_unit_copy_proof() -> Result<()> {
    let (rep, _) = check_with_profile(true, EditWriter::Absent)?;
    let row = object_row(&rep, UNIT)?;
    assert_eq!(row.get("laws"), Some(&json!(UNIT_LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(UNIT_WRITERS)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])));
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})));
    assert!(str_at(row, "/analysis/reason").is_some_and(|w| !w.trim().is_empty()));
    let abs = format!("{UNIT_ABS},witnessedWriters,writerCertificates,pinnedRecord,linkedFields");
    assert_clean(&rep, row, true, &abs)?;
    let pres = object_preservation(&rep, UNIT)?.as_object().ok_or("pres")?;
    assert!(pres.keys().map(String::as_str).eq(UNIT_LAWS), "{pres:?}");
    let copy = pres.get(OWNER_CODE).ok_or(OWNER_CODE)?;
    let id = pres.get(UNIT_IDENTITY).ok_or(UNIT_IDENTITY)?;
    assert!(check_entry(copy, &UNIT_WRITERS, false)?.is_none());
    assert_sha256(&check_entry(id, &UNIT_WRITERS, true)?.ok_or("identity digest")?);
    for (entry, law) in [(copy, OWNER_CODE), (id, UNIT_IDENTITY)] {
        assert!(entry.get("linkedFields").is_none() && entry.get("pinnedRecord").is_none());
        assert_not_full_grade(&rep, law)?;
    }
    Ok(())
}
