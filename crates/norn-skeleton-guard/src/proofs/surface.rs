use std::collections::BTreeMap;
use std::path::Path;

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use sha2::{Digest, Sha256};
use syn::visit::{self, Visit};

#[derive(Default)]
struct Bodies {
    ranges: BTreeMap<usize, usize>,
}

impl Bodies {
    fn erase(&mut self, span: Span) {
        let range = span.byte_range();
        self.ranges.insert(range.start, range.end);
    }

    fn executable(&mut self, attrs: &[syn::Attribute], block: &syn::Block) {
        if attrs.iter().any(|attr| {
            attr.path().is_ident("cfg_attr")
                && matches!(&attr.meta, syn::Meta::List(list) if list.tokens.clone().into_iter()
                    .any(|token| matches!(token, TokenTree::Ident(name) if name == "verus_spec")))
        }) {
            self.erase(block.brace_token.span.join());
        }
    }

    fn proof_methods(&mut self, stream: TokenStream) {
        let tokens: Vec<_> = stream.into_iter().collect();
        let mut tail = tokens.as_slice();
        while let Some((first, rest)) = tail.split_first() {
            if let [
                TokenTree::Ident(mode),
                TokenTree::Ident(function),
                TokenTree::Ident(_),
                signature @ ..,
            ] = tail
                && mode == "proof"
                && function == "fn"
            {
                tail = signature;
                while let Some((token, after)) = tail.split_first() {
                    tail = after;
                    if let TokenTree::Group(group) = token
                        && group.delimiter() == Delimiter::Brace
                        && (after.is_empty() || crate::laws::item_starts_after(after))
                    {
                        self.erase(group.span());
                        break;
                    }
                    if matches!(token, TokenTree::Punct(p) if p.as_char() == ';')
                        || matches!(token, TokenTree::Ident(name) if name == "fn")
                    {
                        break;
                    }
                }
            } else {
                if let TokenTree::Group(group) = first
                    && group.delimiter() == Delimiter::Brace
                {
                    self.proof_methods(group.stream());
                }
                tail = rest;
            }
        }
    }
}

impl<'ast> Visit<'ast> for Bodies {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.executable(&item.attrs, &item.block);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.executable(&item.attrs, &item.block);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        if let Some(body) = &item.default {
            self.executable(&item.attrs, body);
        }
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("verus") {
            self.proof_methods(item.mac.tokens.clone());
        } else {
            visit::visit_item_macro(self, item);
        }
    }
}

pub(super) fn digest(source: &str) -> Result<String, String> {
    let file = syn::parse_file(source).map_err(|error| error.to_string())?;
    digest_file(source, &file)
}

pub(super) fn digest_file(source: &str, file: &syn::File) -> Result<String, String> {
    let mut bodies = Bodies::default();
    bodies.visit_file(file);
    let mut normalized = String::new();
    let mut cursor = 0;
    for (start, end) in bodies.ranges {
        let body = source.get(start..end).ok_or("invalid body span")?;
        if !body.starts_with('{') || !body.ends_with('}') {
            return Err("unsupported body span".to_owned());
        }
        normalized.push_str(source.get(cursor..start).ok_or("overlapping body spans")?);
        normalized.push_str("{}");
        cursor = end;
    }
    normalized.push_str(source.get(cursor..).ok_or("invalid final span")?);
    let tokens = normalized
        .parse::<TokenStream>()
        .map_err(|error| error.to_string())?;
    Ok(hex::encode(Sha256::digest(tokens.to_string().as_bytes())))
}

pub fn specification_digests(root: &Path) -> Result<BTreeMap<String, String>, String> {
    super::units::verus_modules(root)?
        .into_iter()
        .map(|module| {
            super::obligations::relative_module(&module)?;
            let source = crate::workspace_policy::read(&root.join(&module))?;
            let hash = digest(&source).map_err(|error| format!("{module}: {error}"))?;
            Ok((module, hash))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::digest;

    #[test]
    fn contract_changes_are_distinct_from_proof_and_implementation_edits() -> Result<(), String> {
        let src = r"
            const CAP: u8 = 8;
            struct Row { count: u8 }
            verus! {
                spec fn valid(x: u8) -> bool { x < CAP }
                proof fn bounded(x: u8)
                    ensures valid(x) == if x < CAP { true } else { false },
                { assert(true); }
                pub(crate) open spec fn enough(x: u8) -> bool { x > 0 }
                proof fn second(x: u8) ensures x == x, { assert(x == x); }
                pub struct Record { field: u8 }
                proof fn third(x: u8) ensures x == x, { assert(x <= x); }
                pub open spec fn last(x: u8) -> bool { x < 42 }
            }
            #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == valid(x),))]
            pub fn check(x: u8) -> bool { x < CAP }
        ";
        let original = digest(src)?;
        for (old, new) in [
            ("assert(true);", "assert(1 < 2);"),
            (
                "pub fn check(x: u8) -> bool { x < CAP }",
                "pub fn check(x: u8) -> bool { CAP > x }",
            ),
            ("x > 0", "x   >  0"),
            ("assert(x == x);", ""),
            ("assert(x <= x);", "assert(true);"),
        ] {
            let edit = src.replace(old, new);
            assert_ne!(src, edit);
            assert_eq!(original, digest(&edit)?);
        }
        for (old, new) in [
            ("x < CAP", "true"),
            ("x > 0", "true"),
            ("field: u8", "field: u16"),
            ("x < 42", "true"),
            ("check(x: u8)", "check(x: u16)"),
            ("pub fn check", "fn check"),
            ("count: u8", "count: u16"),
            ("= 8", "= 9"),
            ("ensures valid(x)", "ensures true"),
            ("else { false }", "else { true }"),
            ("verus_keep_ghost", "test"),
        ] {
            let edit = src.replace(old, new);
            assert_ne!(src, edit);
            assert_ne!(original, digest(&edit)?);
        }
        Ok(())
    }
}
