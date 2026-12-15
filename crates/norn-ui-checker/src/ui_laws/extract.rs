//! Single-pass `WidgetUx` AST fact-extractor for the unified `norn-datalog` UI law engine.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Literal, Op};
use norn_ir::widget_ux::{
    WidgetActionConfirmation, WidgetCallOutcome, WidgetComponent, WidgetDataQuery,
    WidgetDismissalMethod, WidgetEffectHandler, WidgetFieldControl, WidgetFieldPresentation,
    WidgetFieldTarget, WidgetListState, WidgetMachine, WidgetMachineCall, WidgetMachineEffect,
    WidgetMachineEventSource, WidgetNavigationDestination, WidgetNode, WidgetOutcomeState,
    WidgetOverrideValue, WidgetSectionKind, WidgetStateRole, WidgetText, WidgetTrust, WidgetUx,
    WidgetValueHandling,
};
use serde_json::Value;

use crate::ui_sdk::{OptionKind, Primitive, primitive_of};

use super::LawFacts;

const COMMIT_OPS: &str = "abort_definition_stage|admit_definition_stage|apply_cell_definitions|begin_definition_stage|call_action|decide|discard_scenario|fork_scenario|guard_prompt|guard_restore|import_iceberg|install_definition|install_definition_stage|load_dataset|post_message|propose_scenario|provision_cell|put_definition_stage_part|refresh_transform|retire_definition|reveal_object_property|scenario_action|start_run";
const READ_OPS: &str = "export_objects|get_object|get_object_facets|get_object_findings|get_object_history|get_object_lineage|get_object_links|get_object_profile|get_quarantined_objects|query_objects|scenario_object|scenario_objects";

const fn list_state(st: WidgetListState) -> &'static str {
    match st {
        WidgetListState::Loading => "loading",
        WidgetListState::Empty => "empty",
        WidgetListState::Unavailable => "unavailable",
    }
}
fn shows_failure(states: &[WidgetOutcomeState]) -> bool {
    states.contains(&WidgetOutcomeState::Failure)
}
fn has_start(effects: &[WidgetMachineEffect]) -> bool {
    effects
        .iter()
        .any(|ef| matches!(ef, WidgetMachineEffect::Start { .. }))
}
fn has_key_close(methods: &[WidgetDismissalMethod]) -> bool {
    methods.iter().any(|mt| {
        matches!(
            mt,
            WidgetDismissalMethod::Escape | WidgetDismissalMethod::VisibleClose
        )
    })
}

fn scan_text(facts: &mut LawFacts, ptr: &str, text: &WidgetText) {
    for (loc, val) in text.entries() {
        let site = match text {
            WidgetText::Message(_) => format!("{ptr}/msg/source"),
            WidgetText::Locales(_) => format!("{ptr}/{loc}"),
        };
        let tr = val.trim();
        if is_identifier(tr) {
            facts.add("identifier_text", [site.as_str(), tr]);
        } else if is_kebab(tr) {
            facts.add("kebab_text", [site.as_str(), tr]);
        }
    }
}

fn add_confirmation(facts: &mut LawFacts, site: &str, val: &WidgetActionConfirmation) {
    let sev = match val.severity {
        norn_ir::WidgetActionSeverity::Safe => "safe",
        norn_ir::WidgetActionSeverity::Confirm => "confirm",
        norn_ir::WidgetActionSeverity::Destructive => "destructive",
        norn_ir::WidgetActionSeverity::Irreversible => "irreversible",
    };
    let strn = match val.strength {
        norn_ir::WidgetConfirmationStrength::None => "none",
        norn_ir::WidgetConfirmationStrength::Click => "click",
        norn_ir::WidgetConfirmationStrength::Typed => "typed",
    };
    facts.add("confirmation", [site, sev, strn]);
    if let Some(msg) = &val.message {
        scan_text(facts, &format!("{site}/message"), msg);
    }
}

pub(super) fn collect(ux: &WidgetUx, nullable: &BTreeSet<(String, String)>, facts: &mut LawFacts) {
    for (wk, sv) in [
        ("none", "confirm"),
        ("none", "destructive"),
        ("none", "irreversible"),
        ("click", "irreversible"),
    ] {
        facts.add("too_weak", [wk, sv]);
    }
    for cd in ["authz.denied", "scope.denied"] {
        facts.add("standard_refusal", [cd]);
    }
    for st in ["loading", "empty", "unavailable"] {
        facts.add("list_state_kind", [st]);
    }
    let idx = Indexes::build(ux, facts);
    for (pi, page) in ux.pages.iter().enumerate() {
        let base = format!("/payload/ux/pages/{pi}");
        facts.add("ir_key", [page.page_id.as_str()]);
        facts.add("page_site", [page.page_id.as_str(), base.as_str()]);
        if !page.name.trim().is_empty() {
            facts.add("named_page", [page.page_id.as_str()]);
        }
        PageWalk {
            page_id: &page.page_id,
            page_base: &base,
            machine: page.machine.as_ref(),
            idx: &idx,
            nullable,
            facts,
            opened: BTreeMap::new(),
            wells: BTreeMap::new(),
        }
        .node(&page.root, &format!("{base}/root"), None);
        if let Some(mach) = &page.machine {
            collect_machine(&base, mach, facts);
        }
    }
    for (ci, entry) in ux.catalog.iter().enumerate() {
        let (base, eid) = (format!("/payload/ux/catalog/{ci}"), entry.entry_id.as_str());
        facts.add("ir_key", [eid]);
        scan_text(facts, &format!("{base}/label"), &entry.label);
        if entry.handles.contains(&WidgetValueHandling::Masked) {
            facts.add("handles_masked", [eid]);
        }
        if entry.rendering.density.is_some() {
            facts.add("has_density", [eid]);
        }
        if entry.rendering.renders.is_some() || !entry.handles.is_empty() {
            facts.add("renders_data", [eid]);
        }
        if entry.trust != WidgetTrust::Native {
            facts.add("custom_entry", [base.as_str(), eid]);
        }
        if entry.trust == WidgetTrust::OpaqueIsland {
            facts.add("island_entry", [base.as_str(), eid]);
        }
        if let Some(mach) = &entry.machine {
            collect_machine(&base, mach, facts);
        }
    }
}

struct Indexes<'a> {
    records: BTreeMap<String, String>,
    fields: BTreeMap<&'a str, &'a WidgetFieldPresentation>,
    forms: BTreeMap<&'a str, &'a norn_ir::WidgetForm>,
    placements: BTreeMap<&'a str, &'a norn_ir::WidgetActionPlacement>,
    nav_items: BTreeMap<&'a str, &'a norn_ir::WidgetNavigationItem>,
    catalog_idx: BTreeMap<&'a str, usize>,
    label_overrides: BTreeMap<&'a str, bool>,
}

impl<'a> Indexes<'a> {
    #[expect(
        clippy::too_many_lines,
        reason = "single-pass indexing and declaration fact emission"
    )]
    fn build(ux: &'a WidgetUx, facts: &mut LawFacts) -> Self {
        let (mut records, mut fields, mut forms) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let (mut placements, mut nav_items) = (BTreeMap::new(), BTreeMap::new());
        let mut label_overrides = BTreeMap::new();
        for bnd in &ux.data_bindings {
            facts.add("data_binding", [bnd.binding_id.as_str()]);
            facts.add("ir_key", [bnd.binding_id.as_str()]);
            let key = match &bnd.query {
                WidgetDataQuery::ObjectDetail { key } => serde_json::to_string(key)
                    .ok()
                    .map(|st| format!("key:{st}")),
                WidgetDataQuery::ObjectRuntimeDetail {
                    page_id,
                    parameter_id,
                } => Some(format!("runtime:{page_id}:{parameter_id}")),
                WidgetDataQuery::ObjectList { .. } | WidgetDataQuery::LinkTraversal { .. } => None,
            };
            if let Some(key) = key {
                records.insert(
                    bnd.binding_id.clone(),
                    format!("record\u{1f}{}\u{1f}{key}", bnd.object.id),
                );
            }
        }
        for (ix, bnd) in ux.action_bindings.iter().enumerate() {
            let (bid, site) = (
                bnd.binding_id.as_str(),
                format!("/payload/ux/actionBindings/{ix}"),
            );
            for pr in ["action_binding", "declared_action_binding", "ir_key"] {
                facts.add(pr, [bid]);
            }
            facts.add("binding_site", [bid, site.as_str()]);
        }
        for rd in &ux.context_reads {
            facts.add("data_binding", [rd.binding_id.as_str()]);
        }
        for (ix, fld) in ux.fields.iter().enumerate() {
            fields.insert(fld.field_id.as_str(), fld);
            facts.add("ir_key", [fld.field_id.as_str()]);
            scan_text(facts, &format!("/payload/ux/fields/{ix}/label"), &fld.label);
            if let Some(hp) = &fld.help {
                scan_text(facts, &format!("/payload/ux/fields/{ix}/help"), hp);
            }
        }
        for (ix, fm) in ux.forms.iter().enumerate() {
            forms.insert(fm.form_id.as_str(), fm);
            facts.add("ir_key", [fm.form_id.as_str()]);
            facts.add("used_action_binding", [fm.submit_binding_id.as_str()]);
            let base = format!("/payload/ux/forms/{ix}/submit");
            scan_text(facts, &format!("{base}/label"), &fm.submit.label);
            add_confirmation(
                facts,
                &format!("{base}/confirmation"),
                &fm.submit.confirmation,
            );
        }
        for (ix, pl) in ux.action_placements.iter().enumerate() {
            let (pid, base) = (
                pl.placement_id.as_str(),
                format!("/payload/ux/actionPlacements/{ix}"),
            );
            placements.insert(pid, pl);
            facts.add("placement", [pid]);
            facts.add("ir_key", [pid]);
            facts.add("used_action_binding", [pl.binding_id.as_str()]);
            let bptr = format!("{base}/bindingId");
            facts.add(
                "placement_binding",
                [bptr.as_str(), pid, pl.binding_id.as_str()],
            );
            scan_text(facts, &format!("{base}/label"), &pl.label);
            add_confirmation(facts, &format!("{base}/confirmation"), &pl.confirmation);
        }
        for (ix, it) in ux.navigation_items.iter().enumerate() {
            let (nid, base) = (
                it.item_id.as_str(),
                format!("/payload/ux/navigationItems/{ix}"),
            );
            nav_items.insert(nid, it);
            facts.add("ir_key", [nid]);
            facts.add("declared_item", [nid]);
            facts.add("item_site", [nid, base.as_str()]);
            scan_text(facts, &format!("{base}/label"), &it.label);
            if let WidgetNavigationDestination::Page { page_id, .. } = &it.destination {
                facts.add("nav_dest", [nid, page_id.as_str()]);
            }
        }
        for (ix, ov) in ux.overrides.iter().enumerate() {
            if let WidgetOverrideValue::Label { value } = &ov.value {
                scan_text(
                    facts,
                    &format!("/payload/ux/overrides/{ix}/value/value"),
                    value,
                );
                label_overrides.insert(ov.target_semantic_id.as_str(), value.is_blank());
            }
        }
        for hd in ux.shell_handlers.iter().flat_map(|sh| &sh.handlers) {
            if let WidgetEffectHandler::ErrorBanner { codes } = hd {
                facts.add("shell_surface", ["shell"]);
                for cd in codes {
                    facts.add("shell_code", [cd.as_str()]);
                }
            }
        }
        if let Some(app) = &ux.app {
            facts.add("app_present", ["yes"]);
            facts.add("entry_page", [app.entry_page_id.as_str()]);
            for pr in &app.page_refs {
                facts.add("app_page", [pr.page_id.as_str()]);
            }
            for rt in &app.routes {
                facts.add("routed_page", [rt.page_id.as_str()]);
            }
            for nid in &app.navigation_item_ids {
                facts.add("shell_item", [nid.as_str()]);
            }
        }
        let catalog_idx = ux
            .catalog
            .iter()
            .enumerate()
            .map(|(ci, en)| (en.entry_id.as_str(), ci))
            .collect();
        Self {
            records,
            fields,
            forms,
            placements,
            nav_items,
            catalog_idx,
            label_overrides,
        }
    }
}

struct PageWalk<'a> {
    page_id: &'a str,
    page_base: &'a str,
    machine: Option<&'a WidgetMachine>,
    idx: &'a Indexes<'a>,
    nullable: &'a BTreeSet<(String, String)>,
    facts: &'a mut LawFacts,
    opened: BTreeMap<String, String>,
    wells: BTreeMap<&'static str, String>,
}

impl<'a> PageWalk<'a> {
    fn lf(&mut self, site: &str, nid: &str, kind: &str) {
        self.facts.add("layer_direct_fault", [site, nid, kind]);
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single AST walk dispatching all component kinds"
    )]
    fn node(&mut self, node: &'a WidgetNode, ptr: &str, parent: Option<&str>) {
        let key = format!("{}:{}", self.page_id, node.node_id);
        let ks = key.as_str();
        self.facts.add("ir_key", [node.node_id.as_str()]);
        self.facts.add("node_site", [ks, ptr]);
        self.facts.add("in_page", [ks, self.page_id]);
        if let Some(par) = parent {
            self.facts.add("parent", [ks, par]);
        }
        if let Some(sem) = &node.semantic_id {
            self.facts.add("ir_key", [sem.as_str()]);
            if !sem.trim().is_empty() {
                self.facts.add("named_scope", [ks]);
            }
        }
        let well = if let WidgetComponent::Section { section } = &node.component
            && section.kind == WidgetSectionKind::Section
        {
            Some("section")
        } else if matches!(&node.component, WidgetComponent::Detail { .. }) {
            Some("detail")
        } else {
            None
        };
        let outer = well.and_then(|kind| {
            if let Some(prev) = self.wells.get(kind) {
                self.facts.add("nested", [ptr, prev.as_str(), kind]);
            }
            self.wells.insert(kind, ptr.to_owned())
        });
        self.surfaces(None, &node.handlers);
        self.check_notification(node, ptr);
        match &node.component {
            WidgetComponent::List {
                data_binding_id,
                fields,
                states,
                ..
            } => {
                for (fi, prop) in fields.iter().enumerate() {
                    self.present(
                        &prop.binding_id,
                        &prop.property_id,
                        &format!("{ptr}/component/fields/{fi}"),
                    );
                }
                let site = format!("{ptr}/component/dataBindingId");
                self.facts.add(
                    "list_view",
                    [self.page_base, data_binding_id, site.as_str()],
                );
                for st in states {
                    self.facts
                        .add("list_state", [site.as_str(), list_state(*st)]);
                }
            }
            WidgetComponent::Section { section } => {
                scan_text(
                    self.facts,
                    &format!("{ptr}/component/section/label"),
                    &section.label,
                );
                for (fi, prop) in section.fields.iter().enumerate() {
                    self.present(
                        &prop.binding_id,
                        &prop.property_id,
                        &format!("{ptr}/component/section/fields/{fi}"),
                    );
                }
                self.facts.add("ir_key", [section.section_id.as_str()]);
                if !section.label.is_blank() {
                    self.facts.add("named_container", [ks]);
                }
            }
            WidgetComponent::Dialog {
                dismissal_methods, ..
            } => {
                self.facts.add("dialog", [ks]);
                if !dismissal_methods.is_empty() {
                    self.facts.add("dismissible", [ks]);
                }
                if has_key_close(dismissal_methods) {
                    self.facts.add("key_close", [ks]);
                }
            }
            WidgetComponent::Field { field_id } => {
                if let Some(fld) = self.idx.fields.get(field_id.as_str()).copied() {
                    if let WidgetFieldTarget::Property { property } = &fld.target {
                        self.present(
                            &property.binding_id,
                            &property.property_id,
                            &format!("{ptr}/component/fieldId"),
                        );
                    }
                    if fld.control != WidgetFieldControl::Display {
                        self.facts.add("interactive", [ks]);
                        self.record_label(ks, node.semantic_id.as_deref(), &fld.label);
                    }
                    if let WidgetFieldTarget::FormInput {
                        form_id,
                        input_name,
                        ..
                    } = &fld.target
                        && BTreeSet::contains(self.nullable, &(form_id.clone(), input_name.clone()))
                    {
                        self.facts.add("nullable_field", [ks]);
                        if fld.control != WidgetFieldControl::Display {
                            self.facts.add("clear_capable", [ks]);
                        }
                    }
                }
            }
            WidgetComponent::Action { placement_id } => {
                let ps = format!("{ptr}/component/placementId");
                self.facts.add("interactive", [ks]);
                self.facts.add("action_id", [ks]);
                self.facts
                    .add("action_node", [ps.as_str(), placement_id.as_str()]);
                if let Some(pl) = self.idx.placements.get(placement_id.as_str()).copied() {
                    self.record_label(ks, node.semantic_id.as_deref(), &pl.label);
                    self.surfaces(Some(&pl.binding_id), &pl.handlers);
                    if let Some(fid) = &pl.form_id {
                        self.form_surfaces(fid);
                    }
                }
            }
            WidgetComponent::Navigation { item_id } => {
                self.facts.add("interactive", [ks]);
                self.facts.add("nav_link", [ks, item_id.as_str()]);
                if let Some(it) = self.idx.nav_items.get(item_id.as_str()).copied() {
                    self.record_label(ks, node.semantic_id.as_deref(), &it.label);
                }
            }
            WidgetComponent::Control { label, .. } => {
                scan_text(self.facts, &format!("{ptr}/component/label"), label);
                self.facts.add("interactive", [ks]);
                self.record_label(ks, node.semantic_id.as_deref(), label);
            }
            WidgetComponent::Form { form_id } => self.form_surfaces(form_id),
            WidgetComponent::Catalog {
                entry,
                props,
                held_in,
                ..
            } => {
                for st in held_in {
                    self.facts.add("held", [self.page_base, st.as_str()]);
                }
                if entry.widget.is_none()
                    && let Some(&ci) = self.idx.catalog_idx.get(entry.entry_id.as_str())
                {
                    let cp = format!("/payload/ux/catalog/{ci}");
                    self.facts.add("hosts", [cp.as_str(), self.page_base]);
                }
                if let Some((comp, prim)) = primitive_of(node) {
                    self.collect_sdk_layer(node, comp, prim, props, held_in, ptr);
                }
            }
            WidgetComponent::Detail { .. }
            | WidgetComponent::ChildGrid { .. }
            | WidgetComponent::Composition { .. } => {}
        }
        for (ci, child) in node.children.iter().enumerate() {
            self.node(child, &format!("{ptr}/children/{ci}"), Some(ks));
        }
        if let Some(kind) = well {
            match outer {
                Some(prev) => self.wells.insert(kind, prev),
                None => self.wells.remove(kind),
            };
        }
    }

    fn record_label(&mut self, key: &str, sem: Option<&str>, text: &WidgetText) {
        self.facts.add("labelled", [key]);
        if sem
            .and_then(|sid| self.idx.label_overrides.get(sid).copied())
            .unwrap_or_else(|| text.is_blank())
        {
            self.facts.add("bad_label", [key]);
        }
    }

    fn form_surfaces(&mut self, form_id: &str) {
        if let Some(fm) = self.idx.forms.get(form_id).copied() {
            self.surfaces(Some(&fm.submit_binding_id), &fm.submit.handlers);
        }
    }

    fn surfaces(&mut self, binding: Option<&str>, handlers: &[WidgetEffectHandler]) {
        let bnd = binding.unwrap_or("*");
        for hnd in handlers {
            match hnd {
                WidgetEffectHandler::ErrorBanner { codes } => {
                    self.facts.add("surface_any", [self.page_base, bnd]);
                    for cd in codes {
                        self.facts
                            .add("surface", [self.page_base, bnd, cd.as_str()]);
                    }
                }
                WidgetEffectHandler::OutcomeSurface { states, .. } if shows_failure(states) => {
                    self.facts.add("surface_any", [self.page_base, bnd]);
                    self.facts.add("surface_all", [self.page_base, bnd]);
                }
                WidgetEffectHandler::OutcomeSurface { .. }
                | WidgetEffectHandler::ConfirmGuard { .. }
                | WidgetEffectHandler::ResultSurface { .. } => {}
            }
        }
    }

    fn present(&mut self, binding: &str, property: &str, site: &str) {
        let key = self.idx.records.get(binding).map_or_else(
            || format!("binding\u{1f}{binding}\u{1f}{property}"),
            |rec| format!("{rec}\u{1f}{property}"),
        );
        let (next, first) = (self.opened.len(), !self.opened.contains_key(&key));
        let fid = self
            .opened
            .entry(key)
            .or_insert_with(|| format!("fact{next}"))
            .clone();
        self.facts
            .add("presents", [self.page_base, fid.as_str(), property, site]);
        if first {
            self.facts
                .add("opens", [self.page_base, fid.as_str(), site]);
        }
    }

    fn check_notification(&mut self, node: &WidgetNode, ptr: &str) {
        let bs: BTreeSet<&str> = node.behaviors.iter().map(|bh| bh.0.as_str()).collect();
        if let Some((comp, prim)) = primitive_of(node)
            && prim.options.contains_key("priority")
            && let WidgetComponent::Catalog { props, held_in, .. } = &node.component
        {
            let kind = prop_literal(props, "type");
            let expires = match prop_literal(props, "duration") {
                PropVal::Absent => kind != PropVal::Computed && !kind.is_str("loading"),
                PropVal::Computed => false,
                PropVal::Literal(val) => val.as_f64().is_some_and(|ms| ms > 0.0),
            };
            let bad = !held_in.is_empty()
                || (props.contains_key("modal") && !prop_literal(props, "modal").is_bool(false))
                || (!expires && !prop_surely(props, "dismissible", true))
                || BTreeSet::contains(&bs, "popups/modal");
            if bad {
                self.facts
                    .add("notification_fault", [ptr, node.node_id.as_str(), comp]);
            }
        } else if BTreeSet::contains(&bs, "platform/announce")
            && BTreeSet::contains(&bs, "popups/modal")
        {
            let bp = format!("{ptr}/behaviors");
            self.facts.add(
                "notification_fault",
                [bp.as_str(), node.node_id.as_str(), "modal"],
            );
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single-pass SDK catalog prop and layer escape extraction"
    )]
    fn collect_sdk_layer(
        &mut self,
        node: &WidgetNode,
        comp: &str,
        prim: &Primitive,
        props: &BTreeMap<String, CoreProgram>,
        held_in: &[String],
        ptr: &str,
    ) {
        for name in props.keys() {
            if let PropVal::Literal(val) = prop_literal(props, name)
                && !option_admits(prim.options.get(name), &val)
            {
                let pp = format!("{ptr}/component/props/{name}");
                self.facts
                    .add("invalid_prop_fact", [pp.as_str(), comp, name.as_str()]);
            }
        }
        if prim.dismiss_attempts.is_empty() {
            return;
        }
        let dism = prop_surely(props, "dismissible", true);
        let esc = dism && BTreeSet::contains(&prim.dismiss_reasons, "escape-key");
        let out_ok = dism
            && BTreeSet::contains(&prim.dismiss_reasons, "outside-press")
            && prop_surely(props, "closeOnOutsidePress", true);
        let locks =
            !esc || (!out_ok && BTreeSet::contains(&prim.dismiss_attempts, "outside-press"));
        let nid = node.node_id.as_str();
        if props.contains_key("open") {
            self.lf(&format!("{ptr}/component/props/open"), nid, "open");
        }
        if props.contains_key("defaultOpen")
            && !prop_literal(props, "defaultOpen").is_bool(false)
            && (locks || !held_in.is_empty())
        {
            self.lf(
                &format!("{ptr}/component/props/defaultOpen"),
                nid,
                "defaultOpen",
            );
        }
        let at = format!("{ptr}/component/heldIn");
        if held_in.is_empty() {
            if locks {
                self.lf(&at, nid, "unheld");
            }
            return;
        }
        let lkey = format!("{}:{nid}", self.page_base);
        for st in held_in {
            self.facts.add("layer_held", [lkey.as_str(), st.as_str()]);
        }
        let Some(mach) = self.machine else {
            for ix in 0..held_in.len() {
                self.lf(&format!("{at}/{ix}"), nid, "undeclared");
            }
            return;
        };
        let roles: BTreeMap<&str, WidgetStateRole> = mach
            .states
            .iter()
            .map(|st| (st.state_id.as_str(), st.role))
            .collect();
        let (mut inside, mut stack) = (BTreeSet::new(), node.children.iter().collect::<Vec<_>>());
        while let Some(cur) = stack.pop() {
            inside.insert(cur.node_id.as_str());
            stack.extend(cur.children.iter());
        }
        let esc_ev = if esc {
            Some("onOpenChange")
        } else {
            BTreeSet::contains(&prim.dismiss_attempts, "escape-key").then_some("onDismissAttempt")
        };
        let mut modes = vec![("primary", esc_ev)];
        if prop_literal(props, "dismissible") == PropVal::Computed
            && BTreeSet::contains(&prim.dismiss_reasons, "escape-key")
        {
            modes.push(("alt", Some("onOpenChange")));
        }
        for &(mode, ev_name) in &modes {
            let person: BTreeSet<&str> = mach
                .events
                .iter()
                .filter_map(|ev| {
                    if let WidgetMachineEventSource::User { node_id, emits } = &ev.source
                        && ((node_id == nid && emits.is_some() && emits.as_deref() == ev_name)
                            || BTreeSet::contains(&inside, node_id.as_str()))
                    {
                        Some(ev.event_id.as_str())
                    } else {
                        None
                    }
                })
                .collect();
            for tr in &mach.transitions {
                if tr.guard.is_none()
                    && tr.component_guard.is_none()
                    && BTreeSet::contains(&person, tr.on.as_str())
                    && !has_start(&tr.effects)
                    && roles.get(tr.target.as_str()) != Some(&WidgetStateRole::Pending)
                {
                    self.facts.add(
                        "layer_step",
                        [lkey.as_str(), mode, tr.from.as_str(), tr.target.as_str()],
                    );
                }
            }
        }
        for (ix, sid) in held_in.iter().enumerate() {
            let site = format!("{at}/{ix}");
            match roles.get(sid.as_str()).copied() {
                None => self.lf(&site, nid, "undeclared"),
                Some(WidgetStateRole::Pending) => {}
                Some(WidgetStateRole::Error | WidgetStateRole::Terminal) if locks => {
                    self.lf(&site, nid, "locked");
                }
                Some(
                    WidgetStateRole::Idle | WidgetStateRole::Error | WidgetStateRole::Terminal,
                ) => {
                    let kind = if locks { "locked" } else { "held" };
                    self.facts.add(
                        "layer_held_site",
                        [lkey.as_str(), sid.as_str(), site.as_str(), kind],
                    );
                    for &(mode, _) in &modes {
                        self.facts
                            .add("layer_req_mode", [lkey.as_str(), sid.as_str(), mode]);
                    }
                }
            }
        }
    }
}

fn option_admits(opt: Option<&OptionKind>, val: &Value) -> bool {
    let has_str = |vals: &[Value]| vals.iter().any(|item| item == val);
    match opt {
        Some(OptionKind::Enum(vals)) => has_str(vals),
        Some(OptionKind::Union(kinds, vals)) => {
            has_str(vals)
                || matches!(val, Value::Bool(_) if BTreeSet::contains(kinds, "boolean"))
                || matches!(val, Value::Number(_) if BTreeSet::contains(kinds, "number"))
                || matches!(val, Value::String(_) if BTreeSet::contains(kinds, "string"))
        }
        Some(
            OptionKind::Boolean
            | OptionKind::Text
            | OptionKind::Number
            | OptionKind::Callback(_)
            | OptionKind::Other,
        )
        | None => true,
    }
}

#[derive(Debug, PartialEq)]
enum PropVal {
    Absent,
    Computed,
    Literal(Value),
}
impl PropVal {
    fn is_bool(&self, exp: bool) -> bool {
        matches!(self, Self::Literal(Value::Bool(fl)) if *fl == exp)
    }
    fn is_str(&self, exp: &str) -> bool {
        matches!(self, Self::Literal(Value::String(tx)) if tx == exp)
    }
}

fn prop_literal(props: &BTreeMap<String, CoreProgram>, name: &str) -> PropVal {
    let Some(prog) = props.get(name) else {
        return PropVal::Absent;
    };
    let Some(only) = (prog.params.is_empty() && prog.tables.is_empty())
        .then_some(prog.body.lets.as_slice())
        .and_then(|sl| match sl {
            [one] if one.id == prog.body.result => Some(one),
            _ => None,
        })
    else {
        return PropVal::Computed;
    };
    let Op::Const { value } = &only.op else {
        return PropVal::Computed;
    };
    match value {
        Literal::Bool(fl) => PropVal::Literal(Value::Bool(*fl)),
        Literal::Int(num) => PropVal::Literal(Value::Number((*num).into())),
        Literal::Decimal(dec) => dec
            .as_str()
            .parse::<serde_json::Number>()
            .map_or(PropVal::Computed, |num| {
                PropVal::Literal(Value::Number(num))
            }),
        Literal::Text(tx) | Literal::Enum(tx) | Literal::Date(tx) => {
            PropVal::Literal(Value::String(tx.clone()))
        }
        Literal::None => PropVal::Literal(Value::Null),
    }
}

fn prop_surely(props: &BTreeMap<String, CoreProgram>, name: &str, default: bool) -> bool {
    match prop_literal(props, name) {
        PropVal::Absent => default,
        val @ (PropVal::Computed | PropVal::Literal(_)) => val.is_bool(true),
    }
}

fn collect_call(base: &str, site: &str, call: &WidgetMachineCall, facts: &mut LawFacts) {
    let (kind, cid) = match call {
        WidgetMachineCall::Action { binding_id } => {
            facts.add("used_action_binding", [binding_id.as_str()]);
            ("action", binding_id)
        }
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
    facts.add("call", [site, kind, cid.as_str()]);
}

fn collect_machine(base: &str, mach: &WidgetMachine, facts: &mut LawFacts) {
    let (at, init_ptr) = (
        format!("{base}/machine"),
        format!("{base}/machine/initialStateId"),
    );
    facts.add("machine", [base]);
    facts.add(
        "initial_state",
        [base, mach.initial_state_id.as_str(), init_ptr.as_str()],
    );
    for (ix, st) in mach.states.iter().enumerate() {
        let (sid, site) = (st.state_id.as_str(), format!("{at}/states/{ix}"));
        let role = match st.role {
            WidgetStateRole::Idle => "idle",
            WidgetStateRole::Pending => "pending",
            WidgetStateRole::Error => "error",
            WidgetStateRole::Terminal => "terminal",
        };
        facts.add("state_role", [base, sid, role]);
        facts.add("state_site", [base, sid, site.as_str()]);
        if st.deadline_ms.is_some_and(|dl| dl.0 > 0) {
            facts.add("has_deadline", [base, sid]);
        }
        if let Some(aw) = &st.awaits {
            facts.add("has_await", [base, sid]);
            collect_call(base, &format!("{site}/awaits"), aw, facts);
            if let WidgetMachineCall::Action { binding_id: cid }
            | WidgetMachineCall::Operation { operation_id: cid } = aw
            {
                facts.add("awaits_command", [base, sid, cid.as_str()]);
            }
        }
    }
    for ev in &mach.events {
        match &ev.source {
            WidgetMachineEventSource::Subscription { binding_id } => {
                facts.add("reads", [base, binding_id.as_str()]);
            }
            WidgetMachineEventSource::Outcome { outcome, .. } => {
                facts.add("outcome_event", [base, ev.event_id.as_str()]);
                if *outcome == WidgetCallOutcome::Refused {
                    facts.add("refusal_event", [base, ev.event_id.as_str()]);
                }
            }
            WidgetMachineEventSource::PageOpened
            | WidgetMachineEventSource::User { .. }
            | WidgetMachineEventSource::Timer { .. } => {}
        }
    }
    for (ix, tr) in mach.transitions.iter().enumerate() {
        let site = format!("{at}/transitions/{ix}");
        let row = [
            base,
            tr.on.as_str(),
            tr.from.as_str(),
            tr.target.as_str(),
            site.as_str(),
        ];
        facts.add("edge", row);
        if tr.from != tr.target {
            facts.add("edge_diff", row);
        }
        for (ei, eff) in tr.effects.iter().enumerate() {
            if let WidgetMachineEffect::Start { call, .. } = eff {
                collect_call(base, &format!("{site}/effects/{ei}/call"), call, facts);
            }
        }
    }
}

fn is_identifier(txt: &str) -> bool {
    if txt.len() < 2 || !txt.is_ascii() {
        return false;
    }
    let has_alpha = |sl: &str| sl.bytes().any(|by| by.is_ascii_alphabetic());
    let snake = txt.split('_').count() > 1
        && txt
            .split('_')
            .all(|pt| !pt.is_empty() && pt.bytes().all(|by| by.is_ascii_alphanumeric()))
        && has_alpha(txt);
    let dotted = txt.split('.').count() > 1
        && txt.split('.').all(|pt| {
            pt.len() > 1
                && pt
                    .bytes()
                    .all(|by| by.is_ascii_alphanumeric() || by == b'_')
                && has_alpha(pt)
        })
        && txt.bytes().next().is_some_and(|by| by.is_ascii_lowercase());
    let lo = txt.bytes().take_while(u8::is_ascii_lowercase).count();
    let camel = lo > 1
        && txt.bytes().all(|by| by.is_ascii_alphanumeric())
        && txt.as_bytes().get(lo).is_some_and(u8::is_ascii_uppercase);
    snake || dotted || camel
}

fn is_kebab(txt: &str) -> bool {
    txt.split('-').count() > 1
        && txt.split('-').all(|pt| {
            !pt.is_empty()
                && pt
                    .bytes()
                    .all(|by| by.is_ascii_lowercase() || by.is_ascii_digit())
        })
}

fn host_route(op: &str) -> Option<&'static str> {
    let compact: String = op
        .trim()
        .chars()
        .filter(|ch| !matches!(ch, '_' | '-' | '.'))
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    let has = |list: &str| {
        list.split('|')
            .any(|it| it.chars().filter(|ch| *ch != '_').eq(compact.chars()))
    };
    if has(COMMIT_OPS) {
        Some("commit-operation")
    } else if has(READ_OPS) {
        Some("read-operation")
    } else {
        None
    }
}
