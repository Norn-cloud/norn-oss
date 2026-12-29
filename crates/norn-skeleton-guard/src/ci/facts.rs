use std::path::Path;

use serde::{Deserialize, Serialize};
use syn::visit::Visit;

use crate::production_ast::{production, source_crate};
use crate::{ast_guards, laws};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct FileFacts {
    pub(crate) production: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) comments: Vec<usize>,
    pub(crate) laws: laws::LawFacts,
    #[serde(default)]
    pub(crate) ast: ast_guards::AstFacts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) sealed_idents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) validators: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) route_dispatches: Vec<crate::route_authz::Dispatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) effects: Vec<crate::assurance::Effect>,
    #[serde(default)]
    pub(crate) style: crate::norn_style::StyleFacts,
}

pub(crate) fn namespace(path: &Path) -> String {
    if let Some(krate) = source_crate(path) {
        let bucket = if crate::route_authz::scans(krate) {
            "route-source"
        } else {
            "source"
        };
        format!("{bucket}/{krate}/slim-v1")
    } else if path.starts_with("crates/norn-ir/src") {
        "ir".to_owned()
    } else {
        "other".to_owned()
    }
}

impl FileFacts {
    pub(crate) fn scan(path: &Path, text: &str, syntax: &syn::File) -> Result<Self, syn::Error> {
        let mut validators = crate::ValidateFnVisitor::default();
        if path.starts_with("crates/norn-ir/src") {
            validators.visit_file(syntax);
        }
        let is_prod = production(&syntax.attrs);
        let route_dispatches =
            if is_prod && source_crate(path).is_some_and(crate::route_authz::scans) {
                crate::route_authz::summarize(text, syntax)?
            } else {
                Vec::new()
            };
        Ok(Self {
            production: is_prod,
            comments: crate::comments::scan(text, syntax),
            laws: laws::summarize(text, syntax),
            ast: ast_guards::scan_file(path, text, syntax),
            sealed_idents: crate::ring0_boundary::sealed_idents(text),
            validators: validators.found,
            route_dispatches,
            effects: crate::assurance::effects(path, syntax),
            style: crate::norn_style::scan(syntax),
        })
    }
}
