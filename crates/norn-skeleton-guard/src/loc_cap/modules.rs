//! Resolves out-of-line Rust module declarations to candidate paths.

use std::path::{Path, PathBuf};

use syn::visit::Visit;

use crate::ratchet::{has_cfg_test, parse_cfg_attr_metas};

/// A `mod name;` declaration: its resolved file candidates and whether it is
/// excluded by the configured source scope on it or an enclosing inline module.
pub(crate) struct ModDecl {
    pub(crate) candidates: Vec<PathBuf>,
    pub(crate) test_only: bool,
    pub(crate) modules: Vec<String>,
}

#[derive(Default)]
struct PathAttrs {
    direct: Vec<String>,
    conditional: Vec<String>,
}

fn is_ident_unraw(path: &syn::Path, name: &str) -> bool {
    path.get_ident()
        .is_some_and(|ident| ident.to_string().trim_start_matches("r#") == name)
}

fn collect_path_meta(
    meta: &syn::Meta,
    in_cfg_attr: bool,
    out: &mut PathAttrs,
) -> Result<(), syn::Error> {
    match meta {
        syn::Meta::NameValue(pair) if is_ident_unraw(&pair.path, "path") => {
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(path),
                ..
            }) = &pair.value
            {
                if in_cfg_attr {
                    out.conditional.push(path.value());
                } else {
                    out.direct.push(path.value());
                }
            }
        }
        syn::Meta::List(list) if is_ident_unraw(&list.path, "cfg_attr") => {
            for nested in parse_cfg_attr_metas(list)? {
                collect_path_meta(&nested, true, out)?;
            }
        }
        syn::Meta::Path(_) | syn::Meta::List(_) | syn::Meta::NameValue(_) => {}
    }
    Ok(())
}

fn extract_path_attrs(attrs: &[syn::Attribute]) -> Result<PathAttrs, syn::Error> {
    let mut out = PathAttrs::default();
    for attr in attrs {
        collect_path_meta(&attr.meta, false, &mut out)?;
    }
    Ok(out)
}

pub(crate) fn extract_path_attrs_raw(
    attrs: &[syn::Attribute],
) -> Result<(Vec<String>, Vec<String>), syn::Error> {
    let parsed = extract_path_attrs(attrs)?;
    Ok((parsed.direct, parsed.conditional))
}

fn push_unique(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.contains(&path) {
        out.push(path);
    }
}

/// Collects the out-of-line module declarations of one file, honoring `#[path]`
/// (including through `#[cfg_attr(..., path = "...")]`) on both out-of-line and
/// inline `mod` items.
struct ModDecls<'a> {
    dir: PathBuf,
    file_dir: &'a Path,
    dir_stack: Vec<Vec<PathBuf>>,
    test_depth: usize,
    excluded: fn(&[syn::Attribute]) -> bool,
    modules: Vec<String>,
    found: Vec<ModDecl>,
    parse_error: Option<syn::Error>,
}

impl ModDecls<'_> {
    fn resolve_out_of_line(&self, name: &str, paths: &PathAttrs) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        let current = self.dir_stack.last();
        for explicit in paths.direct.iter().chain(&paths.conditional) {
            if let Some(dirs) = current {
                for base in dirs {
                    push_unique(&mut candidates, base.join(explicit));
                }
            } else {
                push_unique(&mut candidates, self.file_dir.join(explicit));
            }
        }
        if paths.direct.is_empty() {
            if let Some(dirs) = current {
                for base in dirs {
                    push_unique(&mut candidates, base.join(format!("{name}.rs")));
                    push_unique(&mut candidates, base.join(name).join("mod.rs"));
                }
            } else {
                push_unique(&mut candidates, self.dir.join(format!("{name}.rs")));
                push_unique(&mut candidates, self.dir.join(name).join("mod.rs"));
            }
        }
        candidates
    }

    fn resolve_inline_dirs(&self, name: &str, paths: &PathAttrs) -> Vec<PathBuf> {
        let mut next_dirs = Vec::new();
        let current = self.dir_stack.last();
        for explicit in paths.direct.iter().chain(&paths.conditional) {
            if let Some(dirs) = current {
                for base in dirs {
                    push_unique(&mut next_dirs, base.join(explicit));
                }
            } else {
                push_unique(&mut next_dirs, self.file_dir.join(explicit));
            }
        }
        if paths.direct.is_empty() {
            if let Some(dirs) = current {
                for base in dirs {
                    push_unique(&mut next_dirs, base.join(name));
                }
            } else {
                push_unique(&mut next_dirs, self.dir.join(name));
            }
        }
        next_dirs
    }
}

impl<'ast> Visit<'ast> for ModDecls<'_> {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let test = (self.excluded)(&node.attrs);
        let test_only = test || self.test_depth > 0;
        let name = node.ident.to_string();
        let paths = match extract_path_attrs(&node.attrs) {
            Ok(paths) => paths,
            Err(err) => {
                if self.parse_error.is_none() {
                    self.parse_error = Some(err);
                }
                return;
            }
        };
        if node.content.is_none() {
            let candidates = self.resolve_out_of_line(&name, &paths);
            self.found.push(ModDecl {
                candidates,
                test_only,
                modules: self.modules.iter().cloned().chain([name]).collect(),
            });
            return;
        }
        let next_dirs = self.resolve_inline_dirs(&name, &paths);
        self.dir_stack.push(next_dirs);
        self.modules.push(name);
        if test {
            self.test_depth = self.test_depth.saturating_add(1);
        }
        syn::visit::visit_item_mod(self, node);
        if test {
            self.test_depth = self.test_depth.saturating_sub(1);
        }
        self.dir_stack.pop();
        self.modules.pop();
    }
}

pub(crate) fn module_decls(path: &Path, items: &[syn::Item]) -> Result<Vec<ModDecl>, syn::Error> {
    module_decls_with(path, items, has_cfg_test)
}

pub(crate) fn module_decls_with(
    path: &Path,
    items: &[syn::Item],
    excluded: fn(&[syn::Attribute]) -> bool,
) -> Result<Vec<ModDecl>, syn::Error> {
    let file_dir = path.parent().unwrap_or_else(|| Path::new(""));
    let mod_rs = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| matches!(name, "lib.rs" | "main.rs" | "mod.rs" | "build.rs"));
    let dir = if mod_rs {
        file_dir.to_path_buf()
    } else {
        file_dir.join(path.file_stem().unwrap_or_default())
    };
    let mut decls = ModDecls {
        dir,
        file_dir,
        dir_stack: Vec::new(),
        test_depth: 0,
        excluded,
        modules: Vec::new(),
        found: Vec::new(),
        parse_error: None,
    };
    for item in items {
        decls.visit_item(item);
    }
    if let Some(err) = decls.parse_error {
        return Err(err);
    }
    Ok(decls.found)
}
