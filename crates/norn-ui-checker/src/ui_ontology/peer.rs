//! Peer-widget reachability, raw-value escape, and Tier-2 screen fact extraction.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op, ReadPath};
use norn_ir::v2::idx::ValueId;
use norn_ir::{
    ActionEffectProgram, ArtifactEnvelope, ConsumptionMode, UiSemanticAnchor, WidgetCatalogEntry,
    WidgetComponent, WidgetNavigationDestination, WidgetNode, WidgetOverrideValue, WidgetPage,
    WidgetTier, WidgetTier2Waiver, WidgetTrust, WidgetUx, WidgetViewKind, WidgetViewSubject,
};

use super::APPROVAL_ANCESTORS;
use super::datalog::{FactBag, has_ref, has_str, in_slice, walk_nodes};
use super::facts::{LinearTargetMeta, ScreenMeta, ScreenTier, anchor_display_object};
use super::pool::OntologyPool;

const MIN_JUSTIFICATION_LEN: usize = 12;
const RAW_PAYLOAD_TOKENS: &[&str] = &["rawPayload", "raw_payload", "$raw"];
const COLLECTION_TOKENS: &[&str] = &[
    "selection",
    "records",
    "rows",
    "items",
    "data",
    "list",
    "collection",
];

fn has_vid(set: &BTreeSet<ValueId>, value: ValueId) -> bool {
    set.contains(&value)
}

fn widget_key(e: &ArtifactEnvelope) -> String {
    format!("{}@{}", e.artifact_id, e.version)
}

pub(super) fn extract_peer_graph(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
    linear_targets: &[LinearTargetMeta],
    referenced: &BTreeMap<String, String>,
    facts: &mut FactBag,
) {
    if ontology.widgets.is_empty() {
        return;
    }
    let owner_key = widget_key(owner);
    facts.add("is_owner_whole", [owner_key.as_str()]);
    let mut target_keys: Vec<(String, Option<&str>, BTreeSet<String>)> = linear_targets
        .iter()
        .map(|t| {
            let lin = ontology.consumption.object_lineage_names(&t.object_name);
            (
                t.key.clone(),
                t.binding_id.as_deref(),
                lin.into_iter().collect(),
            )
        })
        .collect();
    for obj in referenced.keys() {
        if ontology.consumption.effective_object_consumption(obj) >= ConsumptionMode::Affine {
            let lin = ontology.consumption.object_lineage_names(obj);
            target_keys.push((format!("obj:{obj}"), None, lin.into_iter().collect()));
        }
    }
    if target_keys.is_empty() {
        return;
    }
    seed_owner_nav(ux, ontology, &owner_key, &target_keys, facts);
    emit_peer_widgets(ontology, facts);
}

fn seed_owner_nav(
    ux: &WidgetUx,
    ontology: &OntologyPool,
    owner_key: &str,
    target_keys: &[(String, Option<&str>, BTreeSet<String>)],
    facts: &mut FactBag,
) {
    let mut comps = BTreeSet::new();
    for page in &ux.pages {
        walk_nodes(&page.root, &mut |n| {
            if let WidgetComponent::Composition { widget, page_id } = &n.component {
                comps.insert((format!("{}@{}", widget.id, widget.version), page_id.clone()));
            }
        });
    }
    for (wk, pid) in &comps {
        for (tk, _, _) in target_keys {
            facts.add("nav_seed", [tk.as_str(), wk.as_str(), pid.as_str()]);
        }
    }
    let peers: Vec<(String, BTreeSet<String>)> = ontology
        .widgets
        .iter()
        .map(|p| {
            (
                widget_key(&p.envelope),
                peer_handled_objects(&p.envelope, &p.ux, ontology),
            )
        })
        .collect();
    for (wk, handled) in &peers {
        for obj in handled {
            facts.add("widget_handles", [wk.as_str(), obj.as_str()]);
        }
    }
    for item in &ux.navigation_items {
        if let WidgetNavigationDestination::Object {
            object,
            data_binding_id,
        } = &item.destination
        {
            let nav_obj = ontology.resolve_object_name(&object.id);
            for (tk, req_bid, lineage) in target_keys {
                if has_str(lineage, &nav_obj) && req_bid.is_none_or(|b| data_binding_id == b) {
                    for (wk, handled) in &peers {
                        if wk != owner_key && handled_matches(handled, |o| has_str(lineage, o)) {
                            facts.add("nav_seed", [tk.as_str(), wk.as_str(), "*"]);
                        }
                    }
                }
            }
        }
    }
}

fn handled_matches(handled: &BTreeSet<String>, predicate: impl Fn(&str) -> bool) -> bool {
    handled.iter().any(|o| predicate(o))
}

fn emit_peer_widgets(ontology: &OntologyPool, facts: &mut FactBag) {
    for peer in &ontology.widgets {
        let wk = widget_key(&peer.envelope);
        let page_ids: BTreeSet<&str> = peer.ux.pages.iter().map(|p| p.page_id.as_str()).collect();
        for item in &peer.ux.navigation_items {
            if let WidgetNavigationDestination::Object { object, .. } = &item.destination {
                let obj = ontology.resolve_object_name(&object.id);
                facts.add("obj_nav_site", [wk.as_str(), "*", obj.as_str()]);
            }
        }
        emit_peer_anchors(&wk, "*", &peer.envelope, &peer.ux, None, ontology, facts);
        for page in &peer.ux.pages {
            let pid = page.page_id.as_str();
            let (mut comps, mut placed) = (BTreeSet::new(), BTreeSet::new());
            walk_nodes(&page.root, &mut |n| {
                if let WidgetComponent::Composition { widget, page_id } = &n.component {
                    comps.insert((format!("{}@{}", widget.id, widget.version), page_id.clone()));
                } else if let WidgetComponent::Navigation { item_id } = &n.component {
                    placed.insert(item_id.as_str());
                }
            });
            for (dw, dp) in &comps {
                facts.add("comp_edge", [wk.as_str(), "*", dw.as_str(), dp.as_str()]);
                facts.add("comp_edge", [wk.as_str(), pid, dw.as_str(), dp.as_str()]);
            }
            for item in &peer.ux.navigation_items {
                if !has_ref(&placed, item.item_id.as_str()) {
                    continue;
                }
                if let WidgetNavigationDestination::Object { object, .. } = &item.destination {
                    let obj = ontology.resolve_object_name(&object.id);
                    facts.add("obj_nav_site", [wk.as_str(), pid, obj.as_str()]);
                } else if let WidgetNavigationDestination::Page { page_id, .. } = &item.destination
                    && has_ref(&page_ids, page_id.as_str())
                {
                    facts.add("page_nav_edge", [wk.as_str(), pid, page_id.as_str()]);
                }
            }
            emit_peer_anchors(
                &wk,
                pid,
                &peer.envelope,
                &peer.ux,
                Some(page),
                ontology,
                facts,
            );
        }
    }
}

fn peer_handled_objects(
    e: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = ux
        .data_bindings
        .iter()
        .map(|b| ontology.resolve_object_name(&b.object.id))
        .collect();
    for p in &ux.pages {
        if let Some(WidgetViewSubject::ObjectType { object }) = p.view.as_ref().map(|v| &v.subject)
        {
            out.insert(ontology.resolve_object_name(&object.id));
        }
    }
    for anchor in &ux.semantic_anchors {
        if let Some(raw) = anchor_display_object(anchor) {
            out.insert(ontology.resolve_object_name(raw));
        } else if let UiSemanticAnchor::ActionTrigger {
            action_id,
            object_type,
            ..
        } = anchor
        {
            if let Some(raw) = object_type.as_deref() {
                out.insert(ontology.resolve_object_name(raw));
            }
            if let Some(t) = ontology
                .resolve_action(e, ux, action_id)
                .and_then(|r| ontology.action_root_target_object(r))
            {
                out.insert(t);
            }
        }
    }
    out
}

fn emit_peer_anchors(
    wk: &str,
    slot_page: &str,
    e: &ArtifactEnvelope,
    ux: &WidgetUx,
    page: Option<&WidgetPage>,
    ontology: &OntologyPool,
    facts: &mut FactBag,
) {
    let handles = page.map(|p| page_trigger_handles(ux, p));
    for anchor in &ux.semantic_anchors {
        let UiSemanticAnchor::ActionTrigger {
            slot,
            action_id,
            object_type,
            ..
        } = anchor
        else {
            continue;
        };
        if let Some((nids, aids)) = &handles
            && !has_ref(nids, slot.as_str())
            && !has_ref(aids, action_id.as_str())
        {
            continue;
        }
        let Some(root) = ontology.resolve_action(e, ux, action_id) else {
            continue;
        };
        let req_obj = match (
            ontology.action_root_target_object(root),
            object_type.as_deref(),
        ) {
            (Some(act), Some(raw)) => {
                let d = ontology.resolve_object_name(raw);
                if !ontology.is_subtype_of(&d, &act) {
                    continue;
                }
                d
            }
            (Some(act), None) => act,
            (None, Some(raw)) => {
                let d = ontology.resolve_object_name(raw);
                facts.add("peer_trigger_covers", [wk, slot_page, d.as_str()]);
                continue;
            }
            (None, None) => continue,
        };
        facts.add("peer_trigger_covers", [wk, slot_page, req_obj.as_str()]);
        if let Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            ..
        }) = &root.effect_program
        {
            let fired = ontology.resolve_object_name(object_kind);
            facts.add(
                "peer_trigger_fire",
                [
                    wk,
                    slot_page,
                    req_obj.as_str(),
                    fired.as_str(),
                    lifecycle.as_str(),
                    transition.as_str(),
                ],
            );
        }
    }
}

fn page_trigger_handles<'a>(
    ux: &'a WidgetUx,
    page: &'a WidgetPage,
) -> (BTreeSet<&'a str>, BTreeSet<&'a str>) {
    let (mut nids, mut pids, mut fids, mut aids) = (
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    );
    if let Some(WidgetViewSubject::Action { action }) = page.view.as_ref().map(|v| &v.subject) {
        aids.insert(action.id.as_str());
    }
    walk_nodes(&page.root, &mut |n| {
        nids.insert(n.node_id.as_str());
        if let Some(s) = &n.semantic_id {
            nids.insert(s.as_str());
        }
        if let WidgetComponent::Action { placement_id } = &n.component {
            pids.insert(placement_id.as_str());
            aids.insert(placement_id.as_str());
        } else if let WidgetComponent::Form { form_id } = &n.component {
            fids.insert(form_id.as_str());
        }
    });
    let mut bids = BTreeSet::new();
    for pl in &ux.action_placements {
        if has_ref(&pids, pl.placement_id.as_str()) {
            bids.insert(pl.binding_id.as_str());
            aids.insert(pl.binding_id.as_str());
        }
    }
    for f in &ux.forms {
        if has_ref(&fids, f.form_id.as_str()) {
            bids.insert(f.submit_binding_id.as_str());
            aids.insert(f.submit_binding_id.as_str());
        }
    }
    for b in &ux.action_bindings {
        if has_ref(&bids, b.binding_id.as_str()) {
            aids.insert(b.action.id.as_str());
        }
    }
    (nids, aids)
}

pub(super) fn extract_escapes(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    ontology: &OntologyPool,
    referenced: &BTreeMap<String, String>,
    facts: &mut FactBag,
) {
    for obj in referenced.keys() {
        for prop in ontology.object_measure_properties(obj, &owner.scope) {
            facts.add("ref_obj_measure", [obj.as_str(), prop.as_str()]);
        }
    }
    let cat: BTreeMap<&str, &WidgetCatalogEntry> = ux
        .catalog
        .iter()
        .map(|e| (e.entry_id.as_str(), e))
        .collect();
    for (pi, page) in ux.pages.iter().enumerate() {
        let base = format!("/payload/ux/pages/{pi}");
        scan_node_escapes(&page.root, &format!("{base}/root"), &cat, facts);
        if let Some(m) = &page.machine {
            for (ti, tr) in m.transitions.iter().enumerate() {
                if let Some(g) = &tr.guard {
                    scan_program_facts(g, &format!("{base}/machine/transitions/{ti}/guard"), facts);
                }
                for (f, e) in &tr.assign {
                    scan_program_facts(
                        e,
                        &format!("{base}/machine/transitions/{ti}/assign/{f}"),
                        facts,
                    );
                }
            }
        }
    }
    for (i, b) in ux.action_bindings.iter().enumerate() {
        for (k, e) in &b.input_mapping {
            scan_program_facts(
                e,
                &format!("/payload/ux/actionBindings/{i}/inputMapping/{k}"),
                facts,
            );
        }
    }
    for (i, pl) in ux.action_placements.iter().enumerate() {
        if let Some(c) = &pl.enabled_when {
            scan_program_facts(
                &c.expression,
                &format!("/payload/ux/actionPlacements/{i}/enabledWhen/expression"),
                facts,
            );
        }
    }
    for (i, ov) in ux.overrides.iter().enumerate() {
        if let WidgetOverrideValue::Visibility { condition } = &ov.value {
            scan_program_facts(
                &condition.expression,
                &format!("/payload/ux/overrides/{i}/value/condition/expression"),
                facts,
            );
        }
    }
}

fn scan_node_escapes(
    node: &WidgetNode,
    pointer: &str,
    cat: &BTreeMap<&str, &WidgetCatalogEntry>,
    facts: &mut FactBag,
) {
    if let WidgetComponent::Catalog { entry, props, .. } = &node.component {
        let custom = cat.get(entry.entry_id.as_str()).is_some_and(|d| {
            matches!(
                d.trust,
                WidgetTrust::ContractChecked | WidgetTrust::OpaqueIsland
            )
        });
        for (pname, expr) in props {
            let pptr = format!("{pointer}/component/props/{pname}");
            scan_program_facts(expr, &pptr, facts);
            if custom {
                for m in program_members(expr) {
                    facts.add(
                        "custom_prop_member",
                        [
                            pptr.as_str(),
                            entry.entry_id.as_str(),
                            pname.as_str(),
                            m.as_str(),
                        ],
                    );
                }
            }
        }
    }
    for (i, child) in node.children.iter().enumerate() {
        scan_node_escapes(child, &format!("{pointer}/children/{i}"), cat, facts);
    }
}

fn scan_program_facts(program: &CoreProgram, pointer: &str, facts: &mut FactBag) {
    let (mut raw_found, mut collections, mut aggregated) = (false, BTreeSet::new(), false);
    crate::ui_core::each_binding(program, &mut |b| {
        if let Op::Read { path } = &b.op {
            raw_found |= is_raw_path(path);
            if in_slice(COLLECTION_TOKENS, path.property.as_str())
                || path
                    .hops
                    .iter()
                    .any(|h| in_slice(COLLECTION_TOKENS, h.as_str()))
            {
                collections.insert(b.id);
            }
        } else if let Op::Exists { path } = &b.op {
            raw_found |= is_raw_path(path);
        } else if let Op::Field { field, .. } = &b.op {
            raw_found |= in_slice(RAW_PAYLOAD_TOKENS, field.as_str());
            if in_slice(COLLECTION_TOKENS, field.as_str()) {
                collections.insert(b.id);
            }
        } else if let Op::Unwrap { value } = &b.op {
            if has_vid(&collections, *value) {
                collections.insert(b.id);
            }
        } else if let Op::ListConcat { lhs, rhs } = &b.op {
            if has_vid(&collections, *lhs) || has_vid(&collections, *rhs) {
                collections.insert(b.id);
            }
        } else if let Op::Fold { list, .. } = &b.op
            && has_vid(&collections, *list)
        {
            aggregated = true;
        }
    });
    facts.add_if(raw_found, "raw_expr_escape", [pointer, "raw_payload"]);
    facts.add_if(aggregated, "raw_expr_escape", [pointer, "client_fold"]);
}

fn is_raw_path(path: &ReadPath) -> bool {
    in_slice(RAW_PAYLOAD_TOKENS, path.alias.as_str())
        || in_slice(RAW_PAYLOAD_TOKENS, path.property.as_str())
        || path
            .hops
            .iter()
            .any(|h| in_slice(RAW_PAYLOAD_TOKENS, h.as_str()))
        || (path.alias == "input"
            && (path.property.as_str() == "payload"
                || path.hops.first().is_some_and(|h| h.as_str() == "payload")))
}

fn program_members(program: &CoreProgram) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    crate::ui_core::each_binding(program, &mut |b| {
        if let Op::Read { path } | Op::Exists { path } = &b.op {
            out.insert(path.property.as_str().to_owned());
            out.extend(path.hops.iter().map(|h| h.as_str().to_owned()));
        } else if let Op::Field { field, .. } = &b.op {
            out.insert(field.clone());
        }
    });
    out
}

fn is_valid_waiver(w: Option<&WidgetTier2Waiver>) -> bool {
    w.is_some_and(|w| {
        !w.reason.trim().is_empty() && w.justification.trim().len() >= MIN_JUSTIFICATION_LEN
    })
}

pub(super) fn extract_tiers(
    ux: &WidgetUx,
    ontology: &OntologyPool,
    referenced: &BTreeMap<String, String>,
    facts: &mut FactBag,
) -> Vec<ScreenMeta> {
    let cat: BTreeMap<&str, &WidgetCatalogEntry> = ux
        .catalog
        .iter()
        .map(|e| (e.entry_id.as_str(), e))
        .collect();
    let binds_approval = referenced
        .keys()
        .any(|n| ontology.implements_or_extends(n, APPROVAL_ANCESTORS))
        || ux
            .semantic_anchors
            .iter()
            .any(|a| matches!(a, UiSemanticAnchor::ApprovalGate { .. }));
    let widget_tier = ux.composition.tier.unwrap_or(WidgetTier::CatalogT1);
    if ux.pages.is_empty() {
        let has_island = ux
            .catalog
            .iter()
            .any(|e| e.trust == WidgetTrust::OpaqueIsland);
        let sid = "widget".to_owned();
        let tier = if widget_tier == WidgetTier::EscapeHatchT2 {
            facts.add("screen_tier2", [sid.as_str()]);
            facts.add_if(
                is_valid_waiver(ux.composition.tier2_waiver.as_ref()),
                "screen_valid_waiver",
                [sid.as_str()],
            );
            facts.add_if(has_island, "screen_has_island", [sid.as_str()]);
            let dup = if binds_approval {
                Some("approval_inbox")
            } else if !ux.forms.is_empty() {
                Some("crud_action_form")
            } else {
                None
            };
            if let Some(tpl) = dup {
                facts.add("screen_dup_tpl", [sid.as_str(), tpl]);
            }
            ScreenTier::Tier2
        } else if has_island {
            ScreenTier::Tier1Custom
        } else {
            ScreenTier::Tier1Generic
        };
        return vec![ScreenMeta {
            id: sid,
            surface: "widget".to_owned(),
            pointer: "/payload/ux/tier2Waiver".to_owned(),
            tier,
        }];
    }
    ux.pages
        .iter()
        .enumerate()
        .map(|(i, page)| {
            let sid = format!("p:{i}");
            let bits = page_shape_bits(&page.root, &cat);
            let has_island = (bits & 1) != 0;
            let tier = if page.composition.tier.unwrap_or(widget_tier) == WidgetTier::EscapeHatchT2
            {
                facts.add("screen_tier2", [sid.as_str()]);
                let w = page
                    .composition
                    .tier2_waiver
                    .as_ref()
                    .or(ux.composition.tier2_waiver.as_ref());
                facts.add_if(is_valid_waiver(w), "screen_valid_waiver", [sid.as_str()]);
                facts.add_if(has_island, "screen_has_island", [sid.as_str()]);
                if let Some(tpl) = page_dup_template(page, ux, bits, binds_approval) {
                    facts.add("screen_dup_tpl", [sid.as_str(), tpl]);
                }
                ScreenTier::Tier2
            } else if page.view.is_some() || !has_island {
                ScreenTier::Tier1Generic
            } else {
                ScreenTier::Tier1Custom
            };
            ScreenMeta {
                id: sid,
                surface: format!("page {:?}", page.page_id),
                pointer: format!("/payload/ux/pages/{i}/tier2Waiver"),
                tier,
            }
        })
        .collect()
}

fn page_shape_bits(root: &WidgetNode, cat: &BTreeMap<&str, &WidgetCatalogEntry>) -> u8 {
    let mut bits = 0_u8;
    walk_nodes(root, &mut |n| {
        if let WidgetComponent::Catalog { entry, .. } = &n.component {
            if cat
                .get(entry.entry_id.as_str())
                .is_some_and(|d| d.trust == WidgetTrust::OpaqueIsland)
            {
                bits |= 1;
            }
        } else if matches!(n.component, WidgetComponent::Form { .. }) {
            bits |= 2;
        } else if matches!(
            n.component,
            WidgetComponent::List { .. } | WidgetComponent::Detail { .. }
        ) {
            bits |= 4;
        } else if matches!(n.component, WidgetComponent::Action { .. }) {
            bits |= 8;
        }
    });
    bits
}

fn page_dup_template(
    page: &WidgetPage,
    ux: &WidgetUx,
    bits: u8,
    binds_approval: bool,
) -> Option<&'static str> {
    if let Some(v) = &page.view {
        match v.kind {
            WidgetViewKind::DecisionInbox => return Some("approval_inbox"),
            WidgetViewKind::Form => return Some("crud_action_form"),
            WidgetViewKind::Collection | WidgetViewKind::Record => return Some("object_explorer"),
            WidgetViewKind::Question
            | WidgetViewKind::Dashboard
            | WidgetViewKind::Run
            | WidgetViewKind::Lineage
            | WidgetViewKind::Lifecycle => {}
        }
    }
    if binds_approval && (bits & (4 | 8)) != 0 {
        return Some("approval_inbox");
    }
    if (bits & 2) != 0 && !ux.forms.is_empty() {
        return Some("crud_action_form");
    }
    ((bits & 4) != 0 && !ux.data_bindings.is_empty()).then_some("object_explorer")
}
