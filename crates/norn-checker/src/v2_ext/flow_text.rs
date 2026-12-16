#![doc = " The wording of v2 information-flow findings: the read paths a label names"]
#![doc = " and the construct that clears a flow."]

use std::collections::BTreeSet;

use norn_ir::v2::label::{LabelExpr, LabelSet};

use crate::ifc::v2::lattice::LabelCatalog;

#[doc = " The construct that clears a flow: an endorsement for an untrusted source,"]
#[doc = " else a declassification."]
pub(super) const fn release(untrusted: bool) -> &'static str {
    if untrusted {
        "Norn.endorse"
    } else {
        "Norn.declassify"
    }
}

#[doc = " [`describe`] of `expr`, naming each governing law whose marked reads"]
#[doc = " its static part carries."]
pub(super) fn blame(
    catalog: &LabelCatalog,
    expr: &LabelExpr,
    laws: &[(String, LabelSet)],
) -> String {
    fn statics(catalog: &LabelCatalog, expr: &LabelExpr, acc: LabelSet) -> LabelSet {
        match expr {
            LabelExpr::Static { label } => catalog.join(&acc, label),
            LabelExpr::RowMarkings { .. } | LabelExpr::LinkMarkings { .. } => acc,
            LabelExpr::Join { parts } => parts
                .iter()
                .fold(acc, |acc, part| statics(catalog, part, acc)),
            LabelExpr::Endorsed { label } => {
                let inner = statics(catalog, label, LabelSet::default());
                catalog.join(&acc, &LabelCatalog::endorse(&inner))
            }
        }
    }
    let carried = statics(catalog, expr, LabelSet::default());
    let named: Vec<&str> = laws
        .iter()
        .filter(|(_, label)| catalog.flows_to(label, &carried))
        .map(|(id, _)| id.as_str())
        .collect();
    if named.is_empty() {
        describe(expr)
    } else {
        format!(
            "{} read by governing Norn.law {}",
            describe(expr),
            named.join(", ")
        )
    }
}

#[doc = " The read paths a label names, as `alias.link.property`."]
pub(super) fn describe(expr: &LabelExpr) -> String {
    fn paths(expr: &LabelExpr, out: &mut BTreeSet<String>) {
        match expr {
            LabelExpr::Static { .. } => {}
            LabelExpr::RowMarkings { path } | LabelExpr::LinkMarkings { path } => {
                let mut segments = vec![path.alias.clone()];
                segments.extend(path.hops.iter().map(|hop| hop.as_str().to_owned()));
                segments.push(path.property.as_str().to_owned());
                out.insert(segments.join("."));
            }
            LabelExpr::Join { parts } => parts.iter().for_each(|part| paths(part, out)),
            LabelExpr::Endorsed { label } => paths(label, out),
        }
    }
    let mut out = BTreeSet::new();
    paths(expr, &mut out);
    if out.is_empty() {
        "a marked value".to_owned()
    } else {
        let names: Vec<String> = out.into_iter().collect();
        format!("marked {}", names.join(", "))
    }
}
