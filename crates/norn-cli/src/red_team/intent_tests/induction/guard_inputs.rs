use serde_json::json;

use super::super::journal::find;
use super::super::preservation::{check_grades, check_proved_row, check_row};
use super::{Result, assert_checked_proof, assert_unproved, check, counter_object};

const NO: &[&str] = &[];
const TEXT_LAW: &str = "idn.clean_code";
const TEXT_WRITERS: [&str; 3] = ["idn.annotate", "idn.create", "idn.rename"];
const CAP_WRITERS: [&str; 2] = ["cap.record", "cap.seed"];

const CLEAN_CODE: &str =
    "E.len(E.trim(ctx.input.code)) === 0 || E.trim(ctx.input.code) !== ctx.input.code";
const ALLOW_PADDED: &str = "E.len(E.trim(ctx.input.code)) === 0";
const FEE_NON_NEG: &str = r#"ctx.input.fee < E.dec("0.00")"#;
const FEE_BLOCK: &str = r#"ctx.input.fee >= E.dec("0.00")"#;
const CONNECTED_FEE: &str = r#"ctx.input.code === "promo" && ctx.input.fee > E.dec("50.00")"#;

const CAP_LIMIT: &str = "ctx.input.units > E.orElse(ctx.input.cap, 10)";
const CAP_ABSENT: &str = "E.isSome(ctx.input.cap)";
const CAP_PRESENT: &str = "!E.isSome(ctx.input.cap)";
const CAP_AT_MOST_10: &str = "E.orElse(ctx.input.cap, 10) > 10";
const CAP_AT_MOST_11: &str = "E.orElse(ctx.input.cap, 10) > 11";
const AUX_AT_MOST_10: &str = "E.orElse(ctx.input.aux, 10) > 10";
const CAP_LE_AUX: &str = "E.orElse(ctx.input.cap, 10) > E.orElse(ctx.input.aux, 10)";
const UNRELATED_REVIEW: &str = "E.isSome(ctx.input.review)";

const GOAL: &str = r#"
export const keepBounded = Norn.goal(cap, {
  id: "keep_bounded",
  name: "Keep counter within limit",
  priorityTier: "strategic_mission",
  scopeOwner: "ops",
})

export const boundLimit = Norn.constraint(cap, {
  id: "bound_limit",
  name: "Units stay within limit",
  goal: keepBounded,
  priorityTier: "legal_normative",
  law: bounded,
  rationale: "Every row keeps units at or below ten.",
})
"#;

fn refuse_block(conds: &[&str], refusal: &str) -> (String, String) {
    if conds.is_empty() {
        return (String::new(), String::new());
    }
    let list = conds
        .iter()
        .map(|cond| format!("Norn.refuseIf({cond}, {refusal})"))
        .collect::<Vec<_>>()
        .join(", ");
    (
        format!(" refusal: [{refusal}],"),
        format!(" refuse: [{list}],"),
    )
}

fn text_slot_source(
    create_guards: &[&str],
    rename_guards: &[&str],
    annotate_guards: &[&str],
    linked_peer: bool,
) -> String {
    let (cr, cf) = refuse_block(create_guards, "invalidCode");
    let (rr, rf) = refuse_block(rename_guards, "invalidCode");
    let (ar, af) = refuse_block(annotate_guards, "invalidCode");
    let (tag_decl, slot_links, create_pins, write_tag) = if linked_peer {
        (
            "\nexport const Tag = Norn.object(idn, { name: \"Tag\", implements: [\"core.Process\"], properties: { active: T.bool() } })",
            "\n  links: { tag: T.link(Tag, \"one\") },",
            " pins: { tag: Tag },",
            ", tag: ctx.tag",
        )
    } else {
        ("", "", "", "")
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const idn = Norn.domain({{ namespace: "idn", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "idn.access" }}){tag_decl}
export const Slot = Norn.object(idn, {{
  name: "Slot", implements: ["core.Process"],
  properties: {{
    code: T.text({{ maxBytes: 32 }}),
    note: T.text({{ maxBytes: 32 }}),
  }},{slot_links}
}})
export const cleanCode = Norn.law(idn, {{
  id: "clean_code", on: Slot,
  invariant: (s) => E.len(E.trim(s.code)) > 0 && E.trim(s.code) === s.code,
}})
export const invalidCode = Norn.refusal(idn, {{ code: "invalid_code", status: "precondition" }})
export const create = Norn.action(idn, {{
  id: "create",{create_pins} produces: {{ slot: Slot }},{cr}
  input: {{ code: Slot.properties.code, note: Slot.properties.note, fee: T.decimal({{ scale: 2, lo: "-10.00", hi: "100.00" }}) }},
  decide: (ctx) => ({{{cf} write: {{ slot: {{ code: ctx.input.code, note: ctx.input.note{write_tag} }} }} }}),
}})
export const rename = Norn.action(idn, {{
  id: "rename", pins: {{ slot: Slot }},{rr}
  input: {{ code: Slot.properties.code, fee: T.decimal({{ scale: 2, lo: "-10.00", hi: "100.00" }}) }},
  decide: (ctx) => ({{{rf} write: {{ slot: {{ code: ctx.input.code }} }} }}),
}})
export const annotate = Norn.action(idn, {{
  id: "annotate", pins: {{ slot: Slot }},{ar}
  input: {{ note: Slot.properties.note, fee: T.decimal({{ scale: 2, lo: "-10.00", hi: "100.00" }}) }},
  decide: (ctx) => ({{{af} write: {{ slot: {{ note: ctx.input.note }} }} }}),
}})
export const access = Norn.access(idn, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, rename, annotate] }} }})"#
    )
}

fn unwritten_cap_source(
    [seed, record]: [&[&str]; 2],
    with_goal: bool,
    linked_peer: bool,
) -> String {
    let (sr, sf) = refuse_block(seed, "overLimit");
    let (rr, rf) = refuse_block(record, "overLimit");
    let goal = if with_goal { GOAL } else { "" };
    let (tag_decl, row_links, seed_pins, write_tag) = if linked_peer {
        (
            "\nexport const Tag = Norn.object(cap, { name: \"Tag\", implements: [\"core.Process\"], properties: { active: T.bool() } })",
            "\n  links: { tag: T.link(Tag, \"one\") },",
            " pins: { tag: Tag },",
            ", tag: ctx.tag",
        )
    } else {
        ("", "", "", "")
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const cap = Norn.domain({{ namespace: "cap", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "cap.access" }}){tag_decl}
export const Counter = Norn.object(cap, {{
  name: "Counter", implements: ["core.Process"],
  properties: {{
    units: T.int({{ lo: 0, hi: 100 }}),
  }},{row_links}
}})
export const bounded = Norn.law(cap, {{
  id: "bounded", on: Counter,
  invariant: (r) => r.units <= 10,
}})
export const overLimit = Norn.refusal(cap, {{ code: "over_limit", status: "precondition" }})
export const seed = Norn.action(cap, {{
  id: "seed",{seed_pins} produces: {{ row: Counter }},{sr}
  input: {{ units: Counter.properties.units, cap: T.option(T.int({{ lo: 0, hi: 100 }})), aux: T.option(T.int({{ lo: 0, hi: 100 }})) }},
  decide: (ctx) => ({{{sf} write: {{ row: {{ units: ctx.input.units{write_tag} }} }} }}),
}})
export const record = Norn.action(cap, {{
  id: "record", pins: {{ row: Counter }},{rr}
  input: {{ units: Counter.properties.units, cap: T.option(T.int({{ lo: 0, hi: 100 }})), aux: T.option(T.int({{ lo: 0, hi: 100 }})), review: T.option(T.date()) }},
  decide: (ctx) => ({{{rf} write: {{ row: {{ units: ctx.input.units }} }} }}),
}})
export const access = Norn.access(cap, {{ id: "access", roles: ["writer"], grants: {{ writer: [seed, record] }} }})
{goal}"#
    )
}

#[test]
fn unrelated_and_connected_decimal_guards_preserve_text_length_proof_in_both_scopes() -> Result<()>
{
    let unrelated: &[&str] = &[FEE_NON_NEG, CLEAN_CODE];
    let connected: &[&str] = &[CONNECTED_FEE, CLEAN_CODE];
    let reversed: &[&str] = &[CLEAN_CODE, CONNECTED_FEE];
    let annotate_fee: &[&str] = &[FEE_NON_NEG];
    let unrelated_omissions = json!({"idn.annotate":1,"idn.create":1,"idn.rename":1});
    let connected_omissions = json!({"idn.annotate":1});
    for (guards, omitted) in [
        (unrelated, &unrelated_omissions),
        (connected, &connected_omissions),
        (reversed, &connected_omissions),
    ] {
        let closed = text_slot_source(guards, guards, annotate_fee, false);
        let _ = check_proved_row(&closed, "idn.Slot", TEXT_LAW, &TEXT_WRITERS, true)?;
        let report = check(&closed, true)?;
        let slot = find(
            &report,
            "/obligations/intent/objects",
            "/objectType",
            "idn.Slot",
        )?;
        assert_eq!(slot.pointer("/analysis/omittedRefusals"), Some(omitted));
        let linked = text_slot_source(guards, guards, annotate_fee, true);
        assert!(
            check_row(
                &linked,
                "idn.Slot",
                &[TEXT_LAW],
                &TEXT_WRITERS,
                TEXT_LAW,
                true
            )?
            .is_some()
        );
        check_grades(&linked, 1)?;
    }
    Ok(())
}

#[test]
fn decimal_or_blocked_guards_cannot_justify_unsafe_text_writer() -> Result<()> {
    let valid: &[&str] = &[FEE_NON_NEG, CLEAN_CODE];
    let fee_only: &[&str] = &[FEE_NON_NEG];
    let fee_blocked: &[&str] = &[FEE_NON_NEG, FEE_BLOCK];
    let padded: &[&str] = &[FEE_NON_NEG, ALLOW_PADDED];
    let connected_padded: &[&str] = &[CONNECTED_FEE, ALLOW_PADDED];
    let connected_valid: &[&str] = &[CONNECTED_FEE, CLEAN_CODE];
    for (create_guards, rename_guards) in [
        (fee_only, valid),
        (valid, fee_only),
        (fee_blocked, valid),
        (valid, fee_blocked),
        (padded, valid),
        (valid, padded),
        (connected_padded, connected_valid),
        (connected_valid, connected_padded),
    ] {
        for linked_peer in [false, true] {
            let source = text_slot_source(create_guards, rename_guards, NO, linked_peer);
            assert!(
                check_row(
                    &source,
                    "idn.Slot",
                    &[TEXT_LAW],
                    &TEXT_WRITERS,
                    TEXT_LAW,
                    false
                )?
                .is_none()
            );
            check_grades(&source, 1)?;
        }
    }
    let blocked_clean: &[&str] = &[FEE_NON_NEG, FEE_BLOCK, CLEAN_CODE];
    for (create_guards, rename_guards) in [(blocked_clean, valid), (valid, blocked_clean)] {
        let source = text_slot_source(create_guards, rename_guards, NO, false);
        let report = check(&source, true)?;
        let slot = find(
            &report,
            "/obligations/intent/objects",
            "/objectType",
            "idn.Slot",
        )?;
        assert_eq!(slot["status"], "unknown");
        assert_eq!(slot["modelDigests"], json!({}));
        check_grades(&source, 1)?;
    }
    Ok(())
}

#[test]
fn relevant_unwritten_optional_inputs_prove_row_induction_in_either_guard_order() -> Result<()> {
    let absent_after: &[&str] = &[CAP_LIMIT, CAP_ABSENT];
    let absent_before: &[&str] = &[CAP_ABSENT, CAP_LIMIT];
    let bounded_after: &[&str] = &[CAP_LIMIT, CAP_AT_MOST_10];
    let bounded_before: &[&str] = &[CAP_AT_MOST_10, CAP_LIMIT];
    for guards in [absent_after, absent_before, bounded_after, bounded_before] {
        for with_goal in [false, true] {
            let source = unwritten_cap_source([guards, guards], with_goal, false);
            assert_checked_proof(&source, with_goal, &CAP_WRITERS)?;
        }
    }
    let chained_with_review: &[&str] = &[AUX_AT_MOST_10, CAP_LE_AUX, CAP_LIMIT, UNRELATED_REVIEW];
    let chained = unwritten_cap_source([bounded_before, chained_with_review], false, false);
    assert_checked_proof(&chained, false, &CAP_WRITERS)?;
    let report = check(&chained, true)?;
    assert_eq!(
        counter_object(&report)?["analysis"]["omittedRefusals"]["cap.record"],
        1
    );
    let linked = unwritten_cap_source([bounded_before, chained_with_review], false, true);
    assert!(
        check_row(
            &linked,
            "cap.Counter",
            &["cap.bounded"],
            &CAP_WRITERS,
            "cap.bounded",
            true
        )?
        .is_some()
    );
    check_grades(&linked, 1)
}

#[test]
fn unwritten_optional_induction_rejects_unbounded_disjoint_and_blocked_guards() -> Result<()> {
    let valid: &[&str] = &[CAP_AT_MOST_10, CAP_LIMIT];
    let unbounded: &[&str] = &[CAP_LIMIT];
    let too_wide: &[&str] = &[CAP_LIMIT, CAP_AT_MOST_11];
    let wrong_opt: &[&str] = &[CAP_LIMIT, AUX_AT_MOST_10];
    let disjoint_blocked: &[&str] = &[CAP_ABSENT, CAP_PRESENT];
    let connected_blocked: &[&str] = &[CAP_LIMIT, CAP_ABSENT, CAP_PRESENT];
    let review_only: &[&str] = &[UNRELATED_REVIEW];
    for guards in [
        [unbounded, valid],
        [valid, unbounded],
        [valid, too_wide],
        [valid, wrong_opt],
        [disjoint_blocked, valid],
        [valid, disjoint_blocked],
        [valid, connected_blocked],
        [valid, review_only],
    ] {
        assert_unproved(&unwritten_cap_source(guards, false, false), false)?;
    }
    assert_unproved(
        &unwritten_cap_source([valid, disjoint_blocked], true, false),
        true,
    )?;
    let linked_blocked = unwritten_cap_source([valid, disjoint_blocked], false, true);
    assert!(
        check_row(
            &linked_blocked,
            "cap.Counter",
            &["cap.bounded"],
            &CAP_WRITERS,
            "cap.bounded",
            false
        )?
        .is_none()
    );
    check_grades(&linked_blocked, 1)
}
