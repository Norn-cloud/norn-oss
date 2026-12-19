use syn::punctuated::Punctuated;
use syn::{Item, ItemImpl, Meta, Token, TraitItem, Visibility, token};

fn externally_visible(visibility: &Visibility) -> bool {
    !matches!(visibility, Visibility::Inherited)
}

fn externally_linked(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attribute| {
        ["no_mangle", "export_name"]
            .iter()
            .any(|name| attribute.path().is_ident(name))
            || (attribute.path().is_ident("unsafe")
                && attribute
                    .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                    .is_ok_and(|metas| {
                        metas.iter().any(|meta| {
                            ["no_mangle", "export_name"]
                                .iter()
                                .any(|name| meta.path().is_ident(name))
                        })
                    }))
    })
}

fn empty_block() -> syn::Block {
    syn::Block {
        brace_token: token::Brace::default(),
        stmts: Vec::new(),
    }
}

fn implementation(item: &mut ItemImpl) {
    let trait_impl = item.trait_.is_some();
    item.items.retain_mut(|member| {
        if let syn::ImplItem::Fn(method) = member {
            if trait_impl || externally_visible(&method.vis) {
                method.block = empty_block();
                true
            } else {
                false
            }
        } else {
            true
        }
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
            Item::Fn(function) if externally_visible(&function.vis) => {
                *function.block = empty_block();
                retained.push(item);
            }
            Item::Fn(function) if externally_linked(&function.attrs) => {
                *function.block = empty_block();
                retained.push(item);
            }
            Item::Impl(value) => {
                implementation(value);
                if value.trait_.is_some() || !value.items.is_empty() {
                    retained.push(item);
                }
            }
            Item::Trait(value) if externally_visible(&value.vis) => {
                for member in &mut value.items {
                    if let TraitItem::Fn(method) = member
                        && method.default.is_some()
                    {
                        method.default = Some(empty_block());
                    }
                }
                retained.push(item);
            }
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

pub(super) fn boundary(source: &str) -> Result<syn::File, String> {
    let mut file = syn::parse_file(source).map_err(|error| error.to_string())?;
    normalize(&mut file.items)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::boundary;

    #[test]
    fn ignores_body_length_comments_and_whitespace() -> Result<(), String> {
        let first = boundary("pub fn run(value: u8) -> u8 { value } pub fn next() {}")?;
        let body = boundary(
            "pub fn run(value: u8) -> u8 { value + 1; value + 2 }\n// moved\npub fn next() { assert!(true); }",
        )?;
        assert_eq!(first, body);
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
        let body = boundary(
            "fn helper() { 1 + 2 + 3 } pub trait Read { fn read(&self, n: u8) { panic!() } }",
        )?;
        let method = boundary("fn helper() { 1 } pub trait Read { fn read(&self, n: u16) { } }")?;
        let cfg = boundary(
            "fn helper() { 1 } #[cfg(unix)] pub trait Read { fn read(&self, n: u8) { } }",
        )?;
        assert_eq!(first, body);
        assert_ne!(first, method);
        assert_ne!(first, cfg);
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
        assert_eq!(first, body);
        assert_ne!(first, signature);
        Ok(())
    }
}
