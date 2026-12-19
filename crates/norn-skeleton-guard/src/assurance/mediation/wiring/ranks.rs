use super::{body, fail, parse};
use crate::Violation;
use std::path::Path;
use syn::parse::Parser;

const SOURCE: &str = "crates/norn-checker/src/feature_reachability.rs";
const CERTIFICATE_BODY: &str = r#"{
    if ranks.keys().copied().collect::<BTreeSet<_>>() != *positive {
        return Err("positive lifecycle ranks must cover exactly the reachable set".to_owned());
    }
    let indices: BTreeMap<&str, usize> = states
        .iter()
        .enumerate()
        .map(|(index, state)| (*state, index))
        .collect();
    let mut incoming = vec![Vec::<usize>::new(); states.len()];
    for (source, edges) in outgoing {
        let source_index = *indices
            .get(source)
            .ok_or_else(|| "lifecycle graph source is undeclared".to_owned())?;
        for edge in edges {
            let target_index = *indices
                .get(edge.to.as_str())
                .ok_or_else(|| "lifecycle graph target is undeclared".to_owned())?;
            incoming
                .get_mut(target_index)
                .ok_or_else(|| "lifecycle graph target is undeclared".to_owned())?
                .push(source_index);
        }
    }
    let targets: Vec<rank_core::TargetRank> = states
        .iter()
        .zip(incoming)
        .map(|(state, predecessors)| rank_core::TargetRank {
            initial: initial.contains(state),
            rank: ranks.get(state).copied(),
            predecessors,
        })
        .collect();
    if rank_core::validate_targets(&targets) {
        return Ok(());
    }
    match validate_positive_ranks_diagnostic(ranks, positive, initial, outgoing) {
        Err(error) => Err(error),
        Ok(()) => Err("positive lifecycle rank proof check failed".to_owned()),
    }
}"#;

fn matches_expected_body(block: &syn::Block) -> bool {
    syn::parse_str::<syn::Block>(CERTIFICATE_BODY).is_ok_and(|expected| expected == *block)
}

fn directly_checked(block: &syn::Block, statement: &str) -> bool {
    syn::parse_str::<syn::Stmt>(statement).is_ok_and(|expected| block.stmts.contains(&expected))
}

fn validates_each_lifecycle(file: &syn::File) -> bool {
    let Some(certificate) = body(file, "validate_feature_reachability_certificate") else {
        return false;
    };
    let Some(lifecycle) = body(file, "validate_lifecycle_certificate") else {
        return false;
    };
    directly_checked(
        lifecycle,
        "validate_positive_ranks(&positive_rank, &positive, &initial, &states, &adjacency)?;",
    ) && certificate.stmts.iter().any(|statement| {
        let syn::Stmt::Expr(syn::Expr::ForLoop(node), _) = statement else {
            return false;
        };
        syn::Pat::parse_single
            .parse_str("(lifecycle, feature)")
            .is_ok_and(|expected| expected == *node.pat)
            && syn::parse_str::<syn::Expr>("declared.iter().zip(features)")
                .is_ok_and(|expected| expected == *node.expr)
            && directly_checked(
                &node.body,
                "validate_lifecycle_certificate(lifecycle, feature)?;",
            )
    })
}

fn imports_shipped_rank_core(file: &syn::File) -> bool {
    let modules: Vec<_> = file
        .items
        .iter()
        .filter_map(|item| {
            let syn::Item::Mod(module) = item else {
                return None;
            };
            (module.ident == "rank_core").then_some(module)
        })
        .collect();
    modules.len() == 1
        && modules.first().is_some_and(|module| {
            module.content.is_none()
                && module.attrs.iter().any(|attribute| {
                    let syn::Meta::NameValue(value) = &attribute.meta else {
                        return false;
                    };
                    value.path.is_ident("path")
                        && matches!(&value.value,
                syn::Expr::Lit(literal) if matches!(&literal.lit, syn::Lit::Str(path)
                    if path.value() == "feature_reachability/rank_core.rs"))
                })
        })
}

fn valid(file: &syn::File, block: &syn::Block) -> bool {
    imports_shipped_rank_core(file)
        && validates_each_lifecycle(file)
        && matches_expected_body(block)
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let file = parse(root, SOURCE)?;
    if !body(&file, "validate_positive_ranks").is_some_and(|block| valid(&file, block)) {
        fail(
            findings,
            "lifecycle rank certificate",
            "all states and incoming edges must feed the shipped rank validator, and its rejection must remain an error",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::valid;

    fn accepts(source: &str) -> bool {
        let file = parsed(source);
        super::body(&file, "validate_positive_ranks").is_some_and(|block| valid(&file, block))
    }

    #[test]
    fn lifecycle_certificate_checks_complete_rank_mapping_and_fails_closed() {
        let source =
            include_str!("../../../../../../crates/norn-checker/src/feature_reachability.rs");
        assert!(accepts(source));
        for (old, new) in [
            (
                "                .push(source_index);",
                "                .push(0);",
            ),
            (
                "            initial: initial.contains(state),",
                "            initial: false,",
            ),
            (
                "        let source_index = *indices
            .get(source)",
                "        let source_index = *indices
            .get(source).map(|_| &0usize)",
            ),
            (
                "        .iter()\n        .zip(incoming)",
                "        .iter()\n        .zip(std::iter::empty())",
            ),
            (
                "if rank_core::validate_targets(&targets) {",
                "if !rank_core::validate_targets(&targets) {",
            ),
            ("if rank_core::validate_targets(&targets) {", "if true {"),
            (
                "validate_lifecycle_certificate(lifecycle, feature)?;",
                "let _ = validate_lifecycle_certificate(lifecycle, feature);",
            ),
            (
                "validate_positive_ranks(&positive_rank, &positive, &initial, &states, &adjacency)?;",
                "let _ = validate_positive_ranks(&positive_rank, &positive, &initial, &states, &adjacency);",
            ),
        ] {
            let mutant = source.replacen(old, new, 1);
            assert_ne!(source, mutant, "the mutation site must exist");
            assert!(!accepts(&mutant), "accepted rank fault: {old}");
        }
    }
}
