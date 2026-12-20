use super::super::{body, fail, is_ident, parse, same_body};
use super::{path_is, tail};
use crate::Violation;
use std::path::Path;
use syn::visit::Visit;
use syn::{Block, Expr, File, Member, Stmt};

fn catalog_paths(file: &File) -> bool {
    same_body(
        file,
        "from_indexed_types",
        "{
        Self { types: ObjectTypeIndex::Borrowed(types), ..Self::default() }
    }",
    ) && same_body(
        file,
        "project_ancestry",
        "{
        crate::counter_identity::walk_ancestry(object_type.as_str(), self.types.len(), |name| {
            self.types.get(name).map(|def| {
                (
                    project(def),
                    (
                        def.name.as_str(),
                        def.extends.as_ref().map(ObjectTypeName::as_str),
                    ),
                )
            })
        })
    }",
    ) && same_body(
        file,
        "checked_counter_path",
        "{
        self.project_ancestry(object_type, |def| {
            (
                def.name.as_str(),
                def.extends.as_ref().map(ObjectTypeName::as_str),
            )
        })
    }",
    ) && same_body(
        file,
        "counter_path",
        "{
        self.checked_counter_path(object_type).unwrap_or_default()
    }",
    ) && same_body(
        file,
        "storage_chain",
        "{
        crate::counter_identity::rooted_chain(object_type.as_str(), &self.counter_path(object_type))
    }",
    )
}

fn indexed_types(file: &File) -> bool {
    same_body(
        file,
        "get",
        "{
        match self {
            Self::Built(types) => types.get(name).copied(),
            Self::Borrowed(types) => types.get(name),
        }
    }",
    ) && same_body(
        file,
        "len",
        "{
        match self {
            Self::Built(types) => types.len(),
            Self::Borrowed(types) => types.len(),
        }
    }",
    )
}

fn call_arg<'a>(expr: &'a Expr, path: &[&str]) -> Option<&'a Expr> {
    let Expr::Call(call) = expr else { return None };
    if !path_is(&call.func, path) || call.args.len() != 1 {
        return None;
    }
    call.args.first()
}

fn field<'a>(expr: &'a Expr, kind: &str, name: &str) -> Option<&'a Expr> {
    let Expr::Struct(value) = expr else {
        return None;
    };
    if !value.path.is_ident(kind) || value.rest.is_some() {
        return None;
    }
    value
        .fields
        .iter()
        .find_map(|f| matches!(&f.member, Member::Named(id) if id == name).then_some(&f.expr))
}

fn stored_together(block: &Block) -> Option<()> {
    let model = call_arg(tail(block)?, &["Ok"])?;
    let inner = call_arg(field(model, "Self", "inner")?, &["Arc", "new"])?;
    for name in ["types", "chains"] {
        if !is_ident(field(inner, "ModelInner", name)?, name) {
            return None;
        }
    }
    Some(())
}

#[derive(Default)]
struct ModelBindings {
    types: usize,
    chains: usize,
    shadowed: bool,
}

impl<'ast> Visit<'ast> for ModelBindings {
    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        if node.ident == "types" {
            self.types = self.types.saturating_add(1);
        } else if node.ident == "chains" {
            self.chains = self.chains.saturating_add(1);
        } else if node.ident == "input" || node.ident == "type_chains" {
            self.shadowed = true;
        }
        syn::visit::visit_pat_ident(self, node);
    }

    fn visit_item(&mut self, _: &'ast syn::Item) {
        self.shadowed = true;
    }

    fn visit_expr_return(&mut self, _: &'ast syn::ExprReturn) {
        self.shadowed = true;
    }
}

fn constructed_from_definitions(block: &Block) -> bool {
    let mut bindings = ModelBindings::default();
    bindings.visit_block(block);
    let at = |source: &str| {
        let expected = syn::parse_str::<Stmt>(source).ok()?;
        block.stmts.iter().position(|stmt| *stmt == expected)
    };
    let types = at(
        "let types: BTreeMap<String, ObjectTypeDef> = input.object_types.iter()
        .map(|d| (d.name.as_str().to_owned(), d.clone())).collect();",
    );
    let chains = at("let chains = type_chains(&types)?;");
    !bindings.shadowed
        && bindings.types == 1
        && bindings.chains == 1
        && matches!((types, chains), (Some(t), Some(c)) if t < c)
        && stored_together(block).is_some()
}

fn model_paths(file: &File) -> bool {
    body(file, "build").is_some_and(constructed_from_definitions)
        && same_body(
            file,
            "type_chains",
            "{
        let catalog = norn_kernel::TypeCatalog::from_indexed_types(types);
        types.iter().map(|(name, def)| {
            let chain = catalog.storage_chain(&def.name)
                .ok_or_else(|| CellError::UnknownObjectType(name.clone()))?;
            Ok((name.clone(), chain))
        }).collect()
    }",
        )
        && same_body(
            file,
            "chain",
            "{
        self.inner.chains.get(object_type).map(Vec::as_slice)
            .ok_or_else(|| CellError::UnknownObjectType(object_type.to_owned()))
    }",
        )
}

pub(super) fn check(
    root: &Path,
    model: &File,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    if !catalog_paths(&parse(root, "crates/norn-kernel/src/decision_commit.rs")?)
        || !indexed_types(&parse(
            root,
            "crates/norn-kernel/src/decision_commit/object_index.rs",
        )?)
        || !model_paths(model)
    {
        fail(
            findings,
            "storage counter paths",
            "Model and CommitModel must derive counter paths from the same indexed type definitions, following each declared parent and retaining the validated root-first chain",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::parsed;
    use super::{catalog_paths, indexed_types, model_paths};

    fn rejects(source: &str, check: fn(&syn::File) -> bool, changes: &[(&str, &str)]) {
        assert!(check(&parsed(source)));
        for &(from, to) in changes {
            let edited = source.replacen(from, to, 1);
            assert!(edited != source && !check(&parsed(&edited)), "{from}");
        }
    }

    #[test]
    fn catalog_follows_the_requested_type_to_its_terminal_definition() {
        let catalog =
            include_str!("../../../../../../../crates/norn-kernel/src/decision_commit.rs");
        rejects(
            catalog,
            catalog_paths,
            &[
                (
                    "ObjectTypeIndex::Borrowed(types)",
                    "ObjectTypeIndex::default()",
                ),
                (
                    "self.types.get(name)",
                    "self.types.get(object_type.as_str())",
                ),
                ("self.types.len()", "1"),
                ("def.name.as_str(),", "object_type.as_str(),"),
                ("def.extends.as_ref().map(ObjectTypeName::as_str)", "None"),
                (
                    "self.checked_counter_path(object_type).unwrap_or_default()",
                    "self.checked_counter_path(object_type).unwrap_or_else(Vec::new)",
                ),
                ("&self.counter_path(object_type)", "&[]"),
            ],
        );
        let index = include_str!(
            "../../../../../../../crates/norn-kernel/src/decision_commit/object_index.rs"
        );
        rejects(
            index,
            indexed_types,
            &[
                (
                    "Borrowed(types) => types.get(name)",
                    "Borrowed(types) => types.values().next()",
                ),
                ("Borrowed(types) => types.len()", "Borrowed(types) => 1"),
            ],
        );
    }

    #[test]
    fn installed_chains_and_types_come_from_the_same_model() {
        let source = include_str!("../../../../../../../crates/norn-cell/src/model.rs");
        rejects(
            source,
            model_paths,
            &[
                ("type_chains(&types)?", "type_chains(&other)?"),
                (
                    "(d.name.as_str().to_owned(), d.clone())",
                    "(other.clone(), d.clone())",
                ),
                (
                    "let chains = type_chains(&types)?;",
                    "let chains = type_chains(&types)?; let types = other;",
                ),
                ("storage_chain(&def.name)", "storage_chain(&other)"),
                (
                    "Ok((name.clone(), chain))",
                    "Ok((name.clone(), Vec::new()))",
                ),
                ("                chains,", "                chains: other,"),
                ("                types,", "                types: other,"),
                (
                    "self.inner\n            .chains\n            .get(object_type)",
                    "self.inner.chains.get(other)",
                ),
            ],
        );
        let extra = source.replace(
            "let chains = type_chains(&types)?;",
            "let chains = type_chains(&types)?; let _ = chains.len();",
        );
        assert_ne!(extra, source);
        assert!(model_paths(&parsed(&extra)));
    }
}
