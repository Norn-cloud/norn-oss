//! Laws of catalog components (UI-CATALOG-1): custom UI joined to Norn by typed contracts.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{Diagnostic, DiagnosticSeverity};
use norn_expr::Type;
use norn_ir::v2::core::CoreProgram;
use norn_ir::{
    ArtifactEnvelope, WidgetCatalogEntry, WidgetCatalogRef, WidgetComponent,
    WidgetMachineEventSource, WidgetMachineField, WidgetNode, WidgetTrust, WidgetUx,
};

use crate::ui_interaction::ComposedUx;
use crate::ui_machine::{field_type, machine_env};
use crate::ui_ontology::datalog::{pointer_diag, walk_nodes};

const DUPLICATE_ENTRY: &str = "widget.catalog.duplicate_entry";
const UNKNOWN_ENTRY: &str = "widget.catalog.unknown_entry";
const UNKNOWN_PROP: &str = "widget.catalog.unknown_prop";
const UNBOUND_PROP: &str = "widget.catalog.unbound_prop";
const INVALID_PROP: &str = "widget.catalog.invalid_prop";
const UNKNOWN_EVENT: &str = "widget.catalog.unknown_event";
const EVENT_PAYLOAD_MISMATCH: &str = "widget.catalog.event_payload_mismatch";
const ISLAND_MACHINE: &str = "widget.catalog.island_machine";
const DUPLICATE_RENDERER: &str = "widget.catalog.duplicate_renderer";

/// Every code these laws can emit.
pub const CODES: [&str; 9] = [
    DUPLICATE_ENTRY,
    UNKNOWN_ENTRY,
    UNKNOWN_PROP,
    UNBOUND_PROP,
    INVALID_PROP,
    UNKNOWN_EVENT,
    EVENT_PAYLOAD_MISMATCH,
    ISLAND_MACHINE,
    DUPLICATE_RENDERER,
];

type Finding = (&'static str, String, String);

/// Check the catalog of one widget's UX contract and every catalog node its pages place.
#[must_use]
pub(crate) fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    composed: &ComposedUx<'_>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    check_entries(ux, &mut findings);
    for (i, page) in ux.pages.iter().enumerate() {
        let base = format!("/payload/ux/pages/{i}");
        let mut placed = BTreeMap::new();
        let fields = page
            .machine
            .as_ref()
            .map_or_default(|m| m.fields.as_slice());
        place(
            ux,
            composed,
            &page.root,
            &format!("{base}/root"),
            fields,
            &mut placed,
            &mut findings,
        );
        let Some(machine) = &page.machine else {
            continue;
        };
        for (ei, ev) in machine.events.iter().enumerate() {
            let WidgetMachineEventSource::User { node_id, emits } = &ev.source else {
                continue;
            };
            let ptr = format!("{base}/machine/events/{ei}/source");
            match (placed.get(node_id), emits) {
                (None, None) => {}
                (None, Some(_)) => findings.push((UNKNOWN_EVENT, format!("{ptr}/emits"), format!("`{node_id}` is not a catalog component, so it emits no named event"))),
                (Some((eid, _)), None) => findings.push((UNKNOWN_EVENT, ptr, format!("an event from catalog component `{node_id}` names which of `{eid}`'s events it is (`emits`)"))),
                (Some((eid, entry)), Some(emitted)) => match entry.events.iter().find(|d| &d.event_id == emitted) {
                    None => findings.push((UNKNOWN_EVENT, format!("{ptr}/emits"), format!("`{eid}` declares no event `{emitted}`"))),
                    Some(decl) if !same_payload(&decl.payload, &ev.payload) => findings.push((EVENT_PAYLOAD_MISMATCH, format!("{base}/machine/events/{ei}/payload"), format!("the payload of `{}` is not `{eid}.{emitted}`'s declared payload", ev.event_id))),
                    Some(_) => {}
                },
            }
        }
    }
    to_diagnostics(owner, findings)
}

/// Declaration findings of every catalog entry page `index` of `ux` places.
#[must_use]
pub(crate) fn placed_entry_findings(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    index: usize,
    composed: &ComposedUx<'_>,
) -> Vec<Diagnostic> {
    let mut placed: BTreeMap<Option<(String, String)>, BTreeSet<String>> = BTreeMap::new();
    if let Some(page) = ux.pages.get(index) {
        walk_nodes(&page.root, &mut |node| {
            if let WidgetComponent::Catalog { entry, .. } = &node.component {
                let w = entry
                    .widget
                    .as_ref()
                    .map(|w| (w.id.clone(), w.version.clone()));
                placed.entry(w).or_default().insert(entry.entry_id.clone());
            }
        });
    }
    let mut findings = Vec::new();
    for (widget, entry_ids) in placed {
        match widget {
            None => findings.extend(entries_findings(owner, ux, &entry_ids)),
            Some((id, version)) => {
                if let Some(declaring) = composed(&norn_ir::WidgetArtifactRef { id, version }) {
                    findings.extend(entries_findings(owner, &declaring, &entry_ids));
                }
            }
        }
    }
    findings
}

fn entries_findings(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    entry_ids: &BTreeSet<String>,
) -> Vec<Diagnostic> {
    let at = |ptr: &str| {
        ptr.strip_prefix("/payload/ux/catalog/")?
            .split('/')
            .next()?
            .parse::<usize>()
            .ok()
            .and_then(|i| ux.catalog.get(i))
    };
    let placed = |e: &WidgetCatalogEntry| BTreeSet::contains(entry_ids, &e.entry_id);
    let renders = |e: &WidgetCatalogEntry| {
        e.rendering.renders.is_some()
            && ux
                .catalog
                .iter()
                .any(|o| placed(o) && o.rendering.renders == e.rendering.renders)
    };
    let mut declared = Vec::new();
    check_entries(ux, &mut declared);
    declared.retain(|(code, ptr, _)| {
        at(ptr).is_some_and(|e| placed(e) || (*code == DUPLICATE_RENDERER && renders(e)))
    });
    to_diagnostics(owner, declared)
        .into_iter()
        .chain(
            crate::ui_machine::check_catalog_entries(owner, ux, entry_ids)
                .into_iter()
                .filter(Diagnostic::is_error),
        )
        .collect()
}

fn to_diagnostics(owner: &ArtifactEnvelope, findings: Vec<Finding>) -> Vec<Diagnostic> {
    findings
        .into_iter()
        .map(|(code, ptr, msg)| {
            pointer_diag(
                Some(owner.artifact_id.clone()),
                DiagnosticSeverity::Error,
                code,
                &ptr,
                msg,
            )
        })
        .collect()
}

fn same_payload(declared: &[WidgetMachineField], raised: &[WidgetMachineField]) -> bool {
    let shape = |fs: &[WidgetMachineField]| -> BTreeSet<(String, String, bool)> {
        fs.iter()
            .map(|f| {
                (
                    f.field_id.clone(),
                    format!("{:?}", f.value_type),
                    f.required,
                )
            })
            .collect()
    };
    declared.len() == raised.len() && shape(declared) == shape(raised)
}

fn check_entries(ux: &WidgetUx, findings: &mut Vec<Finding>) {
    let (mut seen, mut renderers) = (BTreeSet::new(), BTreeMap::new());
    for (i, e) in ux.catalog.iter().enumerate() {
        let ptr = format!("/payload/ux/catalog/{i}");
        if !seen.insert(e.entry_id.as_str()) {
            findings.push((
                DUPLICATE_ENTRY,
                format!("{ptr}/entryId"),
                format!("catalog entry `{}` is declared twice", e.entry_id),
            ));
        }
        if crate::ui_sdk::component(&e.entry_id).is_some() {
            findings.push((
                DUPLICATE_ENTRY,
                format!("{ptr}/entryId"),
                format!(
                    "`{}` would shadow a UI SDK primitive: `ui-sdk:` names the pinned catalog's",
                    e.entry_id
                ),
            ));
        }
        if e.trust == WidgetTrust::OpaqueIsland && e.machine.is_some() {
            findings.push((ISLAND_MACHINE, format!("{ptr}/machine"), format!("`{}` is an opaque island: only its typed props and declared events take part in the checked machine", e.entry_id)));
        }
        if let Some(vt) = e.rendering.renders
            && let Some(first) = renderers.insert(format!("{vt:?}"), e.entry_id.as_str())
        {
            findings.push((
                DUPLICATE_RENDERER,
                format!("{ptr}/renders"),
                format!(
                    "`{}` and `{first}` both render {}: one renderer per field type",
                    e.entry_id,
                    format!("{vt:?}").to_lowercase()
                ),
            ));
        }
    }
}

fn resolve(
    ux: &WidgetUx,
    composed: &ComposedUx<'_>,
    r: &WidgetCatalogRef,
) -> Option<WidgetCatalogEntry> {
    let find = |cat: &[WidgetCatalogEntry]| cat.iter().find(|e| e.entry_id == r.entry_id).cloned();
    match &r.widget {
        None if crate::ui_sdk::component(&r.entry_id).is_some() => {
            crate::ui_sdk::entry(&r.entry_id)
        }
        None => find(&ux.catalog),
        Some(w) => composed(w).and_then(|o| find(&o.catalog)),
    }
}

fn place(
    ux: &WidgetUx,
    composed: &ComposedUx<'_>,
    node: &WidgetNode,
    pointer: &str,
    fields: &[WidgetMachineField],
    placed: &mut BTreeMap<String, (String, WidgetCatalogEntry)>,
    findings: &mut Vec<Finding>,
) {
    if let WidgetComponent::Catalog { entry, props, .. } = &node.component {
        match resolve(ux, composed, entry) {
            None => findings.push((
                UNKNOWN_ENTRY,
                format!("{pointer}/component/entry"),
                format!("catalog entry `{}` is not declared", entry.entry_id),
            )),
            Some(declared) => {
                check_props(&declared, props, fields, pointer, findings);
                placed.insert(node.node_id.clone(), (declared.entry_id.clone(), declared));
            }
        }
    }
    for (i, child) in node.children.iter().enumerate() {
        place(
            ux,
            composed,
            child,
            &format!("{pointer}/children/{i}"),
            fields,
            placed,
            findings,
        );
    }
}

fn check_props(
    entry: &WidgetCatalogEntry,
    props: &BTreeMap<String, CoreProgram>,
    fields: &[WidgetMachineField],
    pointer: &str,
    findings: &mut Vec<Finding>,
) {
    for d in &entry.props {
        if d.required && !props.contains_key(&d.field_id) {
            findings.push((
                UNBOUND_PROP,
                format!("{pointer}/component/props"),
                format!(
                    "`{}` needs its required prop `{}`",
                    entry.entry_id, d.field_id
                ),
            ));
        }
    }
    if props.is_empty() {
        return;
    }
    let field_types: BTreeMap<String, Type> = fields
        .iter()
        .map(|f| (f.field_id.clone(), field_type(f)))
        .collect();
    let event = BTreeMap::new();
    let env = machine_env((&field_types, &event));
    for (name, expr) in props {
        let at = format!("{pointer}/component/props/{name}");
        let Some(declared) = entry.props.iter().find(|p| &p.field_id == name) else {
            findings.push((
                UNKNOWN_PROP,
                at,
                format!("`{}` declares no prop `{name}`", entry.entry_id),
            ));
            continue;
        };
        let env = match &env {
            Ok(env) => env,
            Err(err) => {
                findings.push((
                    INVALID_PROP,
                    at,
                    format!(
                        "prop `{name}` of `{}`: expression environment is invalid: {err}",
                        entry.entry_id
                    ),
                ));
                continue;
            }
        };
        if let Err(errors) = crate::ui_core::check_ui_program(expr, env, &field_type(declared)) {
            for err in errors {
                findings.push((
                    INVALID_PROP,
                    at.clone(),
                    format!("prop `{name}` of `{}`: {err}", entry.entry_id),
                ));
            }
        }
    }
}
