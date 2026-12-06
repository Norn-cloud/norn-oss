//! Clock package exclusion for the checker and Datalog dependency trees.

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
    let mut pinned_ascent = false;
    walk_transitive_deps(
        metadata,
        resolve,
        |root| ROOTS.contains(&root),
        |root, name, id, via| {
            if name == "ascent" && metadata[id].version.to_string() == "0.8.1" {
                pinned_ascent = true;
            }
            matches!(name, "web-time" | "web_time").then(|| {
                finding(&format!(
                    "{root} reaches forbidden ambient clock package {name} via {}",
                    via.join(" -> ")
                ))
            })
        },
        &mut findings,
    );
    if !pinned_ascent {
        findings.push(finding("missing ascent v0.8.1"));
    }
    findings
}

fn finding(message: &str) -> Violation {
    violation("ascent-no-clock", message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_clock_package_in_resolved_tree() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut metadata = crate::ci::cache::workspace_metadata(&root, None)?;
        assert_eq!(check(&metadata), []);
        for package in metadata
            .packages
            .iter_mut()
            .filter(|pkg| pkg.name == "ascent")
        {
            package.name = serde_json::from_str("\"web_time\"")?;
        }
        assert!(
            check(&metadata)
                .iter()
                .any(|v| v.message.contains("forbidden ambient clock"))
        );
        Ok(())
    }
}
