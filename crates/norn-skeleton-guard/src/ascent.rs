//! Ascent exclusion for the whole resolved workspace graph, plus clock package
//! exclusion for the checker and Datalog dependency trees.

use std::collections::BTreeSet;

use cargo_metadata::Metadata;

use crate::{Violation, violation, walk_transitive_deps};

const ROOTS: [&str; 2] = ["norn-checker", "norn-datalog"];

pub(crate) fn check(metadata: &Metadata) -> Vec<Violation> {
    let Some(resolve) = &metadata.resolve else {
        return vec![finding("cargo metadata has no resolve graph")];
    };
    let roots = metadata.workspace_packages();
    let mut findings: Vec<_> = ROOTS
        .into_iter()
        .filter(|root| !roots.iter().any(|package| package.name == *root))
        .map(|root| finding(&format!("missing {root} root")))
        .collect();
    let resolved: BTreeSet<_> = resolve.nodes.iter().map(|node| &node.id).collect();
    findings.extend(
        metadata
            .packages
            .iter()
            .filter(|package| resolved.contains(&package.id))
            .filter(|package| package.name.as_str().starts_with("ascent"))
            .map(|package| {
                finding(&format!(
                    "forbidden Ascent package {} v{} in the resolved dependency graph",
                    package.name.as_str(),
                    package.version
                ))
            }),
    );
    walk_transitive_deps(
        metadata,
        resolve,
        |root| ROOTS.contains(&root),
        |root, name, _, via| {
            matches!(name, "web-time" | "web_time").then(|| {
                finding(&format!(
                    "{root} reaches forbidden ambient clock package {name} via {}",
                    via.join(" -> ")
                ))
            })
        },
        &mut findings,
    );
    findings
}

fn finding(message: &str) -> Violation {
    violation("ascent-no-clock", message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_clock_and_any_ascent_package() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let workspace = crate::ci::cache::workspace_metadata(&root, None)?;
        assert_eq!(check(&workspace), []);
        for (from, to) in [("regex-lite", "web_time"), ("sha2", "ascent_macro")] {
            let mut metadata = workspace.clone();
            for package in &mut metadata.packages {
                if package.name.as_str() == from {
                    package.name = serde_json::from_str(&format!("\"{to}\""))?;
                }
            }
            let found = check(&metadata);
            let want = format!("package {to} ");
            assert!(found.iter().any(|v| v.message.contains(&want)), "{found:?}");
        }
        Ok(())
    }
}
