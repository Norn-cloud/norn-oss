//! The wording of v2 information-flow findings: the read paths a label names
//! and the construct that clears a flow.

use std::collections::BTreeSet;

use norn_ir::v2::label::LabelExpr;

/// The construct that clears a flow: an endorsement for an untrusted source,
/// else a declassification.
pub(super) const fn release(untrusted: bool) -> &'static str {
    if untrusted {
        "Norn.endorse"
    } else {
        "Norn.declassify"
    }
}

/// The read paths a label names, as `alias.link.property`.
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
