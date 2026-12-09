use super::*;

const SECTION: &str = r#"{"kind":"section","section":{"sectionId":"well","kind":"section","label":{"en":"Well"},"fields":[],"order":2}}"#;
const REFUSED: &str = r#"/payload/ux/pages/0/machine/transitions/3/target = "browsing""#;

#[rustfmt::skip]
fn page(edits: &str) -> Vec<Diagnostic> { coded(edits, &[]) }
#[rustfmt::skip]
fn coded(edits: &str, codes: &[&str]) -> Vec<Diagnostic> { let mut doc = machine_widget(approve_machine()); patches(&mut doc, edits); supported(doc, order_entity(), codes) }
#[rustfmt::skip]
fn supported(widget: Value, order: Value, codes: &[&str]) -> Vec<Diagnostic> {
    let mut action = action_artifact(); if !codes.is_empty() { action.at_mut("payload").set("uiEffects", json!({"effectsVersion": "0.1", "errorCodes": codes})); }
    findings_with_support(widget, vec![order, customer_entity(), action], &[]).into_iter().filter(|f| f.artifact_id.as_deref() == Some(WIDGET_ID)).collect()
}
#[rustfmt::skip]
fn wide(count: usize) -> Vec<Diagnostic> {
    let (mut order, mut doc) = (order_entity(), machine_widget(approve_machine())); let ids: Vec<String> = (0..count).map(|i| format!("wide_{i:04}")).collect();
    order.at_mut("payload").at_mut("objectType").at_mut("properties").as_array_mut().req("properties").extend(ids.iter().map(|id| json!({"id": id, "type": {"kind": "text"}})));
    doc.pointer_mut("/payload/ux/pages/0/root/children/0/component/fields").and_then(Value::as_array_mut).req("fields").extend(ids.iter().map(|id| json!({"bindingId": "orders", "propertyId": id})));
    doc.pointer_mut("/payload/ux/fields").and_then(Value::as_array_mut).req("fields").extend(ids.iter().enumerate().map(|(i, id)| json!({"control": "text", "fieldId": format!("wide-{i:04}"), "label": {"en": format!("Wide {i}")}, "target": {"kind": "property", "property": {"bindingId": "orders", "propertyId": id}}})));
    let found = supported(doc, order, &[]); assert!(found.is_empty(), "{found:#?}"); found
}

#[test]
#[rustfmt::skip]
fn each_ui_law_refuses_its_witness_and_admits_the_clean_page() {
    let well = |inner: &str| format!(r#"/payload/ux/pages/0/root/children/- = {{"nodeId":"well","component":{SECTION},"children":[{inner}]}}"#);
    let inner = format!(r#"{{"nodeId":"inner","component":{SECTION},"children":[]}}"#);
    let wrap = |component: &str| format!(r#"{{"nodeId":"wrap","component":{component},"children":[{inner}]}}"#); let (detail, form) = (wrap(r#"{"kind":"detail","dataBindingId":"customer-detail"}"#), wrap(r#"{"kind":"form","formId":"approve-form"}"#));
    let operation = format!(r#"{REFUSED} ; /payload/ux/pages/0/machine/states/1/awaits = {{"kind":"operation","operationId":"evaluateQuestion"}}"#);
    let entry = r#"/payload/ux/catalog = [{"entryId":"money","label":{"en":"Money"},"trust":"contract_checked","renders":"number"DENSITY}]"#;
    let awaits = |operation: &str| page(&format!(r#"/payload/ux/pages/0/machine/states/1/awaits = {{"kind":"operation","operationId":"{operation}"}}"#));
    let subscribes = |bindings: &[&str]| bindings.iter().fold(String::new(), |edits, binding| edits + &format!(r#" ; /payload/ux/pages/0/machine/events/- = {{"eventId":"live-{binding}","source":{{"kind":"subscription","bindingId":"{binding}"}}}}"#));
    let placed = |pages: &[usize]| pages.iter().fold(r#"/payload/ux/actionPlacements/- = {"placementId":"approve-banner","bindingId":"approve","label":{"en":"Approve"},"location":"toolbar","order":2,"selectionInputMapping":{},"confirmation":{"severity":"safe","strength":"none"},"handlers":[{"kind":"error_banner","codes":["denied","authz.denied","scope.denied"]}]}"#.to_owned(), |edits, i| edits + &format!(r#" ; /payload/ux/pages/{i}/root/children/- = {{"nodeId":"approve-banner-node","component":{{"kind":"action","placementId":"approve-banner"}},"children":[]}}"#));
    let elsewhere = |page_index: usize| format!("{REFUSED} ; {}", placed(&[page_index]));
    let hosted = |banners: &[usize]| format!(r#"/payload/ux/catalog = [{{"entryId":"approver","label":{{"en":"Approver"}},"trust":"native"}}] ; /payload/ux/catalog/0/machine = @machine /payload/ux/pages/0/machine ; /payload/ux/pages/0/machine = - ; /payload/ux/catalog/0/machine/transitions/3/target = "browsing" ; /payload/ux/pages/0/root/children/- = {{"nodeId":"approver-0","component":{{"kind":"catalog","entry":{{"entryId":"approver"}}}},"children":[]}} ; /payload/ux/pages/1/root/children/- = {{"nodeId":"approver-1","component":{{"kind":"catalog","entry":{{"entryId":"approver"}}}},"children":[]}} ; {}"#, placed(banners));
    let banner = |codes: &str| format!(r#"{REFUSED} ; /payload/ux/forms/0/submit/handlers = [{{"kind":"error_banner","codes":{codes}}}]"#);
    for (code, found, refused) in [
        ("ui.ifc.unmasked_secret", ui_sdk_laws::handled(json!(["exact"]), json!([])), true), ("ui.ifc.unmasked_secret", ui_sdk_laws::handled(json!(["exact"]), json!(["masked"])), false),
        ("ui.authz.raw_cell_fetch", awaits("callAction"), true), ("ui.authz.raw_cell_fetch", awaits("scenarioAction"), true), ("ui.authz.raw_cell_fetch", awaits("scenarioObjects"), true),
        ("ui.authz.raw_cell_fetch", awaits("decide"), true), ("ui.authz.raw_cell_fetch", awaits("startRun"), true), ("ui.authz.raw_cell_fetch", awaits("evaluateQuestion"), false),
        ("ui.action.unwired", page(r#"/payload/ux/actionPlacements/0/bindingId = "gone""#), true), ("ui.action.unwired", page(""), false),
        ("ui.action.missing_refusal_surface", page(REFUSED), true), ("ui.action.missing_refusal_surface", page(&operation), true), ("ui.action.missing_refusal_surface", page(&format!(r#"{operation} ; /payload/ux/pages/0/root/handlers = [{{"kind":"outcome_surface","states":["failure"]}}]"#)), false),
        ("ui.action.missing_refusal_surface", page(&banner(r#"["authz.denied","scope.denied"]"#)), false), ("ui.action.missing_refusal_surface", page(&banner(r#"["other"]"#)), true),
        ("ui.action.missing_refusal_surface", coded(&hosted(&[0]), &["denied"]), true), ("ui.action.missing_refusal_surface", coded(&hosted(&[0, 1]), &["denied"]), false),
        ("ui.action.missing_refusal_surface", coded(&elsewhere(1), &["denied"]), true), ("ui.action.missing_refusal_surface", coded(&elsewhere(0), &["denied"]), false),
        ("ui.action.missing_refusal_surface", coded(&banner(r#"["other"]"#), &["denied"]), true), ("ui.action.missing_refusal_surface", coded(&banner(r#"["denied","authz.denied","scope.denied"]"#), &["denied"]), false),
        ("ui.claim.unconfirmed_consume", page(r#"/payload/ux/forms/0/submit/confirmation = {"severity":"irreversible","strength":"click"}"#), true), ("ui.claim.unconfirmed_consume", page(""), false),
        ("ui.copy.no_raw_ids", page(r#"/payload/ux/fields/1/label = {"en":"order_status"}"#), true), ("ui.copy.no_raw_ids", page(r#"/payload/ux/fields/1/label = {"en":"Order status"}"#), false),
        ("ui.dup.fact", page(r#"/payload/ux/pages/0/root/children/0/component/fields/- = {"bindingId":"orders","propertyId":"status"}"#), true), ("ui.dup.fact", page(""), false), ("ui.dup.fact", wide(1_500), false),
        ("ui.chrome.nested_cards", page(&well(&inner)), true), ("ui.chrome.nested_cards", page(&well("")), false), ("ui.chrome.nested_cards", page(&well(&detail)), true), ("ui.chrome.nested_cards", page(&well(&form)), true), ("ui.chrome.nested_cards", page(&format!("/payload/ux/pages/0/root/children/- = {detail}")), false),
        ("ui.empty.missing_state", page(&subscribes(&["orders"])), true), ("ui.empty.missing_state", page(&subscribes(&["customer-detail"])), false), ("ui.empty.missing_state", page(&format!(r#"/payload/ux/pages/0/root/children/0/component/states = ["loading","empty","unavailable"]{}"#, subscribes(&["orders", "customer-detail"]))), false),
        ("ui.tier.custom_contract", page(&entry.replace("DENSITY", "")), true), ("ui.tier.custom_contract", page(&entry.replace("DENSITY", r#","density":"scan""#)), false),
    ] {
        let hit = found.iter().any(|f| f.code.as_str() == code && f.witness.is_some());
        let refusal = found.iter().any(|f| f.code.as_str() == "verification.analysis.refused");
        assert_eq!((hit, refusal), (refused, false), "{code}: {found:#?}");
    }
}

#[test]
#[rustfmt::skip]
fn a_composed_page_refuses_a_placed_catalog_entry_that_calls_an_undeclared_binding() {
    for (binding, refused) in [("approve", false), ("renamed", true)] {
        let (mut base, mut tiles) = (fixture("catalog-page"), fixture("machine"));
        patches(&mut tiles, &format!(r#"/artifactId = "commerce.widget.tiles" ; /payload/widgetId = "commerce.widget.tiles" ; /payload/ux/catalog = [{{"entryId":"approver","label":{{"en":"Approver"}},"trust":"native"}}] ; /payload/ux/catalog/0/machine = @machine /payload/ux/pages/0/machine ; /payload/ux/pages/0/machine = - ; /payload/ux/actionBindings/0/bindingId = "{binding}""#)); patches(&mut base, r#"/dependencies/- = {"artifactId":"commerce.widget.tiles","kind":"widget","required":true,"version":"0.1.0"} ; /payload/ux/pages/0/root/children/1/component/entry = {"entryId":"approver","widget":{"id":"commerce.widget.tiles","version":"0.1.0"}}"#);
        let found = findings_with_support(fixture("composed"), vec![order_entity(), customer_entity(), action_artifact()], &[base, tiles]); assert_eq!(found.iter().any(|f| f.message.contains("composed widget page")), refused, "{binding}: {found:#?}");
    }
}
