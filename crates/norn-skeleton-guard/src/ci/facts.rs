//! Cached facts used by the production source and syntactic guards.

use std::path::Path;

use serde::{Deserialize, Serialize};
use syn::visit::Visit;

use crate::production_ast::{production, source_crate};
use crate::{
    GUARD_CRATE, constructed_variants, dead_enum_variants, laws, quality, runtime_reachability,
    source_guards,
};

use super::lint;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct FileFacts {
    pub(crate) production: bool,
    pub(crate) tests: Vec<crate::report::TestFunction>,
    pub(crate) quality: Vec<quality::Hotspot>,
    pub(crate) occurrences: source_guards::FileOccurrences,
    pub(crate) reachability: runtime_reachability::Reachability,
    pub(crate) variants: dead_enum_variants::FileVariants,
    #[serde(default)]
    pub(crate) constructed_variants: constructed_variants::FileConstructed,
    pub(crate) laws: laws::LawFacts,
    pub(crate) datalog: crate::datalog_laws::SourceFacts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) imports: Vec<String>,
    pub(crate) lint: Vec<lint::Hit>,
    pub(crate) proof: Vec<lint::Hit>,
    pub(crate) sealed_idents: Vec<String>,
    pub(crate) validators: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) route_dispatches: Vec<crate::route_authz::Dispatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) v2_calls: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "crate::datalog_wiring::Wiring::is_empty"
    )]
    pub(crate) wiring: crate::datalog_wiring::Wiring,
}

pub(crate) fn namespace(path: &Path) -> String {
    if let Some(krate) = source_crate(path) {
        let target = if runtime_reachability::feature_root(path) {
            "root"
        } else {
            "body"
        };
        let source = if krate == GUARD_CRATE {
            "gate-length-v1"
        } else if crate::route_authz::scans(krate) {
            "route-source"
        } else {
            "source"
        };
        format!("{source}/{krate}/{target}/imports-v3")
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
        let mut facts = Self {
            production: production(&syntax.attrs),
            tests: crate::report::parsed_tests(text, syntax),
            laws: laws::summarize(text, syntax),
            datalog: crate::datalog_laws::SourceFacts::scan(text, syntax),
            lint: lint::summarize(text, syntax, source_crate(path) == Some(GUARD_CRATE)),
            sealed_idents: crate::ring0_boundary::sealed_idents(text),
            validators: validators.found,
            ..Self::default()
        };
        let mut findings = lint::ProductionLints::default();
        if facts.production {
            findings.visit_file(syntax);
            facts.proof = findings.escapes;
        }
        if let Some(krate) = source_crate(path).filter(|_| facts.production) {
            // Changed-file lint can see a test module without its cfg-gated parent.
            if !path
                .file_stem()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|stem| stem == "tests" || stem.ends_with("_tests"))
            {
                facts.lint.extend(findings.writes);
            }
            for item in &syntax.items {
                if let syn::Item::Use(import) = item
                    && production(&import.attrs)
                {
                    crate::production_ast::imports(
                        &import.tree,
                        &mut Vec::new(),
                        &mut |path, _| {
                            if let Some(root) = path.first() {
                                facts.imports.push(root.clone());
                            }
                        },
                    );
                } else if let syn::Item::ExternCrate(ext) = item
                    && production(&ext.attrs)
                {
                    facts.imports.push(crate::production_ast::name(&ext.ident));
                }
            }
            facts.imports.sort_unstable();
            facts.imports.dedup();
            if crate::route_authz::scans(krate) {
                facts.route_dispatches = crate::route_authz::summarize(text, syntax)?;
            }
            facts.wiring = crate::datalog_wiring::summarize(syntax);
            if crate::v2_reachability::scans(krate) {
                facts.v2_calls = crate::v2_reachability::summarize(syntax);
            }
            if krate != GUARD_CRATE {
                facts.quality = quality::summarize(krate, syntax);
            }
            if !matches!(krate, GUARD_CRATE | "norn-testkit") {
                facts.occurrences = source_guards::summarize(
                    krate,
                    text,
                    syntax,
                    crate::disclosure_boundary::boundary_crate(krate),
                );
                facts.variants = dead_enum_variants::summarize(krate, syntax);
                facts.constructed_variants = constructed_variants::summarize(krate, syntax);
            }
            facts.reachability = runtime_reachability::summarize(
                krate,
                runtime_reachability::feature_root(path),
                syntax,
            )?;
        }
        Ok(facts)
    }
}
