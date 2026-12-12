//! Check cross-package support files against their consuming integration suite.
//! Only explicit module paths are inspected. Macro expansion and cfg evaluation
//! remain compiler checks.

use std::collections::BTreeSet;
use std::path::Path;

use syn::visit::{self, Visit};

use crate::ci::cache::{Summaries, resolve_mod_tree};
use crate::loc_cap::{is_crate_integration_test, normalize};
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) const GUARD: &str = "shared-fixture-root";

#[derive(Default)]
struct References(BTreeSet<String>);

impl<'ast> Visit<'ast> for References {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        let mut segments = path.segments.iter();
        if segments.next().is_some_and(|s| s.ident == "crate")
            && let Some(module) = segments.next()
            && segments.next().is_some()
        {
            self.0.insert(module.ident.to_string());
        }
        visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if let syn::UseTree::Path(prefix) = &item.tree
            && prefix.ident == "crate"
            && let syn::UseTree::Path(module) = prefix.tree.as_ref()
        {
            self.0.insert(module.ident.to_string());
        }
    }
}

pub(crate) fn check(root: &Path, summaries: &Summaries) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for (file, summary) in summaries {
        if !is_crate_integration_test(file) || summary.mod_tree.is_empty() {
            continue;
        }
        let consumer = file.components().take(2).collect::<std::path::PathBuf>();
        let suite = consumer.join("tests/suites.rs");
        let Some(target) = summaries.get(&suite) else {
            continue;
        };
        for candidate in resolve_mod_tree(file, &summary.mod_tree)
            .into_iter()
            .flat_map(|decl| decl.candidates)
        {
            let path = normalize(&candidate);
            if path.starts_with(&consumer)
                || !path
                    .components()
                    .skip(2)
                    .collect::<std::path::PathBuf>()
                    .starts_with("tests/support")
                || !summaries.contains_key(&path)
            {
                continue;
            }
            let syntax = syn::parse_file(&read(&root.join(&path))?)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let mut refs = References::default();
            refs.visit_file(&syntax);
            for name in refs.0 {
                if !target.mod_tree.iter().any(|node| node.name == name) {
                    findings.push(violation(GUARD, format!(
                        "{}: crate::{name} is absent from {} (included via {}). Move shared helpers beside the fixture or declare the module in the consumer.",
                        path.display(), suite.display(), file.display()
                    )));
                }
            }
        }
    }
    Ok(findings)
}
