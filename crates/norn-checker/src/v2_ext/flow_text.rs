use std::collections::BTreeSet;

use norn_ir::v2::label::{LabelExpr, LabelSet};

use crate::ifc::v2::lattice::LabelCatalog;

pub(super) const fn release(untrusted: bool) -> &'static str {
    if untrusted {
        "Norn.endorse"
    } else {
        "Norn.declassify"
    }
}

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
