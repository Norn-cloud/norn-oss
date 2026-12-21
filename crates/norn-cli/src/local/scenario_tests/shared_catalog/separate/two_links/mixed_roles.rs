use serde_json::{Value, json};

use super::super::{arr_at, receipt_hash, u64_at};
use super::assurance::assert_checked_object;
use super::{
    CLASSIFICATION, LAW, NOTE_BODY, REQUEST, ROOT_ORDERS, Result, SECONDARY_LAW, WRITERS,
    assert_not_full_grade, assert_sha256, check_entry, check_with_catalog, object_preservation,
    object_row, replace_once, str_at, two_links_dispatch,
};

const PARTY: &str = "dispatch.Party";
const PARTY_LAW: &str = "dispatch.party_active";
const PARTY_LAWS: [&str; 1] = [PARTY_LAW];
const PARTY_WRITER: &str = "dispatch.create_party";
const PARTY_WRITERS: [&str; 1] = [PARTY_WRITER];
const PARTY_CODE_LAW: &str = "dispatch.party_code_matches";
const REQUEST_LAWS: [&str; 3] = [LAW, PARTY_CODE_LAW, SECONDARY_LAW];
const WEAK_PARTY_NOTE: &str = "pins: { request: Request }, input: { party_code: Request.properties.party_code }, decide: (ctx) => ({ write: { request: { party_code: ctx.input.party_code } } })";

#[derive(Clone, Debug, Eq, PartialEq)]
struct ProofSummary {
    receipt: String,
    category: String,
    party: String,
    request_certificates: Value,
    obligations: Value,
}

fn mixed_roles_dispatch() -> String {
    let party_decls = concat!(
        "export const Party = Norn.object(dispatch, { name: \"Party\", implements: [\"core.Agent\"], properties: { code: T.text({ maxBytes: 32 }), active: T.bool(), display_name: T.named(\"core.display_name\", T.text({ maxBytes: 128 })), kind: T.enum([\"person\", \"organization\", \"system\"]) } })\n",
        "export const partyActive = Norn.law(dispatch, { id: \"party_active\", on: Party, invariant: (row) => row.active })\n",
        "export const InactiveParty = Norn.refusal(dispatch, { code: \"inactive_party\" })\n",
        "export const createParty = Norn.action(dispatch, { id: \"create_party\", produces: { party: Party }, refusal: [InactiveParty], input: { code: Party.properties.code, active: Party.properties.active, display_name: Party.properties.display_name, kind: Party.properties.kind }, decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.input.active, InactiveParty)], write: { party: { code: ctx.input.code, active: ctx.input.active, display_name: ctx.input.display_name, kind: ctx.input.kind } } }) })\n",
        "export const Request = ",
    );
    let party_code_law = "export const partyCodeMatches = Norn.law(dispatch, { id: \"party_code_matches\", on: Request, invariant: (row) => row.party_code === row.party.code })\nexport const InactiveCategory = ";
    let mut source = replace_once(
        &two_links_dispatch(),
        "export const Request = ",
        party_decls,
    );
    source = replace_once(
        &source,
        "secondary_code: T.text({ maxBytes: 64 })",
        "secondary_code: T.text({ maxBytes: 64 }), party_code: T.text({ maxBytes: 32 })",
    );
    source = replace_once(
        &source,
        r#"secondary: T.link("catalog.Classification", "one")"#,
        r#"secondary: T.link("catalog.Classification", "one"), party: T.link(Party, "one")"#,
    );
    source = replace_once(&source, "export const InactiveCategory = ", party_code_law);
    source = replace_once(
        &source,
        r#"pins: { first: "catalog.Classification", second: "catalog.Classification" }"#,
        r#"pins: { account: Party, first: "catalog.Classification", second: "catalog.Classification" }"#,
    );
    source = replace_once(
        &source,
        "refusal: [InactiveCategory]",
        "refusal: [InactiveCategory, InactiveParty]",
    );
    source = replace_once(
        &source,
        "Norn.refuseIf(!ctx.second.active, InactiveCategory)]",
        "Norn.refuseIf(!ctx.second.active, InactiveCategory), Norn.refuseIf(!ctx.account.active, InactiveParty)]",
    );
    source = replace_once(
        &source,
        "secondary_code: ctx.second.code, note: ctx.first.scheme, category: ctx.first, secondary: ctx.second",
        "secondary_code: ctx.second.code, party_code: ctx.account.code, note: ctx.first.scheme, category: ctx.first, secondary: ctx.second, party: ctx.account",
    );
    replace_once(
        &source,
        "[openRequest, noteRequest]",
        "[createParty, openRequest, noteRequest]",
    )
}

fn with_nonblank_party_code() -> String {
    let source = replace_once(&mixed_roles_dispatch(), "Norn, T", "E, Norn, T");
    replace_once(
        &source,
        "refuse: [Norn.refuseIf(!ctx.input.active, InactiveParty)]",
        "refuse: [Norn.refuseIf(!ctx.input.active, InactiveParty), Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, InactiveParty)]",
    )
}

fn assert_party_proved(report: &Value) -> Result<Value> {
    let (row, analysis, summary) =
        assert_checked_object(report, PARTY, &PARTY_LAWS, &PARTY_WRITERS)?;
    assert_eq!(u64_at(analysis, "/witnessedWriters"), Some(1), "{row}");
    assert!(
        analysis.get("linkedFields").is_none() && analysis.get("pinnedRecord").is_none(),
        "{row}"
    );
    Ok(summary)
}

fn assert_mixed_proved(report: &Value) -> Result<ProofSummary> {
    let party = assert_party_proved(report)?;
    let (row, analysis, request) = assert_checked_object(report, REQUEST, &REQUEST_LAWS, &WRITERS)?;
    assert_eq!(u64_at(analysis, "/witnessedWriters"), Some(2), "{row}");
    assert_eq!(
        analysis.get("linkedFields"),
        Some(&json!({"category": ["code"], "party": ["code"], "secondary": ["code"]})),
        "{row}"
    );
    let pin = analysis.get("pinnedRecord").ok_or("pinnedRecord")?;
    let [first, second, third] = arr_at(pin, "/targets")? else {
        return Err(format!("expected three pinned targets: {row}").into());
    };
    let cat_binding = str_at(first, "/bindingDigest").ok_or("category bindingDigest")?;
    let party_binding = str_at(second, "/bindingDigest").ok_or("party bindingDigest")?;
    let sec_binding = str_at(third, "/bindingDigest").ok_or("secondary bindingDigest")?;
    assert_sha256(cat_binding);
    assert_sha256(party_binding);
    assert_sha256(sec_binding);
    assert_eq!(cat_binding, sec_binding, "{row}");
    assert_ne!(cat_binding, party_binding, "{row}");
    let want_pin = json!({
        "targets": [
            {
                "link": "category",
                "objectType": CLASSIFICATION,
                "bindingDigest": cat_binding,
            },
            {
                "link": "party",
                "objectType": PARTY,
                "bindingDigest": party_binding,
            },
            {
                "link": "secondary",
                "objectType": CLASSIFICATION,
                "bindingDigest": sec_binding,
            },
        ]
    });
    assert_eq!(pin, &want_pin, "{row}");
    let receipt = receipt_hash(report)?;
    Ok(ProofSummary {
        receipt: receipt.to_owned(),
        category: cat_binding.to_owned(),
        party: party_binding.to_owned(),
        request_certificates: analysis
            .get("writerCertificates")
            .ok_or("missing certificates")?
            .clone(),
        obligations: json!([party, request]),
    })
}

fn check_proved_both_orders(source: &str) -> Result<ProofSummary> {
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, source)?;
        let cur = assert_mixed_proved(&rep)?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    prior.ok_or_else(|| "missing root order".into())
}

fn assert_unproved_request(report: &Value, broken_laws: &[&str]) -> Result<()> {
    assert_party_proved(report)?;
    let row = object_row(report, REQUEST)?;
    assert_eq!(str_at(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(REQUEST_LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    assert_eq!(row.get("modelDigests"), Some(&json!({})), "{row}");
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert!(
        analysis.get("linkedFields").is_none() && analysis.get("pinnedRecord").is_none(),
        "{row}"
    );
    assert!(
        analysis.get("writerCertificates").is_none() && analysis.get("witnessedWriters").is_none(),
        "{row}"
    );
    assert!(
        str_at(analysis, "/reason").is_some_and(|r| !r.trim().is_empty()),
        "{row}"
    );
    for law in REQUEST_LAWS {
        assert_not_full_grade(report, law)?;
    }
    let preservation = object_preservation(report, REQUEST)?;
    for law in broken_laws {
        let entry = preservation.get(*law).ok_or(*law)?;
        assert!(check_entry(entry, &WRITERS, false)?.is_none(), "{entry}");
        assert!(
            entry.get("linkedFields").is_none() && entry.get("pinnedRecord").is_none(),
            "{entry}"
        );
    }
    Ok(())
}

#[test]
fn mixed_three_immutable_roles_prove_all_laws_in_both_orders() -> Result<()> {
    let before = check_proved_both_orders(&mixed_roles_dispatch())?;
    let after = check_proved_both_orders(&with_nonblank_party_code())?;
    assert_eq!(after.category, before.category);
    assert_ne!(after.party, before.party);
    assert_ne!(after.receipt, before.receipt);
    for writer in WRITERS {
        for law in REQUEST_LAWS {
            let path = format!("/{writer}/{law}/certificate");
            let previous =
                str_at(&before.request_certificates, &path).ok_or("missing original proof")?;
            let current = str_at(&after.request_certificates, &path).ok_or("missing new proof")?;
            assert_ne!(previous, current, "{path}");
        }
    }
    Ok(())
}

#[test]
fn reordered_pin_aliases_preserve_mixed_role_target_digests() -> Result<()> {
    let base = mixed_roles_dispatch();
    let original = check_proved_both_orders(&base)?;
    let reordered = replace_once(
        &base,
        r#"pins: { account: Party, first: "catalog.Classification", second: "catalog.Classification" }"#,
        r#"pins: { second: "catalog.Classification", first: "catalog.Classification", account: Party }"#,
    );
    let changed = check_proved_both_orders(&reordered)?;
    assert_eq!(changed.category, original.category);
    assert_eq!(changed.party, original.party);
    assert_eq!(
        changed.receipt == original.receipt,
        changed.request_certificates == original.request_certificates
    );
    Ok(())
}

#[test]
fn editing_through_a_subset_of_three_roles_reads_the_stored_links() -> Result<()> {
    let edit = r#"pins: { request: Request, secondary: "catalog.Classification", party: Party }, decide: (ctx) => ({ write: { request: { secondary_code: ctx.secondary.code, party_code: ctx.party.code } } })"#;
    let source = replace_once(&mixed_roles_dispatch(), NOTE_BODY, edit);
    let summary = check_proved_both_orders(&source)?;
    let base = check_proved_both_orders(&mixed_roles_dispatch())?;
    assert_eq!(summary.category, base.category);
    assert_eq!(summary.party, base.party);
    assert_ne!(summary.request_certificates, base.request_certificates);
    Ok(())
}

#[test]
fn swapped_role_or_weak_assignment_drops_claim_without_fabricated_grade() -> Result<()> {
    let base = mixed_roles_dispatch();
    let swapped = replace_once(
        &base,
        "category_code: ctx.first.code",
        "category_code: ctx.second.code",
    );
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, &swapped)?;
        assert_unproved_request(&rep, &[LAW])?;
    }
    let cases: [(&str, &str, &[&str]); 3] = [
        (
            "category: ctx.first, secondary: ctx.second",
            "category: ctx.second, secondary: ctx.first",
            &[LAW, SECONDARY_LAW],
        ),
        (
            "secondary_code: ctx.second.code",
            "secondary_code: ctx.second.scheme",
            &[SECONDARY_LAW],
        ),
        (NOTE_BODY, WEAK_PARTY_NOTE, &[PARTY_CODE_LAW]),
    ];
    for (from, to, broken) in cases {
        let mutated = replace_once(&base, from, to);
        for roots in ROOT_ORDERS {
            let rep = check_with_catalog(&roots, &mutated)?;
            assert_unproved_request(&rep, broken)?;
        }
    }
    Ok(())
}
