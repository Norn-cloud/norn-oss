use std::path::Path;

use syn::visit::{self, Visit};
use syn::{Block, Expr, Fields, File, ImplItem, Item, Signature, Type, Visibility};

use super::{body, fail, has_call, parse};
use crate::Violation;

const CANONICAL_KEY: &str = "crates/norn-kernel/src/commit/canonical_key.rs";
const V2_BIND: &str = "crates/norn-kernel/src/action_commit/v2_bind.rs";
const V2_WITNESS: &str = "crates/norn-kernel/src/action_commit/v2_witness.rs";
const V2_CLAIMS: &str = "crates/norn-kernel/src/action_commit/v2_claims.rs";
const V2_PUBLICATION: &str = "crates/norn-kernel/src/action_commit/v2_publication.rs";
const V2_RULES: &str = "crates/norn-kernel/src/action_commit/v2_rules.rs";
const CELL_V2_COMMIT: &str = "crates/norn-cell/src/host/v2_commit.rs";

fn ty_eq(ty: &Type, expected: &str) -> bool {
    syn::parse_str::<Type>(expected).is_ok_and(|wanted| wanted == *ty)
}

fn inputs_match(sig: &Signature, parameters: &str) -> bool {
    syn::parse_str::<syn::ItemFn>(&format!("fn expected({parameters}) {{}}"))
        .is_ok_and(|wanted| wanted.sig.inputs.iter().eq(sig.inputs.iter()))
}

fn find_fn<'a>(file: &'a File, name: &str) -> Option<(&'a Visibility, &'a Signature, &'a Block)> {
    let mut matches = Vec::new();
    for item in &file.items {
        if let Item::Fn(func) = item {
            if func.sig.ident == name {
                matches.push((&func.vis, &func.sig, func.block.as_ref()));
            }
        } else if let Item::Impl(imp) = item {
            for member in &imp.items {
                if let ImplItem::Fn(method) = member
                    && method.sig.ident == name
                {
                    matches.push((&method.vis, &method.sig, &method.block));
                }
            }
        }
    }
    if matches.len() == 1 {
        matches.first().copied()
    } else {
        None
    }
}

fn is_pub_super(vis: &Visibility) -> bool {
    matches!(
        vis,
        Visibility::Restricted(restricted)
            if restricted.in_token.is_none() && restricted.path.is_ident("super")
    )
}

struct ExprMatch<'a> {
    wanted: &'a Expr,
    found: bool,
}

impl<'ast> Visit<'ast> for ExprMatch<'_> {
    fn visit_expr(&mut self, node: &'ast Expr) {
        if node == self.wanted {
            self.found = true;
            return;
        }
        visit::visit_expr(self, node);
    }
}

fn block_has_expr(block: &Block, source: &str) -> bool {
    let Ok(wanted) = syn::parse_str::<Expr>(source) else {
        return false;
    };
    let mut finder = ExprMatch {
        wanted: &wanted,
        found: false,
    };
    finder.visit_block(block);
    finder.found
}

fn valid_canonical_key_module(file: &File) -> bool {
    let sealed_struct = file.items.iter().any(|item| {
        let Item::Struct(def) = item else {
            return false;
        };
        if def.ident != "CanonicalKey" || !matches!(def.vis, Visibility::Public(_)) {
            return false;
        }
        let Fields::Unnamed(fields) = &def.fields else {
            return false;
        };
        fields.unnamed.len() == 1
            && fields.unnamed.first().is_some_and(|field| {
                matches!(field.vis, Visibility::Inherited) && ty_eq(&field.ty, "FactKey")
            })
    });
    let key_scope_closed = file.items.iter().any(|item| {
        let Item::Enum(def) = item else {
            return false;
        };
        if def.ident != "KeyScope" || !matches!(def.vis, Visibility::Public(_)) {
            return false;
        }
        let names: Vec<String> = def
            .variants
            .iter()
            .map(|variant| variant.ident.to_string())
            .collect();
        names == ["Catalog", "Parents"]
    });
    let from_canonical_sealed = find_fn(file, "from_canonical")
        .is_some_and(|(vis, sig, _)| is_pub_super(vis) && inputs_match(sig, "key: FactKey"));
    let no_backdoors = find_fn(file, "system_action_call").is_none()
        && find_fn(file, "from_parent_map").is_none()
        && find_fn(file, "from_claim_parent_map").is_none()
        && find_fn(file, "canonical_key").is_none()
        && find_fn(file, "canonical_claim").is_none();
    let parents_verus_backed =
        find_fn(file, "try_from_parts_with_parents").is_some_and(|(_, sig, blk)| {
            inputs_match(
                sig,
                "object_type: &ObjectTypeName, id: &str, parents: &BTreeMap<ObjectTypeName, Option<ObjectTypeName>>",
            ) && has_call(blk, "walk_ancestry")
                && has_call(blk, "canonical_fact")
                && block_has_expr(blk, "*index.get(name)?")
        });
    sealed_struct
        && key_scope_closed
        && from_canonical_sealed
        && no_backdoors
        && parents_verus_backed
}

fn valid_v2_bind(file: &File) -> bool {
    let claim_key_typed = find_fn(file, "claim_key")
        .is_some_and(|(_, sig, _)| inputs_match(sig, "key: &CanonicalKey"));
    let legacy_typed = find_fn(file, "legacy_family_claim_keys").is_some_and(|(_, sig, _)| {
        inputs_match(sig, "catalog: &TypeCatalog<'_>, key: &CanonicalKey")
    });
    let claims_canonical = body(file, "claims").is_some_and(|blk| {
        block_has_expr(blk, "model.try_canonical_key(&row.key)")
            && block_has_expr(blk, "legacy_family_claim_keys(catalog, &canonical)")
    });
    claim_key_typed && legacy_typed && claims_canonical
}

fn valid_v2_witness(file: &File) -> bool {
    find_fn(file, "drop_written_pin_fences").is_some_and(|(_, sig, blk)| {
        inputs_match(
            sig,
            "&mut self, model: crate::CommitModel<'_, '_>, written_keys: &BTreeSet<crate::CanonicalKey>",
        ) && block_has_expr(blk, "model.canonical_claim(&fence.claim)")
    })
}

fn valid_v2_claims(file: &File) -> bool {
    find_fn(file, "claim_fence_held").is_some_and(|(_, sig, _)| {
        inputs_match(
            sig,
            "written: &BTreeMap<CanonicalKey, FactVersion>, key: &CanonicalKey, mode: BindingMode, expected: FactVersion",
        )
    })
}

fn valid_v2_publication(file: &File) -> bool {
    body(file, "capture")
        .is_some_and(|blk| block_has_expr(blk, "claim_key(&types.try_canonical_claim(claim)?).key"))
}

fn valid_v2_rules(file: &File) -> bool {
    body(file, "summarize").is_some_and(|blk| {
        block_has_expr(blk, "model.canonical_claim(claim)")
            && block_has_expr(blk, "model.canonical_key(&row.key) == canonical_claim")
    })
}

fn valid_cell_v2_commit(file: &File) -> bool {
    let consumed_ok = body(file, "consumed_claims").is_some_and(|blk| {
        block_has_expr(blk, "model.canonical_key(key)")
            && block_has_expr(blk, "legacy_family_claim_keys(&catalog, &canonical)")
    });
    let fences_ok = body(file, "hold_claim_fences").is_some_and(|blk| {
        block_has_expr(blk, "model.canonical_key(&write.key)")
            && block_has_expr(blk, "model.canonical_claim(&fence.claim)")
            && block_has_expr(
                blk,
                "claim_fence_held(&written, &key, fence.mode, expected)",
            )
    });
    consumed_ok && fences_ok
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    if !valid_canonical_key_module(&parse(root, CANONICAL_KEY)?) {
        fail(
            findings,
            "sealed canonical key",
            "CanonicalKey must wrap a private FactKey, seal from_canonical to commit::mod, disallow forging backdoors, keep KeyScope closed, and require declared acyclic parent maps backed by walk_ancestry and canonical_fact",
        );
    }
    if !valid_v2_bind(&parse(root, V2_BIND)?)
        || !valid_v2_witness(&parse(root, V2_WITNESS)?)
        || !valid_v2_claims(&parse(root, V2_CLAIMS)?)
        || !valid_v2_publication(&parse(root, V2_PUBLICATION)?)
        || !valid_v2_rules(&parse(root, V2_RULES)?)
        || !valid_cell_v2_commit(&parse(root, CELL_V2_COMMIT)?)
    {
        fail(
            findings,
            "canonical claim boundaries",
            "claim_key, legacy_family_claim_keys, drop_written_pin_fences, claim_fence_held, Publication::capture, v2_rules::summarize, and cell v2_commit must require CanonicalKey",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{
        valid_canonical_key_module, valid_cell_v2_commit, valid_v2_bind, valid_v2_claims,
        valid_v2_publication, valid_v2_rules, valid_v2_witness,
    };

    fn rejects(source: &str, cases: &[(&str, &str)], check: fn(&syn::File) -> bool) {
        assert!(check(&parsed(source)));
        for &(old, new) in cases {
            let mutant = source.replacen(old, new, 1);
            assert!(mutant != source && !check(&parsed(&mutant)), "{old}");
        }
    }

    #[test]
    fn canonical_key_sealing_rejects_glue_mutations() {
        let src = include_str!("../../../../../../crates/norn-kernel/src/commit/canonical_key.rs");
        rejects(
            src,
            &[
                (
                    "pub struct CanonicalKey(FactKey);",
                    "pub struct CanonicalKey(pub FactKey);",
                ),
                (
                    "pub(super) const fn from_canonical",
                    "pub const fn from_canonical",
                ),
                (
                    "Parents(&'a BTreeMap<ObjectTypeName, Option<ObjectTypeName>>),",
                    "Parents(&'a BTreeMap<ObjectTypeName, Option<ObjectTypeName>>), Identity,",
                ),
                (
                    "crate::counter_identity::walk_ancestry",
                    "identity_walk_ancestry",
                ),
                (
                    "crate::counter_identity::canonical_fact",
                    "identity_canonical_fact",
                ),
                ("*index.get(name)?", "index.get(name).copied().flatten()"),
            ],
            valid_canonical_key_module,
        );
        let backdoor = format!(
            "{src}\nimpl CanonicalKey {{ pub fn system_action_call(k: String) -> Self {{ Self(FactKey::new(\"x\", k)) }} }}"
        );
        assert!(!valid_canonical_key_module(&parsed(&backdoor)));
    }

    #[test]
    fn kernel_claim_boundaries_reject_glue_mutations() {
        rejects(
            include_str!("../../../../../../crates/norn-kernel/src/action_commit/v2_bind.rs"),
            &[
                (
                    "pub fn claim_key(key: &CanonicalKey) -> FactKey",
                    "pub fn claim_key(key: &FactKey) -> FactKey",
                ),
                (
                    "pub fn claim_key(key: &CanonicalKey) -> FactKey",
                    "pub fn claim_key(claim: &ClaimRef) -> FactKey",
                ),
                (
                    "model\n            .try_canonical_key(&row.key)",
                    "Some(row.key.clone())",
                ),
                (
                    "legacy_family_claim_keys(catalog, &canonical)",
                    "vec![row.key.clone()]",
                ),
            ],
            valid_v2_bind,
        );
        rejects(
            include_str!("../../../../../../crates/norn-kernel/src/action_commit/v2_witness.rs"),
            &[
                (
                    "written_keys: &BTreeSet<crate::CanonicalKey>,",
                    "written_keys: &BTreeSet<&FactKey>,",
                ),
                (
                    "model.canonical_claim(&fence.claim)",
                    "FactKey::new(fence.claim.object_type.as_str(), fence.claim.object_id.clone())",
                ),
            ],
            valid_v2_witness,
        );
        rejects(
            include_str!("../../../../../../crates/norn-kernel/src/action_commit/v2_claims.rs"),
            &[
                (
                    "written: &BTreeMap<CanonicalKey, FactVersion>,",
                    "written: &BTreeMap<FactKey, FactVersion>,",
                ),
                ("key: &CanonicalKey,", "key: &FactKey,"),
            ],
            valid_v2_claims,
        );
    }

    #[test]
    fn publication_rules_and_cell_boundaries_reject_glue_mutations() {
        rejects(
            include_str!(
                "../../../../../../crates/norn-kernel/src/action_commit/v2_publication.rs"
            ),
            &[(
                "claim_key(&types.try_canonical_claim(claim)?).key",
                "claim_key(claim).key",
            )],
            valid_v2_publication,
        );
        rejects(
            include_str!("../../../../../../crates/norn-kernel/src/action_commit/v2_rules.rs"),
            &[
                (
                    "model.canonical_key(&row.key) == canonical_claim",
                    "row.key.object_type == claim.object_type",
                ),
                (
                    "let canonical_claim = model.canonical_claim(claim);",
                    "let canonical_claim = claim;",
                ),
            ],
            valid_v2_rules,
        );
        rejects(
            include_str!("../../../../../../crates/norn-cell/src/host/v2_commit.rs"),
            &[
                (
                    "let canonical = model.canonical_key(key);",
                    "let canonical = key.clone();",
                ),
                (
                    "legacy_family_claim_keys(&catalog, &canonical)",
                    "vec![key.clone()]",
                ),
                ("model.canonical_key(&write.key)", "write.key.clone()"),
                (
                    "model.canonical_claim(&fence.claim)",
                    "FactKey::new(fence.claim.object_type.as_str(), fence.claim.object_id.clone())",
                ),
                (
                    "claim_fence_held(&written, &key, fence.mode, expected)",
                    "true",
                ),
            ],
            valid_cell_v2_commit,
        );
    }
}
