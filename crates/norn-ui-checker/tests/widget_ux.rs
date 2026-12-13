//! Admission for Widget UX documents and their artifact dependencies.

use crate::{JsonAt, TestMust};
use norn_checker::Diagnostic;
use norn_ir::ArtifactEnvelope;
use norn_ui_checker::check_artifact_set;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const WIDGET_ID: &str = "commerce.widget.orders";

fn j(raw: &str) -> Value {
    serde_json::from_str(raw).req(raw)
}

fn widget() -> Value {
    j(include_str!(
        "../../../fixtures/ir/ux-orders-customer.widget.json"
    ))
}

fn envelope(value: Value) -> ArtifactEnvelope {
    serde_json::from_value(value).req("artifact envelope")
}

fn approve_machine() -> Value {
    j(include_str!(
        "../../../fixtures/ui/orders-approve.machine.json"
    ))
}

fn machine_widget(machine: Value) -> Value {
    let mut doc = widget();
    patches(
        &mut doc,
        r#"/payload/ux/pages/0/view = {"kind":"collection","subject":{"kind":"object_type","object":{"id":"commerce.Order.entity","version":"0.1.0"}}} ; /payload/ux/pages/0/root/children/0/behaviors = ["selection/selection-model","focus/roving-focus"]"#,
    );
    doc.pointer_mut("/payload/ux/pages/0")
        .req("orders page")
        .set("machine", machine);
    doc
}

fn edit(mut machine: Value, change: impl FnOnce(&mut Value)) -> Value {
    change(&mut machine);
    machine_widget(machine)
}

fn drop_transition(machine: &mut Value, id: &str) {
    machine
        .at_mut("transitions")
        .as_array_mut()
        .req("transitions")
        .retain(|t| t.at("transitionId") != id);
}

fn artifact(id: &str, name: &str, kind: &str, payload: &Value) -> Value {
    crate::artifact(
        kind,
        id,
        id.split('.').next().req("namespace"),
        name,
        payload,
    )
}

fn entity(id: &str, name: &str, key: &str, props: &str, links: &str) -> Value {
    artifact(
        id,
        name,
        "entity",
        &json!({
            "entityVersion": "2.0", "objectType": {
                "name": name, "properties": j(props), "links": j(links),
                "identity": [{"name": "primary", "properties": [key]}]
            }
        }),
    )
}

fn order_entity() -> Value {
    entity(
        "commerce.Order.entity",
        "commerce.Order",
        "order_id",
        r#"[
        {"id":"order_id","type":{"kind":"text"}},
        {"id":"order_number","type":{"kind":"text"},"constraints":{"maxLength":20}},
        {"id":"customer_number","type":{"kind":"text"}},
        {"id":"status","type":{"kind":"text"}},
        {"id":"revision","type":{"kind":"integer"}},
        {"id":"is_priority","type":{"kind":"boolean"}},
        {"id":"optional_note","type":{"kind":"text"},"constraints":{"nullable":true}}
    ]"#,
        r#"[{"id":"customer","target":"crm.Customer","cardinality":{"to":"one","from":"many"}}]"#,
    )
}

fn customer_entity() -> Value {
    entity(
        "crm.Customer.entity",
        "crm.Customer",
        "customer_number",
        r#"[
        {"id":"customer_number","type":{"kind":"text"}},
        {"id":"display_name","type":{"kind":"text"}},
        {"id":"revision","type":{"kind":"text"}}
    ]"#,
        "[]",
    )
}

fn action_artifact() -> Value {
    artifact(
        "commerce.order.approve.action",
        "Approve order",
        "action",
        &j(r#"{
        "actionId":"commerce.order.approve","scopeRequired":["orgId","environmentId"],
        "idempotent":true,"ledgered":true,"ledgerCategory":"commerce.order",
        "inputSchema":{"type":"object","properties":{
            "orderId":{"type":"string"},"reason":{"type":"string"},"note":{"type":"string"},
            "comment":{"type":["string","null"]},"expectedVersion":{"type":"integer"},
            "metadata":{"type":"object","properties":{"source":{"type":"string"},"ticket":{"type":"string"}},"required":["source"],"additionalProperties":false}
        },"required":["orderId","reason"],"additionalProperties":false},
        "outputSchema":{"type":"object","properties":{},"additionalProperties":false}
    }"#),
    )
}

fn support_artifacts() -> Vec<Value> {
    vec![order_entity(), customer_entity(), action_artifact()]
}

fn diagnose(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_artifact_set(artifacts, &crate::context(base, &BTreeSet::new()))
}

fn findings_with_support(
    widget: Value,
    mut support: Vec<Value>,
    base: &[Value],
) -> Vec<Diagnostic> {
    support.push(widget);
    let inputs: Vec<_> = support.into_iter().map(envelope).collect();
    let imports: Vec<_> = base.iter().cloned().map(envelope).collect();
    diagnose(&inputs, &imports)
}

fn widget_findings(widget: Value) -> Vec<Diagnostic> {
    findings_with_support(widget, support_artifacts(), &[])
        .into_iter()
        .filter(|f| f.artifact_id.as_deref() == Some(WIDGET_ID))
        .collect()
}

fn patches(doc: &mut Value, edits: &str) {
    for spec in edits
        .lines()
        .flat_map(|line| line.split(" ; "))
        .filter(|s| !s.is_empty())
    {
        let (path, raw) = spec.split_once(" = ").req(spec);
        let (parent, member) = path.rsplit_once('/').req(path);
        let target = doc.pointer_mut(parent).req(path);
        let value = || match raw.strip_prefix('@') {
            Some(reference) => {
                let (name, pointer) = reference.split_once(' ').unwrap_or((reference, ""));
                fixture(name).pointer(pointer).req(reference).clone()
            }
            None => j(raw),
        };
        if let Some(items) = target.as_array_mut() {
            if member == "-" {
                items.push(value());
            } else {
                let index = member.parse::<usize>().req(path);
                if raw == "-" {
                    drop(items.remove(index));
                } else {
                    *items.get_mut(index).req(path) = value();
                }
            }
        } else {
            let key = member.replace("~1", "/").replace("~0", "~");
            if raw == "-" {
                drop(target.as_object_mut().req(path).remove(&key).req(path));
            } else {
                target.set(&key, value());
            }
        }
    }
}

fn wide_order() -> Value {
    let mut order = order_entity();
    let properties = order
        .pointer_mut("/payload/objectType/properties")
        .req("order properties")
        .as_array_mut()
        .req("property list");
    for i in 0..100 {
        properties.push(json!({"id": format!("extra_field_{i:03}"), "type": {"kind":"text"}}));
    }
    order
}
fn fixture(name: &str) -> Value {
    match name {
        "approve" => action_artifact(),
        "customer" => customer_entity(),
        "decision" => j(include_str!(
            "../../../fixtures/ui/decision-sheet.widget.json"
        )),
        "machine" => machine_widget(approve_machine()),
        "order" => order_entity(),
        "orders" => widget(),
        "record" => j(include_str!(
            "../../../registry/studio/artifacts/norn.studio.record.widget.json"
        )),
        "baseline" => {
            let mut doc = artifact(
                "commerce.widget.baseline",
                "Baseline widget",
                "widget",
                &j(r#"{
"actionBindings":[],
"dataDependencies":[],
"permissions":[],
"ux":{"actionBindings":[],"actionPlacements":[],"dataBindings":[{"bindingId":"orders","object":{"id":"crm.Customer.entity","version":"0.1.0"},"query":{"key":[{"propertyId":"customer_number","value":{"kind":"literal","value":"C-001"}}],"kind":"object_detail"}}],"fields":[{"control":"text","fieldId":"baseline-revision-field","label":{"en":"Revision"},"target":{"kind":"property","property":{"bindingId":"orders","propertyId":"revision"}}}],"forms":[],"navigationItems":[],"overrides":[],"pages":[{"contextParams":[],"name":"Baseline","pageId":"baseline-page","root":{"children":[],"component":{"fieldId":"baseline-revision-field","kind":"field"},"nodeId":"baseline-root","semanticId":"baseline-revision"}}],"uxVersion":"0.1"},
"viewStates":[{"kind":"ready","stateId":"ready"}],
"widgetId":"commerce.widget.baseline",
"widgetVersion":"0.1"
}"#),
            );
            doc.set("dependencies", j(r#"[{"artifactId":"crm.Customer.entity","kind":"entity","required":true,"version":"0.1.0"}]"#));
            doc
        }
        "row-child" => artifact(
            "commerce.OrderItem.entity",
            "commerce.OrderItem",
            "entity",
            &j(r#"{
"entityVersion":"2.0",
"objectType":{"identity":[{"name":"primary","properties":["row_id"]}],"links":[],"name":"commerce.OrderItem","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"item_code","type":{"kind":"text"},"constraints":{"maxLength":20}},{"id":"quantity","type":{"kind":"integer"}},{"constraints":{"nullable":true},"id":"optional_note","type":{"kind":"text"}}]}
}"#),
        ),
        "create-rows" => {
            let mut doc = artifact(
                "commerce.order.create-with-rows.action",
                "commerce.order.create-with-rows",
                "action",
                &j(r#"{
"actionId":"commerce.order.create-with-rows",
"effectProgram":{"collections":[{"id":"items"}],"entityArtifactId":"commerce.Order.entity","entityArtifactVersion":"0.1.0","kind":"mutate_parent_with_rows","objectIdField":"orderId","objectKind":"commerce.Order","parentValuesField":"parent","parentVersionField":"expectedParentVersion","rowOpsField":"rows"},
"idempotent":true,
"inputSchema":{"additionalProperties":false,"properties":{"expectedParentVersion":{"type":"string"},"orderId":{"type":"string"},"parent":{"type":["null","boolean","number","string","array","object"]},"rows":{"type":["null","boolean","number","string","array","object"]}},"required":["orderId","parent","rows","expectedParentVersion"],"type":"object"},
"ledgerCategory":"commerce.order",
"ledgered":true,
"outputSchema":{"additionalProperties":false,"properties":{},"type":"object"},
"scopeRequired":["orgId","environmentId"],
"writes":[{"change":"created","entityKind":"commerce.Order"},{"change":"modified","entityKind":"commerce.Order"},{"change":"created","entityKind":"commerce.OrderItem"},{"change":"modified","entityKind":"commerce.OrderItem"},{"change":"deleted","entityKind":"commerce.OrderItem"}]
}"#),
            );
            doc.set("dependencies", j(r#"[{"artifactId":"commerce.Order.entity","kind":"entity","required":true,"version":"0.1.0"},{"artifactId":"commerce.OrderItem.entity","kind":"entity","required":true,"version":"0.1.0"}]"#));
            doc
        }
        "wide-order" => wide_order(),
        "rows" => {
            let mut value = widget();
            patches(&mut value, ROW_EDITS);
            value
        }
        _ => {
            let (seed, edits) = FIXTURE_RECIPES
                .lines()
                .filter_map(|row| row.split_once(" | "))
                .find_map(|(key, rest)| (key == name).then_some(rest))
                .req(name)
                .split_once(" | ")
                .req(name);
            let mut value = fixture(seed);
            patches(&mut value, edits);
            value
        }
    }
}

const ROW_EDITS: &str = r#"
/dependencies/- = {"artifactId":"commerce.OrderItem.entity","kind":"entity","required":true,"version":"0.1.0"}
/dependencies/- = {"artifactId":"commerce.order.create-with-rows.action","kind":"action","required":true,"version":"0.1.0"}
/dependencies/- = {"artifactId":"commerce.order.edit-with-rows.action","kind":"action","required":true,"version":"0.1.0"}
/payload/ux/actionBindings/- = {"action":{"id":"commerce.order.create-with-rows.action","version":"0.1.0"},"bindingId":"create-order-rows","inputMapping":{"expectedParentVersion":"\"0\"","orderId":"input.draft.orderId","parent":"input.draft.parent","rows":"input.draft.rows"},"inputs":{"draftFormId":"create-order-form"},"requiredCapability":"commerce.order.write"}
/payload/ux/actionBindings/- = {"action":{"id":"commerce.order.edit-with-rows.action","version":"0.1.0"},"bindingId":"edit-order-rows","inputMapping":{"expectedParentVersion":"input.recordVersion","orderId":"input.recordKey","parent":"input.draft.parent","rows":"input.draft.rows"},"inputs":{"draftFormId":"edit-order-form","recordBindingId":"edit-order-detail"},"requiredCapability":"commerce.order.write"}
/payload/ux/dataBindings/- = {"bindingId":"edit-order-detail","object":{"id":"commerce.Order.entity","version":"0.1.0"},"query":{"key":[{"propertyId":"order_id","value":{"kind":"literal","value":"ORD-1"}}],"kind":"object_detail"}}
/payload/ux/dataBindings/- = {"bindingId":"edit-order-items","object":{"id":"commerce.OrderItem.entity","version":"0.1.0"},"query":{"kind":"link_traversal","linkId":"items","maxDepth":1,"maxRows":3,"page":{"maxSize":3,"size":3},"sourceBindingId":"edit-order-detail"}}
/payload/ux/fields/- = {"control":"text","fieldId":"create-order-id","label":{"en":"Order id"},"target":{"formId":"create-order-form","inputName":"orderId","kind":"form_input"}}
/payload/ux/fields/- = {"control":"text","fieldId":"create-order-number","label":{"en":"Order number"},"target":{"formId":"create-order-form","inputName":"parent","kind":"parent_property","propertyId":"order_number"}}
/payload/ux/fields/- = {"control":"text","fieldId":"create-parent-order-id","label":{"en":"Stored order id"},"target":{"formId":"create-order-form","inputName":"parent","kind":"parent_property","propertyId":"order_id"}}
/payload/ux/fields/- = {"control":"text","fieldId":"create-parent-customer","label":{"en":"Customer number"},"target":{"formId":"create-order-form","inputName":"parent","kind":"parent_property","propertyId":"customer_number"}}
/payload/ux/fields/- = {"control":"text","fieldId":"create-parent-status","label":{"en":"Status"},"target":{"formId":"create-order-form","inputName":"parent","kind":"parent_property","propertyId":"status"}}
/payload/ux/fields/- = {"control":"number","fieldId":"create-parent-revision","label":{"en":"Revision"},"target":{"formId":"create-order-form","inputName":"parent","kind":"parent_property","propertyId":"revision"}}
/payload/ux/fields/- = {"control":"checkbox","fieldId":"create-parent-priority","label":{"en":"Priority"},"target":{"formId":"create-order-form","inputName":"parent","kind":"parent_property","propertyId":"is_priority"}}
/payload/ux/fields/- = {"control":"text","fieldId":"create-item-code","label":{"en":"Item code"},"target":{"collectionId":"items","formId":"create-order-form","kind":"child_row_property","propertyId":"item_code"}}
/payload/ux/fields/- = {"control":"number","fieldId":"create-item-quantity","label":{"en":"Quantity"},"target":{"collectionId":"items","formId":"create-order-form","kind":"child_row_property","propertyId":"quantity"}}
/payload/ux/fields/- = {"control":"text","fieldId":"edit-order-number","label":{"en":"Order number"},"target":{"formId":"edit-order-form","inputName":"parent","kind":"parent_property","propertyId":"order_number"}}
/payload/ux/fields/- = {"control":"text","fieldId":"edit-item-code","label":{"en":"Item code"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"item_code"}}
/payload/ux/fields/- = {"control":"number","fieldId":"edit-item-quantity","label":{"en":"Quantity"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"quantity"}}
/payload/ux/fields/- = {"control":"text","fieldId":"edit-item-note","label":{"en":"Note"},"readOnlyWhen":{"expression":"input.row.item_code == \"LOCKED\"","inputs":{"rowGridId":"edit-order-grid"}},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"optional_note"}}
/payload/ux/forms/- = {"formId":"create-order-form","inputNames":["orderId","parent","rows"],"mode":"create","submit":{"confirmation":{"severity":"destructive","strength":"click"},"label":{"en":"Create order"}},"submitBindingId":"create-order-rows"}
/payload/ux/forms/- = {"dataBindingId":"edit-order-detail","formId":"edit-order-form","inputNames":["parent","rows"],"mode":"edit","submit":{"confirmation":{"severity":"destructive","strength":"click"},"label":{"en":"Save order"}},"submitBindingId":"edit-order-rows"}
/payload/ux/pages/0/root/children/- = {"children":[{"children":[],"component":{"fieldId":"create-order-id","kind":"field"},"nodeId":"create-order-id-node"},{"children":[],"component":{"fieldId":"create-order-number","kind":"field"},"nodeId":"create-order-number-node"},{"children":[],"component":{"fieldId":"create-parent-order-id","kind":"field"},"nodeId":"create-parent-order-id-node"},{"children":[],"component":{"fieldId":"create-parent-customer","kind":"field"},"nodeId":"create-parent-customer-node"},{"children":[],"component":{"fieldId":"create-parent-status","kind":"field"},"nodeId":"create-parent-status-node"},{"children":[],"component":{"fieldId":"create-parent-revision","kind":"field"},"nodeId":"create-parent-revision-node"},{"children":[],"component":{"fieldId":"create-parent-priority","kind":"field"},"nodeId":"create-parent-priority-node"},{"children":[],"component":{"collectionId":"items","fieldIds":["create-item-code","create-item-quantity"],"formId":"create-order-form","kind":"child_grid","label":{"en":"Items"},"maxRows":3,"orderingKey":"idx","rowOpsInputName":"rows"},"nodeId":"create-order-grid"}],"component":{"formId":"create-order-form","kind":"form"},"nodeId":"create-order-form-node"}
/payload/ux/pages/0/root/children/- = {"children":[],"component":{"dataBindingId":"edit-order-detail","kind":"detail"},"nodeId":"edit-order-detail-node"}
/payload/ux/pages/0/root/children/- = {"children":[{"children":[],"component":{"fieldId":"edit-order-number","kind":"field"},"nodeId":"edit-order-number-node"},{"children":[],"component":{"collectionId":"items","dataBindingId":"edit-order-items","fieldIds":["edit-item-code","edit-item-quantity","edit-item-note"],"formId":"edit-order-form","kind":"child_grid","label":{"en":"Items"},"maxRows":3,"orderingKey":"idx","rowOpsInputName":"rows"},"nodeId":"edit-order-grid"}],"component":{"formId":"edit-order-form","kind":"form"},"nodeId":"edit-order-form-node"}
"#;

const FIXTURE_RECIPES: &str = r#"
catalog | machine | /payload/ux/catalog = [{"behaviors":["platform/announce"],"density":"scan","entryId":"kpi-tile","events":[{"eventId":"drill","payload":[{"fieldId":"period","required":true,"type":"text"}]}],"framework":"foldkit","label":{"ar":"بطاقة مؤشر","en":"KPI tile"},"props":[{"fieldId":"title","required":true,"type":"text"},{"fieldId":"note","required":false,"type":"text"}],"trust":"contract_checked"},{"density":"focus","entryId":"yield-map","events":[{"eventId":"point-selected","payload":[{"fieldId":"siteId","required":true,"type":"text"}]}],"framework":"three","label":{"ar":"خريطة المردود","en":"Yield map"},"props":[{"fieldId":"points","required":true,"type":"json"}],"trust":"opaque_island"},{"entryId":"money","label":{"ar":"مبلغ","en":"Money"},"renders":"number","trust":"native"}] ; /payload/ux/pages/0/machine/events/- = {"eventId":"drill","payload":[{"fieldId":"period","required":true,"type":"text"}],"source":{"emits":"drill","kind":"user","nodeId":"kpi-node"}} ; /payload/ux/pages/0/machine/events/- = {"eventId":"site","payload":[{"fieldId":"siteId","required":true,"type":"text"}],"source":{"emits":"point-selected","kind":"user","nodeId":"map-node"}} ; /payload/ux/pages/0/machine/transitions/- = {"from":"browsing","on":"drill","target":"browsing","transitionId":"drill-browsing"} ; /payload/ux/pages/0/machine/transitions/- = {"from":"browsing","on":"site","target":"browsing","transitionId":"site-browsing"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"entry":{"entryId":"kpi-tile"},"kind":"catalog","props":{"note":"input.fields.lastCode","title":"\"Approvals\""}},"nodeId":"kpi-node"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"entry":{"entryId":"yield-map"},"kind":"catalog","props":{"points":"input.fields.lastCode"}},"nodeId":"map-node"}
rows-display | rows | /payload/ux/fields/10/control = "display" ; /payload/ux/fields/15/control = "display" ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-parent-display-label","label":{"en":"Parent display label"},"target":{"formId":"edit-order-form","inputName":"parent","kind":"parent_property","propertyId":"display_label"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-parent-lifecycle-state","label":{"en":"Parent lifecycle state"},"target":{"formId":"edit-order-form","inputName":"parent","kind":"parent_property","propertyId":"status"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-item-display-label","label":{"en":"Item display label"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"display_label"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-item-lifecycle-state","label":{"en":"Item lifecycle state"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"row_state"}} ; /payload/ux/pages/0/root/children/5/children/1/component/fieldIds = ["edit-item-code","edit-item-quantity","edit-item-note","edit-item-display-label","edit-item-lifecycle-state"] ; /payload/ux/pages/0/root/children/5/children/- = {"children":[],"component":{"fieldId":"edit-parent-display-label","kind":"field"},"nodeId":"edit-parent-display-label-node"} ; /payload/ux/pages/0/root/children/5/children/- = {"children":[],"component":{"fieldId":"edit-parent-lifecycle-state","kind":"field"},"nodeId":"edit-parent-lifecycle-state-node"} ; /payload/ux/semanticAnchors = [{"coveredStates":["draft","approved"],"kind":"lifecycle_badge","lifecycleProperty":"status","objectType":"commerce.Order","slot":"order-status"},{"coveredStates":["draft","archived"],"kind":"lifecycle_badge","lifecycleProperty":"row_state","objectType":"commerce.OrderItem","slot":"item-status"}]
footer | orders | /payload/ux/actionBindings/- = {"action":{"id":"commerce.order.approve.action","version":"0.1.0"},"bindingId":"approve-secondary","inputMapping":{"orderId":"input.draft.orderId","reason":"input.draft.reason"},"inputs":{"draftFormId":"approve-form"},"requiredCapability":"commerce.order.approve"} ; /payload/ux/actionPlacements/- = {"bindingId":"approve-secondary","confirmation":{"severity":"confirm","strength":"click"},"label":{"en":"Save draft"},"location":"form_footer","order":2,"placementId":"approve-secondary-footer","selectionInputMapping":{}} ; /payload/ux/pages/0/root/children/2/children/- = {"children":[],"component":{"kind":"action","placementId":"approve-secondary-footer"},"nodeId":"approve-secondary-footer-node","semanticId":"approve-secondary-footer-action"}
toolbar | footer | /payload/ux/actionBindings/1/inputMapping = {"orderId":"\"ORD-100\"","reason":"\"Approved from toolbar\""} ; /payload/ux/actionBindings/1/inputs = {} ; /payload/ux/actionPlacements/1/confirmation = {"severity":"safe","strength":"none"} ; /payload/ux/actionPlacements/1/location = "toolbar" ; /payload/ux/pages/0/root/children/2/children/2 = - ; /payload/ux/pages/0/root/children/- = @footer /payload/ux/pages/0/root/children/2/children/2
noop-toolbar | toolbar | /dependencies/- = {"artifactId":"commerce.order.noop.action","kind":"action","required":true,"version":"0.1.0"} ; /payload/ux/actionBindings/1/action/id = "commerce.order.noop.action" ; /payload/ux/actionBindings/1/inputMapping = {}
empty-form | orders | /payload/ux/actionBindings/0/inputMapping = {"orderId":"\"ORD-100\"","reason":"\"Approved\""} ; /payload/ux/actionBindings/0/inputs/draftFormId = - ; /payload/ux/fields/4 = - ; /payload/ux/fields/4 = - ; /payload/ux/forms/0/inputNames = [] ; /payload/ux/pages/0/root/children/2/children = []
composed | orders | /dependencies/- = {"artifactId":"commerce.widget.baseline","kind":"widget","required":true,"version":"0.1.0"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"kind":"composition","pageId":"baseline-page","widget":{"id":"commerce.widget.baseline","version":"0.1.0"}},"nodeId":"baseline-composition-node","semanticId":"baseline-composition"}
required-form | baseline | /dependencies/0 = @orders /dependencies/2 ; /payload/ux/actionBindings/- = {"action":{"id":"commerce.order.approve.action","version":"0.1.0"},"bindingId":"baseline-submit","inputMapping":{"orderId":"\"ORD-100\"","reason":"input.draft.reason"},"inputs":{"draftFormId":"baseline-form"},"requiredCapability":"commerce.order.approve"} ; /payload/ux/dataBindings = [] ; /payload/ux/fields/0 = {"control":"text_area","fieldId":"baseline-required-reason","label":{"en":"Reason"},"target":{"formId":"baseline-form","inputName":"reason","kind":"form_input"}} ; /payload/ux/forms/- = {"formId":"baseline-form","inputNames":["reason"],"mode":"action_input","submit":{"confirmation":{"severity":"safe","strength":"none"},"label":{"en":"Approve"}},"submitBindingId":"baseline-submit"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"fieldId":"baseline-required-reason","kind":"field"},"nodeId":"baseline-required-reason-node","semanticId":"baseline-required-alias"} ; /payload/ux/pages/0/root/component = {"formId":"baseline-form","kind":"form"} ; /payload/ux/pages/0/root/semanticId = "baseline-form-surface"
row-parent | order | /payload/objectType/links/- = {"cardinality":{"from":"one","to":"many"},"id":"items","target":"commerce.OrderItem"} ; /payload/objectType/ownedCollections = [{"cascadeOnParentDelete":true,"childType":"commerce.OrderItem","id":"items","maxRows":3,"orderingKey":"idx","rowIdProperty":"row_id"}]
edit-rows | create-rows | /artifactId = "commerce.order.edit-with-rows.action" ; /name = "commerce.order.edit-with-rows" ; /payload/actionId = "commerce.order.edit-with-rows"
display-parent | row-parent | /payload/objectType/lifecycles = [{"initial":["draft"],"property":"status","terminal":["approved"],"transitions":[{"from":["draft"],"id":"approve","to":"approved"}]}] ; /payload/objectType/properties/3 = {"default":"draft","id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]}} ; /payload/objectType/properties/- = {"computed":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":20},"op":{"kind":"read","path":{"alias":"self","property":"order_number"}}},{"id":1,"ty":{"kind":"text","maxBytes":5},"op":{"kind":"const","value":{"kind":"text","value":" view"}}},{"id":2,"ty":{"kind":"text","maxBytes":25},"op":{"kind":"bin","fun":"add","lhs":0,"rhs":1}}],"result":2}},"constraints":{"maxLength":25},"id":"display_label","type":{"kind":"text"}}
display-child | row-child | /payload/objectType/lifecycles = [{"initial":["draft"],"property":"row_state","terminal":["archived"],"transitions":[{"from":["draft"],"id":"archive","to":"archived"}]}] ; /payload/objectType/properties/- = {"computed":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"text","maxBytes":20},"op":{"kind":"read","path":{"alias":"self","property":"item_code"}}},{"id":1,"ty":{"kind":"text","maxBytes":5},"op":{"kind":"const","value":{"kind":"text","value":" view"}}},{"id":2,"ty":{"kind":"text","maxBytes":25},"op":{"kind":"bin","fun":"add","lhs":0,"rhs":1}}],"result":2}},"constraints":{"maxLength":25},"id":"display_label","type":{"kind":"text"}} ; /payload/objectType/properties/- = {"default":"draft","id":"row_state","type":{"kind":"enum","values":[{"value":"draft"},{"value":"archived"}]}}
catalog-page | baseline | /payload/ux/catalog = [{"entryId":"tile","label":{"en":"Tile"},"trust":"native"}] ; /payload/ux/pages/0/root/children/- = @baseline /payload/ux/pages/0/root ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"entry":{"entryId":"tile"},"kind":"catalog"},"nodeId":"baseline-tile","semanticId":"baseline-tile"} ; /payload/ux/pages/0/root/component = {"kind":"section","section":{"fields":[],"kind":"section","label":{"en":"Baseline"},"order":1,"sectionId":"baseline"}} ; /payload/ux/pages/0/root/nodeId = "baseline-section" ; /payload/ux/pages/0/root/semanticId = "baseline-section"
derived-rows | rows | /payload/ux/fields/- = {"control":"display","fieldId":"create-double_quantity","label":{"en":"double_quantity"},"target":{"collectionId":"items","formId":"create-order-form","kind":"child_row_property","propertyId":"double_quantity"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"create-has_quantity","label":{"en":"has_quantity"},"target":{"collectionId":"items","formId":"create-order-form","kind":"child_row_property","propertyId":"has_quantity"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-double_quantity","label":{"en":"double_quantity"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"double_quantity"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-has_quantity","label":{"en":"has_quantity"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"has_quantity"}} ; /payload/ux/pages/0/root/children/3/children/7/component/fieldIds = ["create-item-code","create-item-quantity","create-double_quantity","create-has_quantity"] ; /payload/ux/pages/0/root/children/5/children/1/component/fieldIds = ["edit-item-code","edit-item-quantity","edit-item-note","edit-double_quantity","edit-has_quantity"]
derived-child | row-child | /payload/objectType/properties/- = {"id":"double_quantity","type":{"kind":"integer"}} ; /payload/objectType/properties/- = {"id":"has_quantity","type":{"kind":"boolean"}}
derive-create | create-rows | /payload/effectProgram/collections/0/derive = {"double_quantity":"self.quantity * 2","has_quantity":"self.quantity > 0"}
derive-edit | edit-rows | /payload/effectProgram/collections/0/derive = {"double_quantity":"self.quantity * 2","has_quantity":"self.quantity > 0"}
generated-key-form | rows | /payload/ux/actionBindings/1 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/6 = - ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-generated-key","label":{"en":"Generated key"},"target":{"formId":"edit-order-form","inputName":"parent","kind":"parent_property","propertyId":"order_id"}} ; /payload/ux/forms/1 = - ; /payload/ux/pages/0/root/children/3 = - ; /payload/ux/pages/0/root/children/4/children/- = {"children":[],"component":{"fieldId":"edit-generated-key","kind":"field"},"nodeId":"edit-generated-key-node"}
generated-order | row-parent | /payload/objectType/identity/0/namingSeries = {"gapPolicy":"gapless_within_commit","pattern":"ORD-{#####}","resetPolicy":"never","timezone":"UTC"}
inherited-order | row-parent | /payload/objectType/extends = "commerce.OrderBase" ; /payload/objectType/identity = [] ; /payload/objectType/properties = []
order-base | generated-order | /artifactId = "commerce.OrderBase.entity" ; /name = "commerce.OrderBase" ; /payload/objectType/links = [] ; /payload/objectType/name = "commerce.OrderBase" ; /payload/objectType/ownedCollections = []
runtime-nav | orders | /payload/ux/app/pageRefs/- = {"pageId":"order-runtime-key"} ; /payload/ux/navigationItems/- = {"destination":{"kind":"page","pageId":"order-runtime-key","parameters":{"orderKey":{"kind":"record","property":{"bindingId":"orders","propertyId":"$key"}}}},"itemId":"order-runtime-key-navigation","label":{"en":"Open order runtime key"},"requiredCapability":"commerce.order.read"} ; /payload/ux/pages/0/root/children/0/children/- = {"children":[],"component":{"itemId":"order-runtime-key-navigation","kind":"navigation"},"nodeId":"order-runtime-key-navigation-node"} ; /payload/ux/pages/- = {"contextParams":[{"paramId":"orderKey","required":true,"runtimeKeyOf":{"id":"commerce.Order.entity","version":"0.1.0"},"type":"text"}],"name":"Order runtime key","pageId":"order-runtime-key","root":{"children":[],"component":{"kind":"section","section":{"fields":[],"kind":"section","label":{"en":"Order runtime key"},"order":3,"sectionId":"order-runtime-key-section"}},"nodeId":"order-runtime-key-root"}}
forwarded-key | runtime-nav | /payload/ux/app/pageRefs/- = {"pageId":"order-runtime-key-source"} ; /payload/ux/navigationItems/- = {"destination":{"kind":"page","pageId":"order-runtime-key","parameters":{"orderKey":{"kind":"context_parameter","pageId":"order-runtime-key-source","parameterId":"sourceOrderKey"}}},"itemId":"order-runtime-key-forward","label":{"en":"Forward order runtime key"},"requiredCapability":"commerce.order.read"} ; /payload/ux/pages/- = {"contextParams":[{"paramId":"sourceOrderKey","required":true,"runtimeKeyOf":{"id":"commerce.Order.entity","version":"0.1.0"},"type":"text"}],"name":"Order runtime key source","pageId":"order-runtime-key-source","root":{"children":[{"children":[],"component":{"itemId":"order-runtime-key-forward","kind":"navigation"},"nodeId":"order-runtime-key-forward-node"}],"component":{"kind":"section","section":{"fields":[],"kind":"section","label":{"en":"Order runtime key source"},"order":4,"sectionId":"order-runtime-key-source-section"}},"nodeId":"order-runtime-key-source-root"}}
versioned-form | orders | /dependencies/- = {"artifactId":"commerce.order.edit.action","kind":"action","required":true,"version":"0.1.0"} ; /payload/ux/actionBindings/0/action/id = "commerce.order.edit.action" ; /payload/ux/actionBindings/0/inputMapping/expectedVersion = "input.record.revision" ; /payload/ux/actionBindings/0/inputs/recordBindingId = "order-detail" ; /payload/ux/actionPlacements/0/selectionBindingId = - ; /payload/ux/actionPlacements/0/enabledWhen/inputs/recordBindingId = "order-detail" ; /payload/ux/actionPlacements/0/location = "detail" ; /payload/ux/dataBindings/- = {"bindingId":"order-detail","object":{"id":"commerce.Order.entity","version":"0.1.0"},"query":{"key":[{"propertyId":"order_id","value":{"kind":"literal","value":"ORD-100"}}],"kind":"object_detail"}} ; /payload/ux/fields/4/target/initial/bindingId = "order-detail" ; /payload/ux/forms/0/dataBindingId = "order-detail" ; /payload/ux/forms/0/mode = "edit" ; /payload/ux/forms/0/versionConflictBinding = {"inputName":"expectedVersion","onConflict":"reject_and_retain_draft","property":{"bindingId":"order-detail","propertyId":"revision"}} ; /payload/ux/pages/0/root/children/0/children/1 = - ; /payload/ux/pages/0/root/children/- = {"children":[{"children":[],"component":{"kind":"action","placementId":"approve-submit"},"nodeId":"approve-action-node","semanticId":"approve-action"}],"component":{"dataBindingId":"order-detail","kind":"detail"},"nodeId":"order-detail-edit-surface-node","semanticId":"order-detail-edit-surface"}
versioned-action | approve | /artifactId = "commerce.order.edit.action" ; /name = "Edit order" ; /payload/actionId = "commerce.order.edit" ; /payload/inputSchema/required/- = "expectedVersion"
imported-row-list | baseline | /dependencies/0 = @orders /dependencies/0 ; /payload/ux/dataBindings/0 = @orders /payload/ux/dataBindings/0 ; /payload/ux/fields/0/target/property/propertyId = "order_number" ; /payload/ux/pages/0/root/component = {"dataBindingId":"orders","fields":[{"bindingId":"orders","propertyId":"order_number"}],"kind":"list","selection":"none"} ; /payload/ux/pages/0/root/semanticId = "baseline-list-semantic"
composed-row-list | composed | /dependencies/1 = - ; /dependencies/1 = - ; /name = "Baseline widget" ; /payload/ux/app = - ; /payload/ux/actionBindings = [] ; /payload/ux/actionPlacements = [] ; /payload/ux/dataBindings/1 = - ; /payload/ux/dataBindings/1 = - ; /payload/ux/fields = [] ; /payload/ux/forms = [] ; /payload/ux/navigationItems = [] ; /payload/ux/overrides/- = {"targetSemanticId":"baseline-revision-field","value":{"condition":{"expression":"input.record.status == \"draft\"","inputs":{"recordBindingId":"orders"}},"kind":"visibility"}} ; /payload/ux/pages/0/name = "Baseline" ; /payload/ux/pages/0/pageId = "host-page" ; /payload/ux/pages/0/root = {"children":[],"component":{"kind":"composition","pageId":"baseline-page","widget":{"id":"commerce.widget.baseline","version":"0.1.0"}},"nodeId":"host-composition","semanticId":"host-composition"} ; /payload/ux/pages/1 = - ; /provenance/sourcePath = -
imported-selection-list | imported-row-list | /payload/ux/pages/0/root/component/selection = "single"
composed-selection-list | composed-row-list | /payload/ux/overrides/0/value/condition = {"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}}
unrelated-form-page | baseline | /dependencies/- = @orders /dependencies/2 ; /payload/ux/actionBindings/- = {"action":{"id":"commerce.order.approve.action","version":"0.1.0"},"bindingId":"unrelated-submit","inputMapping":{"orderId":"input.draft.orderId","reason":"input.draft.reason"},"inputs":{"draftFormId":"unrelated-form"},"requiredCapability":"commerce.order.approve"} ; /payload/ux/fields/- = {"control":"text","fieldId":"unrelated-order-id","label":{"en":"Order ID"},"target":{"formId":"unrelated-form","inputName":"orderId","kind":"form_input"}} ; /payload/ux/fields/- = {"control":"text_area","fieldId":"unrelated-reason","label":{"en":"Reason"},"target":{"formId":"unrelated-form","inputName":"reason","kind":"form_input"}} ; /payload/ux/forms/- = {"formId":"unrelated-form","inputNames":["orderId","reason"],"mode":"action_input","submit":{"confirmation":{"severity":"confirm","strength":"click"},"label":{"en":"Approve"}},"submitBindingId":"unrelated-submit"} ; /payload/ux/pages/- = {"contextParams":[],"name":"Unrelated action form","pageId":"unrelated-page","root":{"children":[{"children":[],"component":{"fieldId":"unrelated-order-id","kind":"field"},"nodeId":"unrelated-order-id-node"},{"children":[],"component":{"fieldId":"unrelated-reason","kind":"field"},"nodeId":"unrelated-reason-node"}],"component":{"formId":"unrelated-form","kind":"form"},"nodeId":"unrelated-root","semanticId":"unrelated-root-semantic"}}
toolbar-page | baseline | /dependencies/- = @orders /dependencies/2 ; /payload/ux/actionBindings/- = {"action":{"id":"commerce.order.approve.action","version":"0.1.0"},"bindingId":"baseline-approve","inputMapping":{"orderId":"\"ORD-100\"","reason":"\"Approved\""},"inputs":{},"requiredCapability":"commerce.order.approve"} ; /payload/ux/actionPlacements/- = {"bindingId":"baseline-approve","confirmation":{"severity":"safe","strength":"none"},"label":{"en":"Approve"},"location":"toolbar","order":1,"placementId":"baseline-action","selectionInputMapping":{}} ; /payload/ux/fields = [] ; /payload/ux/pages/0/root/component = {"kind":"action","placementId":"baseline-action"} ; /payload/ux/pages/0/root/semanticId = "baseline-action-semantic"
enum-customer | customer | /payload/objectType/properties/2/type = {"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]}
select-with-query | baseline | /dependencies/- = {"artifactId":"commerce.StatusOption.entity","kind":"entity","required":true,"version":"0.1.0"} ; /payload/ux/dataBindings/- = {"bindingId":"status-options","object":{"id":"commerce.StatusOption.entity","version":"0.1.0"},"query":{"filters":[],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]}} ; /payload/ux/fields/0/control = "select" ; /payload/ux/fields/0/optionQueryBindingId = "status-options"
status-option | row-child | /artifactId = "commerce.StatusOption.entity" ; /name = "commerce.StatusOption" ; /payload/objectType/identity/0/properties/0 = "status_id" ; /payload/objectType/name = "commerce.StatusOption" ; /payload/objectType/properties = [{"id":"status_id","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]}}]
noop-action | approve | /artifactId = "commerce.order.noop.action" ; /name = "No-op order action" ; /payload/actionId = "commerce.order.noop" ; /payload/inputSchema/required = - ; /payload/inputSchema/properties = {}
nullable-form | orders | /payload/ux/actionBindings/0/inputMapping/comment = "input.draft.comment" ; /payload/ux/fields/- = {"control":"text_area","fieldId":"approve-comment","label":{"en":"comment"},"target":{"formId":"approve-form","inputName":"comment","kind":"form_input"}} ; /payload/ux/forms/0/inputNames/- = "comment" ; /payload/ux/pages/0/root/children/2/children/- = {"children":[],"component":{"fieldId":"approve-comment","kind":"field"},"nodeId":"approve-comment-node","semanticId":"approve-comment-field"}
tenant-catalog | catalog | /artifactId = "commerce.catalog_provider.widget" ; /payload/widgetId = "commerce.catalog_provider.widget" ; /scope/tenantId = "tenant_alpha"
"#;

fn pointer(diagnostic: &Diagnostic) -> &str {
    diagnostic.span.as_ref().map_or("", |span| &span.pointer)
}

fn matches_diagnostic(d: &Diagnostic, spec: &str) -> bool {
    let (location, message) = spec.split_once(" ~ ").unwrap_or((spec, ""));
    let (code, at) = location.split_once(' ').unwrap_or((location, "*"));
    let (code, artifact) = code.split_once('@').unwrap_or((code, ""));
    let code = if code == "invalid" {
        "widget.validation.invalid_payload"
    } else {
        code
    };
    let path = pointer(d);
    let at_matches = at == "*" || path == at || path.strip_prefix("/payload") == Some(at);
    d.is_error()
        && d.code.as_str() == code
        && at_matches
        && d.message.contains(message)
        && (artifact.is_empty() || d.artifact_id.as_deref() == Some(artifact))
}

fn assert_case(found: &[Diagnostic], expected: &str, case: &str) {
    for spec in expected.split(" ; ") {
        let (rule, argument) = spec.split_once(' ').unwrap_or((spec, ""));
        let ok = match rule {
            "clean" => found.is_empty(),
            "count" => found.len() == argument.parse::<usize>().req(spec),
            "only" => found.iter().all(|d| {
                argument
                    .split_whitespace()
                    .any(|code| d.code.as_str() == code)
            }),
            "no-prefix" => !found.iter().any(|d| {
                argument
                    .split_whitespace()
                    .any(|code| d.code.as_str().starts_with(code))
            }),
            "no-code" => !found.iter().any(|d| d.code.as_str() == argument),
            "no-message" => !found.iter().any(|d| d.message.contains(argument)),
            "no-pointer" => !found.iter().any(|d| pointer(d).contains(argument)),
            "code-count" => {
                let (code, count) = argument.split_once(' ').req(spec);
                found.iter().filter(|d| d.code.as_str() == code).count()
                    == count.parse::<usize>().req(spec)
            }
            _ => found.iter().any(|d| matches_diagnostic(d, spec)),
        };
        assert!(ok, "{case}: expected {spec:?}, got {found:#?}");
    }
}

const BLANK_CAPABILITY: &str =
    "invalid /ux/navigationItems/0/requiredCapability ~ must not be blank";
const UNKNOWN_PROPERTY: &str = "invalid /ux/fields/0/target/property/propertyId ~ property";

fn snapshot(findings: &[Diagnostic]) -> String {
    let mut lines: Vec<_> = findings
        .iter()
        .map(|d| {
            format!(
                "{:?} {} {} {} {}",
                d.severity,
                d.code.as_str(),
                d.artifact_id.as_deref().unwrap_or("-"),
                pointer(d),
                d.message
            )
        })
        .collect();
    lines.sort();
    lines.join("\n")
}

#[test]
fn artifact_set_checking_is_permutation_invariant() {
    let mut broken = widget();
    patches(
        &mut broken,
        "/payload/ux/actionBindings/0/inputMapping/orderId = -",
    );
    let mut admitted: Vec<_> = support_artifacts().into_iter().map(envelope).collect();
    admitted.push(envelope(widget()));
    let mut refused = admitted.clone();
    *refused.last_mut().req("orders widget") = envelope(broken);
    let golden = snapshot(&diagnose(&refused, &[]));
    assert_ne!(golden, "");
    for first in 0..4 {
        for second in 0..3 {
            for third in 0..2 {
                let mut remaining = vec![0, 1, 2, 3];
                let order = [
                    remaining.remove(first),
                    remaining.remove(second),
                    remaining.remove(third),
                    remaining.remove(0),
                ];
                let permute = |artifacts: &[ArtifactEnvelope]| -> Vec<_> {
                    order
                        .iter()
                        .map(|index| artifacts.get(*index).req("permutation").clone())
                        .collect()
                };
                assert!(diagnose(&permute(&admitted), &[]).is_empty(), "{order:?}");
                assert_eq!(
                    snapshot(&diagnose(&permute(&refused), &[])),
                    golden,
                    "{order:?}"
                );
            }
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn page_bounds(size in 0_u32..=20, max in 0_u32..=20, rows in 0_u32..=20) {
        let page = json!({"size": size, "maxSize": max});
        for (binding, valid) in [(0, 0 < size && size <= max), (1, 0 < size && size <= max && max <= rows)] {
            let mut doc = widget();
            let query = format!("/payload/ux/dataBindings/{binding}/query");
            patches(&mut doc, &format!("{query}/page = {page}"));
            if binding == 1 {
                patches(&mut doc, &format!("{query}/maxRows = {rows}"));
            }
            let found = widget_findings(doc);
            proptest::prop_assert_eq!(found.is_empty(), valid, "{:?}", found);
        }
    }

    #[test]
    fn integer_literals(whole in 0_u32..=100_000, digits in 0_u32..=99, nonzero in 1_u32..=9) {
        let mut doc = widget();
        let pointer = "/payload/ux/actionBindings/0/inputMapping/expectedVersion";
        patches(&mut doc, &format!("{pointer} = \"{whole}\""));
        proptest::prop_assert!(widget_findings(doc.clone()).is_empty());
        patches(&mut doc, &format!("{pointer} = \"{whole}.{digits:02}{nonzero}\""));
        let found = widget_findings(doc);
        proptest::prop_assert!(found.iter().any(|d| self::pointer(d) == pointer && d.message.contains("integer")), "{:?}", found);
    }

    #[test]
    fn blank_capabilities_and_unknown_properties(blank in "[ \t\r\n]{0,8}", suffix in "[a-z]{1,10}") {
        let mut doc = widget();
        patches(&mut doc, &format!("/payload/ux/navigationItems/0/requiredCapability = {}", json!(blank)));
        assert_case(&widget_findings(doc), BLANK_CAPABILITY, "blank capability");
        let mut doc = widget();
        patches(&mut doc, &format!("/payload/ux/fields/0/target/property/propertyId = \"unknown_{suffix}\""));
        assert_case(&widget_findings(doc), UNKNOWN_PROPERTY, "unknown property");
    }
}

#[path = "widget_ux/ui_sdk_laws.rs"]
mod ui_sdk_laws;

#[path = "widget_ux/ui_law_table.rs"]
mod ui_law_table;

#[path = "widget_ux/verified_receipt.rs"]
mod verified_receipt;
