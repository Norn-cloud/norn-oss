use std::collections::{BTreeMap, BTreeSet};

use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Item, ItemImpl, Meta, Token, UseTree, Visibility};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Boundary {
    api: syn::File,
    dependencies: Vec<(String, BTreeSet<String>)>,
}

fn path_name(path: &syn::Path) -> String {
    let mut name = path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    if path.leading_colon.is_some() {
        name.insert_str(0, "::");
    }
    name
}

fn relevant_path(path: &syn::Path) -> bool {
    path.segments.first().is_some_and(|segment| {
        let first = segment.ident.to_string();
        matches!(first.as_str(), "crate" | "self" | "super") || first.starts_with("norn_")
    })
}

fn relevant_name(path: &str) -> bool {
    path == "crate"
        || path.starts_with("crate::")
        || path == "self"
        || path.starts_with("self::")
        || path == "super"
        || path.starts_with("super::")
        || path.starts_with("norn_")
}

fn imports(tree: &UseTree, prefix: &str, output: &mut BTreeMap<String, String>) {
    match tree {
        UseTree::Path(path) => {
            let joined = if prefix.is_empty() {
                path.ident.to_string()
            } else {
                format!("{prefix}::{}", path.ident)
            };
            imports(&path.tree, &joined, output);
        }
        UseTree::Name(name) => {
            let segment = name.ident.to_string();
            let alias = if segment == "self" {
                prefix.rsplit("::").next().unwrap_or(prefix).to_owned()
            } else {
                segment.clone()
            };
            let target = if segment == "self" {
                prefix.to_owned()
            } else if prefix.is_empty() {
                segment
            } else {
                format!("{prefix}::{segment}")
            };
            if relevant_name(&target) {
                output.insert(alias, target);
            }
        }
        UseTree::Rename(rename) => {
            let segment = rename.ident.to_string();
            let target = if segment == "self" {
                prefix.to_owned()
            } else if prefix.is_empty() {
                segment
            } else {
                format!("{prefix}::{segment}")
            };
            if relevant_name(&target) {
                output.insert(rename.rename.to_string(), target);
            }
        }
        UseTree::Group(group) => {
            for item in &group.items {
                imports(item, prefix, output);
            }
        }
        UseTree::Glob(_) => {
            if relevant_name(prefix) {
                output.insert(format!("*{prefix}"), format!("{prefix}::*"));
            }
        }
    }
}

struct Imports(BTreeMap<String, String>);

impl<'ast> Visit<'ast> for Imports {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if !crate::production_ast::has_cfg_test(&item.attrs)
            && (relevant_path_prefix(&item.tree, "crate")
                || relevant_path_prefix(&item.tree, "self")
                || relevant_path_prefix(&item.tree, "super")
                || relevant_path_prefix(&item.tree, "norn_"))
        {
            imports(&item.tree, "", &mut self.0);
        }
    }

    fn visit_block(&mut self, _: &'ast syn::Block) {}

    fn visit_item_fn(&mut self, _: &'ast syn::ItemFn) {}

    fn visit_impl_item_fn(&mut self, _: &'ast syn::ImplItemFn) {}

    fn visit_trait_item_fn(&mut self, _: &'ast syn::TraitItemFn) {}
}

fn relevant_path_prefix(tree: &UseTree, prefix: &str) -> bool {
    match tree {
        UseTree::Path(path) => {
            path.ident == prefix || prefix == "norn_" && path.ident.to_string().starts_with(prefix)
        }
        UseTree::Name(name) => {
            name.ident == prefix || prefix == "norn_" && name.ident.to_string().starts_with(prefix)
        }
        UseTree::Rename(rename) => {
            rename.ident == prefix
                || prefix == "norn_" && rename.ident.to_string().starts_with(prefix)
        }
        UseTree::Group(group) => group
            .items
            .iter()
            .any(|item| relevant_path_prefix(item, prefix)),
        UseTree::Glob(_) => false,
    }
}

struct BodyDependencies {
    aliases: BTreeMap<String, String>,
    paths: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for BodyDependencies {
    fn visit_block(&mut self, block: &'ast syn::Block) {
        let mut imports = Imports(BTreeMap::new());
        for statement in &block.stmts {
            imports.visit_stmt(statement);
        }
        let paths = imports
            .0
            .iter()
            .filter(|(alias, _)| alias.starts_with('*') || *alias == "_")
            .map(|(_, path)| path.clone());
        self.paths.extend(paths);
        let previous = imports
            .0
            .into_iter()
            .map(|(alias, target)| {
                let old = self.aliases.insert(alias.clone(), target);
                (alias, old)
            })
            .collect::<Vec<_>>();
        visit::visit_block(self, block);
        for (alias, old) in previous {
            if let Some(target) = old {
                self.aliases.insert(alias, target);
            } else {
                self.aliases.remove(&alias);
            }
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if relevant_path(path) {
            self.paths.insert(path_name(path));
        } else if let Some(first) = path.segments.first() {
            let alias = first.ident.to_string();
            if let Some(target) = self.aliases.get(&alias) {
                let suffix = path
                    .segments
                    .iter()
                    .skip(1)
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>()
                    .join("::");
                self.paths.insert(if suffix.is_empty() {
                    target.clone()
                } else {
                    format!("{target}::{suffix}")
                });
            }
        }
        visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, _: &'ast syn::ItemUse) {}

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.paths
            .insert(format!("{}!({})", path_name(&mac.path), mac.tokens));
    }
}

#[derive(Default)]
struct FunctionDependencies {
    aliases: BTreeMap<String, String>,
    endpoints: Vec<(String, BTreeSet<String>)>,
}

impl FunctionDependencies {
    fn scope(&mut self, items: &[Item]) {
        let mut names = Imports(BTreeMap::new());
        for item in items {
            if let Item::Use(import) = item {
                names.visit_item_use(import);
            } else if let Item::Type(alias) = item {
                names
                    .0
                    .insert(alias.ident.to_string(), alias.ident.to_string());
            } else if let Item::ExternCrate(ext) = item {
                let name = ext.rename.as_ref().map_or(&ext.ident, |(_, alias)| alias);
                names.0.insert(name.to_string(), ext.ident.to_string());
            }
        }
        let previous = std::mem::replace(&mut self.aliases, names.0);
        for item in items {
            self.visit_item(item);
        }
        self.aliases = previous;
    }

    fn record(&mut self, signature: &syn::Signature, block: &syn::Block) {
        let mut body = BodyDependencies {
            aliases: self.aliases.clone(),
            paths: BTreeSet::new(),
        };
        body.visit_signature(signature);
        body.visit_block(block);
        if !body.paths.is_empty() {
            self.endpoints
                .push((signature.ident.to_string(), body.paths));
        }
    }
}

impl<'ast> Visit<'ast> for FunctionDependencies {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.record(&item.sig, &item.block);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.record(&item.sig, &item.block);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        if let Some(body) = &item.default {
            self.record(&item.sig, body);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if let Some((_, items)) = &item.content {
            self.scope(items);
        }
    }
}

fn externally_visible(visibility: &Visibility) -> bool {
    !matches!(visibility, Visibility::Inherited)
}

fn external_marker(meta: &Meta) -> bool {
    if ["no_mangle", "export_name"]
        .iter()
        .any(|name| meta.path().is_ident(name))
    {
        return true;
    }
    let Meta::List(list) = meta else {
        return false;
    };
    if !list.path.is_ident("cfg_attr") && !list.path.is_ident("unsafe") {
        return false;
    }
    let Ok(metas) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else {
        return true;
    };
    if list.path.is_ident("cfg_attr") {
        metas.iter().skip(1).any(external_marker)
    } else {
        metas.iter().any(external_marker)
    }
}

fn externally_linked(attrs: &[syn::Attribute]) -> bool {
    attrs
        .iter()
        .any(|attribute| external_marker(&attribute.meta))
}

fn implementation(item: &mut ItemImpl) {
    let trait_impl = item.trait_.is_some();
    item.items.retain(|member| {
        let syn::ImplItem::Fn(method) = member else {
            return true;
        };
        !crate::production_ast::has_cfg_test(&method.attrs)
            && (trait_impl
                || method.sig.constness.is_some()
                || externally_visible(&method.vis)
                || externally_linked(&method.attrs))
    });
}

fn normalize(items: &mut Vec<Item>) -> Result<(), String> {
    let mut retained = Vec::with_capacity(items.len());
    for mut item in std::mem::take(items) {
        if let Item::Mod(module) = &mut item {
            if let Some((_, nested)) = &mut module.content {
                normalize(nested)?;
            }
        } else if let Item::Fn(function) = &item {
            if function.sig.constness.is_none()
                && !externally_visible(&function.vis)
                && !externally_linked(&function.attrs)
            {
                continue;
            }
        } else if let Item::Impl(value) = &mut item {
            implementation(value);
            if value.trait_.is_none() && value.items.is_empty() {
                continue;
            }
        } else if let Item::Verbatim(tokens) = &item {
            return Err(format!("unsupported Rust syntax item: {tokens}"));
        }
        retained.push(item);
    }
    *items = retained;
    Ok(())
}

pub(super) fn boundary(source: &str) -> Result<Boundary, String> {
    let mut file = crate::assurance::production::production_source(source)
        .map_err(|error| error.to_string())?;
    let mut dependencies = FunctionDependencies::default();
    dependencies.scope(&file.items);
    normalize(&mut file.items)?;
    Ok(Boundary {
        api: file,
        dependencies: dependencies.endpoints,
    })
}

#[cfg(test)]
mod tests {
    use super::boundary;

    #[test]
    fn private_edits_are_local_but_exported_implementations_need_review() -> Result<(), String> {
        let first = boundary("fn helper() { 1 } pub fn next() { helper(); }")?;
        let body = boundary("fn helper() { 1 + 2 }\n// moved\npub fn next() { helper(); }")?;
        assert_eq!(first, body);
        for prefix in ["pub", "pub(crate)", "pub(super)"] {
            let old = boundary(&format!("{prefix} fn can_read() -> bool {{ false }}"))?;
            let edit = boundary(&format!("{prefix} fn can_read() -> bool {{ true }}"))?;
            let reformatted = boundary(&format!("{prefix} fn can_read() -> bool {{\n false\n}}"))?;
            assert_ne!(old, edit);
            assert_eq!(old, reformatted);
        }
        Ok(())
    }

    #[test]
    fn keeps_private_inputs_to_exported_contracts() -> Result<(), String> {
        for source in [
            "const VALUE: u8 = NUM; pub fn read() -> u8 { VALUE }",
            "static VALUE: u8 = NUM; pub fn read() -> u8 { VALUE }",
            "const fn value() -> u8 { NUM } pub const VALUE: u8 = value();",
            "type Value = [u8; NUM]; pub fn read(x: Value) {}",
            "struct Row([u8; NUM]); pub struct Response(Row);",
            "trait Value { fn value(&self) -> u8 { NUM } } pub struct R; impl Value for R {}",
        ] {
            assert_ne!(
                boundary(&source.replace("NUM", "1"))?,
                boundary(&source.replace("NUM", "2"))?
            );
        }
        Ok(())
    }

    #[test]
    fn keeps_module_imports_scoped_to_the_function_that_uses_them() -> Result<(), String> {
        let module = "use crate::storage::read as a; use crate::policy::read as b; fn one() { CALL(); } fn two() { a(); b(); }";
        for source in [module.to_string(), format!("mod inner {{ {module} }}")] {
            let first = boundary(&source.replace("CALL", "a"))?;
            assert_ne!(first, boundary(&source.replace("CALL", "b"))?);
            assert_eq!(
                first,
                boundary(&source.replace("CALL", "let _ = 1 + 1; a"))?
            );
        }
        Ok(())
    }

    #[test]
    fn tracks_signatures_restricted_visibility_imports_and_attributes() -> Result<(), String> {
        let first = boundary(
            "pub(crate) fn run() {} use crate::first::Value; #[cfg(target_os = \"linux\")] pub struct Row { pub value: u8 }",
        )?;
        let visibility = boundary(
            "pub(super) fn run() {} use crate::first::Value; #[cfg(target_os = \"linux\")] pub struct Row { pub value: u8 }",
        )?;
        let dependency = boundary(
            "pub(crate) fn run() {} use crate::second::Value; #[cfg(target_os = \"linux\")] pub struct Row { pub value: u8 }",
        )?;
        let field = boundary(
            "pub(crate) fn run() {} use crate::first::Value; #[cfg(target_os = \"linux\")] pub struct Row { pub value: u16 }",
        )?;
        assert_ne!(first, visibility);
        assert_ne!(first, dependency);
        assert_ne!(first, field);
        Ok(())
    }

    #[test]
    fn tracks_trait_methods_and_cfg_but_ignores_private_function_body() -> Result<(), String> {
        let first = boundary("fn helper() { 1 } pub trait Read { fn read(&self, n: u8) { } }")?;
        let body =
            boundary("fn helper() { 1 + 2 + 3 } pub trait Read { fn read(&self, n: u8) { } }")?;
        let method = boundary("fn helper() { 1 } pub trait Read { fn read(&self, n: u16) { } }")?;
        let cfg = boundary(
            "fn helper() { 1 } #[cfg(unix)] pub trait Read { fn read(&self, n: u8) { } }",
        )?;
        assert_eq!(first, body);
        assert_ne!(first, method);
        assert_ne!(first, cfg);
        let default = boundary("pub trait Read { fn read(&self, n: u8) { panic!() } }")?;
        assert_ne!(first, default);
        assert_ne!(
            boundary("impl Read for Row { fn allowed(&self) -> bool { false } }")?,
            boundary("impl Read for Row { fn allowed(&self) -> bool { true } }")?
        );
        Ok(())
    }

    #[test]
    fn keeps_private_symbols_with_external_names_and_public_impl_methods() -> Result<(), String> {
        let first = boundary(
            "#[unsafe(no_mangle)] fn exported(value: u8) { let _ = value; } struct Row; impl Row { pub fn read(&self, n: u8) { let _ = n; } fn private(&self) {} }",
        )?;
        let body = boundary(
            "#[unsafe(no_mangle)] fn exported(value: u8) { let _ = value + 1; } struct Row; impl Row { pub fn read(&self, n: u8) { let _ = n + 1; } fn private(&self) { panic!() } }",
        )?;
        let signature = boundary(
            "#[unsafe(no_mangle)] fn exported(value: u16) { let _ = value; } struct Row; impl Row { pub fn read(&self, n: u8) { let _ = n; } fn private(&self) {} }",
        )?;
        assert_ne!(first, body);
        assert_ne!(first, signature);
        let nested = boundary(
            "#[cfg_attr(all(), unsafe(no_mangle))] fn exported(value: u8) { let _ = value; }",
        )?;
        let nested_body = boundary(
            "#[cfg_attr(all(), unsafe(no_mangle))] fn exported(value: u8) { let _ = value + 1; }",
        )?;
        let nested_signature = boundary(
            "#[cfg_attr(all(), unsafe(no_mangle))] fn exported(value: u16) { let _ = value; }",
        )?;
        assert_ne!(nested, nested_body);
        assert_ne!(nested, nested_signature);
        Ok(())
    }

    #[test]
    fn tracks_cross_domain_paths_in_public_and_private_function_bodies() -> Result<(), String> {
        let first =
            boundary("fn helper() { crate::storage::load(); } pub fn read() { helper(); }")?;
        let changed =
            boundary("fn helper() { crate::authority::authorize(); } pub fn read() { helper(); }")?;
        let local = boundary(
            "fn helper() { crate::storage::load(); let n = 1 + 2; } pub fn read() { helper(); }",
        )?;
        assert_ne!(first, changed);
        assert_eq!(first, local);
        Ok(())
    }

    #[test]
    fn private_relative_paths_and_nested_test_items_have_distinct_impact() -> Result<(), String> {
        for helper in ["self::DOMAIN::read();", "use self::DOMAIN as d; d::read();"] {
            let source = format!("fn helper() {{ {helper} }}");
            assert_ne!(
                boundary(&source.replace("DOMAIN", "storage"))?,
                boundary(&source.replace("DOMAIN", "authority"))?
            );
        }
        for item in [
            "fn shadow() { crate::DOMAIN::read(); }",
            "mod m { fn test() { crate::DOMAIN::read(); } }",
            "crate::DOMAIN::read();",
        ] {
            let source = format!("fn helper() {{ #[cfg(test)] {item} }}");
            assert_eq!(
                boundary(&source.replace("DOMAIN", "storage"))?,
                boundary(&source.replace("DOMAIN", "authority"))?
            );
        }
        Ok(())
    }

    #[test]
    fn tracks_used_local_aliases_and_norn_paths_but_ignores_test_modules() -> Result<(), String> {
        let first = boundary(
            "pub fn read() { fn helper() { use crate::storage::Record as R; R::load(); } helper(); } #[cfg(test)] mod tests { fn helper() { crate::wrong::call(); } }",
        )?;
        let changed = boundary(
            "pub fn read() { fn helper() { use crate::authority::Record as R; R::load(); } helper(); } #[cfg(test)] mod tests { fn helper() { crate::wrong::call(); } }",
        )?;
        let norn = boundary("pub fn read() { norn_core::execute(); }")?;
        let norn_changed = boundary("pub fn read() { norn_kernel::execute(); }")?;
        let ignored_tests = boundary(
            "pub fn read() {} #[cfg(test)] mod tests { fn helper() { crate::wrong::call(); } }",
        )?;
        let plain = boundary("pub fn read() {} #[cfg(test)] mod tests { fn helper() {} }")?;
        assert_ne!(first, changed);
        assert_ne!(norn, norn_changed);
        assert_eq!(ignored_tests, plain);
        Ok(())
    }

    #[test]
    fn scopes_aliases_to_their_blocks_and_ignores_test_only_imports() -> Result<(), String> {
        let first = boundary(
            "fn read(flag: bool) { if flag { use crate::storage::Thing as T; T::load(); } else { use crate::authority::Thing as T; T::load(); } }",
        )?;
        let changed = boundary(
            "fn read(flag: bool) { if flag { use crate::storage::Other as T; T::load(); } else { use crate::authority::Thing as T; T::load(); } }",
        )?;
        let test_storage = boundary(
            "fn read() { #[cfg(test)] use crate::test_only::Thing as T; #[cfg(test)] T::call(); 1 + 2; }",
        )?;
        let test_authority = boundary(
            "fn read() { #[cfg(test)] use crate::test_other::Thing as T; #[cfg(test)] T::call(); 1 + 2; }",
        )?;
        assert_ne!(first, changed);
        assert_eq!(test_storage, test_authority);
        Ok(())
    }
}
