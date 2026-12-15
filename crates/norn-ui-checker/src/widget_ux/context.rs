//! Context reads (UI-CONTEXT-READ-1), source messages (UI-TEXT-1), and island `heldIn` checks.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    WidgetActionConfirmation, WidgetComponent, WidgetEffectHandler, WidgetMachine,
    WidgetMachineCall, WidgetMachineEffect, WidgetNode, WidgetOverrideValue, WidgetText, WidgetUx,
    WidgetValueType, widget_message_id,
};

use super::UxChecker;

fn has_nul(text: &str) -> bool {
    text.contains('\0')
}

fn set_has(set: &BTreeSet<&str>, value: &str) -> bool {
    set.contains(value)
}

impl UxChecker<'_, '_, '_, '_> {
    pub(super) fn check_context_reads(&self) {
        let mut ids: BTreeSet<&str> = self
            .ux
            .data_bindings
            .iter()
            .map(|b| b.binding_id.as_str())
            .collect();
        for (i, read) in self.ux.context_reads.iter().enumerate() {
            let path = format!("/payload/ux/contextReads/{i}");
            if read.binding_id.trim().is_empty() || !ids.insert(read.binding_id.as_str()) {
                self.error(
                    &format!("{path}/bindingId"),
                    "a context read's id must be nonblank and unique among data bindings and context reads",
                );
            }
            let Some(page) = self.pages.get(read.page_id.as_str()).copied() else {
                self.error(
                    &format!("{path}/pageId"),
                    "a context read names a page this contract does not declare",
                );
                continue;
            };
            if read.type_parameter_id == read.key_parameter_id {
                self.error(
                    &format!("{path}/keyParameterId"),
                    "a context read's type and key are two parameters",
                );
            }
            for (member, pid) in [
                ("typeParameterId", &read.type_parameter_id),
                ("keyParameterId", &read.key_parameter_id),
            ] {
                let fits = page
                    .context_params
                    .iter()
                    .find(|p| &p.param_id == pid)
                    .is_some_and(|p| {
                        p.required
                            && p.value_type == WidgetValueType::Text
                            && p.runtime_key_of.is_none()
                    });
                if !fits {
                    self.error(
                        &format!("{path}/{member}"),
                        "a context read names a required text context parameter of its page that is no entity's runtime key",
                    );
                }
            }
        }
        let machines = self
            .ux
            .pages
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                p.machine.as_ref().map(|m| {
                    (
                        format!("/payload/ux/pages/{i}/machine"),
                        Some(p.page_id.as_str()),
                        m,
                    )
                })
            })
            .chain(self.ux.catalog.iter().enumerate().filter_map(|(i, e)| {
                e.machine
                    .as_ref()
                    .map(|m| (format!("/payload/ux/catalog/{i}/machine"), None, m))
            }));
        for (base, page_id, machine) in machines {
            for (ptr, call) in machine_calls(machine, &base) {
                if let WidgetMachineCall::Read { binding_id } = call
                    && self
                        .ux
                        .context_reads
                        .iter()
                        .any(|r| &r.binding_id == binding_id && Some(r.page_id.as_str()) != page_id)
                {
                    self.error(
                        &ptr,
                        "a context read is read only by the machine of the page whose context names its object",
                    );
                }
            }
        }
    }

    pub(super) fn check_messages(&self) {
        let mut named: BTreeMap<&str, (&str, Option<&str>)> = BTreeMap::new();
        for (ptr, text) in texts(self.ux) {
            let WidgetText::Message(msg) = text else {
                continue;
            };
            let (id, src, ctx) = (
                msg.msg.id.as_str(),
                msg.msg.source.as_str(),
                msg.msg.context.as_deref(),
            );
            if let Some(&(other, other_ctx)) = named.get(id)
                && (other, other_ctx) != (src, ctx)
            {
                self.error(
                    &format!("{ptr}/msg/id"),
                    format!(
                        "message `{id}` names two texts: `{src}` here and `{other}` elsewhere; give one of them a context"
                    ),
                );
            }
            named.entry(id).or_insert((src, ctx));
            if src.trim().is_empty() {
                self.error(
                    &format!("{ptr}/msg/source"),
                    "a message's source text must not be blank",
                );
            }
            if ctx.is_some_and(|c| c.trim().is_empty()) {
                self.error(
                    &format!("{ptr}/msg/context"),
                    "a message's context, when present, must not be blank",
                );
            }
            let Some(expected) = widget_message_id(src, ctx) else {
                let member = if has_nul(src) { "source" } else { "context" };
                self.error(
                    &format!("{ptr}/msg/{member}"),
                    "a message's source text and context must not hold U+0000, which separates them in its id",
                );
                continue;
            };
            if id != expected {
                self.error(
                    &format!("{ptr}/msg/id"),
                    format!(
                        "a message's id is the hash of its source text and context: `{expected}`, not `{id}`"
                    ),
                );
            }
        }
    }

    pub(super) fn check_island_states(&self) {
        for (page_index, page) in self.ux.pages.iter().enumerate() {
            let states: BTreeSet<&str> = page
                .machine
                .as_ref()
                .map_or_default(|m| m.states.iter().map(|s| s.state_id.as_str()).collect());
            let mut held = Vec::new();
            islands_held(
                &page.root,
                &format!("/payload/ux/pages/{page_index}/root"),
                &mut held,
            );
            for (ptr, state_id) in held {
                if !set_has(&states, state_id) {
                    self.error(
                        &ptr,
                        format!(
                            "a catalog node is held in `{state_id}`, which its page's machine does not declare"
                        ),
                    );
                }
            }
        }
    }
}

fn machine_calls<'m>(
    machine: &'m WidgetMachine,
    base: &str,
) -> Vec<(String, &'m WidgetMachineCall)> {
    let mut calls = Vec::new();
    for (i, s) in machine.states.iter().enumerate() {
        if let Some(call) = &s.awaits {
            calls.push((format!("{base}/states/{i}/awaits"), call));
        }
    }
    for (i, tr) in machine.transitions.iter().enumerate() {
        for (at, eff) in tr.effects.iter().enumerate() {
            if let WidgetMachineEffect::Start { call, .. } = eff {
                calls.push((format!("{base}/transitions/{i}/effects/{at}/call"), call));
            }
        }
    }
    calls
}

/// Every typed [`WidgetText`] in `ux` together with its JSON pointer.
pub(crate) fn texts(ux: &WidgetUx) -> Vec<(String, &WidgetText)> {
    let mut out = Vec::new();
    collect_texts(ux, &mut out);
    out
}

fn push_conf<'u>(
    out: &mut Vec<(String, &'u WidgetText)>,
    ptr: &str,
    conf: &'u WidgetActionConfirmation,
) {
    if let Some(msg) = &conf.message {
        out.push((format!("{ptr}/message"), msg));
    }
    if let Some(phrase) = &conf.phrase {
        out.push((format!("{ptr}/phrase"), phrase));
    }
}

fn push_handlers<'u>(
    out: &mut Vec<(String, &'u WidgetText)>,
    ptr: &str,
    handlers: &'u [WidgetEffectHandler],
) {
    for (i, h) in handlers.iter().enumerate() {
        if let WidgetEffectHandler::ConfirmGuard { confirmation } = h {
            push_conf(out, &format!("{ptr}/{i}/confirmation"), confirmation);
        }
    }
}

fn push_node_texts<'u>(out: &mut Vec<(String, &'u WidgetText)>, ptr: &str, node: &'u WidgetNode) {
    match &node.component {
        WidgetComponent::Section { section } => {
            out.push((format!("{ptr}/component/section/label"), &section.label));
        }
        WidgetComponent::ChildGrid { label, .. } | WidgetComponent::Control { label, .. } => {
            out.push((format!("{ptr}/component/label"), label));
        }
        WidgetComponent::List { .. }
        | WidgetComponent::Detail { .. }
        | WidgetComponent::Dialog { .. }
        | WidgetComponent::Form { .. }
        | WidgetComponent::Field { .. }
        | WidgetComponent::Action { .. }
        | WidgetComponent::Navigation { .. }
        | WidgetComponent::Catalog { .. }
        | WidgetComponent::Composition { .. } => {}
    }
    push_handlers(out, &format!("{ptr}/handlers"), &node.handlers);
    for (i, child) in node.children.iter().enumerate() {
        push_node_texts(out, &format!("{ptr}/children/{i}"), child);
    }
}

fn collect_texts<'u>(ux: &'u WidgetUx, out: &mut Vec<(String, &'u WidgetText)>) {
    let base = "/payload/ux";
    for (i, p) in ux.pages.iter().enumerate() {
        push_node_texts(out, &format!("{base}/pages/{i}/root"), &p.root);
    }
    for (i, f) in ux.fields.iter().enumerate() {
        out.push((format!("{base}/fields/{i}/label"), &f.label));
        if let Some(help) = &f.help {
            out.push((format!("{base}/fields/{i}/help"), help));
        }
    }
    for (i, f) in ux.forms.iter().enumerate() {
        let at = format!("{base}/forms/{i}/submit");
        out.push((format!("{at}/label"), &f.submit.label));
        push_conf(out, &format!("{at}/confirmation"), &f.submit.confirmation);
        push_handlers(out, &format!("{at}/handlers"), &f.submit.handlers);
    }
    for (i, pl) in ux.action_placements.iter().enumerate() {
        let at = format!("{base}/actionPlacements/{i}");
        out.push((format!("{at}/label"), &pl.label));
        push_conf(out, &format!("{at}/confirmation"), &pl.confirmation);
        push_handlers(out, &format!("{at}/handlers"), &pl.handlers);
    }
    if let Some(shell) = &ux.shell_handlers {
        push_handlers(
            out,
            &format!("{base}/shellHandlers/handlers"),
            &shell.handlers,
        );
    }
    for (i, item) in ux.navigation_items.iter().enumerate() {
        out.push((format!("{base}/navigationItems/{i}/label"), &item.label));
    }
    for (i, ov) in ux.overrides.iter().enumerate() {
        if let WidgetOverrideValue::Label { value } = &ov.value {
            out.push((format!("{base}/overrides/{i}/value/value"), value));
        }
    }
    for (i, e) in ux.catalog.iter().enumerate() {
        out.push((format!("{base}/catalog/{i}/label"), &e.label));
    }
}

fn islands_held<'n>(node: &'n WidgetNode, ptr: &str, out: &mut Vec<(String, &'n str)>) {
    let layer =
        crate::ui_sdk::primitive_of(node).is_some_and(|(_, p)| !p.dismiss_attempts.is_empty());
    if let WidgetComponent::Catalog { held_in, .. } = &node.component
        && !layer
    {
        for (i, s) in held_in.iter().enumerate() {
            out.push((format!("{ptr}/component/heldIn/{i}"), s.as_str()));
        }
    }
    for (i, child) in node.children.iter().enumerate() {
        islands_held(child, &format!("{ptr}/children/{i}"), out);
    }
}
