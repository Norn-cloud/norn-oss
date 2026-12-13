use std::collections::BTreeSet;
use std::path::{Component, Path};

use syn::visit::Visit;

/// `serde_json` functions that turn Serde data into raw JSON bytes. Bytes that
/// are hashed must be canonical, and `serde_json`'s key order depends on
/// whether `preserve_order` is feature-unified into the build (it is whenever
/// `cedar-policy` is linked). Outside `norn-canonical`, use
/// `norn_canonical::canonical_json_of` / `domain_hash_hex` (or their
/// `norn_ir::canonical` re-exports); for human-facing text use `to_string`.
pub const RAW_JSON_BYTE_FNS: &[&str] =
    &["to_vec", "to_vec_pretty", "to_writer", "to_writer_pretty"];

/// The one crate allowed to call [`RAW_JSON_BYTE_FNS`] in production code.
pub const RAW_JSON_BYTES_OWNER: &str = "norn-canonical";

/// Names `serde_json` is reachable by in one file: the crate itself plus any
/// `use serde_json as x;`, `use serde_json::{self as x}`, or
/// `extern crate serde_json as x;`.
#[derive(Default)]
struct JsonAliasVisitor {
    aliases: BTreeSet<String>,
}

impl JsonAliasVisitor {
    fn use_tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(prefix, &path.tree);
                prefix.pop();
            }
            syn::UseTree::Rename(rename) => {
                let is_crate = (prefix.is_empty() && rename.ident == "serde_json")
                    || (prefix.last().is_some_and(|last| last == "serde_json")
                        && rename.ident == "self");
                if is_crate {
                    self.aliases.insert(rename.rename.to_string());
                }
            }
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    self.use_tree(prefix, item);
                }
            }
            syn::UseTree::Name(_) | syn::UseTree::Glob(_) => {}
        }
    }
}

impl<'ast> Visit<'ast> for JsonAliasVisitor {
    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        self.use_tree(&mut Vec::new(), &node.tree);
    }

    fn visit_item_extern_crate(&mut self, node: &'ast syn::ItemExternCrate) {
        if node.ident == "serde_json"
            && let Some((_, rename)) = &node.rename
        {
            self.aliases.insert(rename.to_string());
        }
    }
}

struct RawJsonBytesVisitor {
    /// `serde_json` and its aliases in this file.
    crates: BTreeSet<String>,
    found: Vec<String>,
}

impl RawJsonBytesVisitor {
    fn record(&mut self, segments: &[String]) {
        for pair in segments.windows(2) {
            if let [first, second] = pair
                && self.crates.contains(first)
                && RAW_JSON_BYTE_FNS.contains(&second.as_str())
            {
                self.found.push(format!("serde_json::{second}"));
            }
        }
    }

    fn use_tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(prefix, &path.tree);
                prefix.pop();
            }
            syn::UseTree::Name(name) => {
                prefix.push(name.ident.to_string());
                self.record(prefix);
                prefix.pop();
            }
            syn::UseTree::Rename(rename) => {
                prefix.push(rename.ident.to_string());
                self.record(prefix);
                prefix.pop();
            }
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    self.use_tree(prefix, item);
                }
            }
            syn::UseTree::Glob(_) => {
                if prefix.last().is_some_and(|last| self.crates.contains(last)) {
                    self.found.push("serde_json::*".to_owned());
                }
            }
        }
    }

    /// Macro bodies are tokens, not paths: look for `<crate>::<fn>` in the
    /// whitespace-free token text.
    fn tokens(&mut self, text: &str) {
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let crates: Vec<String> = self.crates.iter().cloned().collect();
        for krate in crates {
            for function in RAW_JSON_BYTE_FNS {
                let needle = format!("{krate}::{function}");
                for (start, _) in compact.match_indices(&needle) {
                    let before = compact
                        .get(..start)
                        .and_then(|head| head.chars().next_back());
                    let after = compact
                        .get(start.saturating_add(needle.len())..)
                        .and_then(|tail| tail.chars().next());
                    let boundary =
                        |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                    if boundary(before) && boundary(after) {
                        self.found.push(format!("serde_json::{function}"));
                    }
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for RawJsonBytesVisitor {
    fn visit_path(&mut self, node: &'ast syn::Path) {
        let segments: Vec<String> = node
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        self.record(&segments);
        syn::visit::visit_path(self, node);
    }

    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        let mut prefix = Vec::new();
        self.use_tree(&mut prefix, &node.tree);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.tokens(&node.tokens.to_string());
        syn::visit::visit_macro(self, node);
    }
}

/// Raw JSON byte encodings (`serde_json::to_vec` and friends) in one Rust
/// source file: by path, by `use` (including renames and `serde_json::*`),
/// through a crate alias, or inside macro arguments.
///
/// # Errors
///
/// [`syn::Error`] if `source` does not parse.
pub fn raw_json_byte_calls(source: &str) -> Result<Vec<String>, syn::Error> {
    Ok(raw_json_byte_calls_parsed(&syn::parse_file(source)?))
}

pub(crate) fn raw_json_byte_calls_parsed(file: &syn::File) -> Vec<String> {
    let mut aliases = JsonAliasVisitor::default();
    aliases.visit_file(file);
    let mut crates = aliases.aliases;
    crates.insert("serde_json".to_owned());
    let mut visitor = RawJsonBytesVisitor {
        crates,
        found: Vec::new(),
    };
    visitor.visit_file(file);
    visitor.found
}

pub(crate) fn owned_elsewhere(rel: &Path) -> bool {
    let parts: Vec<&str> = rel
        .components()
        .filter_map(|part| match part {
            Component::Normal(segment) => segment.to_str(),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => None,
        })
        .collect();
    matches!(parts.as_slice(), ["crates", krate, "src", ..] if *krate != RAW_JSON_BYTES_OWNER)
}

pub(crate) fn findings<'a>(
    root: &'a Path,
    rel: &'a Path,
    calls: &'a [String],
) -> impl Iterator<Item = String> + 'a {
    owned_elsewhere(rel)
        .then_some(calls)
        .into_iter()
        .flatten()
        .map(move |call| format!("{}: {call}", root.join(rel).display()))
}
