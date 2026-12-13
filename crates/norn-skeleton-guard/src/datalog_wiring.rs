//! Production wiring facts for the anti-shelfware `[[datalog_law]]` rules.
//!
//! Every fact comes from a production module of a `crates/*/src` tree, never
//! from `#[cfg(test)]`/`#[cfg(kani)]` items, test-only module files, `tests/`,
//! `benches/` or `examples/`:
//!
//! - `ext_slot_literal(crate, slot)`: a `"norn.<ident>/<major>.<minor>.<patch>"`
//!   string literal, also inside macro invocations;
//! - `ext_slot_major_literal(crate, slot)`: a `"norn.<ident>/<major>"` literal
//!   (`norn.feed/1`, `norn.pull/1`), kept apart so laws opt into it;
//! - `ext_key_written(crate, slot, key)`: a top-level member key of the object a
//!   macro (`json!`) writes under a slot literal key;
//! - `ext_key_read(crate, key)`: a written key that production code reads, by a
//!   `.get("key")`/index literal, a JSON-pointer literal segment, or a field of a
//!   `#[derive(Deserialize)]` struct (after `rename_all = "camelCase"`/`rename`);
//! - `trait_default_hook(crate, trait, method)`: a non-private trait method whose
//!   default body is a trivial fallback (`None`, `false`, `Ok(<trivial>)`,
//!   `Err(<constant>)`, `Default::default()`, an empty collection);
//! - `trait_default_deny(crate, trait, method)`: such a hook whose default
//!   denies (`false`, `None`, `Err(..)`), the fail-closed security/authz shape;
//! - `trait_hook_called(crate, method)`: a `.method(..)` call of a hook name;
//! - `trait_prod_override(crate, trait, method)`: a method of an
//!   `impl Trait for Type` block;
//! - `prod_code_uses_crate(from, to)`: a `use`, path or macro reference whose
//!   first segment is another `norn_*` crate;
//! - `runtime_entry(crate)`: the runtime crates of `RUNTIMES`;
//! - `ext_slot_in_path(path_prefix, slot)`: `"<crate>/src"` and
//!   `"<crate>/src/<top_module>"` prefixes for production files referencing a
//!   semver slot literal or a V2 extension slot constant (`V2_EXTENSION_SLOT`,
//!   `V2_EXTENSION`, `v2_ext::EXTENSION_KEY`, `v2_ext::SLOT`, `v2_ext::EXT`,
//!   `v2::EXTENSION_KEY`);
//! - `dummy_size_of_marker(file)`: a production file containing an unused
//!   `let _... = std::mem::size_of::<...>()` (or discarded `size_of`/`align_of`)
//!   reachability marker;
//! - `kernel_system_type(type_name)`: a `pub const *_TYPE: &str = "norn.<Type>"`
//!   declaration in `norn-kernel` or `norn-cell`;
//! - `reserved_kernel_type(type_name)`: a kernel system type referenced inside
//!   `crates/norn-cell/src/definition_scope.rs::is_reserved_kernel_name`;
//! - `silent_policy_degrade(file)`: a production `norn-cell-do` file calling
//!   `install_actions(None, ..)` or swallowing lock poisoning via
//!   `if let Ok(..) = ..write()` without an `else` branch;
//! - `ambient_wall_clock(file)`: a production file reading ambient wall-clock
//!   time (`SystemTime::now`, `Utc::now`, `Local::now`, `OffsetDateTime::now_*`,
//!   `Timestamp::now`, `Zoned::now`; `Instant::now()` is allowed);
//! - `ambient_rng(file)`: a production file drawing ambient randomness
//!   (`rand::*`, `thread_rng`, `rng()`, `RandomState::new`, `getrandom`, `OsRng`).

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use datafox::{InMemoryStorage, Value};
use proc_macro2::{TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};
use syn::{Expr, ImplItem, Pat, Stmt, TraitItem, Visibility};

use crate::production_ast::{
    ModuleGraph, imports, name, node_is_production, production, production_members,
    production_node, source_crate,
};
use crate::runtime_reachability::RUNTIMES;

mod ambient_determinism;
mod kernel_types;

use ambient_determinism::AmbientDeterminism;
use kernel_types::{
    DEFINITION_SCOPE_FILE, SYSTEM_TYPES_FILE, collect_kernel_kind_impl, collect_reserved_refs,
    emit_reserved_facts, is_kernel_system_type_literal,
};

const EMPTY_COLLECTIONS: [&str; 6] = [
    "Vec", "BTreeMap", "BTreeSet", "HashMap", "HashSet", "String",
];
const V2_SLOT: &str = "norn.v2/1.0.0";

/// Wiring facts of one production source file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Wiring {
    slots: BTreeSet<String>,
    major_slots: BTreeSet<String>,
    ext_keys: BTreeSet<(String, String)>,
    keys_read: BTreeSet<String>,
    hooks: BTreeSet<(String, String)>,
    denies: BTreeSet<(String, String)>,
    calls: BTreeSet<String>,
    overrides: BTreeSet<(String, String)>,
    uses: BTreeSet<String>,
    system_type_consts: BTreeSet<(String, String)>,
    reserved_kernel_refs: BTreeSet<String>,
    v2_slot_ref: bool,
    dummy_size_of: bool,
    silent_policy_degrade: bool,
    ambient: AmbientDeterminism,
}

/// The shape of a `norn.<ident>/<version>` slot literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// `norn.<ident>/<major>.<minor>.<patch>`.
    Semver,
    /// `norn.<ident>/<major>`.
    Major,
}

/// What a trivial default body does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fallback {
    /// `false`, `None` or `Err(<constant>)`: the hook refuses by default.
    Deny,
    /// Any other trivial value.
    Empty,
}

impl Wiring {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn slot(&mut self, text: &str) {
        match is_slot(text) {
            Some(Slot::Semver) => {
                self.slots.insert(text.to_owned());
            }
            Some(Slot::Major) => {
                self.major_slots.insert(text.to_owned());
            }
            None => {}
        }
        self.pointer(text);
    }

    fn pointer(&mut self, text: &str) {
        let Some(path) = text.strip_prefix('/') else {
            return;
        };
        let segments: Vec<String> = path
            .split('/')
            .map(|segment| segment.replace("~1", "/").replace("~0", "~"))
            .collect();
        if segments
            .iter()
            .all(|segment| !segment.is_empty() && !segment.contains(char::is_whitespace))
        {
            self.keys_read.extend(segments);
        }
    }

    fn crate_ref(&mut self, ident: &str) {
        if ident.starts_with("norn_") {
            self.uses.insert(ident.replace('_', "-"));
        }
    }

    fn tokens(&mut self, tokens: TokenStream) {
        let trees: Vec<TokenTree> = tokens.clone().into_iter().collect();
        for window in trees.windows(3) {
            if let [
                TokenTree::Literal(slot),
                TokenTree::Punct(colon),
                TokenTree::Group(body),
            ] = window
                && colon.as_char() == ':'
                && body.delimiter() == proc_macro2::Delimiter::Brace
                && let Some(slot) = lit_str(slot).filter(|text| is_slot(text).is_some())
            {
                let members: Vec<TokenTree> = body.stream().into_iter().collect();
                for (index, member) in members.iter().enumerate() {
                    let opens = index
                        .checked_sub(1)
                        .and_then(|prev| members.get(prev))
                        .is_none_or(
                            |prev| matches!(prev, TokenTree::Punct(p) if p.as_char() == ','),
                        );
                    let keyed = matches!(
                        members.get(index.saturating_add(1)),
                        Some(TokenTree::Punct(p)) if p.as_char() == ':'
                    );
                    if let TokenTree::Literal(key) = member
                        && opens
                        && keyed
                        && let Some(key) = lit_str(key)
                    {
                        self.ext_keys.insert((slot.clone(), key));
                    }
                }
            }
        }
        for token in tokens {
            match token {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Ident(ident) => self.crate_ref(&ident.to_string()),
                TokenTree::Literal(literal) => {
                    if let Some(text) = lit_str(&literal) {
                        self.slot(&text);
                    }
                }
                TokenTree::Punct(_) => {}
            }
        }
    }
}

fn lit_str(literal: &proc_macro2::Literal) -> Option<String> {
    syn::parse2::<syn::LitStr>(TokenTree::Literal(literal.clone()).into())
        .ok()
        .map(|text| text.value())
}

fn is_slot(text: &str) -> Option<Slot> {
    let (ident, version) = text
        .strip_prefix("norn.")
        .and_then(|rest| rest.split_once('/'))?;
    let parts: Vec<&str> = version.split('.').collect();
    let named = ident
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let numeric = parts
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    match (named && numeric, parts.len()) {
        (true, 3) => Some(Slot::Semver),
        (true, 1) => Some(Slot::Major),
        _ => None,
    }
}

/// Whether `expr` is a value fixed at compile time: a literal, a constant or
/// variant path, or a call, method call, struct literal or macro over such
/// values only.
#[expect(
    clippy::match_same_arms,
    reason = "every known `syn::Expr` variant is named so a new one is reviewed; the foreign non-exhaustive enum still needs a catch-all"
)]
fn constant(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(_) => true,
        Expr::Path(path) => {
            path.qself.is_none()
                && path.path.segments.last().is_some_and(|last| {
                    name(&last.ident)
                        .chars()
                        .next()
                        .is_some_and(|first| first.is_ascii_uppercase())
                })
        }
        Expr::Paren(inner) => constant(&inner.expr),
        Expr::Reference(inner) => constant(&inner.expr),
        Expr::Call(call) => constant(&call.func) && call.args.iter().all(constant),
        Expr::MethodCall(call) => constant(&call.receiver) && call.args.iter().all(constant),
        Expr::Struct(lit) => {
            lit.qself.is_none()
                && lit.rest.is_none()
                && lit.fields.iter().all(|field| constant(&field.expr))
        }
        Expr::Macro(mac) => mac
            .mac
            .tokens
            .clone()
            .into_iter()
            .all(|token| matches!(token, TokenTree::Literal(_) | TokenTree::Punct(_))),
        Expr::Array(_)
        | Expr::Assign(_)
        | Expr::Async(_)
        | Expr::Await(_)
        | Expr::Binary(_)
        | Expr::Block(_)
        | Expr::Break(_)
        | Expr::Cast(_)
        | Expr::Closure(_)
        | Expr::Const(_)
        | Expr::Continue(_)
        | Expr::Field(_)
        | Expr::ForLoop(_)
        | Expr::Group(_)
        | Expr::If(_)
        | Expr::Index(_)
        | Expr::Infer(_)
        | Expr::Let(_)
        | Expr::Loop(_)
        | Expr::Match(_)
        | Expr::Range(_)
        | Expr::RawAddr(_)
        | Expr::Repeat(_)
        | Expr::Return(_)
        | Expr::Try(_)
        | Expr::TryBlock(_)
        | Expr::Tuple(_)
        | Expr::Unary(_)
        | Expr::Unsafe(_)
        | Expr::Verbatim(_)
        | Expr::While(_)
        | Expr::Yield(_) => false,
        _ => false,
    }
}

#[expect(
    clippy::match_same_arms,
    reason = "every known `syn::Expr` variant is named so a new one is reviewed; the foreign non-exhaustive enum still needs a catch-all"
)]
fn trivial(expr: &Expr) -> Option<Fallback> {
    match expr {
        Expr::Lit(lit) => {
            matches!(&lit.lit, syn::Lit::Bool(value) if !value.value).then_some(Fallback::Deny)
        }
        Expr::Path(path) => (path.qself.is_none()
            && variant(&path.path, "Option").as_deref() == Some("None"))
        .then_some(Fallback::Deny),
        Expr::Paren(inner) => trivial(&inner.expr),
        Expr::Macro(mac) => {
            (mac.mac.path.is_ident("vec") && mac.mac.tokens.is_empty()).then_some(Fallback::Empty)
        }
        Expr::Tuple(tuple) => tuple.elems.is_empty().then_some(Fallback::Empty),
        Expr::Call(call) => {
            let Expr::Path(func) = call.func.as_ref() else {
                return None;
            };
            match (
                variant(&func.path, "Result").as_deref(),
                call.args.first(),
                call.args.len(),
            ) {
                (Some("Ok"), Some(arg), 1) => return trivial(arg).map(|_| Fallback::Empty),
                (Some("Err"), Some(arg), 1) => return constant(arg).then_some(Fallback::Deny),
                _ => {}
            }
            let segments: Vec<String> = func.path.segments.iter().map(|s| name(&s.ident)).collect();
            match (segments.as_slice(), call.args.first(), call.args.len()) {
                ([owner, method], None, 0) => ((owner == "Default" && method == "default")
                    || (method == "new" && EMPTY_COLLECTIONS.contains(&owner.as_str())))
                .then_some(Fallback::Empty),
                _ => None,
            }
        }
        Expr::Array(_)
        | Expr::Assign(_)
        | Expr::Async(_)
        | Expr::Await(_)
        | Expr::Binary(_)
        | Expr::Block(_)
        | Expr::Break(_)
        | Expr::Cast(_)
        | Expr::Closure(_)
        | Expr::Const(_)
        | Expr::Continue(_)
        | Expr::Field(_)
        | Expr::ForLoop(_)
        | Expr::Group(_)
        | Expr::If(_)
        | Expr::Index(_)
        | Expr::Infer(_)
        | Expr::Let(_)
        | Expr::Loop(_)
        | Expr::Match(_)
        | Expr::MethodCall(_)
        | Expr::Range(_)
        | Expr::RawAddr(_)
        | Expr::Reference(_)
        | Expr::Repeat(_)
        | Expr::Return(_)
        | Expr::Struct(_)
        | Expr::Try(_)
        | Expr::TryBlock(_)
        | Expr::Unary(_)
        | Expr::Unsafe(_)
        | Expr::Verbatim(_)
        | Expr::While(_)
        | Expr::Yield(_) => None,
        _ => None,
    }
}

/// The variant `path` names when it is bare or qualified by its `owner` type:
/// `Err`, `Result::Err` and `std::result::Result::Err` all name `Err`.
fn variant(path: &syn::Path, owner: &str) -> Option<String> {
    let segments: Vec<String> = path.segments.iter().map(|s| name(&s.ident)).collect();
    match segments.as_slice() {
        [last] => Some(last.clone()),
        [.., ty, last] if ty == owner => Some(last.clone()),
        _ => None,
    }
}

fn trivial_body(block: &syn::Block) -> Option<Fallback> {
    let Some((Stmt::Expr(last, None), rest)) = block.stmts.split_last() else {
        return None;
    };
    if rest
        .iter()
        .all(|stmt| matches!(stmt, Stmt::Local(local) if matches!(local.pat, Pat::Wild(_))))
    {
        trivial(last)
    } else {
        None
    }
}

/// The `camelCase` spelling `rename_all = "camelCase"` gives a `snake_case` field.
fn camel(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut upper = false;
    for c in field.chars() {
        if c == '_' {
            upper = !out.is_empty();
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// The `#[serde(<key> = "..")]` string of `attrs`, if any.
fn serde_str(attrs: &[syn::Attribute], key: &str) -> Option<String> {
    let mut found = None;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        let _ignored = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident(key) {
                found = Some(meta.value()?.parse::<syn::LitStr>()?.value());
            } else if meta.input.peek(syn::Token![=]) {
                let _skipped: syn::Expr = meta.value()?.parse()?;
            }
            Ok(())
        });
    }
    found
}

fn derives_deserialize(attrs: &[syn::Attribute]) -> bool {
    attrs
        .iter()
        .filter(|attr| attr.path().is_ident("derive"))
        .any(|attr| {
            attr.meta
                .require_list()
                .is_ok_and(|list| list.tokens.to_string().contains("Deserialize"))
        })
}

fn is_v2_slot_pair(module: &str, item: &str) -> bool {
    (module == "v2_ext" && matches!(item, "EXTENSION_KEY" | "SLOT" | "EXT"))
        || (module == "v2" && item == "EXTENSION_KEY")
}

fn is_v2_slot_ref_segments(segments: &[String]) -> bool {
    if segments
        .last()
        .is_some_and(|last| matches!(last.as_str(), "V2_EXTENSION_SLOT" | "V2_EXTENSION"))
    {
        return true;
    }
    segments
        .windows(2)
        .any(|pair| matches!(pair, [module, item] if is_v2_slot_pair(module, item)))
}

fn is_unused_pat(pat: &Pat) -> bool {
    if matches!(pat, Pat::Wild(_)) {
        return true;
    }
    if let Pat::Ident(ident) = pat {
        return name(&ident.ident).starts_with('_');
    }
    if let Pat::Type(typed) = pat {
        return is_unused_pat(&typed.pat);
    }
    if let Pat::Paren(paren) = pat {
        return is_unused_pat(&paren.pat);
    }
    false
}

fn unwrap_expr(mut expr: &Expr) -> &Expr {
    loop {
        if let Expr::Paren(inner) = expr {
            expr = &inner.expr;
        } else if let Expr::Group(inner) = expr {
            expr = &inner.expr;
        } else {
            return expr;
        }
    }
}

fn is_size_of_call(expr: &Expr) -> bool {
    let expr = unwrap_expr(expr);
    if let Expr::Block(block) = expr
        && block.block.stmts.len() == 1
        && let Some(Stmt::Expr(inner, None)) = block.block.stmts.first()
    {
        return is_size_of_call(inner);
    }
    let Expr::Call(call) = expr else {
        return false;
    };
    let Expr::Path(func) = call.func.as_ref() else {
        return false;
    };
    func.qself.is_none()
        && func.path.segments.last().is_some_and(|last| {
            matches!(
                name(&last.ident).as_str(),
                "size_of" | "align_of" | "size_of_val" | "align_of_val"
            )
        })
}

fn is_none_expr(expr: &Expr) -> bool {
    let Expr::Path(path) = unwrap_expr(expr) else {
        return false;
    };
    path.qself.is_none() && variant(&path.path, "Option").as_deref() == Some("None")
}

fn is_ok_pat(mut pat: &Pat) -> bool {
    while let Pat::Paren(inner) = pat {
        pat = &inner.pat;
    }
    let Pat::TupleStruct(ts) = pat else {
        return false;
    };
    ts.qself.is_none() && variant(&ts.path, "Result").as_deref() == Some("Ok")
}

fn is_write_lock_call(expr: &Expr) -> bool {
    let Expr::MethodCall(call) = unwrap_expr(expr) else {
        return false;
    };
    name(&call.method) == "write" && call.args.is_empty()
}

fn is_ok_write_let(expr: &Expr) -> bool {
    let expr = unwrap_expr(expr);
    if let Expr::Let(expr_let) = expr {
        return is_ok_pat(&expr_let.pat) && is_write_lock_call(&expr_let.expr);
    }
    if let Expr::Binary(bin) = expr
        && matches!(bin.op, syn::BinOp::And(_))
    {
        return is_ok_write_let(&bin.left) || is_ok_write_let(&bin.right);
    }
    false
}

fn is_install_actions_path(path: &syn::Path) -> bool {
    let Some(last) = path.segments.last() else {
        return false;
    };
    name(&last.ident) == "install_actions"
}

fn subsystem_prefixes(rel_path: &str) -> Vec<String> {
    let Some(rest) = rel_path.strip_prefix("crates/") else {
        return Vec::new();
    };
    let Some((krate, after_src)) = rest.split_once("/src/") else {
        return Vec::new();
    };
    let mut out = vec![format!("{krate}/src")];
    if let Some(first) = after_src.split('/').next() {
        let module = first.strip_suffix(".rs").unwrap_or(first);
        if !module.is_empty() {
            out.push(format!("{krate}/src/{module}"));
        }
    }
    out
}

impl<'ast> Visit<'ast> for Wiring {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        if let Stmt::Local(local) = stmt
            && production(&local.attrs)
            && is_unused_pat(&local.pat)
            && local
                .init
                .as_ref()
                .is_some_and(|init| is_size_of_call(&init.expr))
        {
            self.dummy_size_of = true;
        } else if let Stmt::Expr(expr, Some(_)) = stmt
            && node_is_production(expr)
            && is_size_of_call(expr)
        {
            self.dummy_size_of = true;
        }
        visit::visit_stmt(self, stmt);
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        self.slot(&lit.value());
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.tokens(mac.tokens.clone());
        visit::visit_macro(self, mac);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.len() >= 2
            && let Some(first) = path.segments.first()
        {
            self.crate_ref(&name(&first.ident));
        }
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| name(&segment.ident))
            .collect();
        if is_v2_slot_ref_segments(&segments) {
            self.v2_slot_ref = true;
        }
        visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        imports(&item.tree, &mut Vec::new(), &mut |path, _| {
            if let Some(first) = path.first() {
                self.crate_ref(first);
            }
            if is_v2_slot_ref_segments(path) {
                self.v2_slot_ref = true;
            }
        });
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        self.crate_ref(&name(&item.ident));
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if matches!(item.vis, Visibility::Public(_)) {
            let ident = name(&item.ident);
            if ident.ends_with("_TYPE")
                && let Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(lit),
                    ..
                }) = item.expr.as_ref()
            {
                let value = lit.value();
                if is_kernel_system_type_literal(&value) {
                    self.system_type_consts.insert((ident, value));
                }
            }
        }
        visit::visit_item_const(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if name(&item.sig.ident) == "is_reserved_kernel_name" {
            collect_reserved_refs(&item.block, &mut self.reserved_kernel_refs);
        }
        visit::visit_item_fn(self, item);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(func) = call.func.as_ref()
            && func.qself.is_none()
            && is_install_actions_path(&func.path)
            && call.args.first().is_some_and(is_none_expr)
        {
            self.silent_policy_degrade = true;
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let method = name(&call.method);
        if method == "get"
            && let Some(Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(key),
                ..
            })) = call.args.first()
        {
            self.keys_read.insert(key.value());
        }
        if method == "install_actions" && call.args.first().is_some_and(is_none_expr) {
            self.silent_policy_degrade = true;
        }
        self.calls.insert(method);
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        if node.else_branch.is_none() && is_ok_write_let(&node.cond) {
            self.silent_policy_degrade = true;
        }
        visit::visit_expr_if(self, node);
    }

    fn visit_expr_index(&mut self, index: &'ast syn::ExprIndex) {
        if let Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(key),
            ..
        }) = index.index.as_ref()
        {
            self.keys_read.insert(key.value());
        }
        visit::visit_expr_index(self, index);
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if derives_deserialize(&item.attrs) {
            let camel_case = serde_str(&item.attrs, "rename_all").as_deref() == Some("camelCase");
            for field in &item.fields {
                let Some(ident) = &field.ident else {
                    continue;
                };
                let field_name = name(ident);
                let key = serde_str(&field.attrs, "rename").unwrap_or_else(|| {
                    if camel_case {
                        camel(&field_name)
                    } else {
                        field_name
                    }
                });
                self.keys_read.insert(key);
            }
        }
        visit::visit_item_struct(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        if !matches!(item.vis, Visibility::Inherited) {
            for member in item
                .items
                .iter()
                .filter(|member| node_is_production(*member))
            {
                if let TraitItem::Fn(func) = member
                    && let Some(fallback) = func.default.as_ref().and_then(trivial_body)
                {
                    let hook = (name(&item.ident), name(&func.sig.ident));
                    if fallback == Fallback::Deny {
                        self.denies.insert(hook.clone());
                    }
                    self.hooks.insert(hook);
                }
            }
        }
        visit::visit_item_trait(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if let Some((_, path, _)) = &item.trait_
            && let Some(last) = path.segments.last()
        {
            for member in item
                .items
                .iter()
                .filter(|member| node_is_production(*member))
            {
                if let ImplItem::Fn(func) = member {
                    self.overrides
                        .insert((name(&last.ident), name(&func.sig.ident)));
                }
            }
        } else if item.trait_.is_none() {
            collect_kernel_kind_impl(item, &mut self.reserved_kernel_refs);
        }
        visit::visit_item_impl(self, item);
    }
}

/// The wiring facts `syntax` holds outside test code.
pub(crate) fn summarize(syntax: &syn::File) -> Wiring {
    let mut wiring = Wiring::default();
    wiring.visit_file(syntax);
    wiring.ambient = ambient_determinism::detect(syntax);
    wiring
}

fn insert_paths<W: Borrow<Wiring>>(
    storage: &mut InMemoryStorage,
    files: &[(&str, &str, W)],
    extra_prefixes: &BTreeMap<&str, &[String]>,
) {
    let mut facts: BTreeSet<(&str, Vec<String>)> = BTreeSet::new();
    let mut const_to_type: BTreeMap<&str, &str> = BTreeMap::new();
    let mut kind_refs: BTreeSet<&str> = BTreeSet::new();
    for (krate, rel_path, wiring) in files {
        if !matches!(*krate, "norn-kernel" | "norn-cell") {
            continue;
        }
        let wiring = Borrow::<Wiring>::borrow(wiring);
        for (ident, type_name) in &wiring.system_type_consts {
            const_to_type.insert(ident.as_str(), type_name.as_str());
            facts.insert(("kernel_system_type", vec![type_name.clone()]));
        }
        if *rel_path == SYSTEM_TYPES_FILE {
            kind_refs.extend(wiring.reserved_kernel_refs.iter().map(String::as_str));
        }
    }
    for (krate, rel_path, wiring) in files {
        let wiring = Borrow::<Wiring>::borrow(wiring);
        let mut prefixes = subsystem_prefixes(rel_path);
        if let Some(extra) = extra_prefixes.get(*rel_path) {
            prefixes.extend(extra.iter().cloned());
        }
        for prefix in &prefixes {
            for slot in &wiring.slots {
                facts.insert(("ext_slot_in_path", vec![prefix.clone(), slot.clone()]));
            }
            if wiring.v2_slot_ref {
                let tuple = vec![prefix.clone(), V2_SLOT.to_owned()];
                facts.insert(("ext_slot_in_path", tuple));
            }
        }
        if wiring.dummy_size_of && !rel_path.is_empty() {
            facts.insert(("dummy_size_of_marker", vec![(*rel_path).to_owned()]));
        }
        if *krate == "norn-cell-do" && wiring.silent_policy_degrade && !rel_path.is_empty() {
            facts.insert(("silent_policy_degrade", vec![(*rel_path).to_owned()]));
        }
        if wiring.ambient.wall_clock && !rel_path.is_empty() {
            facts.insert(("ambient_wall_clock", vec![(*rel_path).to_owned()]));
        }
        if wiring.ambient.rng && !rel_path.is_empty() {
            facts.insert(("ambient_rng", vec![(*rel_path).to_owned()]));
        }
        if *rel_path == DEFINITION_SCOPE_FILE {
            emit_reserved_facts(
                &wiring.reserved_kernel_refs,
                &kind_refs,
                &const_to_type,
                &mut facts,
            );
        }
    }
    for (relation, tuple) in facts {
        storage.insert(relation, tuple.into_iter().map(Value::string).collect());
    }
}

fn insert<W: Borrow<Wiring>>(
    storage: &mut InMemoryStorage,
    files: &[(&str, &str, W)],
    extra_prefixes: &BTreeMap<&str, &[String]>,
) {
    let hooks: BTreeSet<&str> = files
        .iter()
        .flat_map(|(_, _, wiring)| {
            Borrow::<Wiring>::borrow(wiring)
                .hooks
                .iter()
                .map(|(_, method)| method.as_str())
        })
        .collect();
    let keys: BTreeSet<&str> = files
        .iter()
        .flat_map(|(_, _, wiring)| {
            Borrow::<Wiring>::borrow(wiring)
                .ext_keys
                .iter()
                .map(|(_, key)| key.as_str())
        })
        .collect();
    let mut facts: BTreeSet<(&str, Vec<&str>)> = RUNTIMES
        .iter()
        .map(|entry| ("runtime_entry", vec![*entry]))
        .collect();
    for (krate, _, wiring) in files {
        let (krate, wiring) = (*krate, Borrow::<Wiring>::borrow(wiring));
        for (relation, set) in [
            ("ext_slot_literal", &wiring.slots),
            ("ext_slot_major_literal", &wiring.major_slots),
        ] {
            facts.extend(
                set.iter()
                    .map(|slot| (relation, vec![krate, slot.as_str()])),
            );
        }
        facts.extend(
            wiring
                .ext_keys
                .iter()
                .map(|(slot, key)| ("ext_key_written", vec![krate, slot.as_str(), key.as_str()])),
        );
        facts.extend(
            wiring
                .keys_read
                .iter()
                .filter(|key| keys.contains(key.as_str()))
                .map(|key| ("ext_key_read", vec![krate, key.as_str()])),
        );
        for (relation, set) in [
            ("trait_default_hook", &wiring.hooks),
            ("trait_default_deny", &wiring.denies),
            ("trait_prod_override", &wiring.overrides),
        ] {
            facts.extend(
                set.iter().map(|(owner, method)| {
                    (relation, vec![krate, owner.as_str(), method.as_str()])
                }),
            );
        }
        facts.extend(
            wiring
                .calls
                .iter()
                .filter(|method| hooks.contains(method.as_str()))
                .map(|method| ("trait_hook_called", vec![krate, method.as_str()])),
        );
        facts.extend(
            wiring
                .uses
                .iter()
                .filter(|to| to.as_str() != krate)
                .map(|to| ("prod_code_uses_crate", vec![krate, to.as_str()])),
        );
    }
    for (relation, tuple) in facts {
        storage.insert(relation, tuple.into_iter().map(Value::string).collect());
    }
    insert_paths(storage, files, extra_prefixes);
}

fn ancestor_prefixes<'a>(
    path: &'a Path,
    parents: &BTreeMap<&'a Path, Vec<&'a Path>>,
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![path];
    let mut out = Vec::new();
    while let Some(current) = stack.pop() {
        let Some(direct) = parents.get(current) else {
            continue;
        };
        for &parent in direct {
            if seen.insert(parent) {
                let rel = parent.to_string_lossy().replace('\\', "/");
                out.extend(subsystem_prefixes(&rel));
                stack.push(parent);
            }
        }
    }
    out
}

/// Insert the wiring facts of every production file `graph` reaches.
pub(crate) fn load(graph: &ModuleGraph<'_>, storage: &mut InMemoryStorage) {
    let parents = graph.module_parents();
    let entries: Vec<(&str, String, Vec<String>, &Wiring)> = graph
        .production_files()
        .keys()
        .filter_map(|path| {
            Some((
                source_crate(path)?,
                path.to_string_lossy().replace('\\', "/"),
                ancestor_prefixes(path, &parents),
                &graph.file(path)?.facts.wiring,
            ))
        })
        .collect();
    let extra: BTreeMap<&str, &[String]> = entries
        .iter()
        .filter(|(_, _, extra, _)| !extra.is_empty())
        .map(|(_, rel, extra, _)| (rel.as_str(), extra.as_slice()))
        .collect();
    let files: Vec<(&str, &str, &Wiring)> = entries
        .iter()
        .map(|(krate, rel, _, wiring)| (*krate, rel.as_str(), *wiring))
        .collect();
    insert(storage, &files, &extra);
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    #[test]
    fn wiring_facts_and_waiver_monotonicity_match_reference_model() {
        let base = include_str!("../../../LAWS.toml");
        let laws: crate::laws::Manifest = toml::from_str(base).expect("laws");
        Hegel::new(|tc| {
            let id = tc.draw(gs::from_regex("[a-z]{2,4}"));
            let sys = tc.draw(gs::from_regex("[A-Z][a-z]{2,4}"));
            let wk = tc.draw(gs::integers::<u8>().max_value(2));
            let f = tc.draw(gs::vecs(gs::booleans()).min_size(8).max_size(8));
            let added = [
                format!("{id}_waived(\"{id}\").\nprod_reachable(C) :-"),
                format!("{id}_waived(C) :- norn_crate(C).\nprod_reachable(C) :-"),
                format!("non_runtime_support_crate(\"{id}\").\nprod_reachable(C) :-"),
            ];
            let next = base.replacen("prod_reachable(C) :-", &added[usize::from(wk)], 1);
            assert_eq!(crate::laws::monotonic(base, &next).expect("mono").len(), 1);
            let p = |b: bool, t: &'static str, e: &'static str| if b { t } else { e };
            let slot = format!("norn.s{id}/{}", p(f[1], "1.0.0", "1"));
            let key = format!("k{id}");
            let auth = p(f[2], "bool { false }", "Vec<u8> { Vec::new() }");
            let ovr = p(f[3], "impl Auth for P { fn hk(&self) {} }", "");
            let sz = p(f[4], "let _m = std::mem::size_of::<u8>();", "");
            let pol = p(f[5], "x.install_actions(None);", "if let Ok(g) = m.write() {} else {}");
            let clk = p(f[6], "SystemTime::now();", "Instant::now();");
            let rn = p(f[7], "rand::rng();", "");
            let decl = format!("pub const S_TYPE: &str = \"norn.X{sys}\";");
            let call = format!("a.hk(); json!({{ \"{slot}\": {{ \"{key}\": 1 }} }}); v.get(\"{key}\");");
            let body = format!(
                "{decl} pub trait Auth {{ fn hk(&self) -> {auth} }} {ovr} fn f() {{ {call} {sz} {pol} std::time::{clk} {rn} }}"
            );
            let src = if f[0] { format!("#[cfg(test)] mod t {{ {body} }}") } else { body };
            let w = summarize(&syn::parse_file(&src).expect("parse"));
            let live = !f[0];
            assert_eq!(
                [
                    w.slots.contains(&slot),
                    w.major_slots.contains(&slot),
                    w.ext_keys.contains(&(slot, key.clone())),
                    w.keys_read.contains(&key),
                    w.denies.contains(&("Auth".to_owned(), "hk".to_owned())),
                ],
                [live && f[1], live && !f[1], live, live, live && f[2]]
            );
            let mut storage = InMemoryStorage::new();
            storage.insert("crate_ring", vec![Value::string("norn-kernel"), Value::string("Zero")]);
            let cell_path = "crates/norn-cell-do/src/m.rs";
            let files = [
                ("norn-cell-do", cell_path, &w),
                ("norn-kernel", "crates/norn-kernel/src/k.rs", &w),
            ];
            insert(&mut storage, &files, &BTreeMap::new());
            let found = crate::datalog_laws::evaluate(&laws, &storage).expect("eval");
            let has = |r: &str, s: &str| found.iter().any(|v| v.rule == r && v.message.contains(s));
            assert_eq!(
                [
                    has("datalog-shelfware-bypass", cell_path),
                    has("datalog-silent-policy-degrade", cell_path),
                    has("datalog-ambient-wall-clock", cell_path),
                    has("datalog-ambient-rng", cell_path),
                    has("datalog-dead-trait-hook", "Auth -> hk"),
                    has("datalog-kernel-record-registry-sync", &format!("norn.X{sys}")),
                ],
                [live && f[4], live && f[5], live && f[6], live && f[7], live && !f[3], live]
            );
        })
        .settings(
            Settings::new()
                .test_cases(16)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
