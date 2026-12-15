//! Laws of a page's place in the UI ontology (UI-VIEW-1).

use std::collections::BTreeSet;

use norn_checker::{Diagnostic, DiagnosticSeverity};
use norn_ir::{
    ArtifactEnvelope, WidgetComponent, WidgetNode, WidgetUx, WidgetViewKind, WidgetViewSubject,
};

use crate::ui_interaction::ComposedUx;
use crate::ui_ontology::datalog::{has_str, pointer_diag};
use crate::ui_sdk;

const SUBJECT_MISMATCH: &str = "widget.view.subject_mismatch";
const SUBJECT_UNBOUND: &str = "widget.view.subject_unbound";
const BEHAVIOR_UNFIT: &str = "widget.view.behavior_unfit";

/// Every code these laws can emit, for registry tests.
pub const CODES: [&str; 3] = [SUBJECT_MISMATCH, SUBJECT_UNBOUND, BEHAVIOR_UNFIT];

/// Check the view and behaviours of every page in one widget's UX contract.
#[must_use]
pub(crate) fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    composed: &ComposedUx<'_>,
) -> Vec<Diagnostic> {
    let mut findings: Vec<(&'static str, String, String)> = Vec::new();
    let known = ui_sdk::catalog().map(|c| &c.behaviors);
    for (i, page) in ux.pages.iter().enumerate() {
        let base = format!("/payload/ux/pages/{i}");
        if let Some(view) = &page.view {
            if !kind_fits_subject(view.kind, &view.subject) {
                findings.push((
                    SUBJECT_MISMATCH,
                    format!("{base}/view"),
                    format!(
                        "a {:?} view cannot present a {:?} subject",
                        view.kind, view.subject
                    ),
                ));
            }
            let bound = match &view.subject {
                WidgetViewSubject::ObjectType { object } => {
                    ux.data_bindings.iter().any(|b| &b.object == object)
                }
                WidgetViewSubject::Action { action } => {
                    ux.action_bindings.iter().any(|b| &b.action == action)
                }
                WidgetViewSubject::Question { .. }
                | WidgetViewSubject::Transform { .. }
                | WidgetViewSubject::Dashboard { .. }
                | WidgetViewSubject::Flow { .. }
                | WidgetViewSubject::Decisions => true,
            };
            if !bound {
                findings.push((SUBJECT_UNBOUND, format!("{base}/view/subject"), "the view's subject is neither read by a data binding nor called by an action binding of this contract".to_owned()));
            }
        }
        check_behaviors(
            ux,
            composed,
            known,
            &page.root,
            &format!("{base}/root"),
            &mut findings,
        );
    }
    for (i, entry) in ux.catalog.iter().enumerate() {
        for (at, b) in entry.behaviors.iter().enumerate() {
            if !known.is_some_and(|k| has_str(k, &b.0)) {
                findings.push((BEHAVIOR_UNFIT, format!("/payload/ux/catalog/{i}/behaviors/{at}"), format!("catalog entry `{}` names `{}`, which is not a foundation behaviour of the pinned UI SDK", entry.entry_id, b.0)));
            }
        }
    }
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

fn kind_fits_subject(kind: WidgetViewKind, subject: &WidgetViewSubject) -> bool {
    matches!(
        (kind, subject),
        (
            WidgetViewKind::Collection
                | WidgetViewKind::Record
                | WidgetViewKind::Lineage
                | WidgetViewKind::Lifecycle,
            WidgetViewSubject::ObjectType { .. }
        ) | (WidgetViewKind::Form, WidgetViewSubject::Action { .. })
            | (
                WidgetViewKind::Question,
                WidgetViewSubject::Question { .. } | WidgetViewSubject::Transform { .. }
            )
            | (
                WidgetViewKind::Dashboard,
                WidgetViewSubject::Dashboard { .. }
            )
            | (WidgetViewKind::Run, WidgetViewSubject::Flow { .. })
            | (WidgetViewKind::DecisionInbox, WidgetViewSubject::Decisions)
    )
}

fn carried(
    ux: &WidgetUx,
    composed: &ComposedUx<'_>,
    component: &WidgetComponent,
) -> BTreeSet<String> {
    if let WidgetComponent::Catalog { entry, .. } = component {
        let from_cat = |cat: &[norn_ir::WidgetCatalogEntry]| -> BTreeSet<String> {
            cat.iter()
                .filter(|d| d.entry_id == entry.entry_id)
                .flat_map(|d| d.behaviors.iter().map(|b| b.0.clone()))
                .collect()
        };
        if let Some(widget) = &entry.widget {
            return composed(widget).map_or_default(|o| from_cat(&o.catalog));
        }
        if let Some(name) = ui_sdk::component(&entry.entry_id) {
            return ui_sdk::catalog()
                .and_then(|c| c.primitives.get(name))
                .map_or_default(|p| p.behaviors.clone());
        }
        return from_cat(&ux.catalog);
    }
    ui_sdk::native_behaviors(component)
}

fn check_behaviors(
    ux: &WidgetUx,
    composed: &ComposedUx<'_>,
    known: Option<&BTreeSet<String>>,
    root: &WidgetNode,
    root_pointer: &str,
    findings: &mut Vec<(&'static str, String, String)>,
) {
    let mut stack = vec![(root, root_pointer.to_owned())];
    while let Some((node, ptr)) = stack.pop() {
        if !node.behaviors.is_empty() {
            let fits = carried(ux, composed, &node.component);
            let mut seen = BTreeSet::new();
            for (i, b) in node.behaviors.iter().enumerate() {
                let name = b.0.as_str();
                let problem = if !known.is_some_and(|k| has_str(k, name)) {
                    Some("is not a foundation behaviour of the pinned UI SDK")
                } else if !has_str(&fits, name) {
                    Some("is not one its component is built from")
                } else if !seen.insert(name) {
                    Some("is listed twice")
                } else {
                    None
                };
                if let Some(p) = problem {
                    findings.push((
                        BEHAVIOR_UNFIT,
                        format!("{ptr}/behaviors/{i}"),
                        format!("behaviour `{name}` of node `{}` {p}", node.node_id),
                    ));
                }
            }
        }
        for (i, child) in node.children.iter().enumerate().rev() {
            stack.push((child, format!("{ptr}/children/{i}")));
        }
    }
}
