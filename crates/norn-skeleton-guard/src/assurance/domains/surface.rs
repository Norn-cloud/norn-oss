use std::collections::{BTreeMap, BTreeSet};

use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Item, ItemImpl, Meta, Token, UseTree, Visibility};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Boundary {
    api: syn::File,
    dependencies: BTreeSet<String>,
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
            .filter(|(alias, _)| alias.starts_with('*'))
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

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.paths.extend(body_dependencies_with_aliases(
            &item.block,
            self.aliases.clone(),
        ));
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.paths.extend(body_dependencies_with_aliases(
            &item.block,
            self.aliases.clone(),
        ));
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        if let Some(block) = &item.default {
            self.paths
                .extend(body_dependencies_with_aliases(block, self.aliases.clone()));
        }
    }
}

fn body_dependencies(block: &syn::Block) -> BTreeSet<String> {
    body_dependencies_with_aliases(block, BTreeMap::new())
}

fn body_dependencies_with_aliases(
    block: &syn::Block,
    aliases: BTreeMap<String, String>,
) -> BTreeSet<String> {
    let mut dependencies = BodyDependencies {
        aliases,
        paths: BTreeSet::new(),
    };
    dependencies.visit_block(block);
    dependencies.paths
}

#[derive(Default)]
struct FunctionDependencies(BTreeSet<String>);

impl<'ast> Visit<'ast> for FunctionDependencies {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if !crate::production_ast::has_cfg_test(&item.attrs) {
            self.0.extend(body_dependencies(&item.block));
            visit::visit_item_fn(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !crate::production_ast::has_cfg_test(&item.attrs) {
            self.0.extend(body_dependencies(&item.block));
            visit::visit_impl_item_fn(self, item);
        }
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        if !crate::production_ast::has_cfg_test(&item.attrs) {
            if let Some(block) = &item.default {
                self.0.extend(body_dependencies(block));
            }
            visit::visit_trait_item_fn(self, item);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !crate::production_ast::has_cfg_test(&item.attrs) {
            visit::visit_item_mod(self, item);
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
            && (trait_impl || externally_visible(&method.vis) || externally_linked(&method.attrs))
    });
}

fn normalize(items: &mut Vec<Item>) -> Result<(), String> {
    let mut retained = Vec::with_capacity(items.len());
    for mut item in std::mem::take(items) {
        let attrs = match &item {
            Item::Const(value) => &value.attrs,
            Item::Enum(value) => &value.attrs,
            Item::ExternCrate(value) => &value.attrs,
            Item::Fn(value) => &value.attrs,
            Item::ForeignMod(value) => &value.attrs,
            Item::Impl(value) => &value.attrs,
            Item::Macro(value) => &value.attrs,
            Item::Mod(value) => &value.attrs,
            Item::Static(value) => &value.attrs,
            Item::Struct(value) => &value.attrs,
            Item::Trait(value) => &value.attrs,
            Item::TraitAlias(value) => &value.attrs,
            Item::Type(value) => &value.attrs,
            Item::Union(value) => &value.attrs,
            Item::Use(value) => &value.attrs,
            Item::Verbatim(tokens) => {
                return Err(format!("unsupported Rust syntax item: {tokens}"));
            }
            _ => return Err("unsupported Rust syntax item".to_owned()),
        };
        if crate::production_ast::has_cfg_test(attrs) {
            continue;
        }
        match &mut item {
            Item::Use(_) | Item::Macro(_) | Item::ForeignMod(_) => retained.push(item),
            Item::Mod(module) => {
                if let Some((_, nested)) = &mut module.content {
                    normalize(nested)?;
                }
                retained.push(item);
            }
            Item::Fn(function)
                if externally_visible(&function.vis) || externally_linked(&function.attrs) =>
            {
                retained.push(item);
            }
            Item::Impl(value) => {
                implementation(value);
                if value.trait_.is_some() || !value.items.is_empty() {
                    retained.push(item);
                }
            }
            Item::Trait(value) if externally_visible(&value.vis) => retained.push(item),
            Item::Const(value) if externally_visible(&value.vis) => retained.push(item),
            Item::Enum(value) if externally_visible(&value.vis) => retained.push(item),
            Item::ExternCrate(value) if externally_visible(&value.vis) => retained.push(item),
            Item::Static(value)
                if externally_visible(&value.vis) || externally_linked(&value.attrs) =>
            {
                retained.push(item);
            }
            Item::Struct(value) if externally_visible(&value.vis) => retained.push(item),
            Item::TraitAlias(value) if externally_visible(&value.vis) => retained.push(item),
            Item::Type(value) if externally_visible(&value.vis) => retained.push(item),
            Item::Union(value) if externally_visible(&value.vis) => retained.push(item),
            Item::Const(_)
            | Item::Enum(_)
            | Item::ExternCrate(_)
            | Item::Fn(_)
            | Item::Static(_)
            | Item::Struct(_)
            | Item::Trait(_)
            | Item::TraitAlias(_)
            | Item::Type(_)
            | Item::Union(_)
            | Item::Verbatim(_) => {}
            _ => return Err("unsupported Rust syntax item".to_owned()),
        }
    }
    *items = retained;
    Ok(())
}

pub(super) fn boundary(source: &str) -> Result<Boundary, String> {
    let mut file = crate::assurance::production::production_source(source)
        .map_err(|error| error.to_string())?;
    let mut dependencies = FunctionDependencies::default();
    dependencies.visit_file(&file);
    normalize(&mut file.items)?;
    Ok(Boundary {
        api: file,
        dependencies: dependencies.0,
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
