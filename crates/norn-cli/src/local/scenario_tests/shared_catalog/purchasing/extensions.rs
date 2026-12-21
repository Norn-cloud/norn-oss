use serde_json::json;

use super::super::customization::check_modules;
use super::{
    PURCHASE_REQUEST, PURCHASING_TS, REQUEST_LAWS, REQUEST_WRITERS, Result, SUPPLIER, arr_at,
    assert_currency_unproved, assert_linked_proof, assert_purchasing_proved,
    assert_supplier_proved, object_row,
};

const EXTENSION_WRITERS: [&str; 5] = [
    "purchasing.request_approve",
    "purchasing.request_create",
    "purchasing.request_reject",
    "purchasing.request_submit",
    "workflow.set_currency",
];

fn workflow_ts(guarded: bool) -> String {
    let (decl, refusal, refuse) = if guarded {
        (
            "export const CurrencyChanged = Norn.refusal(workflow, { code: \"currency_changed\" })\n",
            "refusal: [CurrencyChanged], ",
            "refuse: [Norn.refuseIf(ctx.request.currency !== ctx.input.currency, CurrencyChanged)], ",
        )
    } else {
        ("", "", "")
    };
    format!(
        "import {{ Norn, T }} from \"@norn/authoring/v2\"\n\
import {{ PurchaseRequest }} from \"./purchasing\"\n\
export const workflow = Norn.domain({{ namespace: \"workflow\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"workflow.edits\" }})\n\
{decl}export const setCurrency = Norn.action(workflow, {{ id: \"set_currency\", pins: {{ request: PurchaseRequest }}, {refusal}input: {{ currency: T.enum([\"EGP\", \"USD\"]) }}, decide: (ctx) => ({{ {refuse}write: {{ request: {{ currency: ctx.input.currency }} }} }}) }})\n\
export const edits = Norn.access(workflow, {{ id: \"edits\", roles: [\"workflow_editor\"], grants: {{ workflow_editor: [setCurrency] }} }})\n"
    )
}

#[test]
fn workflow_extension_proves_guarded_and_revokes_unguarded_currency_writer() -> Result<()> {
    let prove = |report, writers: &[&str]| {
        assert_linked_proof(
            report,
            PURCHASE_REQUEST,
            writers,
            &REQUEST_LAWS,
            ("supplier", SUPPLIER),
            None,
        )
    };
    let check_ext = |guarded| {
        let workflow = workflow_ts(guarded);
        check_modules(&[
            ("purchasing.ts", PURCHASING_TS),
            ("workflow.ts", workflow.as_str()),
        ])
    };
    let baseline = check_modules(&[("purchasing.ts", PURCHASING_TS)])?;
    let (_, supplier_certs) = assert_purchasing_proved(&baseline)?;
    let (base_digest, _) = assert_supplier_proved(&baseline)?;
    let base = prove(&baseline, &REQUEST_WRITERS)?;

    let unguarded = check_ext(false)?;
    assert_currency_unproved(&unguarded, &EXTENSION_WRITERS, &supplier_certs)?;
    let unguarded_digest = assert_supplier_proved(&unguarded)?.0;
    assert_ne!(unguarded_digest, base_digest);

    let guarded = check_ext(true)?;
    assert_eq!(guarded.get("admitted"), Some(&json!(true)), "{guarded}");
    assert_eq!(
        guarded.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let (guarded_digest, guarded_certs) = assert_supplier_proved(&guarded)?;
    assert_eq!(guarded_certs, supplier_certs);
    assert_ne!(guarded_digest, base_digest);
    assert_ne!(guarded_digest, unguarded_digest);
    let proof = prove(&guarded, &EXTENSION_WRITERS)?;
    assert!(proof.model_digests.values().all(|d| d != &guarded_digest));
    assert_eq!(proof.binding_digest, base.binding_digest);
    for law in REQUEST_LAWS {
        assert_ne!(
            proof.model_digests.get(law),
            base.model_digests.get(law),
            "{law}"
        );
    }
    let linked = object_row(&guarded, PURCHASE_REQUEST)?.pointer("/analysis/linkedFields");
    assert_eq!(linked, Some(&json!(["currency"])));
    assert_eq!(arr_at(&guarded, "/grades/grades")?.len(), 3);
    Ok(())
}
