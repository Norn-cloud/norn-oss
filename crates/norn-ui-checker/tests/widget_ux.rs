//! Admission for Widget UX documents and their artifact dependencies.

use crate::{JsonAt, TestMust};
use norn_checker::{Diagnostic, EntityArtifactSetContext};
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

fn artifact(id: &str, name: &str, kind: &str, payload: Value) -> Value {
    let mut doc = json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "version": "0.1.0",
        "name": name, "namespace": id.split('.').next().req("namespace"), "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "dependencies": [], "provenance": {"source": "authoring_sdk"}
    });
    doc.set("payload", payload);
    doc
}

fn entity(id: &str, name: &str, key: &str, props: &str, links: &str) -> Value {
    artifact(
        id,
        name,
        "entity",
        json!({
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
        {"id":"order_number","type":{"kind":"text"}},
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
        j(r#"{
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
    check_artifact_set(
        artifacts,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base,
            tenant: None,
        },
    )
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

// Patches use JSON Pointer. A terminal /- appends, a right-hand "-" removes,
// and @fixture copies a fixture (optionally followed by a pointer into it).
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
            "../../../apps/studio/src/decisions/decision-sheet.widget.json"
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
                j(r#"{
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
            j(r#"{
"entityVersion":"2.0",
"objectType":{"identity":[{"name":"primary","properties":["row_id"]}],"links":[],"name":"commerce.OrderItem","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"item_code","type":{"kind":"text"}},{"id":"quantity","type":{"kind":"integer"}},{"constraints":{"nullable":true},"id":"optional_note","type":{"kind":"text"}}]}
}"#),
        ),
        "create-rows" => {
            let mut doc = artifact(
                "commerce.order.create-with-rows.action",
                "commerce.order.create-with-rows",
                "action",
                j(r#"{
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

// Named variants keep each refusal focused on the changed contract.
const FIXTURE_RECIPES: &str = r#"
catalog | machine | /payload/ux/catalog = [{"behaviors":["platform/announce"],"density":"scan","entryId":"kpi-tile","events":[{"eventId":"drill","payload":[{"fieldId":"period","required":true,"type":"text"}]}],"framework":"foldkit","label":{"ar":"بطاقة مؤشر","en":"KPI tile"},"props":[{"fieldId":"title","required":true,"type":"text"},{"fieldId":"note","required":false,"type":"text"}],"trust":"contract_checked"},{"density":"focus","entryId":"yield-map","events":[{"eventId":"point-selected","payload":[{"fieldId":"siteId","required":true,"type":"text"}]}],"framework":"three","label":{"ar":"خريطة المردود","en":"Yield map"},"props":[{"fieldId":"points","required":true,"type":"json"}],"trust":"opaque_island"},{"entryId":"money","label":{"ar":"مبلغ","en":"Money"},"renders":"number","trust":"native"}] ; /payload/ux/pages/0/machine/events/- = {"eventId":"drill","payload":[{"fieldId":"period","required":true,"type":"text"}],"source":{"emits":"drill","kind":"user","nodeId":"kpi-node"}} ; /payload/ux/pages/0/machine/events/- = {"eventId":"site","payload":[{"fieldId":"siteId","required":true,"type":"text"}],"source":{"emits":"point-selected","kind":"user","nodeId":"map-node"}} ; /payload/ux/pages/0/machine/transitions/- = {"from":"browsing","on":"drill","target":"browsing","transitionId":"drill-browsing"} ; /payload/ux/pages/0/machine/transitions/- = {"from":"browsing","on":"site","target":"browsing","transitionId":"site-browsing"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"entry":{"entryId":"kpi-tile"},"kind":"catalog","props":{"note":"input.fields.lastCode","title":"\"Approvals\""}},"nodeId":"kpi-node"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"entry":{"entryId":"yield-map"},"kind":"catalog","props":{"points":"input.fields.lastCode"}},"nodeId":"map-node"}
rows-display | rows | /payload/ux/fields/10/control = "display" ; /payload/ux/fields/15/control = "display" ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-parent-display-label","label":{"en":"Parent display label"},"target":{"formId":"edit-order-form","inputName":"parent","kind":"parent_property","propertyId":"display_label"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-parent-lifecycle-state","label":{"en":"Parent lifecycle state"},"target":{"formId":"edit-order-form","inputName":"parent","kind":"parent_property","propertyId":"status"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-item-display-label","label":{"en":"Item display label"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"display_label"}} ; /payload/ux/fields/- = {"control":"display","fieldId":"edit-item-lifecycle-state","label":{"en":"Item lifecycle state"},"target":{"collectionId":"items","formId":"edit-order-form","kind":"child_row_property","propertyId":"row_state"}} ; /payload/ux/pages/0/root/children/5/children/1/component/fieldIds = ["edit-item-code","edit-item-quantity","edit-item-note","edit-item-display-label","edit-item-lifecycle-state"] ; /payload/ux/pages/0/root/children/5/children/- = {"children":[],"component":{"fieldId":"edit-parent-display-label","kind":"field"},"nodeId":"edit-parent-display-label-node"} ; /payload/ux/pages/0/root/children/5/children/- = {"children":[],"component":{"fieldId":"edit-parent-lifecycle-state","kind":"field"},"nodeId":"edit-parent-lifecycle-state-node"}
footer | orders | /payload/ux/actionBindings/- = {"action":{"id":"commerce.order.approve.action","version":"0.1.0"},"bindingId":"approve-secondary","inputMapping":{"orderId":"input.draft.orderId","reason":"input.draft.reason"},"inputs":{"draftFormId":"approve-form"},"requiredCapability":"commerce.order.approve"} ; /payload/ux/actionPlacements/- = {"bindingId":"approve-secondary","confirmation":{"severity":"confirm","strength":"click"},"label":{"en":"Save draft"},"location":"form_footer","order":2,"placementId":"approve-secondary-footer","selectionInputMapping":{}} ; /payload/ux/pages/0/root/children/2/children/- = {"children":[],"component":{"kind":"action","placementId":"approve-secondary-footer"},"nodeId":"approve-secondary-footer-node","semanticId":"approve-secondary-footer-action"}
toolbar | footer | /payload/ux/actionBindings/1/inputMapping = {"orderId":"\"ORD-100\"","reason":"\"Approved from toolbar\""} ; /payload/ux/actionBindings/1/inputs = {} ; /payload/ux/actionPlacements/1/confirmation = {"severity":"safe","strength":"none"} ; /payload/ux/actionPlacements/1/location = "toolbar" ; /payload/ux/pages/0/root/children/2/children/2 = - ; /payload/ux/pages/0/root/children/- = @footer /payload/ux/pages/0/root/children/2/children/2
noop-toolbar | toolbar | /dependencies/- = {"artifactId":"commerce.order.noop.action","kind":"action","required":true,"version":"0.1.0"} ; /payload/ux/actionBindings/1/action/id = "commerce.order.noop.action" ; /payload/ux/actionBindings/1/inputMapping = {}
empty-form | orders | /payload/ux/actionBindings/0/inputMapping = {"orderId":"\"ORD-100\"","reason":"\"Approved\""} ; /payload/ux/actionBindings/0/inputs/draftFormId = - ; /payload/ux/fields/4 = - ; /payload/ux/fields/4 = - ; /payload/ux/forms/0/inputNames = [] ; /payload/ux/pages/0/root/children/2/children = []
composed | orders | /dependencies/- = {"artifactId":"commerce.widget.baseline","kind":"widget","required":true,"version":"0.1.0"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"kind":"composition","pageId":"baseline-page","widget":{"id":"commerce.widget.baseline","version":"0.1.0"}},"nodeId":"baseline-composition-node","semanticId":"baseline-composition"}
required-form | baseline | /dependencies/0 = @orders /dependencies/2 ; /payload/ux/actionBindings/- = {"action":{"id":"commerce.order.approve.action","version":"0.1.0"},"bindingId":"baseline-submit","inputMapping":{"orderId":"\"ORD-100\"","reason":"input.draft.reason"},"inputs":{"draftFormId":"baseline-form"},"requiredCapability":"commerce.order.approve"} ; /payload/ux/dataBindings = [] ; /payload/ux/fields/0 = {"control":"text_area","fieldId":"baseline-required-reason","label":{"en":"Reason"},"target":{"formId":"baseline-form","inputName":"reason","kind":"form_input"}} ; /payload/ux/forms/- = {"formId":"baseline-form","inputNames":["reason"],"mode":"action_input","submit":{"confirmation":{"severity":"safe","strength":"none"},"label":{"en":"Approve"}},"submitBindingId":"baseline-submit"} ; /payload/ux/pages/0/root/children/- = {"children":[],"component":{"fieldId":"baseline-required-reason","kind":"field"},"nodeId":"baseline-required-reason-node","semanticId":"baseline-required-alias"} ; /payload/ux/pages/0/root/component = {"formId":"baseline-form","kind":"form"} ; /payload/ux/pages/0/root/semanticId = "baseline-form-surface"
row-parent | order | /payload/objectType/links/- = {"cardinality":{"from":"one","to":"many"},"id":"items","target":"commerce.OrderItem"} ; /payload/objectType/ownedCollections = [{"cascadeOnParentDelete":true,"childType":"commerce.OrderItem","id":"items","maxRows":3,"orderingKey":"idx","rowIdProperty":"row_id"}]
edit-rows | create-rows | /artifactId = "commerce.order.edit-with-rows.action" ; /name = "commerce.order.edit-with-rows" ; /payload/actionId = "commerce.order.edit-with-rows"
display-parent | row-parent | /payload/objectType/lifecycles = [{"initial":["draft"],"property":"status","terminal":["approved"],"transitions":[{"from":["draft"],"id":"approve","to":"approved"}]}] ; /payload/objectType/properties/3 = {"default":"draft","id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]}} ; /payload/objectType/properties/- = {"computed":"self.order_number + \" view\"","id":"display_label","type":{"kind":"text"}}
display-child | row-child | /payload/objectType/lifecycles = [{"initial":["draft"],"property":"row_state","terminal":["archived"],"transitions":[{"from":["draft"],"id":"archive","to":"archived"}]}] ; /payload/objectType/properties/- = {"computed":"self.item_code + \" view\"","id":"display_label","type":{"kind":"text"}} ; /payload/objectType/properties/- = {"default":"draft","id":"row_state","type":{"kind":"enum","values":[{"value":"draft"},{"value":"archived"}]}}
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

fn input(profile: &str) -> Value {
    // "*" includes order, customer and approve. ":" assigns an alias.
    // "+" imports an artifact into the base catalog. "-" leaves support empty.
    let (main, support) = profile.split_once(' ').unwrap_or((profile, "*"));
    let mut doc = json!({"widget": fixture(main), "base": {}});
    let names = support.replace('*', "order customer approve");
    for spec in names.split_whitespace().filter(|name| *name != "-") {
        let name = spec.trim_start_matches('+');
        let (key, seed) = name.split_once(':').unwrap_or((name, name));
        let target = if name == spec {
            &mut doc
        } else {
            doc.at_mut("base")
        };
        target.set(key, fixture(seed));
    }
    doc
}

fn evaluate(doc: Value) -> Vec<Diagnostic> {
    let Value::Object(mut artifacts) = doc else {
        unreachable!("artifact set object")
    };
    let widget = artifacts.remove("widget").req("widget");
    let base = artifacts.remove("base").req("base");
    let base: Vec<_> = base.as_object().req("imports").values().cloned().collect();
    findings_with_support(widget, artifacts.into_values().collect(), &base)
}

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

// A row gives the fixture profile, diagnostic assertions, and edits.
// A diagnostic assertion names its code, exact pointer, and a message fragment.
fn matrix(table: &str) {
    for case in table
        .lines()
        .filter(|row| !row.is_empty() && !row.starts_with('#'))
    {
        let (profile, rest) = case.split_once(" | ").req(case);
        let (expected, edits) = rest.split_once(" | ").unwrap_or((rest, ""));
        let mut doc = input(profile);
        patches(&mut doc, edits);
        assert_case(&evaluate(doc), expected, case);
    }
}

macro_rules! cases {
    ($($name:ident => $rows:literal;)*) => {$(
        #[test]
        fn $name() {
            matrix($rows);
        }
    )*};
}

cases! {
base_widget_refusals => r#"
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/comment = "null"
orders | invalid /ux/fields/0/target/property/propertyId ~ property | /widget/payload/ux/fields/0/target/property/propertyId = "order_numeral"
orders | invalid /ux/actionBindings/0/inputMapping/reason ~ incompatible | /widget/payload/ux/actionBindings/0/inputMapping/reason = "input.record.revision"
orders | invalid /ux/forms/0/submitBindingId ~ required submit input | /widget/payload/ux/actionBindings/0/inputMapping/orderId = -
orders | invalid /ux/actionBindings/0/inputMapping/undeclared ~ not declared | /widget/payload/ux/actionBindings/0/inputMapping/undeclared = "input.draft.reason"
orders | invalid /ux/actionBindings/0/inputMapping/reason ~ incompatible | /widget/payload/ux/actionBindings/0/inputMapping/reason = "null"
orders | invalid /ux/actionBindings/0/inputMapping/note ~ may be null | /widget/payload/ux/actionBindings/0/inputMapping/note = "input.record.optional_note"
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ incompatible | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "input.draft.reason"
orders | invalid /ux/forms/0/submitBindingId ~ does not exist | /widget/payload/ux/forms/0/submitBindingId = "missing-action"
orders | invalid /ux/fields/0/visibleWhen ~ Boolean | /widget/payload/ux/fields/0/visibleWhen/expression = "input.record.status"
orders | invalid /ux/fields/0/visibleWhen ~ type-check | /widget/payload/ux/fields/0/visibleWhen/expression = "input.actor.role == \"admin\""
orders | invalid /ux/fields/0/visibleWhen/inputs/contextPageId ~ page | /widget/payload/ux/fields/0/visibleWhen = @orders /payload/ux/fields/3/visibleWhen
orders | invalid /ux/actionBindings/0/inputs/contextPageId ~ page | /widget/payload/ux/actionBindings/0/inputMapping/reason = "input.context.customerNumber" ; /widget/payload/ux/actionBindings/0/inputs/contextPageId = "customer"
orders | invalid /ux/dataBindings/1/query/sourceBindingId ~ source | /widget/payload/ux/pages/0/root/children/0/component/selection = "none"
orders | invalid /ux/overrides/0/targetSemanticId ~ composed baseline page | /widget/payload/ux/overrides/- = {"targetSemanticId":"missing-semantic-id","value":{"kind":"label","value":{"en":"Missing"}}}
orders | invalid /ux/pages/0/root/children/0/nodeId ~ unique | /widget/payload/ux/pages/0/root/children/0/nodeId = "orders-page"
orders | invalid /ux/dataBindings/0/query/page ~ positive | /widget/payload/ux/dataBindings/0/query/page/maxSize = 0
orders | invalid /ux/dataBindings/1/query ~ positive | /widget/payload/ux/dataBindings/1/query/maxRows = 0
orders | invalid /ux ~ missing field | /widget/payload/ux/dataBindings/1/query/maxRows = -
orders | invalid /ux ~ missing field | /widget/payload/ux/dataBindings/0/query/page/maxSize = -
orders | invalid /ux/dataBindings/1/query/linkId ~ not declared | /widget/payload/ux/dataBindings/1/query/linkId = "unknown_link"
orders | invalid /ux/dataBindings/1/object ~ target | /widget/payload/ux/dataBindings/1/object/id = "commerce.Order.entity"
orders | invalid /ux/fields/0/control ~ incompatible | /widget/payload/ux/fields/0/control = "number"
orders | invalid /ux/navigationItems/0/destination/pageId ~ does not exist | /widget/payload/ux/navigationItems/0/destination/pageId = "unknown-page"
orders | invalid /ux/navigationItems/0/requiredCapability ~ must not be blank | /widget/payload/ux/navigationItems/0/requiredCapability = " "
orders | invalid /ux/navigationItems/0/destination/parameters/customerNumber ~ not available in this list row or detail context | /widget/payload/ux/app/navigationItemIds/- = "customer-nav"
orders | invalid /ux/forms/0/submit/confirmation/strength ~ irreversible actions need typed confirmation | /widget/payload/ux/forms/0/submit/confirmation = {"message":{"en":"Approve this order?"},"severity":"irreversible","strength":"none"}
orders | invalid /ux/forms/0/submit/confirmation/phrase ~ typed confirmation requires nonblank localized confirmation text | /widget/payload/ux/forms/0/submit/confirmation = {"message":{"en":"Approve this order?"},"severity":"irreversible","strength":"typed"}
orders | invalid /ux/forms/0/dataBindingId ~ prefill requires a declared record or list-row source | /widget/payload/ux/actionPlacements/0/formId = - ; /widget/payload/ux/pages/0/root/children/0/component/selection = "multiple"
orders | invalid /ux/dataBindings/0/query/filters/0/value ~ runtime keys cannot supply query or filter values | /widget/payload/ux/dataBindings/0/query/filters/0/value = {"kind":"record","property":{"bindingId":"orders","propertyId":"$key"}}
orders | invalid /ux/dataBindings/2/query/key/0/value ~ runtime keys cannot supply query or filter values | /widget/payload/ux/dataBindings/2/query/key/0/value = {"kind":"record","property":{"bindingId":"orders","propertyId":"$key"}}
orders | clean
# references require exact envelope dependencies and compatible scope
orders | invalid /ux/dataBindings/1/object ~ dependency | /widget/dependencies/1 = -
orders | artifact_set.scope.incompatible_reference@commerce.widget.orders /dependencies/1 | /customer/scope/orgId = "org_elsewhere"
"#;
owned_child_grids => r#"
# child action derivations require display controls in create and edit grids
derived-rows order:row-parent child:derived-child customer approve derive-create derive-edit | clean
derived-rows order:row-parent child:derived-child customer approve derive-create derive-edit | invalid /ux/fields/19/control ~ action-derived properties ; invalid /ux/pages/0/root/children/3/children/7/component/fieldIds/2 ~ action-derived properties | /widget/payload/ux/fields/19/control = "number" ; /widget/payload/ux/fields/19/readOnlyWhen = {"expression":"true","inputs":{}}
derived-rows order:row-parent child:derived-child customer approve derive-create derive-edit | invalid /ux/fields/20/control ~ action-derived properties ; invalid /ux/pages/0/root/children/3/children/7/component/fieldIds/3 ~ action-derived properties | /widget/payload/ux/fields/20/control = "checkbox" ; /widget/payload/ux/fields/20/readOnlyWhen = {"expression":"true","inputs":{}}
derived-rows order:row-parent child:derived-child customer approve derive-create derive-edit | invalid /ux/fields/21/control ~ action-derived properties ; invalid /ux/pages/0/root/children/5/children/1/component/fieldIds/3 ~ action-derived properties | /widget/payload/ux/fields/21/control = "number" ; /widget/payload/ux/fields/21/readOnlyWhen = {"expression":"true","inputs":{}}
derived-rows order:row-parent child:derived-child customer approve derive-create derive-edit | invalid /ux/fields/22/control ~ action-derived properties ; invalid /ux/pages/0/root/children/5/children/1/component/fieldIds/4 ~ action-derived properties | /widget/payload/ux/fields/22/control = "checkbox" ; /widget/payload/ux/fields/22/readOnlyWhen = {"expression":"true","inputs":{}}
# child grid row ids must admit generated uuids
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/3/children/7/component/collectionId ~ generated UUIDs ; invalid /ux/pages/0/root/children/5/children/1/component/collectionId ~ generated UUIDs | /child/payload/objectType/properties/0 = {"constraints":{},"id":"row_id","type":{"format":"email","kind":"text"}}
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/3/children/7/component/collectionId ~ generated UUIDs ; invalid /ux/pages/0/root/children/5/children/1/component/collectionId ~ generated UUIDs | /child/payload/objectType/properties/0/constraints = {"minLength":100}
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/3/children/7/component/collectionId ~ generated UUIDs ; invalid /ux/pages/0/root/children/5/children/1/component/collectionId ~ generated UUIDs | /child/payload/objectType/properties/0/constraints = {"maxLength":20}
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/3/children/7/component/collectionId ~ generated UUIDs ; invalid /ux/pages/0/root/children/5/children/1/component/collectionId ~ generated UUIDs | /child/payload/objectType/properties/0/constraints = {"pattern":"^ROW-[0-9]+$"}
rows order:row-parent child:row-child customer approve create-rows edit-rows | clean | /child/payload/objectType/properties/0 = {"constraints":{"maxLength":36,"minLength":36},"id":"row_id","type":{"format":"uuid","kind":"text"}}
# create and edit forms admit bounded owned child grids with row conditions
rows order:row-parent child:row-child customer approve create-rows edit-rows | clean
# generated parent key controls require display including inherited keys
generated-key-form order:generated-order child:row-child customer approve create-rows edit-rows | clean
generated-key-form order:generated-order child:row-child customer approve create-rows edit-rows | invalid /ux/fields/10/control ~ generated parent properties are also read-only | /widget/payload/ux/fields/10/control = "text"
generated-key-form order:generated-order child:row-child customer approve create-rows edit-rows | invalid /ux/fields/10/control ~ generated parent properties are also read-only | /widget/payload/ux/fields/10/control = "text" ; /widget/payload/ux/fields/10/readOnlyWhen = {"expression":"true","inputs":{}}
generated-key-form order:inherited-order child:row-child customer approve create-rows edit-rows order-base | clean
generated-key-form order:inherited-order child:row-child customer approve create-rows edit-rows order-base | invalid /ux/fields/10/control ~ generated parent properties are also read-only | /widget/payload/ux/fields/10/control = "text"
generated-key-form order:inherited-order child:row-child customer approve create-rows edit-rows order-base | invalid /ux/fields/10/control ~ generated parent properties are also read-only | /widget/payload/ux/fields/10/control = "text" ; /widget/payload/ux/fields/10/readOnlyWhen = {"expression":"true","inputs":{}}
# keyless parent row edit form accepts runtime detail and requires exact parent
rows order:row-parent child:row-child customer approve create-rows edit-rows | clean | /widget/payload/ux/app = - ; /widget/payload/ux/dataBindings/3/query = {"kind":"object_runtime_detail","pageId":"orders","parameterId":"key"} ; /widget/payload/ux/pages/0/contextParams/- = {"paramId":"key","required":true,"runtimeKeyOf":{"id":"commerce.Order.entity","version":"0.1.0"},"type":"text"} ; /order/payload/objectType/identity = -
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/forms/2/dataBindingId ~ edit form must bind the exact parent entity detail | /widget/payload/ux/app = - ; /widget/payload/ux/dataBindings/3/object/id = "commerce.OrderItem.entity" ; /widget/payload/ux/dataBindings/3/query = {"kind":"object_runtime_detail","pageId":"orders","parameterId":"key"} ; /widget/payload/ux/pages/0/contextParams/- = {"paramId":"key","required":true,"runtimeKeyOf":{"id":"commerce.Order.entity","version":"0.1.0"},"type":"text"} ; /order/payload/objectType/identity = -
# ordered rows coverage conditions and bounds
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/forms/1/submitBindingId ~ required parent property "customer_number" | /widget/payload/ux/fields/9 = -
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/3/children/7/component/fieldIds ~ required child property "quantity" | /widget/payload/ux/fields/14 = - ; /widget/payload/ux/pages/0/root/children/3/children/7/component/fieldIds/1 = -
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/actionBindings/1/inputMapping/parent ~ ZEN mapping | /widget/payload/ux/actionBindings/1/inputMapping/parent = "input.draft.parent.order_number"
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/fields/18/readOnlyWhen/inputs/rowGridId ~ exact enclosing ChildGrid | /widget/payload/ux/fields/18/readOnlyWhen/inputs/rowGridId = "create-order-grid"
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/5/children/1/component/orderingKey ~ must match the owned collection | /widget/payload/ux/pages/0/root/children/5/children/1/component/orderingKey = "rank"
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/5/children/1/component/maxRows ~ must be positive and no greater | /widget/payload/ux/pages/0/root/children/5/children/1/component/maxRows = 4
rows order:row-parent child:row-child customer approve create-rows edit-rows | invalid /ux/fields/17/readOnlyWhen ~ computed_quantity | /widget/payload/ux/fields/17/readOnlyWhen = {"expression":"input.row.computed_quantity > 0","inputs":{"rowGridId":"edit-order-grid"}} ; /child/payload/objectType/properties/- = {"computed":"self.quantity * 2","id":"computed_quantity","type":{"kind":"integer"}}
# ordered rows lifecycle controls and defaults
rows-display order:display-parent child:display-child customer approve create-rows edit-rows | clean
rows-display order:display-parent child:display-child customer approve create-rows edit-rows | invalid /ux/fields/20/control ~ lifecycle-managed parent properties are read-only | /widget/payload/ux/fields/20/control = "text"
rows-display order:display-parent child:display-child customer approve create-rows edit-rows | invalid /ux/fields/22/control ~ lifecycle-managed properties are read-only | /widget/payload/ux/fields/22/control = "text"
rows-display order:display-parent child:display-child customer approve create-rows edit-rows | invalid /ux/pages/0/root/children/3/children/7/component/fieldIds ~ child grid Add requires lifecycle property "row_state" to declare a default in one of its initial states ; invalid /ux/pages/0/root/children/5/children/1/component/fieldIds ~ child grid Add requires lifecycle property "row_state" to declare a default in one of its initial states | /child/payload/objectType/properties/6/default = -
rows-display order:display-parent child:display-child customer approve create-rows edit-rows | invalid /ux/forms/1/submitBindingId ~ create form requires lifecycle property "status" to declare a default in one of its initial states | /order/payload/objectType/properties/3/default = -
"#;
query_bindings_and_cycles => r#"
# filters require direct stored columns for binding indexes
orders | invalid /ux/dataBindings/0/query/filters/0/property ~ computed filter properties have no stored column | /widget/payload/ux/dataBindings/0/query/filters/0/property/propertyId = "order_number" ; /widget/payload/ux/dataBindings/0/query/filters/0/value/value = "ORD-100" ; /widget/payload/ux/dataBindings/0/query/sort = [] ; /widget/payload/ux/fields/0/control = "display" ; /order/payload/objectType/properties/1/computed = "self.order_id"
orders | clean | /widget/payload/ux/dataBindings/0/query/filters/0/property/propertyId = "order_number" ; /widget/payload/ux/dataBindings/0/query/filters/0/value/value = "2026-10-07T00:00:00Z" ; /widget/payload/ux/dataBindings/0/query/sort = [] ; /widget/payload/ux/fields/0/control = "display" ; /order/payload/objectType/properties/1 = {"constraints":{"nullable":true},"id":"order_number","type":{"kind":"timestamp","timezone":"utc"}}
orders | clean | /widget/payload/ux/dataBindings/0/query/filters/0/property/propertyId = "order_number" ; /widget/payload/ux/dataBindings/0/query/filters/0/value/value = null ; /widget/payload/ux/dataBindings/0/query/sort = [] ; /widget/payload/ux/fields/0/control = "display" ; /order/payload/objectType/properties/1 = {"constraints":{"nullable":true},"id":"order_number","type":{"kind":"decimal","scale":2}}
orders order:wide-order customer approve | invalid /ux/dataBindings/0/query/filters/0/property ~ overflow payload | /widget/payload/ux/dataBindings/0/query/filters/0/property/propertyId = "overflow_filter" ; /widget/payload/ux/dataBindings/0/query/filters/0/value/value = "x" ; /widget/payload/ux/dataBindings/0/query/sort = [] ; /widget/payload/ux/fields/0/control = "display" ; /order/payload/objectType/properties/- = {"id":"overflow_filter","type":{"kind":"text"}}
# list sort binding index and hierarchy invariants
orders | invalid /ux/dataBindings/0/query/sort ~ at most one sort key | /widget/payload/ux/dataBindings/0/query/sort/- = {"direction":"asc","property":{"bindingId":"orders","propertyId":"revision"}}
orders | invalid /ux/dataBindings/0/query/sort/0/property ~ computed sort properties have no stored column | /order/payload/objectType/properties/1/computed = "self.order_id"
orders | invalid /ux/dataBindings/0/query/sort/0/property ~ no exact binding-index order | /order/payload/objectType/properties/1/type = {"kind":"timestamp","timezone":"utc"}
orders order:wide-order customer approve | invalid /ux/dataBindings/0/query/sort/0/property ~ overflow payload | /widget/payload/ux/dataBindings/0/query/sort/0/property/propertyId = "overflow_sort" ; /order/payload/objectType/properties/- = {"id":"overflow_sort","type":{"kind":"text"}}
orders * order-extra:order | clean | /widget/payload/ux/dataBindings/0/query/sort/0/property/propertyId = "base_number" ; /order/dependencies/- = {"artifactId":"commerce.BaseOrder.entity","kind":"entity","required":true,"version":"0.1.0"} ; /order/payload/objectType/extends = "commerce.BaseOrder" ; /order/payload/objectType/identity/0/name = "order_local" ; /order-extra/artifactId = "commerce.BaseOrder.entity" ; /order-extra/name = "commerce.BaseOrder" ; /order-extra/payload/objectType = {"identity":[{"name":"primary","properties":["base_id"]}],"links":[],"name":"commerce.BaseOrder","properties":[{"id":"base_id","type":{"kind":"text"}},{"id":"base_number","type":{"kind":"text"}}]}
orders * order-extra:order | invalid /ux/dataBindings/0/query/sort/0/property ~ declared below the hierarchy root | /order/dependencies/- = {"artifactId":"commerce.BaseOrder.entity","kind":"entity","required":true,"version":"0.1.0"} ; /order/payload/objectType/extends = "commerce.BaseOrder" ; /order/payload/objectType/identity/0/name = "order_local" ; /order-extra/artifactId = "commerce.BaseOrder.entity" ; /order-extra/name = "commerce.BaseOrder" ; /order-extra/payload/objectType = {"identity":[{"name":"primary","properties":["base_id"]}],"links":[],"name":"commerce.BaseOrder","properties":[{"id":"base_id","type":{"kind":"text"}}]}
# record query dependency cycles and acyclicity
orders | clean | /widget/payload/ux/dataBindings/- = {"bindingId":"related-customer","object":{"id":"crm.Customer.entity","version":"0.1.0"},"query":{"key":[{"propertyId":"customer_number","value":{"kind":"record","property":{"bindingId":"customer-detail","propertyId":"customer_number"}}}],"kind":"object_detail"}} ; /widget/payload/ux/dataBindings/- = {"bindingId":"related-customer-copy","object":{"id":"crm.Customer.entity","version":"0.1.0"},"query":{"key":[{"propertyId":"customer_number","value":{"kind":"record","property":{"bindingId":"related-customer","propertyId":"customer_number"}}}],"kind":"object_detail"}} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"related-customer","kind":"detail"},"nodeId":"related-customer-node"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"related-customer-copy","kind":"detail"},"nodeId":"related-customer-copy-node"}
orders | invalid /ux/dataBindings/2/query/key/0/value/property/bindingId ~ query record dependency cycle ; count 1 ; invalid /ux/dataBindings/2/query/key/0/value/property/bindingId ~ customer-detail ; no-message downstream-customer | /widget/payload/ux/dataBindings/2/query/key/0/value = {"kind":"record","property":{"bindingId":"customer-detail","propertyId":"customer_number"}} ; /widget/payload/ux/dataBindings/- = {"bindingId":"downstream-customer","object":{"id":"crm.Customer.entity","version":"0.1.0"},"query":{"key":[{"propertyId":"customer_number","value":{"kind":"record","property":{"bindingId":"customer-detail","propertyId":"customer_number"}}}],"kind":"object_detail"}} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"downstream-customer","kind":"detail"},"nodeId":"downstream-customer-node"}
orders | invalid /ux/dataBindings/2/query/key/0/value/property/bindingId ~ query record dependency cycle ; count 1 ; invalid /ux/dataBindings/2/query/key/0/value/property/bindingId ~ customer-detail ; invalid /ux/dataBindings/2/query/key/0/value/property/bindingId ~ related-customer | /widget/payload/ux/dataBindings/2/query/key/0/value = {"kind":"record","property":{"bindingId":"related-customer","propertyId":"customer_number"}} ; /widget/payload/ux/dataBindings/- = {"bindingId":"related-customer","object":{"id":"crm.Customer.entity","version":"0.1.0"},"query":{"key":[{"propertyId":"customer_number","value":{"kind":"record","property":{"bindingId":"customer-detail","propertyId":"customer_number"}}}],"kind":"object_detail"}} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"related-customer","kind":"detail"},"nodeId":"related-customer-node"}
orders | invalid /ux/dataBindings/0/query/filters/0/value/property/bindingId ~ query record dependency cycle ; count 1 ; invalid /ux/dataBindings/0/query/filters/0/value/property/bindingId ~ orders | /widget/payload/ux/dataBindings/0/query/filters/0/value = {"kind":"record","property":{"bindingId":"orders","propertyId":"status"}}
orders | invalid /ux/dataBindings/0/query/filters/0/value/property/bindingId ~ query record dependency cycle ; count 1 ; invalid /ux/dataBindings/0/query/filters/0/value/property/bindingId ~ orders ; invalid /ux/dataBindings/0/query/filters/0/value/property/bindingId ~ order-customers | /widget/payload/ux/dataBindings/0/query/filters/0/value = {"kind":"record","property":{"bindingId":"order-customers","propertyId":"display_name"}} ; /widget/payload/ux/pages/0/root/children/1/component/selection = "single"
"#;
form_input_contracts => r#"
# a nullable form input must stay clearable
nullable-form | code-count widget.interaction.nullable_without_clear 0
nullable-form | widget.interaction.nullable_without_clear /ux/pages/0/root/children/2/children/2 ; code-count widget.interaction.nullable_without_clear 1 | /widget/payload/ux/fields/6/requiredWhen = {"expression":"true","inputs":{}}
# edit forms require a matching version input mapping
versioned-form * versioned-action | clean
versioned-form * versioned-action | invalid /ux/forms/0/versionConflictBinding/inputName ~ matching edited record | /widget/payload/ux/actionBindings/0/inputs/recordBindingId = "orders"
# integer action inputs require an integral proof
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/expectedVersion = "42"
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/expectedVersion = "input.record.revision"
orders | invalid /ux/actionBindings/0/inputMapping/expectedVersion ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/expectedVersion = "1.5"
orders | invalid /ux/actionBindings/0/inputMapping/expectedVersion ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/expectedVersion = "input.record.revision + 1"
orders | invalid /ux/actionBindings/0/inputMapping/expectedVersion ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/expectedVersion = "3 / 2"
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', count: 42}" ; /approve/payload/inputSchema/properties/metadata/properties/count = {"type":"integer"}
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "({source: 'ui', count: (input.record.revision)})" ; /approve/payload/inputSchema/properties/metadata/properties/count = {"type":"integer"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', count: 1.5}" ; /approve/payload/inputSchema/properties/metadata/properties/count = {"type":"integer"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: \"ui\", count: 1.5}" ; /approve/payload/inputSchema/properties/metadata/properties/count = {"type":"integer"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', count: 1 + 1}" ; /approve/payload/inputSchema/properties/metadata/properties/count = {"type":"integer"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', count: input.record.revision + 1}" ; /approve/payload/inputSchema/properties/metadata/properties/count = {"type":"integer"}
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', samples: [(1), input.record.revision, 2]}" ; /approve/payload/inputSchema/properties/metadata/properties/samples = {"items":{"type":"integer"},"type":"array"}
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', samples: [42.0]}" ; /approve/payload/inputSchema/properties/metadata/properties/samples = {"items":{"type":"integer"},"type":"array"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', samples: [1, 1.5]}" ; /approve/payload/inputSchema/properties/metadata/properties/samples = {"items":{"type":"integer"},"type":"array"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', samples: [1, input.record.revision + 1]}" ; /approve/payload/inputSchema/properties/metadata/properties/samples = {"items":{"type":"integer"},"type":"array"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ may be null | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', samples: [1, null, input.record.revision]}" ; /approve/payload/inputSchema/properties/metadata/properties/samples = {"items":{"type":["integer","null"]},"type":"array"}
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', rows: [{count: 1}, {count: null}]}" ; /approve/payload/inputSchema/properties/metadata/properties/rows = {"items":{"additionalProperties":false,"properties":{"count":{"type":["integer","null"]}},"required":["count"],"type":"object"},"type":"array"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', rows: [{count: 1}, {count: null}, {count: 1.5}]}" ; /approve/payload/inputSchema/properties/metadata/properties/rows = {"items":{"additionalProperties":false,"properties":{"count":{"type":["integer","null"]}},"required":["count"],"type":"object"},"type":"array"}
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', rows: [{counts: [1, input.record.revision]}, {counts: [(2), 3]}]}" ; /approve/payload/inputSchema/properties/metadata/properties/rows = {"items":{"additionalProperties":false,"properties":{"counts":{"items":{"type":"integer"},"type":"array"}},"required":["counts"],"type":"object"},"type":"array"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', rows: [{counts: [1]}, {counts: [2, 1.5]}]}" ; /approve/payload/inputSchema/properties/metadata/properties/rows = {"items":{"additionalProperties":false,"properties":{"counts":{"items":{"type":"integer"},"type":"array"}},"required":["counts"],"type":"object"},"type":"array"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', rows: [{counts: [1]}, {counts: [input.record.revision + 1]}]}" ; /approve/payload/inputSchema/properties/metadata/properties/rows = {"items":{"additionalProperties":false,"properties":{"counts":{"items":{"type":"integer"},"type":"array"}},"required":["counts"],"type":"object"},"type":"array"}
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', matrix: [[1, 2], [input.record.revision, 3]]}" ; /approve/payload/inputSchema/properties/metadata/properties/matrix = {"items":{"items":{"type":"integer"},"type":"array"},"type":"array"}
orders | invalid /ux/actionBindings/0/inputMapping/metadata ~ integer | /widget/payload/ux/actionBindings/0/inputMapping/metadata = "{source: 'ui', matrix: [[1], [2, 1.5]]}" ; /approve/payload/inputSchema/properties/metadata/properties/matrix = {"items":{"items":{"type":"integer"},"type":"array"},"type":"array"}
# optional and display form input contracts
orders | clean | /widget/payload/ux/actionBindings/0/inputMapping/note = "input.draft.note" ; /widget/payload/ux/fields/- = {"control":"text","fieldId":"approve-note","label":{"en":"note"},"target":{"formId":"approve-form","inputName":"note","kind":"form_input"}} ; /widget/payload/ux/forms/0/inputNames/- = "note" ; /widget/payload/ux/pages/0/root/children/2/children/- = {"children":[],"component":{"fieldId":"approve-note","kind":"field"},"nodeId":"approve-note-node","semanticId":"approve-note-field"}
nullable-form | invalid /ux/forms/0/inputNames/2 ~ no action input mapping | /widget/payload/ux/actionBindings/0/inputMapping/comment = -
nullable-form | clean | /widget/payload/ux/fields/6/control = "display" ; /widget/payload/ux/fields/6/fieldId = "approve-comment-display" ; /widget/payload/ux/pages/0/root/children/2/children/2 = {"children":[],"component":{"fieldId":"approve-comment-display","kind":"field"},"nodeId":"approve-comment-display-node","semanticId":"approve-comment-display-field"}
orders | invalid /ux/fields/5/target/initial ~ required display form input | /widget/payload/ux/fields/5/control = "display"
orders | invalid /ux/fields/4/target/initial ~ required display form input | /widget/payload/ux/fields/4/target/initial = -
orders | invalid /ux/fields/4/target/initial ~ type does not fit | /widget/payload/ux/fields/4/target/initial/propertyId = "revision"
orders | invalid /ux/fields/4/target/initial ~ unavailable from the form's record source | /widget/payload/ux/fields/4/target/initial = {"bindingId":"order-customers","propertyId":"display_name"} ; /widget/payload/ux/forms/0/dataBindingId = "order-customers"
orders * approve-extra:approve | only widget.interaction.control_missing_for_transition | /widget/dependencies/- = {"artifactId":"commerce.order.tag.action","kind":"action","required":true,"version":"0.1.0"} ; /widget/payload/ux/actionBindings/- = {"action":{"id":"commerce.order.tag.action","version":"0.1.0"},"bindingId":"tag-orders","inputMapping":{"tags":"[]"},"inputs":{},"requiredCapability":"commerce.order.tag"} ; /approve-extra/artifactId = "commerce.order.tag.action" ; /approve-extra/name = "Tag orders" ; /approve-extra/payload/actionId = "commerce.order.tag" ; /approve-extra/payload/inputSchema/properties = {"tags":{"items":{"type":"string"},"type":"array"}} ; /approve-extra/payload/inputSchema/required = []
"#;
composed_widget_contracts => r#"
# a composed page is held to its placed catalog declarations
composed * +page:catalog-page | no-message fails typed UX validation
composed * +page:catalog-page | invalid /ux/pages/0/root/children/3/component ~ fails typed UX validation | /base/page/payload/ux/catalog/- = {"entryId":"tile","label":{"en":"Tile"},"trust":"native"}
composed * +page:catalog-page | invalid /ux/pages/0/root/children/3/component ~ fails typed UX validation | /base/page/payload/ux/catalog/0/renders = "number" ; /base/page/payload/ux/catalog/- = {"entryId":"money","label":{"en":"Money"},"renders":"number","trust":"native"}
composed * +page:catalog-page | invalid /ux/pages/0/root/children/3/component ~ fails typed UX validation | /base/page/payload/ux/catalog/0/machine = {"events":[],"fields":[],"initialStateId":"missing","machineVersion":"0.1","states":[{"role":"idle","stateId":"idle"}],"transitions":[]}
# composed binding surface isolation
imported-row-list | clean
composed-row-list * +page:imported-row-list | clean
composed-row-list * +page:imported-row-list | invalid /ux/overrides/0/value/condition/inputs/recordBindingId ~ record input ; count 1 | /widget/payload/ux/dataBindings/0/query/page/maxSize = 20 ; /widget/payload/ux/pages/0/root/semanticId = - ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"kind":"composition","pageId":"baseline-page","widget":{"id":"commerce.widget.baseline","version":"0.1.0"}},"nodeId":"host-composition","semanticId":"host-composition"} ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"dataBindingId":"orders","fields":[],"kind":"list","selection":"none"},"nodeId":"host-alias-list"} ; /widget/payload/ux/pages/0/root/component = {"kind":"section","section":{"fields":[],"kind":"section","label":{"en":"Host"},"order":1,"sectionId":"host-section"}} ; /widget/payload/ux/pages/0/root/nodeId = "host-root"
imported-selection-list | clean
composed-selection-list * +page:imported-selection-list | clean
composed-selection-list * +page:imported-selection-list | invalid /ux/overrides/0/value/condition/inputs/selectionBindingId ~ selection | /widget/payload/ux/dataBindings/0/query/page/maxSize = 20
# composed control overrides keep required form initialization metadata
required-form | clean
composed * +page:required-form | invalid /ux/overrides/0/value/control ~ required display form input | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-required-alias","value":{"control":"display","kind":"control"}}
composed * +page:required-form | invalid /ux/overrides/0/value/control ~ required display form input | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-required-reason","value":{"control":"display","kind":"control"}}
required-form | clean | /widget/dependencies/- = @orders /dependencies/1 ; /widget/payload/ux/dataBindings = @baseline /payload/ux/dataBindings ; /widget/payload/ux/fields/0/target/initial = {"bindingId":"orders","propertyId":"revision"} ; /widget/payload/ux/forms/0/dataBindingId = "orders"
composed * +page:required-form | clean | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-required-alias","value":{"control":"display","kind":"control"}} ; /base/page/dependencies/- = @orders /dependencies/1 ; /base/page/payload/ux/dataBindings = @baseline /payload/ux/dataBindings ; /base/page/payload/ux/fields/0/target/initial = {"bindingId":"orders","propertyId":"revision"} ; /base/page/payload/ux/forms/0/dataBindingId = "orders"
# composed ownership parameter and collision refusals
required-form | clean | /widget/dependencies = [{"artifactId":"crm.Customer.entity","kind":"entity","required":true,"version":"0.1.0"},{"artifactId":"commerce.order.approve.action","kind":"action","required":true,"version":"0.1.0"}] ; /widget/payload/ux/actionBindings/0/inputMapping/reason = "\"Approved\"" ; /widget/payload/ux/actionBindings/0/inputs = {} ; /widget/payload/ux/fields = [] ; /widget/payload/ux/forms/0/inputNames = [] ; /widget/payload/ux/pages/0/root/children = [] ; /widget/payload/ux/pages/0/root/semanticId = "baseline-form-owned"
composed * +page:required-form | invalid /ux/overrides/0/value/condition/inputs/selectionBindingId ~ selection | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-form-owned","value":{"condition":{"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}},"kind":"visibility"}} ; /base/page/dependencies = [{"artifactId":"crm.Customer.entity","kind":"entity","required":true,"version":"0.1.0"},{"artifactId":"commerce.order.approve.action","kind":"action","required":true,"version":"0.1.0"}] ; /base/page/payload/ux/actionBindings/0/inputMapping/reason = "\"Approved\"" ; /base/page/payload/ux/actionBindings/0/inputs = {} ; /base/page/payload/ux/fields = [] ; /base/page/payload/ux/forms/0/inputNames = [] ; /base/page/payload/ux/pages/0/root/children = [] ; /base/page/payload/ux/pages/0/root/semanticId = "baseline-form-owned"
imported-row-list | invalid /ux/fields/0 ~ field value requires an available | /widget/payload/ux/pages/0/root/component = {"kind":"section","section":{"fields":[{"bindingId":"orders","propertyId":"order_number"}],"kind":"section","label":{"en":"Orders"},"order":1,"sectionId":"baseline-order-section"}} ; /widget/payload/ux/pages/0/root/semanticId = "baseline-order-section"
composed * +page:imported-row-list | invalid /ux/pages/0/root/children/3/component ~ fails typed UX validation | /base/page/payload/ux/pages/0/root/component = {"kind":"section","section":{"fields":[{"bindingId":"orders","propertyId":"order_number"}],"kind":"section","label":{"en":"Orders"},"order":1,"sectionId":"baseline-order-section"}} ; /base/page/payload/ux/pages/0/root/semanticId = "baseline-order-section"
baseline | clean | /widget/payload/ux/pages/0/contextParams/- = {"paramId":"customerNumber","required":true,"type":"text"} ; /widget/payload/ux/pages/0/root/semanticId = "baseline-parameter-field"
composed * +page:baseline | invalid /ux/pages/0/root/children/3/component/pageId ~ required context | /base/page/payload/ux/pages/0/contextParams/- = {"paramId":"customerNumber","required":true,"type":"text"} ; /base/page/payload/ux/pages/0/root/semanticId = "baseline-parameter-field"
composed * +page:baseline | invalid /ux/pages/0/root/children/3/component ~ semantic | /base/page/payload/ux/pages/0/root/semanticId = "orders-page"
# composing one page preserves unrelated forms and override only placements
unrelated-form-page | clean
composed * +page:unrelated-form-page | clean | /widget/payload/ux/pages/1/root/semanticId = "unrelated-root-semantic"
toolbar-page | clean
toolbar * +page:toolbar-page | clean | /widget/dependencies/- = {"artifactId":"commerce.widget.baseline","kind":"widget","required":true,"version":"0.1.0"} ; /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-action-semantic","value":{"kind":"action_placement","placementId":"approve-secondary-footer"}} ; /widget/payload/ux/pages/0/root/children/3/component = {"kind":"composition","pageId":"baseline-page","widget":{"id":"commerce.widget.baseline","version":"0.1.0"}} ; /widget/payload/ux/pages/0/root/children/3/nodeId = "baseline-composition-node" ; /widget/payload/ux/pages/0/root/children/3/semanticId = "baseline-composition"
# enum selects and imported override contexts
composed * +page:baseline | invalid /ux/overrides/0/control ~ incompatible | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-revision","value":{"control":"number","kind":"control"}}
composed * +page:select-with-query | clean | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-revision","value":{"control":"select","kind":"control"}} ; /base/page/dependencies/1 = - ; /base/page/payload/ux/dataBindings/1/bindingId = "customer-options" ; /base/page/payload/ux/dataBindings/1/object/id = "crm.Customer.entity" ; /base/page/payload/ux/fields/0/optionQueryBindingId = "customer-options"
baseline order customer:enum-customer approve | clean | /widget/payload/ux/fields/0/control = "select"
baseline order customer:enum-customer approve | clean | /widget/payload/ux/fields/0/control = "display"
composed order customer:enum-customer approve +page:baseline | clean | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-revision-field","value":{"control":"select","kind":"control"}} ; /base/page/payload/ux/fields/0/control = "display"
select-with-query order customer:enum-customer approve status-option | clean
select-with-query order customer:enum-customer approve status-option | clean | /widget/payload/ux/fields/0/control = "display"
composed order customer:enum-customer approve status-option +page:select-with-query | clean | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-revision-field","value":{"control":"select","kind":"control"}} ; /base/page/payload/ux/fields/0/control = "display"
select-with-query order customer:enum-customer approve status-option | invalid /ux/fields/0/control ~ incompatible | /status-option/payload/objectType/properties/0/type = {"kind":"integer"}
select-with-query order customer:enum-customer approve status-option | clean | /widget/payload/ux/fields/0/control = "display" ; /status-option/payload/objectType/properties/0/type = {"kind":"integer"}
composed order customer:enum-customer approve status-option +page:select-with-query | invalid /ux/overrides/0/control ~ incompatible | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-revision-field","value":{"control":"select","kind":"control"}} ; /status-option/payload/objectType/properties/0/type = {"kind":"integer"} ; /base/page/payload/ux/fields/0/control = "display"
select-with-query order customer:enum-customer approve status-option | invalid /ux/fields/0/control ~ incompatible | /status-option/payload/objectType/properties/0/type/values/1/value = "cancelled"
"#;
action_placement_and_draft_ownership => r#"
# draft backed bindings cannot escape their owning form
footer | clean
toolbar | invalid /ux/actionBindings/1/inputs/draftFormId ~ every invocation | /widget/payload/ux/actionBindings = @footer /payload/ux/actionBindings ; /widget/payload/ux/actionPlacements/1/confirmation = {"severity":"confirm","strength":"click"}
footer | invalid /ux/actionBindings/1/inputs/draftFormId ~ every invocation | /widget/payload/ux/actionPlacements/1/location = "row" ; /widget/payload/ux/actionPlacements/1/selectionBindingId = "orders" ; /widget/payload/ux/pages/0/root/children/0/children/- = @footer /payload/ux/pages/0/root/children/2/children/2 ; /widget/payload/ux/pages/0/root/children/2/children/2 = -
footer | invalid /ux/actionBindings/1/inputs/draftFormId ~ every invocation | /widget/payload/ux/actionPlacements/1/location = "selection" ; /widget/payload/ux/actionPlacements/1/selectionBindingId = "orders" ; /widget/payload/ux/pages/0/root/children/0/children/- = @footer /payload/ux/pages/0/root/children/2/children/2 ; /widget/payload/ux/pages/0/root/children/2/children/2 = -
footer | invalid /ux/actionBindings/1/inputs/draftFormId ~ every invocation | /widget/payload/ux/actionPlacements/1/location = "detail" ; /widget/payload/ux/pages/0 = @orders /payload/ux/pages/0 ; /widget/payload/ux/pages/1/root/children/- = @footer /payload/ux/pages/0/root/children/2/children/2
footer | invalid /ux/actionBindings/1/inputs/draftFormId ~ every invocation | /widget/payload/ux/actionPlacements/- = {"bindingId":"approve-secondary","confirmation":{"severity":"confirm","strength":"click"},"label":{"en":"Save draft"},"location":"toolbar","order":2,"placementId":"secondary-toolbar","selectionInputMapping":{}} ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"kind":"action","placementId":"secondary-toolbar"},"nodeId":"secondary-toolbar-node"}
footer | invalid /ux/actionBindings/1/inputs/draftFormId ~ every invocation | /widget/payload/ux/actionBindings/- = {"action":{"id":"commerce.order.approve.action","version":"0.1.0"},"bindingId":"other-submit","inputMapping":{"orderId":"\"ORD-100\"","reason":"\"Approved\""},"inputs":{},"requiredCapability":"commerce.order.approve"} ; /widget/payload/ux/forms/- = {"dataBindingId":"orders","formId":"other-form","inputNames":[],"mode":"action_input","submit":{"confirmation":{"message":{"en":"Approve this order?"},"severity":"confirm","strength":"click"},"label":{"en":"Approve order"}},"submitBindingId":"other-submit"} ; /widget/payload/ux/pages/0/root/children/- = {"children":[{"children":[],"component":{"kind":"action","placementId":"approve-secondary-footer"},"nodeId":"other-footer-node"}],"component":{"formId":"other-form","kind":"form"},"nodeId":"other-form-node"}
# draft conditions require the matching form at each render site
orders | clean | /widget/payload/ux/fields/4/visibleWhen = {"expression":"input.draft.reason != \"\"","inputs":{"draftFormId":"approve-form"}}
footer | clean | /widget/payload/ux/actionPlacements/1/enabledWhen = {"expression":"input.draft.reason != \"\"","inputs":{"draftFormId":"approve-form"}}
orders | invalid /ux/fields/0/visibleWhen/inputs/draftFormId ~ matching form | /widget/payload/ux/fields/0/visibleWhen = {"expression":"input.draft.reason != \"\"","inputs":{"draftFormId":"approve-form"}}
orders | invalid /ux/navigationItems/0/visibleWhen/inputs/draftFormId ~ matching form | /widget/payload/ux/navigationItems/0/visibleWhen = {"expression":"input.draft.reason != \"\"","inputs":{"draftFormId":"approve-form"}}
orders | invalid /ux/actionPlacements/0/enabledWhen/inputs/draftFormId ~ matching form | /widget/payload/ux/actionPlacements/0/enabledWhen = {"expression":"input.draft.reason != \"\"","inputs":{"draftFormId":"approve-form"}}
composed * +page:baseline | invalid /ux/overrides/0/value/condition/inputs/draftFormId ~ matching form | /widget/payload/ux/overrides/- = {"targetSemanticId":"baseline-revision-field","value":{"condition":{"expression":"input.draft.reason != \"\"","inputs":{"draftFormId":"approve-form"}},"kind":"visibility"}} ; /base/page/payload/ux/pages/0/root/semanticId = "baseline-root"
empty-form | clean
empty-form | clean | /widget/payload/ux/actionBindings/0/inputs/draftFormId = "approve-form"
empty-form | invalid /ux/actionBindings/0/inputMapping/orderId ~ incompatible | /widget/payload/ux/actionBindings/0/inputMapping/orderId = "input.draft.orderId" ; /widget/payload/ux/actionBindings/0/inputs/draftFormId = "approve-form"
empty-form | clean | /widget/payload/ux/actionBindings/0/inputMapping/orderId = "input.record.order_id" ; /widget/payload/ux/actionBindings/0/inputs/draftFormId = "approve-form"
empty-form | invalid /ux/forms/0/submitBindingId ~ declare this form | /widget/payload/ux/actionBindings/0/inputMapping/orderId = "input.record.order_id" ; /widget/payload/ux/actionBindings/0/inputs/draftFormId = "other-form"
orders | invalid /ux/forms/0/submitBindingId ~ declare this form | /widget/payload/ux/actionBindings/0/inputs/draftFormId = -
empty-form | invalid /ux/actionPlacements/0/formId ~ render | /widget/payload/ux/pages/0/root/children/2 = -
empty-form | invalid /ux/actionPlacements/0/formId ~ render | /widget/payload/ux/pages/0/root/children/2 = - ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"formId":"approve-form","kind":"form"},"nodeId":"approve-form-node","semanticId":"approve-form-surface"}
# footer and toolbar placement invariants
toolbar | invalid /ux/actionBindings/1/inputs/selectionBindingId ~ selection | /widget/payload/ux/actionBindings/1/inputs/selectionBindingId = "orders"
footer | invalid /ux/pages/0/root/children/2/children/2/component/placementId ~ own submit action as a secondary footer action | /widget/payload/ux/actionPlacements/1/bindingId = "approve"
footer | invalid /ux/actionPlacements/1/formId ~ must use the form's submit action binding | /widget/payload/ux/actionPlacements/1/formId = "approve-form"
# shared binding and selection opener isolation
orders | invalid /ux/actionBindings/0/inputs/recordBindingId ~ record | /widget/payload/ux/actionBindings/0/inputMapping/orderId = "input.record.order_id" ; /widget/payload/ux/actionPlacements/- = {"bindingId":"approve","confirmation":{"severity":"safe","strength":"none"},"formId":"approve-form","label":{"en":"Approve"},"location":"toolbar","order":1,"placementId":"approve-toolbar","selectionInputMapping":{}} ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none" ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"kind":"action","placementId":"approve-toolbar"},"nodeId":"approve-toolbar-node","semanticId":"approve-toolbar-action"}
orders | clean | /widget/payload/ux/actionPlacements/0/enabledWhen = {"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}} ; /widget/payload/ux/actionPlacements/0/location = "selection"
orders | invalid /ux/actionBindings/0/inputs/selectionBindingId ~ selection | /widget/payload/ux/actionBindings/0/inputs/selectionBindingId = "orders" ; /widget/payload/ux/actionPlacements/0/enabledWhen = {"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}} ; /widget/payload/ux/actionPlacements/0/location = "selection"
orders | invalid /ux/fields/4/visibleWhen/inputs/selectionBindingId ~ selection | /widget/payload/ux/actionPlacements/0/enabledWhen = {"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}} ; /widget/payload/ux/actionPlacements/0/location = "selection" ; /widget/payload/ux/fields/4/visibleWhen = {"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}}
# zero input toolbar binding contracts
toolbar | clean
noop-toolbar * noop-action | clean
noop-toolbar * noop-action | invalid /ux/actionBindings/1/inputs/recordBindingId ~ record input | /widget/payload/ux/actionBindings/1/inputs/recordBindingId = "missing-record"
noop-toolbar * noop-action | invalid /ux/actionBindings/1/inputs/recordBindingId ~ record input | /widget/payload/ux/actionBindings/1/inputs/recordBindingId = "orders"
noop-toolbar * noop-action | invalid /ux/actionBindings/1/inputs/selectionBindingId ~ selection | /widget/payload/ux/actionBindings/1/inputs/selectionBindingId = "orders"
noop-toolbar * noop-action | invalid /ux/actionBindings/1/inputs/draftFormId ~ every invocation | /widget/payload/ux/actionBindings/1/inputs/draftFormId = "approve-form"
noop-toolbar * noop-action | invalid /ux/actionBindings/1/inputs/contextPageId ~ context is unavailable | /widget/payload/ux/actionBindings/1/inputs/contextPageId = "customer"
"#;
record_context_at_each_render_site => r#"
# row surface and page navigation record isolation
orders | invalid /ux/fields/0 ~ field value requires an available | /widget/payload/ux/fields/0/visibleWhen = - ; /widget/payload/ux/pages/0/root/children/0/component/fields/0 = - ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none" ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"page-order-number-node"}
orders | invalid /ux/fields/0 ~ field value requires an available | /widget/payload/ux/fields/0/visibleWhen = - ; /widget/payload/ux/pages/0/root/children/0/component/fields/0 = - ; /widget/payload/ux/pages/0/root/children/0/component/selection = "multiple" ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"page-order-number-node"}
orders | clean | /widget/payload/ux/fields/0/visibleWhen = - ; /widget/payload/ux/pages/0/root/children/0/component/fields/0 = - ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"page-order-number-node"}
orders | invalid /ux/fields/0 ~ field value requires an available | /widget/payload/ux/fields/0/visibleWhen = - ; /widget/payload/ux/pages/0/root/children/0/component/fields/0 = - ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none" ; /widget/payload/ux/pages/0/root/component/section/fields/- = {"bindingId":"orders","propertyId":"order_number"}
orders | invalid /ux/fields/0 ~ field value requires an available | /widget/payload/ux/fields/0/visibleWhen = - ; /widget/payload/ux/pages/0/root/children/0/component/fields/0 = - ; /widget/payload/ux/pages/0/root/children/0/component/selection = "multiple" ; /widget/payload/ux/pages/0/root/component/section/fields/- = {"bindingId":"orders","propertyId":"order_number"}
orders | clean | /widget/payload/ux/fields/0/visibleWhen = - ; /widget/payload/ux/pages/0/root/children/0/component/fields/0 = - ; /widget/payload/ux/pages/0/root/component/section/fields/- = {"bindingId":"orders","propertyId":"order_number"}
orders | clean | /widget/payload/ux/dataBindings/1/query = {"filters":[],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]} ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none"
orders | invalid /ux/fields/0/visibleWhen/inputs/recordBindingId ~ record input ; invalid /ux/fields/0 ~ field value requires an available ; count 2 | /widget/payload/ux/dataBindings/1/query = {"filters":[],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]} ; /widget/payload/ux/pages/0/root/children/0/component/fields/0 = - ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none" ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"page-order-number-node"}
orders | invalid /ux/fields/0/visibleWhen/inputs/recordBindingId ~ record input ; invalid /ux/fields/0 ~ field value requires an available ; count 2 | /widget/payload/ux/dataBindings/1/query = {"filters":[],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]} ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none" ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"page-order-number-node"}
orders | clean | /widget/payload/ux/dataBindings/1/query = {"filters":[],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]} ; /widget/payload/ux/fields/4/visibleWhen = @orders /payload/ux/fields/0/visibleWhen ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none"
orders | invalid /ux/navigationItems/0/visibleWhen/inputs/recordBindingId ~ record input | /widget/payload/ux/dataBindings/1/query = {"filters":[],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]} ; /widget/payload/ux/navigationItems/0/visibleWhen = @orders /payload/ux/fields/0/visibleWhen ; /widget/payload/ux/pages/0/root/children/0/children/0 = - ; /widget/payload/ux/pages/0/root/children/0/component/selection = "none" ; /widget/payload/ux/pages/0/root/children/- = @orders /payload/ux/pages/0/root/children/0/children/0
orders | invalid /ux/navigationItems/0/visibleWhen/inputs/recordBindingId ~ record input | /widget/payload/ux/app/navigationItemIds/- = "customer-nav" ; /widget/payload/ux/navigationItems/0/visibleWhen = @orders /payload/ux/fields/0/visibleWhen
# selected record field and form consumers require rendered list
orders | clean | /widget/payload/ux/fields/0/visibleWhen = {"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}}
orders | invalid /ux/fields/0/visibleWhen/inputs/selectionBindingId ~ selection | /widget/payload/ux/fields/0/visibleWhen = {"expression":"len(input.selection) > 0","inputs":{"selectionBindingId":"orders"}} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"borrowed-order-number-node","semanticId":"borrowed-order-number"}
orders | invalid /ux/fields/0/visibleWhen/inputs/recordBindingId ~ record input | /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"customer-order-number-node"}
orders | clean | /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"fieldId":"order-number","kind":"field"},"nodeId":"customer-order-number-node"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"orders","fields":[],"kind":"list","selection":"single"},"nodeId":"customer-orders-list-node"}
empty-form | invalid /ux/forms/0/dataBindingId ~ prefill | /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"formId":"approve-form","kind":"form"},"nodeId":"customer-approve-form-node"}
empty-form | clean | /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"formId":"approve-form","kind":"form"},"nodeId":"customer-approve-form-node"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"orders","fields":[],"kind":"list","selection":"single"},"nodeId":"customer-orders-list-node"}
# selected record navigation and detail consumers require rendered list
orders | clean | /widget/payload/ux/navigationItems/0/visibleWhen = @orders /payload/ux/fields/0/visibleWhen
orders | invalid /ux/navigationItems/0/visibleWhen/inputs/recordBindingId ~ record input | /widget/payload/ux/navigationItems/0/visibleWhen = @orders /payload/ux/fields/0/visibleWhen ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"itemId":"customer-nav","kind":"navigation"},"nodeId":"customer-navigation-borrowed-node"}
orders | clean | /widget/payload/ux/navigationItems/0/visibleWhen = @orders /payload/ux/fields/0/visibleWhen ; /widget/payload/ux/pages/0/root/children/0/children/0 = - ; /widget/payload/ux/pages/0/root/children/1/component/selection = "single" ; /widget/payload/ux/pages/0/root/children/- = @orders /payload/ux/pages/0/root/children/0/children/0
orders | invalid /ux/navigationItems/0/visibleWhen/inputs/recordBindingId ~ record input | /widget/payload/ux/navigationItems/0/visibleWhen = @orders /payload/ux/fields/0/visibleWhen ; /widget/payload/ux/pages/0/root/children/0/children/0 = - ; /widget/payload/ux/pages/0/root/children/1/component/selection = "single" ; /widget/payload/ux/pages/0/root/children/- = @orders /payload/ux/pages/0/root/children/0/children/0 ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"itemId":"customer-nav","kind":"navigation"},"nodeId":"customer-selected-navigation-node","semanticId":"customer-selected-navigation"}
orders | clean | /widget/payload/ux/navigationItems/0/visibleWhen = @orders /payload/ux/fields/0/visibleWhen ; /widget/payload/ux/pages/0/root/children/0/children/0 = - ; /widget/payload/ux/pages/0/root/children/1/component/selection = "single" ; /widget/payload/ux/pages/0/root/children/- = @orders /payload/ux/pages/0/root/children/0/children/0 ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"itemId":"customer-nav","kind":"navigation"},"nodeId":"customer-selected-navigation-node","semanticId":"customer-selected-navigation"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"orders","fields":[],"kind":"list","selection":"single"},"nodeId":"customer-orders-list-node"}
orders | invalid /ux/dataBindings/2/query/key/0/value ~ record value requires | /widget/payload/ux/dataBindings/2/query/key/0/value = @orders /payload/ux/navigationItems/0/destination/parameters/customerNumber
orders | clean | /widget/payload/ux/dataBindings/2/query/key/0/value = @orders /payload/ux/navigationItems/0/destination/parameters/customerNumber ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"orders","fields":[],"kind":"list","selection":"single"},"nodeId":"customer-orders-list-node"}
# selected record query and navigation consumers require rendered list
orders | clean | /widget/payload/ux/dataBindings/- = {"bindingId":"matching-orders","object":{"id":"commerce.Order.entity","version":"0.1.0"},"query":{"filters":[{"operator":"eq","property":{"bindingId":"matching-orders","propertyId":"status"},"value":{"kind":"record","property":{"bindingId":"orders","propertyId":"status"}}}],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]}} ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"dataBindingId":"matching-orders","fields":[],"kind":"list","selection":"none"},"nodeId":"matching-orders-node"}
orders | invalid /ux/dataBindings/3/query/filters/0/value ~ record value requires | /widget/payload/ux/dataBindings/- = {"bindingId":"matching-orders","object":{"id":"commerce.Order.entity","version":"0.1.0"},"query":{"filters":[{"operator":"eq","property":{"bindingId":"matching-orders","propertyId":"status"},"value":{"kind":"record","property":{"bindingId":"orders","propertyId":"status"}}}],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]}} ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"dataBindingId":"matching-orders","fields":[],"kind":"list","selection":"none"},"nodeId":"matching-orders-node"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"matching-orders","fields":[],"kind":"list","selection":"none"},"nodeId":"customer-matching-orders-node"}
orders | clean | /widget/payload/ux/dataBindings/- = {"bindingId":"matching-orders","object":{"id":"commerce.Order.entity","version":"0.1.0"},"query":{"filters":[{"operator":"eq","property":{"bindingId":"matching-orders","propertyId":"status"},"value":{"kind":"record","property":{"bindingId":"orders","propertyId":"status"}}}],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]}} ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"dataBindingId":"matching-orders","fields":[],"kind":"list","selection":"none"},"nodeId":"matching-orders-node"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"matching-orders","fields":[],"kind":"list","selection":"none"},"nodeId":"customer-matching-orders-node"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"orders","fields":[],"kind":"list","selection":"single"},"nodeId":"customer-orders-list-node"}
orders | invalid /ux/dataBindings/1/query/sourceBindingId ~ single-selection list | /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"order-customers","fields":[{"bindingId":"order-customers","propertyId":"display_name"}],"kind":"list","selection":"none"},"nodeId":"customer-linked-customers-node","semanticId":"customer-linked-customers"}
orders | clean | /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"order-customers","fields":[{"bindingId":"order-customers","propertyId":"display_name"}],"kind":"list","selection":"none"},"nodeId":"customer-linked-customers-node","semanticId":"customer-linked-customers"} ; /widget/payload/ux/pages/1/root/children/- = {"children":[],"component":{"dataBindingId":"orders","fields":[],"kind":"list","selection":"single"},"nodeId":"customer-orders-list-node"}
"#;
runtime_keys_and_metric_display => r#"
# fixture row transition uses the runtime id instead of the business order id
empty-form order:display-parent customer approve | clean | /widget/payload/ux/actionBindings/0/inputMapping/orderId = "input.recordKey" ; /widget/payload/ux/actionPlacements/0/formId = - ; /widget/payload/ux/forms = [] ; /widget/payload/ux/pages/0/root/children/2 = - ; /order/payload/objectType/ownedCollections = - ; /order/payload/objectType/links/1 = - ; /order/payload/objectType/properties/7 = - ; /approve/payload/effectProgram = {"entityArtifactId":"commerce.Order.entity","entityArtifactVersion":"0.1.0","kind":"fire_transition","lifecycle":"status","objectIdField":"orderId","objectKind":"commerce.Order","transition":"approve"} ; /approve/payload/writes = [{"change":"modified","entityKind":"commerce.Order"}]
empty-form order:display-parent customer approve | invalid /ux/pages/0/root/children/0/children/1 ~ objectIdField must map directly from input.recordKey | /widget/payload/ux/actionBindings/0/inputMapping/orderId = "input.record.order_id" ; /widget/payload/ux/actionPlacements/0/formId = - ; /widget/payload/ux/forms = [] ; /widget/payload/ux/pages/0/root/children/2 = - ; /order/payload/objectType/ownedCollections = - ; /order/payload/objectType/links/1 = - ; /order/payload/objectType/properties/7 = - ; /approve/payload/effectProgram = {"entityArtifactId":"commerce.Order.entity","entityArtifactVersion":"0.1.0","kind":"fire_transition","lifecycle":"status","objectIdField":"orderId","objectKind":"commerce.Order","transition":"approve"} ; /approve/payload/writes = [{"change":"modified","entityKind":"commerce.Order"}]
# metric bucket display format contracts
orders | clean | /widget/payload/ux/fields/1/format = "metric_buckets" ; /widget/payload/ux/fields/1/target/property/propertyId = "buckets" ; /widget/payload/ux/pages/0/root/children/0/component/fields/1/propertyId = "buckets" ; /order/payload/objectType/properties/- = {"constraints":{"nullable":false},"id":"buckets","type":{"kind":"json-ext"}}
orders | clean | /widget/payload/ux/fields/1/format = "metric_buckets" ; /widget/payload/ux/fields/1/target/property/propertyId = "buckets" ; /widget/payload/ux/pages/0/root/children/0/component/fields/1/propertyId = "buckets" ; /order/payload/objectType/properties/- = {"constraints":{"nullable":true},"id":"buckets","type":{"kind":"json-ext"}}
orders | invalid /ux/fields/1/format ~ json-ext property | /widget/payload/ux/fields/1/format = "metric_buckets"
orders | invalid /ux/fields/1/control ~ incompatible ; invalid /ux/fields/1/format ~ incompatible | /widget/payload/ux/fields/1/control = "text_area" ; /widget/payload/ux/fields/1/format = "metric_buckets" ; /widget/payload/ux/fields/1/target/property/propertyId = "buckets" ; /widget/payload/ux/pages/0/root/children/0/component/fields/1/propertyId = "buckets" ; /order/payload/objectType/properties/- = {"constraints":{"nullable":false},"id":"buckets","type":{"kind":"json-ext"}}
orders | invalid /ux/fields/4/format ~ not an input | /widget/payload/ux/fields/4/format = "metric_buckets"
# navigation forwards runtime key context only with the same entity marker
forwarded-key | only widget.interaction.unreachable_page widget.interaction.keyboard_unreachable_control
forwarded-key | invalid /ux/navigationItems/2/destination/parameters/orderKey ~ same required text runtimeKeyOf entity | /widget/payload/ux/pages/2/contextParams/0/runtimeKeyOf/id = "crm.Customer.entity"
forwarded-key | invalid /ux/navigationItems/2/destination/parameters/orderKey ~ runtime-key context parameters cannot be copied to unmarked destination parameters | /widget/payload/ux/pages/2/contextParams/0/runtimeKeyOf = -
# navigation runtime keys require a matching marked entity and record context
runtime-nav | clean
runtime-nav | clean | /widget/payload/ux/app/routes/- = {"pageId":"order-runtime-key","parameters":[{"contextParameterId":"orderKey","routeParameter":"orderKey"}],"path":"/orders/by-runtime-key/{orderKey}","routeId":"order-runtime-key-route"}
runtime-nav | invalid /ux/navigationItems/1/destination/parameters/orderKey ~ exact marked entity binding | /widget/payload/ux/navigationItems/1/destination/parameters/orderKey/property/bindingId = "customer-detail"
runtime-nav | invalid /ux/navigationItems/1/destination/parameters/orderKey ~ exact marked entity binding | /widget/payload/ux/navigationItems/1/destination/parameters/orderKey/property/bindingId = "unknown-orders"
runtime-nav | invalid /ux/navigationItems/1/destination/parameters/orderKey ~ not available in this list row | /widget/payload/ux/dataBindings/- = {"bindingId":"unrendered-order","object":{"id":"commerce.Order.entity","version":"0.1.0"},"query":{"filters":[],"kind":"object_list","page":{"maxSize":10,"size":10},"sort":[]}} ; /widget/payload/ux/navigationItems/1/destination/parameters/orderKey/property/bindingId = "unrendered-order"
runtime-nav | invalid /ux/navigationItems/1/destination/parameters/orderKey ~ matching runtime-key binding or marked context parameter | /widget/payload/ux/navigationItems/1/destination/parameters/orderKey/property/propertyId = "order_id"
runtime-nav | invalid /ux/navigationItems/1/destination/parameters/orderKey ~ matching runtime-key binding or marked context parameter | /widget/payload/ux/navigationItems/1/destination/parameters/orderKey = {"kind":"literal","value":"business-1"}
runtime-nav | invalid /ux/navigationItems/1/destination/parameters/orderKey ~ same required text runtimeKeyOf entity | /widget/payload/ux/navigationItems/1/destination/parameters/orderKey = @orders /payload/ux/dataBindings/2/query/key/0/value
# runtime detail requires the exact entity marker and owning page
orders | only widget.interaction.unreachable_page widget.interaction.keyboard_unreachable_control | /widget/payload/ux/dataBindings/2/query = {"kind":"object_runtime_detail","pageId":"customer","parameterId":"customerNumber"} ; /widget/payload/ux/navigationItems = [] ; /widget/payload/ux/pages/0/root/children/0/children/0 = - ; /widget/payload/ux/pages/1/contextParams/0/runtimeKeyOf = {"id":"crm.Customer.entity","version":"0.1.0"} ; /customer/payload/objectType/identity = -
orders | invalid /ux/dataBindings/2/query/parameterId ~ exact bound entity | /widget/payload/ux/dataBindings/2/query = {"kind":"object_runtime_detail","pageId":"customer","parameterId":"customerNumber"} ; /widget/payload/ux/navigationItems = [] ; /widget/payload/ux/pages/0/root/children/0/children/0 = - ; /widget/payload/ux/pages/1/contextParams/0/runtimeKeyOf = {"id":"commerce.Order.entity","version":"0.1.0"} ; /customer/payload/objectType/identity = -
"#;
page_machine_contracts => r#"
machine | no-prefix widget.machine. widget.view.
machine | widget.machine.pending_outcome_uncovered /ux/pages/0/machine/states/1 ~ timeout | /widget/payload/ux/pages/0/machine/transitions/6 = -
machine | widget.machine.pending_outcome_uncovered /ux/pages/0/machine/states/1 ~ pending_approval | /widget/payload/ux/pages/0/machine/transitions/4 = -
machine | widget.machine.pending_outcome_uncovered /ux/pages/0/machine/states/1 ~ cancelled | /widget/payload/ux/pages/0/machine/transitions/7 = -
machine | widget.machine.pending_outcome_uncovered /ux/pages/0/machine/states/1 ~ refused:permission | /widget/payload/ux/pages/0/machine/transitions/3/guard = "input.event.retryable"
machine | widget.machine.outcome_impossible /ux/pages/0/machine/transitions/4/on ~ answer_moved | /widget/payload/ux/pages/0/machine/events/5/source/outcome = "answer_moved"
machine | widget.machine.absorbing_state /ux/pages/0/machine/states/2 ~ awaiting-approval | /widget/payload/ux/pages/0/machine/transitions/8 = -
machine | widget.machine.initial_not_idle /ux/pages/0/machine/initialStateId ~ browsing | /widget/payload/ux/pages/0/machine/states/0/role = "pending"
machine | widget.machine.unreachable_state /ux/pages/0/machine/states/2 ~ awaiting-approval | /widget/payload/ux/pages/0/machine/transitions/4 = -
machine | widget.machine.error_without_recovery /ux/pages/0/machine/states/4 ~ failed | /widget/payload/ux/pages/0/machine/events/- = {"eventId":"orders-changed","source":{"bindingId":"orders","kind":"subscription"}} ; /widget/payload/ux/pages/0/machine/transitions/10 = - ; /widget/payload/ux/pages/0/machine/transitions/11/on = "orders-changed"
machine | widget.machine.pending_abandoned /ux/pages/0/machine/transitions/14 ~ approving | /widget/payload/ux/pages/0/machine/transitions/- = {"from":"approving","on":"dismiss","target":"browsing","transitionId":"walk-away"}
machine | widget.machine.pending_entered_without_start /ux/pages/0/machine/transitions/0/effects ~ approving | /widget/payload/ux/pages/0/machine/transitions/0/effects = []
machine | widget.machine.start_without_pending /ux/pages/0/machine/transitions/2/effects ~ browsing | /widget/payload/ux/pages/0/machine/transitions/2/effects = [{"call":{"bindingId":"approve","kind":"action"},"kind":"start"}]
machine | widget.machine.pending_without_deadline /ux/pages/0/machine/states/1 ~ approving | /widget/payload/ux/pages/0/machine/states/1/deadlineMs = -
machine | widget.machine.input_free_cycle /ux/pages/0/machine/states/0 ~ browsing | /widget/payload/ux/pages/0/machine/events/- = {"eventId":"tick","source":{"afterMs":1000,"kind":"timer"}} ; /widget/payload/ux/pages/0/machine/transitions/- = {"from":"browsing","on":"tick","target":"browsing","transitionId":"poll"}
machine | widget.machine.nondeterministic /ux/pages/0/machine/transitions/14 ~ dismiss | /widget/payload/ux/pages/0/machine/transitions/- = {"from":"refused","on":"dismiss","target":"browsing","transitionId":"again"}
machine | widget.machine.invalid_expression /ux/pages/0/machine/transitions/3/assign/lastCode ~ type-check | /widget/payload/ux/pages/0/machine/transitions/3/assign/lastCode = "input.event.retryable"
machine | widget.machine.unknown_reference /ux/pages/0/machine/transitions/3/assign/missing ~ missing | /widget/payload/ux/pages/0/machine/transitions/3/assign = {"missing":"input.event.code"}
machine | widget.view.subject_mismatch /ux/pages/0/view ~ Form | /widget/payload/ux/pages/0/view/kind = "form"
machine | widget.view.subject_unbound /ux/pages/0/view/subject ~ neither read | /widget/payload/ux/pages/0/view/subject/object/id = "crm.Invoice.entity"
machine | widget.view.behavior_unfit /ux/pages/0/root/behaviors/0 ~ orders-page | /widget/payload/ux/pages/0/root/behaviors = ["selection/selection-model"]
"#;
studio_record_and_decision_pages => r#"
# record page context read and message text laws
record - | invalid /ux/catalog/0/machine/states/1/awaits ~ read only by the machine of the page ; invalid /ux/catalog/0/machine/transitions/0/effects/0/call ~ read only by the machine of the page | /widget/payload/ux/catalog/0/machine = {"events":[{"eventId":"go","source":{"kind":"user","nodeId":"self"}}],"fields":[],"initialStateId":"idle","machineVersion":"0.1","states":[{"role":"idle","stateId":"idle"},{"awaits":{"bindingId":"record","kind":"read"},"deadlineMs":1000,"role":"pending","stateId":"reading"}],"transitions":[{"effects":[{"call":{"bindingId":"record","kind":"read"},"kind":"start"}],"from":"idle","on":"go","target":"reading","transitionId":"go"}]}
record - | no-pointer /fields/0/initial | /widget/payload/ux/pages/0/machine/fields/- = {"fieldId":"note","initial":{"msg":{"id":"not-a-hash","source":"data"}},"required":false,"type":"json"}
record - | invalid /ux/catalog/0/label/msg/source ~ U+0000 ; invalid /ux/catalog/1/label/msg/context ~ U+0000 ; invalid /ux/catalog/1/label/msg/id ~ names two texts | /widget/payload/ux/catalog/0/label/msg = {"context":"a","id":"m3fae46fc8499a3af","source":"b\u0000c"} ; /widget/payload/ux/catalog/1/label/msg = {"context":"a\u0000b","id":"m3fae46fc8499a3af","source":"c"}
record - | invalid /ux/catalog/1/label/msg/id ~ names two texts | /widget/payload/ux/catalog/1/label/msg/id = "mab651c50e3d7818b"
# record page layer visibility and primitive laws
record - | widget.machine.invalid_event /ux/pages/0/machine/transitions/15/from ~ not drawn in `failed` ; widget.machine.absorbing_state /ux/pages/0/machine/states/5 | /widget/payload/ux/pages/0/root/children/1/component/heldIn/0 = "showing"
record - | widget.machine.invalid_event /ux/pages/0/machine/transitions/15/from ~ not drawn in `failed` ; widget.machine.absorbing_state /ux/pages/0/machine/states/5 | /widget/payload/ux/pages/0/root/children/1/children/- = {"children":[],"component":{"entry":{"entryId":"record-failed"},"kind":"catalog"},"nodeId":"record-failed"} ; /widget/payload/ux/pages/0/root/children/1/component = {"entry":{"entryId":"ui-sdk:dialog"},"kind":"catalog"} ; /widget/payload/ux/pages/0/root/children/1/nodeId = "failed-layer"
machine | widget.machine.invalid_event /ux/pages/0/machine/transitions/14/from ~ `held-again` comes from node `held-control`, which is not drawn in `awaiting-approval` | /widget/payload/ux/pages/0/machine/events/- = {"eventId":"held-again","source":{"kind":"user","nodeId":"held-control"}} ; /widget/payload/ux/pages/0/machine/transitions/- = {"from":"awaiting-approval","on":"held-again","target":"browsing","transitionId":"held-again"} ; /widget/payload/ux/pages/0/root/children/- = {"children":[{"children":[],"component":{"input":"trigger","kind":"control","label":{"ar":"مجددًا","en":"Again"}},"nodeId":"held-control"}],"component":{"entry":{"entryId":"ui-sdk:dialog"},"heldIn":["browsing"],"kind":"catalog"},"nodeId":"held-layer"}
machine | no-message not drawn in | /widget/payload/ux/pages/0/machine/events/- = {"eventId":"scrolled-again","source":{"kind":"user","nodeId":"scrolled-control"}} ; /widget/payload/ux/pages/0/machine/events/- = {"eventId":"checked-change","source":{"emits":"onCheckedChange","kind":"user","nodeId":"checked"}} ; /widget/payload/ux/pages/0/machine/transitions/- = {"from":"awaiting-approval","on":"scrolled-again","target":"browsing","transitionId":"scrolled-again"} ; /widget/payload/ux/pages/0/machine/transitions/- = {"from":"awaiting-approval","on":"checked-change","target":"browsing","transitionId":"checked-change"} ; /widget/payload/ux/pages/0/root/children/- = {"children":[{"children":[],"component":{"input":"trigger","kind":"control","label":{"ar":"مجددًا","en":"Again"}},"nodeId":"scrolled-control"}],"component":{"entry":{"entryId":"ui-sdk:scroll-area"},"kind":"catalog"},"nodeId":"scrolled"} ; /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"entry":{"entryId":"ui-sdk:checkbox"},"kind":"catalog"},"nodeId":"checked"}
record - | invalid /ux/pages/0/root/children/5/component/heldIn/0 ~ does not declare | /widget/payload/ux/pages/0/root/children/- = {"children":[],"component":{"entry":{"entryId":"ui-sdk:button"},"heldIn":["nowhere"],"kind":"catalog"},"nodeId":"held-button"}
# studio pages are admitted clean and broken record pages refuse
decision - | clean
record - | clean
record - | invalid /ux/catalog/0/label/msg/id ~ hash of its source text | /widget/payload/ux/catalog/0/label/msg/source = "Reading a record"
record - | invalid /ux/contextReads/0/keyParameterId ~ required text context parameter | /widget/payload/ux/contextReads/0/keyParameterId = "key"
record - | invalid /ux/pages/0/root/component/section/fields/0/bindingId ~ unknown data binding | /widget/payload/ux/pages/0/root/component/section/fields/- = {"bindingId":"record","propertyId":"display_name"}
record - | invalid /ux/pages/0/root/children/0/component/heldIn/0 ~ does not declare | /widget/payload/ux/pages/0/root/children/0/component/heldIn/0 = "waiting"
decision - | widget.machine.control_without_event /ux/pages/0/machine/events ~ stay-button | /widget/payload/ux/pages/0/machine/events/7 = - ; /widget/payload/ux/pages/0/machine/transitions/31 = -
decision - | widget.machine.invalid_event /ux/pages/0/machine/events/0/payload ~ option-choice | /widget/payload/ux/pages/0/machine/events/0/payload/0 = -
"#;
catalog_placement_and_scope => r#"
catalog | no-prefix widget.catalog. widget.machine. widget.view.
catalog * +page:tenant-catalog | widget.catalog.unknown_entry /ux/pages/0/root/children/3/component/entry | /widget/dependencies/- = {"artifactId":"commerce.catalog_provider.widget","kind":"widget","required":true,"version":"0.1.0"} ; /widget/payload/ux/pages/0/root/children/3/component/entry/widget = {"id":"commerce.catalog_provider.widget","version":"0.1.0"}
catalog * +page:tenant-catalog | no-code widget.catalog.unknown_entry | /widget/dependencies/- = {"artifactId":"commerce.catalog_provider.widget","kind":"widget","required":true,"version":"0.1.0"} ; /widget/payload/ux/pages/0/root/children/3/component/entry/widget = {"id":"commerce.catalog_provider.widget","version":"0.1.0"} ; /widget/scope/tenantId = "tenant_alpha"
catalog | widget.catalog.unknown_entry /ux/pages/0/root/children/3/component/entry ~ gauge | /widget/payload/ux/pages/0/root/children/3/component/entry/entryId = "gauge"
catalog | widget.catalog.unknown_prop /ux/pages/0/root/children/3/component/props/colour ~ colour | /widget/payload/ux/pages/0/root/children/3/component/props/colour = "\"red\""
catalog | widget.catalog.unbound_prop /ux/pages/0/root/children/3/component/props ~ title | /widget/payload/ux/pages/0/root/children/3/component/props/title = -
catalog | widget.catalog.invalid_prop /ux/pages/0/root/children/3/component/props/title ~ title | /widget/payload/ux/pages/0/root/children/3/component/props/title = "1 + 1"
catalog | widget.catalog.unknown_event /ux/pages/0/machine/events/10/source/emits ~ explode | /widget/payload/ux/pages/0/machine/events/10/source/emits = "explode"
catalog | widget.catalog.event_payload_mismatch /ux/pages/0/machine/events/10/payload ~ drill | /widget/payload/ux/pages/0/machine/events/10/payload/0/type = "integer"
catalog | widget.catalog.duplicate_renderer /ux/catalog/2/renders ~ number | /widget/payload/ux/catalog/0/renders = "number"
catalog | widget.machine.component_guard_outside_catalog /ux/pages/0/machine/transitions/0/componentGuard ~ ZEN | /widget/payload/ux/pages/0/machine/transitions/0/componentGuard = "When#0"
catalog | widget.catalog.island_machine /ux/catalog/1/machine ~ yield-map | /widget/payload/ux/catalog/1/machine = @machine /payload/ux/pages/0/machine
catalog | no-prefix widget.machine. widget.view. | /widget/payload/ux/catalog/0/machine = {"events":[{"eventId":"ClickedPin","source":{"kind":"user","nodeId":"self"}}],"fields":[],"initialStateId":"Expanded","machineVersion":"0.1","states":[{"role":"idle","stateId":"Expanded"},{"role":"idle","stateId":"Pinned"}],"transitions":[{"componentGuard":"When#0","from":"Expanded","on":"ClickedPin","target":"Pinned","transitionId":"pin"},{"componentGuard":"Otherwise#1","from":"Expanded","on":"ClickedPin","target":"Expanded","transitionId":"stay"},{"from":"Pinned","on":"ClickedPin","target":"Expanded","transitionId":"unpin"}]}
"#;
}

const NULL_FILTER: &str =
    "invalid /ux/dataBindings/0/query/filters/0/value ~ cannot be null ; count 1";
const FRACTION_FILTER: &str = "invalid /ux/dataBindings/0/query/filters/0/value ~ integer";
const BLANK_CAPABILITY: &str =
    "invalid /ux/navigationItems/0/requiredCapability ~ must not be blank";
const UNKNOWN_PROPERTY: &str = "invalid /ux/fields/0/target/property/propertyId ~ property";

#[test]
fn pending_approval_diagnostics_match_the_golden() {
    let mut doc = input("machine");
    drop_transition(
        doc.pointer_mut("/widget/payload/ux/pages/0/machine")
            .req("approve machine"),
        "on-approval",
    );
    assert_eq!(
        snapshot(&evaluate(doc)),
        concat!(
            "Error widget.machine.pending_outcome_uncovered commerce.widget.orders /payload/ux/pages/0/machine/states/1 ",
            "pending state `approving` has no unguarded transition for: pending_approval\n",
            "Error widget.machine.unreachable_state commerce.widget.orders /payload/ux/pages/0/machine/states/2 ",
            "state `awaiting-approval` is unreachable from the initial state",
        )
    );
}
#[test]
fn nullable_filter_operands_follow_the_operator_domain() {
    let filter = "/widget/payload/ux/dataBindings/0/query/filters/0";
    for (kind, operand) in [
        (r#"{"kind":"text"}"#, json!("note")),
        (r#"{"kind":"integer"}"#, json!(42)),
        (r#"{"kind":"date"}"#, json!("2026-10-07")),
        (
            r#"{"kind":"timestamp","timezone":"utc"}"#,
            json!("2026-10-07T00:00:00Z"),
        ),
    ] {
        let mut doc = input("orders");
        let edits = format!(
            r#"/order/payload/objectType/properties/6/type = {kind} ; {filter}/property/propertyId = "optional_note""#
        );
        patches(&mut doc, &edits);
        let verify = |operator: &str, value: &Value, expected: &str| {
            let mut candidate = doc.clone();
            let literal = json!({"kind":"literal","value":value});
            let edits = format!("{filter}/operator = {operator:?} ; {filter}/value = {literal}");
            patches(&mut candidate, &edits);
            assert_case(&evaluate(candidate), expected, &edits);
        };
        for operator in ["lt", "lte", "gt", "gte"] {
            verify(operator, &Value::Null, NULL_FILTER);
            verify(operator, &operand, "clean");
        }
        verify("eq", &Value::Null, "clean");
        verify("neq", &Value::Null, "clean");
        verify("in", &json!([null, operand]), "clean");
        if operand == json!(42) {
            verify("gt", &json!(1.5), FRACTION_FILTER);
        }
    }
}

#[test]
fn renderer_capabilities_cover_the_approve_flow() {
    let doc = machine_widget(approve_machine());
    let ux: norn_ir::WidgetUx =
        serde_json::from_value(doc.pointer("/payload/ux").req("UX").clone()).req("typed UX");
    let capabilities = norn_ui_checker::ui_sdk::renderer_capabilities(&ux);
    for cap in "agent:confirm agent:redaction view:collection component:list behavior:selection/selection-model \
                behavior:focus/roving-focus effect:start:action effect:cancel event:user outcome:pending_approval".split_whitespace() {
        assert!(capabilities.contains(cap), "{cap} missing from {capabilities:?}");
    }
}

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

#[path = "widget_ux/verified_receipt.rs"]
mod verified_receipt;
