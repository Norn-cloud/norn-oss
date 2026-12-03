//! DIAG-DISCLOSE-1 on a hosted cell: a governed action's refusal
//! detail is disclosed by the PDP under the declared `REFUSAL_DISCLOSERS`
//! policy, never by an endpoint or a client claim.
//!
//! The documents pack is provisioned on a tenant cell and its scans are loaded
//! through the cell's own mapping. Invoice INV-1041 prints lines 18.50 +
//! 12.00 and a total of 30.50; a correction of its total to 30.00 breaks
//! `canon.ItemizedDocument.total_matches_lines`, the canon concept's law the
//! scanned document inherits (and, as its journal entry JE-1041 books 30.50,
//! `docs.ScannedDocument.total_matches_ledger`). Every role the pack lets call
//! the correction is refused the same way and nothing commits, but only an
//! admin or owner reads which law refused, on which document, with which
//! values. A member (analyst) gets the redacted refusal, and a viewer (guest),
//! who may not call it, the one opaque action denial.
//!
//! Refusal-path pins on one decision of the server's permission system.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "route correspondence"
)]

use norn_cell_do::server::Response;
use serde_json::{Value, json};

use super::held_back::{CORRECT, Cell, LAWS, loaded, root, user};

/// A correction of INV-1041's total to `total` by `role`.
fn correct(cell: &mut Cell, role: &str, total: &str) -> (u16, Value) {
    cell.correct_doc("SCAN-INV-1041", "inv-0041", role, total)
}

#[test]
fn only_admins_and_owners_read_a_law_refusal() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("a.sqlite"));

    for role in ["admin", "owner"] {
        let (status, refusal) = correct(&mut cell, role, "30.00");
        assert_eq!(status, 422, "{role}: {refusal}");
        let reason = &refusal["reason"];
        // The ledger law or the lines law, whichever the kernel checks first:
        // both govern the document, and 30.00 breaks both.
        assert!(
            reason["law"]
                .as_str()
                .is_some_and(|law| LAWS.contains(&law)),
            "{role}: {refusal}"
        );
        assert!(
            reason["subject"].to_string().contains("SCAN-INV-1041"),
            "{role}: {refusal}"
        );
        // The refused total and the values the document holds it against:
        // its booked entry's amount, or every line amount the law summed.
        assert_eq!(reason["values"]["total"], json!(30), "{role}: {refusal}");
        assert!(
            reason["values"]["ledger_entry.amount"] == json!(30.5)
                || reason["values"]["lines.amount"] == json!([18.5, 12]),
            "{role}: {refusal}"
        );
    }

    // A member may call the correction and is refused the same way, without
    // the law, its subject or its values.
    let (status, member) = correct(&mut cell, "member", "30.00");
    let (admin_status, admin) = correct(&mut cell, "admin", "30.00");
    assert_eq!(status, admin_status, "{member}");
    assert_eq!(member["code"], admin["code"], "{member}");
    assert!(member.get("reason").is_none_or(Value::is_null), "{member}");
    let text = member.to_string();
    assert!(
        LAWS.iter().all(|law| !text.contains(law)) && !text.contains("30.5"),
        "{member}"
    );

    // A viewer may not call it: the one opaque denial, no detail.
    let (status, viewer) = correct(&mut cell, "viewer", "30.00");
    assert_eq!(status, 403, "{viewer}");
    assert!(viewer.get("reason").is_none_or(Value::is_null), "{viewer}");
    assert!(
        LAWS.iter().all(|law| !viewer.to_string().contains(law)),
        "{viewer}"
    );

    // Nothing above committed: the consistent correction is the first.
    let (status, receipt) = correct(&mut cell, "admin", "30.50");
    assert_eq!(status, 200, "{receipt}");
    assert_ne!(receipt["outcome"], "refused", "{receipt}");
}

/// A response the Studio refusal walk replays (`fixtures/refusal`), checked
/// against what the cell answers now; `NORN_BLESS=1` rewrites it.
fn retained(name: &str, response: &Response) {
    let document: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    retained_value(
        name,
        &json!({ "status": response.status, "body": document }),
    );
}

/// A document the refusal walk replays, checked against `value`;
/// `NORN_BLESS=1` rewrites it.
fn retained_value(name: &str, value: &Value) {
    let root = root().join("fixtures/refusal");
    let text = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    let file = root.join(name);
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&file, &text).unwrap();
    }
    let kept = std::fs::read_to_string(&file).expect("retained document; bless with NORN_BLESS=1");
    let diff = if kept == text {
        String::new()
    } else {
        kept.lines()
            .zip(text.lines())
            .enumerate()
            .find(|(_, (a, b))| a != b)
            .map_or_else(
                || {
                    format!(
                        " (kept={} bytes/{} lines, actual={} bytes/{} lines)",
                        kept.len(),
                        kept.lines().count(),
                        text.len(),
                        text.lines().count()
                    )
                },
                |(index, (expected, actual))| {
                    format!(
                        " (line {}: kept={expected:?}, actual={actual:?})",
                        index + 1
                    )
                },
            )
    };
    assert!(
        kept == text,
        "{name} differs from the cell's output{diff}; review it and rerun with NORN_BLESS=1"
    );
}

/// The documents Studio's refusal panel replays are the cell's own: the
/// scanned invoice, its printed lines and their reads for an admin (who reads
/// the refusal's law and values) and a member (who gets the redacted
/// refusal), the actions each may call on it, what each declared role may
/// read and call on scanned documents, each role's refusal of the
/// inconsistent correction, the admin's admitted correction that follows,
/// and the cell's definitions.
#[test]
fn retained_refusal_documents_are_the_cells_own() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("a.sqlite"));
    let record = "/v1/objects/docs.ScannedDocument/SCAN-INV-1041";
    // The inconsistent correction each role sends: a total the printed lines do not sum to.
    let refused = json!({ "input": { "id": "SCAN-INV-1041", "currency": "USD", "total": "30.00",
                                     "correction_reason": "typo",
                                     "correction_evidence": "SCAN-INV-1041~total" } });
    retained(
        "definitions.json",
        &cell.read("admin", "/v1/definitions", ""),
    );
    for role in ["admin", "member"] {
        retained(&format!("object.{role}.json"), &cell.read(role, record, ""));
        retained(
            &format!("lineage.{role}.json"),
            &cell.read(role, &format!("{record}/lineage"), ""),
        );
        for leaf in ["links", "history"] {
            retained(
                &format!("{leaf}.{role}.json"),
                &cell.read(role, &format!("{record}/{leaf}"), ""),
            );
        }
        // The printed lines the law sums, each with where its amount was read from.
        for line in ["SCAN-INV-1041~line-1", "SCAN-INV-1041~line-2"] {
            let path = format!("/v1/objects/docs.DocumentLine/{line}");
            retained(
                &format!("{line}.object.{role}.json"),
                &cell.read(role, &path, ""),
            );
            for leaf in ["links", "lineage"] {
                retained(
                    &format!("{line}.{leaf}.{role}.json"),
                    &cell.read(role, &format!("{path}/{leaf}"), ""),
                );
            }
        }
        retained(
            &format!("findings.{role}.json"),
            &cell.read(role, &format!("{record}/findings"), ""),
        );
        retained(
            &format!("actions.{role}.json"),
            &cell.read(
                role,
                "/v1/actions",
                "&objectKind=docs.ScannedDocument&objectId=SCAN-INV-1041",
            ),
        );
        retained(
            &format!("access.{role}.json"),
            &cell.read(role, "/v1/access", ""),
        );
        retained(
            &format!("type-access.{role}.json"),
            &cell.read(role, "/v1/access", "&objectType=docs.ScannedDocument"),
        );
        let body = json!({ "idempotencyKey": format!("inv-0041-{role}-30.00"), "input": refused["input"] });
        retained(
            &format!("refusal.{role}.json"),
            &cell.call(
                &format!("/v1/actions/{CORRECT}"),
                &user(role),
                &body.to_string(),
            ),
        );
    }
    // The admin's next send, with the total the lines sum to: the cell admits it.
    let body = json!({ "idempotencyKey": "inv-0041-admin-30.50",
        "input": { "id": "SCAN-INV-1041", "currency": "USD", "total": "30.50",
                   "correction_reason": "typo",
                   "correction_evidence": "SCAN-INV-1041~total" } });
    // The inputs each answer was recorded for: the replay answers a call only
    // when its whole input is one of them.
    retained_value(
        "requests.json",
        &json!({ "refusal": refused["input"], "receipt": body["input"] }),
    );
    retained(
        "receipt.admin.json",
        &cell.call(
            &format!("/v1/actions/{CORRECT}"),
            &user("admin"),
            &body.to_string(),
        ),
    );
}
