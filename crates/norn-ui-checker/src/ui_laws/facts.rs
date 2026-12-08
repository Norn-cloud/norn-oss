use norn_ir::widget_ux::{
    WidgetActionConfirmation, WidgetCallOutcome, WidgetCatalogEntry, WidgetComponent,
    WidgetDataQuery, WidgetEffectHandler, WidgetFieldTarget, WidgetMachine, WidgetMachineCall,
    WidgetMachineEffect, WidgetMachineEventSource, WidgetNode, WidgetOutcomeState,
    WidgetSectionKind, WidgetStateRole, WidgetTrust, WidgetUx, WidgetValueHandling,
};

use super::LawFacts;
use crate::ui_layer::host_route;

const TOO_WEAK: [(&str, &str); 4] = [
    ("none", "confirm"),
    ("none", "destructive"),
    ("none", "irreversible"),
    ("click", "irreversible"),
];

pub(super) fn collect(ux: &WidgetUx, facts: &mut LawFacts) {
    for (weak, severity) in TOO_WEAK {
        facts.add("too_weak", [weak, severity]);
    }
    bindings(ux, facts);
    for (index, page) in ux.pages.iter().enumerate() {
        let base = format!("/payload/ux/pages/{index}");
        facts.add("ir_key", [page.page_id.as_str()]);
        let mut order = Vec::new();
        node(
            &base,
            &page.root,
            &format!("{base}/root"),
            None,
            ux,
            facts,
            &mut order,
        );
        for pair in order.windows(2) {
            if let [first, second] = pair {
                facts.add("next", [base.as_str(), first.as_str(), second.as_str()]);
            }
        }
        if let Some(machine) = &page.machine {
            self::machine(&base, machine, facts);
        }
    }
    for (index, entry) in ux.catalog.iter().enumerate() {
        let base = format!("/payload/ux/catalog/{index}");
        catalog_entry(&base, entry, facts);
        if let Some(machine) = &entry.machine {
            self::machine(&base, machine, facts);
        }
    }
    for (pointer, text) in crate::widget_ux::texts(ux) {
        for (locale, value) in text.entries() {
            let site = match text {
                norn_ir::WidgetText::Message(_) => format!("{pointer}/msg/source"),
                norn_ir::WidgetText::Locales(_) => format!("{pointer}/{locale}"),
            };
            let value = value.trim();
            if is_identifier(value) {
                facts.add("identifier_text", [site.as_str(), value]);
            } else if is_kebab(value) {
                facts.add("kebab_text", [site.as_str(), value]);
            }
        }
    }
}

fn bindings(ux: &WidgetUx, facts: &mut LawFacts) {
    for binding in &ux.action_bindings {
        facts.add("action_binding", [binding.binding_id.as_str()]);
        facts.add("ir_key", [binding.binding_id.as_str()]);
    }
    for binding in &ux.data_bindings {
        facts.add("data_binding", [binding.binding_id.as_str()]);
        facts.add("ir_key", [binding.binding_id.as_str()]);
        let key = match &binding.query {
            WidgetDataQuery::ObjectDetail { key } => serde_json::to_string(key)
                .ok()
                .map(|key| format!("key:{key}")),
            WidgetDataQuery::ObjectRuntimeDetail {
                page_id,
                parameter_id,
            } => Some(format!("runtime:{page_id}:{parameter_id}")),
            WidgetDataQuery::ObjectList { .. } | WidgetDataQuery::LinkTraversal { .. } => None,
        };
        if let Some(key) = key {
            facts.add(
                "record_key",
                [
                    binding.binding_id.as_str(),
                    binding.object.id.as_str(),
                    key.as_str(),
                ],
            );
        }
    }
    for read in &ux.context_reads {
        facts.add("data_binding", [read.binding_id.as_str()]);
    }
    for field in &ux.fields {
        facts.add("ir_key", [field.field_id.as_str()]);
    }
    for form in &ux.forms {
        facts.add("ir_key", [form.form_id.as_str()]);
        if surfaces_refusal(&form.submit.handlers) {
            facts.add("refusal_surface", [form.submit_binding_id.as_str()]);
        }
    }
    for item in &ux.navigation_items {
        facts.add("ir_key", [item.item_id.as_str()]);
    }
    for (index, placement) in ux.action_placements.iter().enumerate() {
        let id = placement.placement_id.as_str();
        facts.add("placement", [id]);
        facts.add("ir_key", [id]);
        facts.add(
            "placement_binding",
            [
                format!("/payload/ux/actionPlacements/{index}/bindingId").as_str(),
                id,
                placement.binding_id.as_str(),
            ],
        );
        if surfaces_refusal(&placement.handlers) {
            facts.add("refusal_surface", [placement.binding_id.as_str()]);
        }
    }
    if ux.shell_handlers.as_ref().is_some_and(|shell| {
        shell
            .handlers
            .iter()
            .any(|handler| matches!(handler, WidgetEffectHandler::ErrorBanner { .. }))
    }) {
        facts.add("shell_surface", ["shell"]);
    }
}

fn surfaces_refusal(handlers: &[WidgetEffectHandler]) -> bool {
    handlers.iter().any(|handler| match handler {
        WidgetEffectHandler::ErrorBanner { .. } => true,
        WidgetEffectHandler::OutcomeSurface { states, .. } => {
            states.contains(&WidgetOutcomeState::Failure)
        }
        WidgetEffectHandler::ConfirmGuard { .. } | WidgetEffectHandler::ResultSurface { .. } => {
            false
        }
    })
}

fn container(node: &WidgetNode) -> Option<&'static str> {
    match &node.component {
        WidgetComponent::Section { section } if section.kind == WidgetSectionKind::Section => {
            Some("section")
        }
        WidgetComponent::Detail { .. } => Some("detail"),
        WidgetComponent::Section { .. }
        | WidgetComponent::List { .. }
        | WidgetComponent::Dialog { .. }
        | WidgetComponent::Form { .. }
        | WidgetComponent::ChildGrid { .. }
        | WidgetComponent::Field { .. }
        | WidgetComponent::Action { .. }
        | WidgetComponent::Navigation { .. }
        | WidgetComponent::Catalog { .. }
        | WidgetComponent::Control { .. }
        | WidgetComponent::Composition { .. } => None,
    }
}

fn node(
    page: &str,
    node: &WidgetNode,
    pointer: &str,
    parent: Option<&str>,
    ux: &WidgetUx,
    facts: &mut LawFacts,
    order: &mut Vec<String>,
) {
    facts.add("ir_key", [node.node_id.as_str()]);
    if let Some(semantic) = &node.semantic_id {
        facts.add("ir_key", [semantic.as_str()]);
    }
    if let Some(parent) = parent {
        facts.add("child", [parent, pointer]);
    }
    if let Some(kind) = container(node) {
        facts.add("container", [pointer, kind]);
    }
    match &node.component {
        WidgetComponent::List {
            data_binding_id,
            fields,
            ..
        } => {
            for (index, field) in fields.iter().enumerate() {
                present(
                    facts,
                    order,
                    [page, &field.binding_id],
                    &field.property_id,
                    format!("{pointer}/component/fields/{index}"),
                );
            }
            facts.add(
                "bound_view",
                [
                    page,
                    data_binding_id.as_str(),
                    format!("{pointer}/component/dataBindingId").as_str(),
                ],
            );
        }
        WidgetComponent::Section { section } => {
            for (index, field) in section.fields.iter().enumerate() {
                present(
                    facts,
                    order,
                    [page, &field.binding_id],
                    &field.property_id,
                    format!("{pointer}/component/section/fields/{index}"),
                );
            }
            facts.add("ir_key", [section.section_id.as_str()]);
        }
        WidgetComponent::Field { field_id } => {
            if let Some(WidgetFieldTarget::Property { property }) = ux
                .fields
                .iter()
                .find(|field| &field.field_id == field_id)
                .map(|field| &field.target)
            {
                present(
                    facts,
                    order,
                    [page, &property.binding_id],
                    &property.property_id,
                    format!("{pointer}/component/fieldId"),
                );
            }
        }
        WidgetComponent::Detail { data_binding_id } => facts.add(
            "bound_view",
            [
                page,
                data_binding_id.as_str(),
                format!("{pointer}/component/dataBindingId").as_str(),
            ],
        ),
        WidgetComponent::Action { placement_id } => facts.add(
            "action_node",
            [
                format!("{pointer}/component/placementId").as_str(),
                placement_id.as_str(),
            ],
        ),
        WidgetComponent::Catalog { held_in, .. } => {
            for state in held_in {
                facts.add("held", [page, state.as_str()]);
            }
        }
        WidgetComponent::Dialog { .. }
        | WidgetComponent::Form { .. }
        | WidgetComponent::ChildGrid { .. }
        | WidgetComponent::Navigation { .. }
        | WidgetComponent::Control { .. }
        | WidgetComponent::Composition { .. } => {}
    }
    for (index, child) in node.children.iter().enumerate() {
        self::node(
            page,
            child,
            &format!("{pointer}/children/{index}"),
            Some(pointer),
            ux,
            facts,
            order,
        );
    }
}

fn present(
    facts: &mut LawFacts,
    order: &mut Vec<String>,
    [page, binding]: [&str; 2],
    property: &str,
    site: String,
) {
    facts.add("presents", [page, binding, property, site.as_str()]);
    order.push(site);
}

fn is_identifier(text: &str) -> bool {
    if text.len() < 2 || !text.is_ascii() {
        return false;
    }
    let word = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    };
    let snake = text.split('_').count() > 1
        && text
            .split('_')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
        && text.bytes().any(|b| b.is_ascii_alphabetic());
    let dotted = text.split('.').count() > 1
        && text.split('.').all(|part| {
            word(part) && part.len() > 1 && part.bytes().any(|b| b.is_ascii_alphabetic())
        })
        && text.bytes().next().is_some_and(|b| b.is_ascii_lowercase());
    let lower = text.bytes().take_while(u8::is_ascii_lowercase).count();
    let camel = lower > 1
        && text.bytes().all(|b| b.is_ascii_alphanumeric())
        && text
            .as_bytes()
            .get(lower)
            .is_some_and(u8::is_ascii_uppercase);
    snake || dotted || camel
}

fn is_kebab(text: &str) -> bool {
    text.split('-').count() > 1
        && text.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn call(base: &str, site: &str, call: &WidgetMachineCall, facts: &mut LawFacts) {
    let (kind, id) = match call {
        WidgetMachineCall::Action { binding_id } => ("action", binding_id),
        WidgetMachineCall::Read { binding_id } => {
            facts.add("reads", [base, binding_id.as_str()]);
            ("read", binding_id)
        }
        WidgetMachineCall::Operation { operation_id } => {
            if let Some(route) = host_route(operation_id) {
                facts.add("host_route", [operation_id.as_str(), route]);
            }
            ("operation", operation_id)
        }
    };
    facts.add("call", [site, kind, id.as_str()]);
}

fn machine(base: &str, machine: &WidgetMachine, facts: &mut LawFacts) {
    let at = format!("{base}/machine");
    for (index, state) in machine.states.iter().enumerate() {
        let role = match state.role {
            WidgetStateRole::Idle => "idle",
            WidgetStateRole::Pending => "pending",
            WidgetStateRole::Error => "error",
            WidgetStateRole::Terminal => "terminal",
        };
        facts.add("state_role", [base, state.state_id.as_str(), role]);
        if let Some(awaited) = &state.awaits {
            call(base, &format!("{at}/states/{index}/awaits"), awaited, facts);
            match awaited {
                WidgetMachineCall::Action { binding_id: id }
                | WidgetMachineCall::Operation { operation_id: id } => {
                    facts.add(
                        "awaits_command",
                        [base, state.state_id.as_str(), id.as_str()],
                    );
                }
                WidgetMachineCall::Read { .. } => {}
            }
        }
    }
    for event in &machine.events {
        if let WidgetMachineEventSource::Subscription { binding_id } = &event.source {
            facts.add("reads", [base, binding_id.as_str()]);
        }
    }
    for event in &machine.events {
        if let WidgetMachineEventSource::Outcome {
            outcome: WidgetCallOutcome::Refused,
            ..
        } = &event.source
        {
            facts.add("refusal_event", [base, event.event_id.as_str()]);
        }
    }
    for (index, transition) in machine.transitions.iter().enumerate() {
        facts.add(
            "edge",
            [
                base,
                transition.on.as_str(),
                transition.from.as_str(),
                transition.target.as_str(),
                format!("{at}/transitions/{index}").as_str(),
            ],
        );
        for (effect_index, effect) in transition.effects.iter().enumerate() {
            if let WidgetMachineEffect::Start { call: started, .. } = effect {
                call(
                    base,
                    &format!("{at}/transitions/{index}/effects/{effect_index}/call"),
                    started,
                    facts,
                );
            }
        }
    }
}

fn catalog_entry(base: &str, entry: &WidgetCatalogEntry, facts: &mut LawFacts) {
    let id = entry.entry_id.as_str();
    facts.add("ir_key", [id]);
    if entry.handles.contains(&WidgetValueHandling::Masked) {
        facts.add("handles_masked", [id]);
    }
    if entry.rendering.density.is_some() {
        facts.add("has_density", [id]);
    }
    if entry.rendering.renders.is_some() || !entry.handles.is_empty() {
        facts.add("renders_data", [id]);
    }
    match entry.trust {
        WidgetTrust::Native => {}
        WidgetTrust::ContractChecked => facts.add("custom_entry", [base, id]),
        WidgetTrust::OpaqueIsland => {
            facts.add("custom_entry", [base, id]);
            facts.add("island_entry", [base, id]);
        }
    }
}

pub(crate) fn confirmation(facts: &mut LawFacts, site: &str, value: &WidgetActionConfirmation) {
    let severity = match value.severity {
        norn_ir::WidgetActionSeverity::Safe => "safe",
        norn_ir::WidgetActionSeverity::Confirm => "confirm",
        norn_ir::WidgetActionSeverity::Destructive => "destructive",
        norn_ir::WidgetActionSeverity::Irreversible => "irreversible",
    };
    let strength = match value.strength {
        norn_ir::WidgetConfirmationStrength::None => "none",
        norn_ir::WidgetConfirmationStrength::Click => "click",
        norn_ir::WidgetConfirmationStrength::Typed => "typed",
    };
    facts.add("confirmation", [site, severity, strength]);
}
