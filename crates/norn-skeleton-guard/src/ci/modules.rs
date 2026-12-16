#![doc = " Path-independent module declarations and their resolution in a worktree."]

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use syn::visit::Visit;

use crate::production_ast::{ModDecl, extract_path_attrs_raw, has_cfg_test};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModNode {
    pub name: String,
    pub test_only: bool,
    pub(crate) nonproduction: bool,
    pub direct_paths: Vec<String>,
    pub conditional_paths: Vec<String>,
    pub children: Option<Vec<Self>>,
}

#[derive(Default)]
struct ModTreeCollector {
    nodes: Vec<ModNode>,
    parse_error: Option<syn::Error>,
}

impl<'ast> Visit<'ast> for ModTreeCollector {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let (direct_paths, conditional_paths) = match extract_path_attrs_raw(&node.attrs) {
            Ok(paths) => paths,
            Err(err) => {
                self.parse_error.get_or_insert(err);
                return;
            }
        };
        let children = if node.content.is_some() {
            let mut sub = Self::default();
            syn::visit::visit_item_mod(&mut sub, node);
            if let Some(err) = sub.parse_error {
                self.parse_error.get_or_insert(err);
                return;
            }
            Some(sub.nodes)
        } else {
            None
        };
        self.nodes.push(ModNode {
            name: node.ident.to_string(),
            test_only: has_cfg_test(&node.attrs),
            nonproduction: !crate::production_ast::production(&node.attrs),
            direct_paths,
            conditional_paths,
            children,
        });
    }
}

pub(crate) fn extract_mod_tree(file: &syn::File) -> Result<Vec<ModNode>, syn::Error> {
    let mut c = ModTreeCollector::default();
    for item in &file.items {
        c.visit_item(item);
    }
    c.parse_error.map_or(Ok(c.nodes), Err)
}

fn push_unique(out: &mut Vec<PathBuf>, p: PathBuf) {
    if !out.contains(&p) {
        out.push(p);
    }
}

fn resolve_nodes(
    nodes: &[ModNode],
    dir: &Path,
    file_dir: &Path,
    stack: &mut Vec<Vec<PathBuf>>,
    test_depth: usize,
    out: &mut Vec<ModDecl>,
    prod: bool,
) {
    for node in nodes {
        let excluded = if prod {
            node.nonproduction
        } else {
            node.test_only
        };
        let test_only = excluded || test_depth > 0;
        let bases: &[PathBuf] = stack.last().map_or(&[], Vec::as_slice);
        let mut paths = Vec::new();
        for exp in node.direct_paths.iter().chain(&node.conditional_paths) {
            if bases.is_empty() {
                push_unique(&mut paths, file_dir.join(exp));
            } else {
                for b in bases {
                    push_unique(&mut paths, b.join(exp));
                }
            }
        }
        let dir_buf = dir.to_path_buf();
        let default_bases = if bases.is_empty() {
            std::slice::from_ref(&dir_buf)
        } else {
            bases
        };
        if let Some(children) = &node.children {
            if node.direct_paths.is_empty() {
                for b in default_bases {
                    push_unique(&mut paths, b.join(&node.name));
                }
            }
            stack.push(paths);
            let next_depth = if excluded {
                test_depth.saturating_add(1)
            } else {
                test_depth
            };
            let start = out.len();
            resolve_nodes(children, dir, file_dir, stack, next_depth, out, prod);
            if prod {
                out.iter_mut()
                    .skip(start)
                    .for_each(|c| c.modules.push(node.name.clone()));
            }
            stack.pop();
        } else {
            if node.direct_paths.is_empty() {
                for b in default_bases {
                    push_unique(&mut paths, b.join(format!("{}.rs", node.name)));
                    push_unique(&mut paths, b.join(&node.name).join("mod.rs"));
                }
            }
            out.push(ModDecl {
                modules: if prod {
                    vec![node.name.clone()]
                } else {
                    Vec::new()
                },
                candidates: paths,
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
    prod: bool,
) -> Vec<ModDecl> {
    let file_dir = path.parent().unwrap_or_else(|| Path::new(""));
    let mod_rs = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|n| matches!(n, "lib.rs" | "main.rs" | "mod.rs" | "build.rs"));
    let dir = if mod_rs {
        file_dir.to_path_buf()
    } else {
        file_dir.join(path.file_stem().unwrap_or_default())
    };
    let (mut stack, mut out) = (Vec::new(), Vec::new());
    resolve_nodes(tree, &dir, file_dir, &mut stack, 0, &mut out, prod);
    out
}
