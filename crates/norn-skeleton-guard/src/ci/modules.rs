//! Path-independent module declarations and their resolution in a worktree.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use syn::visit::Visit;

use crate::loc_cap::{ModDecl, extract_path_attrs_raw};
use crate::ratchet::has_cfg_test;

/// Path-independent representation of a `mod` item for resolving module graphs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModNode {
    /// Module identifier.
    pub name: String,
    /// True when the `mod` item itself carries `#[cfg(test)]`.
    pub test_only: bool,
    pub(crate) nonproduction: bool,
    /// Direct `#[path = "..."]` attributes on this `mod` item.
    pub direct_paths: Vec<String>,
    /// Conditional `#[cfg_attr(..., path = "...")]` attributes on this `mod` item.
    pub conditional_paths: Vec<String>,
    /// `None` for out-of-line `mod foo;`, `Some(children)` for inline `mod foo { ... }`.
    pub children: Option<Vec<Self>>,
}

struct ModTreeCollector {
    nodes: Vec<ModNode>,
    parse_error: Option<syn::Error>,
}

impl<'ast> Visit<'ast> for ModTreeCollector {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let (direct_paths, conditional_paths) = match extract_path_attrs_raw(&node.attrs) {
            Ok(paths) => paths,
            Err(err) => {
                if self.parse_error.is_none() {
                    self.parse_error = Some(err);
                }
                return;
            }
        };
        let test_only = has_cfg_test(&node.attrs);
        let nonproduction = !crate::production_ast::production(&node.attrs);
        let name = node.ident.to_string();
        if node.content.is_none() {
            self.nodes.push(ModNode {
                name,
                test_only,
                nonproduction,
                direct_paths,
                conditional_paths,
                children: None,
            });
            return;
        }
        let mut child_collector = Self {
            nodes: Vec::new(),
            parse_error: None,
        };
        syn::visit::visit_item_mod(&mut child_collector, node);
        if let Some(err) = child_collector.parse_error {
            if self.parse_error.is_none() {
                self.parse_error = Some(err);
            }
            return;
        }
        self.nodes.push(ModNode {
            name,
            test_only,
            nonproduction,
            direct_paths,
            conditional_paths,
            children: Some(child_collector.nodes),
        });
    }
}

pub(crate) fn extract_mod_tree(file: &syn::File) -> Result<Vec<ModNode>, syn::Error> {
    extract_mod_tree_items(&file.items)
}

pub(crate) fn extract_mod_tree_items(items: &[syn::Item]) -> Result<Vec<ModNode>, syn::Error> {
    let mut collector = ModTreeCollector {
        nodes: Vec::new(),
        parse_error: None,
    };
    for item in items {
        collector.visit_item(item);
    }
    if let Some(err) = collector.parse_error {
        return Err(err);
    }
    Ok(collector.nodes)
}

fn push_unique(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.contains(&path) {
        out.push(path);
    }
}

fn resolve_nodes(
    nodes: &[ModNode],
    dir: &Path,
    file_dir: &Path,
    dir_stack: &mut Vec<Vec<PathBuf>>,
    test_depth: usize,
    out: &mut Vec<ModDecl>,
    production: bool,
) {
    for node in nodes {
        let excluded = if production {
            node.nonproduction
        } else {
            node.test_only
        };
        let test_only = excluded || test_depth > 0;
        let current = dir_stack.last();
        if let Some(children) = &node.children {
            let mut next_dirs = Vec::new();
            for explicit in node.direct_paths.iter().chain(&node.conditional_paths) {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut next_dirs, base.join(explicit));
                    }
                } else {
                    push_unique(&mut next_dirs, file_dir.join(explicit));
                }
            }
            if node.direct_paths.is_empty() {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut next_dirs, base.join(&node.name));
                    }
                } else {
                    push_unique(&mut next_dirs, dir.join(&node.name));
                }
            }
            dir_stack.push(next_dirs);
            let next_depth = if excluded {
                test_depth.saturating_add(1)
            } else {
                test_depth
            };
            let first_child = out.len();
            resolve_nodes(
                children, dir, file_dir, dir_stack, next_depth, out, production,
            );
            if production {
                for child in out.iter_mut().skip(first_child) {
                    child.modules.push(node.name.clone());
                }
            }
            dir_stack.pop();
        } else {
            let mut candidates = Vec::new();
            for explicit in node.direct_paths.iter().chain(&node.conditional_paths) {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut candidates, base.join(explicit));
                    }
                } else {
                    push_unique(&mut candidates, file_dir.join(explicit));
                }
            }
            if node.direct_paths.is_empty() {
                if let Some(dirs) = current {
                    for base in dirs {
                        push_unique(&mut candidates, base.join(format!("{}.rs", node.name)));
                        push_unique(&mut candidates, base.join(&node.name).join("mod.rs"));
                    }
                } else {
                    push_unique(&mut candidates, dir.join(format!("{}.rs", node.name)));
                    push_unique(&mut candidates, dir.join(&node.name).join("mod.rs"));
                }
            }
            out.push(ModDecl {
                modules: if production {
                    vec![node.name.clone()]
                } else {
                    Vec::new()
                },
                candidates,
                test_only,
            });
        }
    }
}

pub(crate) fn resolve_mod_tree(path: &Path, tree: &[ModNode]) -> Vec<ModDecl> {
    resolve_module_declarations(path, tree, false)
}

pub(crate) fn resolve_module_declarations(
    path: &Path,
    tree: &[ModNode],
    production: bool,
) -> Vec<ModDecl> {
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
    let mut dir_stack = Vec::new();
    let mut out = Vec::new();
    resolve_nodes(
        tree,
        &dir,
        file_dir,
        &mut dir_stack,
        0,
        &mut out,
        production,
    );
    out
}
