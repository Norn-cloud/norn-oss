use super::{approve_machine, machine_widget, patches, ui_sdk_laws::handled, widget_findings};
use norn_checker::Diagnostic;
use serde_json::json;

const SECTION: &str = r#"{"kind":"section","section":{"sectionId":"well","kind":"section","label":{"en":"Well"},"fields":[],"order":2}}"#;
const DENY: &str =
    r#" ; /payload/ux/forms/0/submit/handlers = [{"kind":"error_banner","codes":["denied"]}]"#;

fn page(edits: &str) -> Vec<Diagnostic> {
    let mut doc = machine_widget(approve_machine());
    patches(&mut doc, edits);
    widget_findings(doc)
}

fn awaits(operation: &str) -> Vec<Diagnostic> {
    page(&format!(
        r#"/payload/ux/pages/0/machine/states/1/awaits = {{"kind":"operation","operationId":"{operation}"}}"#
    ))
}

#[rustfmt::skip]
fn rows() -> [(&'static str, Vec<Diagnostic>, bool); 20] {
    let well = |inner: &str| format!(r#"/payload/ux/pages/0/root/children/- = {{"nodeId":"well","component":{SECTION},"children":[{inner}]}}"#);
    let inner = format!(r#"{{"nodeId":"inner","component":{SECTION},"children":[]}}"#);
    let refused = r#"/payload/ux/pages/0/machine/transitions/3/target = "browsing""#;
    let entry = r#"/payload/ux/catalog = [{"entryId":"money","label":{"en":"Money"},"trust":"contract_checked","renders":"number"DENSITY}]"#;
    [
        ("ui.ifc.unmasked_secret", handled(json!(["exact"]), json!([])), true),
        ("ui.ifc.unmasked_secret", handled(json!(["exact"]), json!(["masked"])), false),
        ("ui.authz.raw_cell_fetch", awaits("callAction"), true),
        ("ui.authz.raw_cell_fetch", awaits("decideDecision"), false),
        ("ui.action.unwired", page(r#"/payload/ux/actionPlacements/0/bindingId = "gone""#), true),
        ("ui.action.unwired", page(""), false),
        ("ui.action.missing_refusal_surface", page(refused), true),
        ("ui.action.missing_refusal_surface", page(&format!("{refused}{DENY}")), false),
        ("ui.claim.unconfirmed_consume", page(r#"/payload/ux/forms/0/submit/confirmation = {"severity":"irreversible","strength":"click"}"#), true),
        ("ui.claim.unconfirmed_consume", page(""), false),
        ("ui.copy.no_raw_ids", page(r#"/payload/ux/fields/1/label = {"en":"order_status"}"#), true),
        ("ui.copy.no_raw_ids", page(r#"/payload/ux/fields/1/label = {"en":"Order status"}"#), false),
        ("ui.dup.fact", page(r#"/payload/ux/pages/0/root/children/0/component/fields/- = {"bindingId":"orders","propertyId":"status"}"#), true),
        ("ui.dup.fact", page(""), false),
        ("ui.chrome.nested_cards", page(&well(&inner)), true),
        ("ui.chrome.nested_cards", page(&well("")), false),
        ("ui.empty.missing_state", page(r#"/payload/ux/pages/0/machine/events/- = {"eventId":"live","source":{"kind":"subscription","bindingId":"order-customers"}}"#), true),
        ("ui.empty.missing_state", page(""), false),
        ("ui.tier.custom_contract", page(&entry.replace("DENSITY", "")), true),
        ("ui.tier.custom_contract", page(&entry.replace("DENSITY", r#","density":"scan""#)), false),
    ]
}

#[test]
fn each_ui_law_refuses_its_witness_and_admits_the_clean_page() {
    for (code, found, refused) in rows() {
        let hit = found
            .iter()
            .any(|f| f.code.as_str() == code && f.witness.is_some());
        assert_eq!(hit, refused, "{code}: {found:#?}");
    }
}
