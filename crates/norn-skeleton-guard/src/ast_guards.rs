//! Single-pass production AST guard covering security, determinism, wire, money,
//! raw JSON bytes, kernel system record sync, and config syntax lints.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Expr, ImplItem, Item, Token, Type, Visibility};

use crate::laws::registry::{
    ALLOWED_ENV_READERS, ALLOWED_OUTBOX_WRITERS, ALLOWED_RNG_READERS, ALLOWED_WALL_CLOCK_READERS,
};
use crate::production_ast::{
    ModuleGraph, imports, name, node_is_production, production, source_crate,
};
use crate::{GUARD_CRATE, Violation, violation};

pub const RAW_JSON_BYTE_FNS: &[&str] =
    &["to_vec", "to_vec_pretty", "to_writer", "to_writer_pretty"];
pub const RAW_JSON_BYTES_OWNER: &str = "norn-canonical";

const DEF_SCOPE: &str = "crates/norn-cell/src/definition_scope.rs";
const SYS_TYPES: &str = "crates/norn-kernel/src/system_types.rs";
const KERNEL_KIND_REF: &str = "$KernelRecordKind";
const WIRE_USIZE_CRATES: [&str; 2] = ["norn-ir", "norn-canonical"];
const MONEY_WORDS: &str = "money currency accounting invoice clearing quantity billing ledger price amount fx settlement tax";

const FLAG_ENV: u8 = 1 << 0;
const FLAG_CLOCK: u8 = 1 << 1;
const FLAG_RNG: u8 = 1 << 2;
const FLAG_OUTBOX: u8 = 1 << 3;

const SCAN_FLOATS: u8 = 1 << 0;
const SCAN_WIRE: u8 = 1 << 1;
const SCAN_MONEY_MOD: u8 = 1 << 2;
const SCAN_RAW_JSON: u8 = 1 << 3;

const ALIAS_ENV: u8 = 1;
const ALIAS_CLOCK: u8 = 2;
const ALIAS_OFFSET: u8 = 3;
const ALIAS_RNG: u8 = 4;

pub(crate) fn monetary(path_or_module: &str) -> bool {
    path_or_module
        .split(['/', '_', '-', '.'])
        .any(|w| !w.is_empty() && MONEY_WORDS.split(' ').any(|m| m == w))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AstFacts {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) imports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) raw_json_calls: Vec<String>,
    #[serde(default)]
    pub(crate) flags: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) system_type_consts: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) reserved_kernel_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) float_types: Vec<(usize, String, bool)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) wire_usize: Vec<(usize, String, String)>,
}

fn is_kernel_type_literal(text: &str) -> bool {
    text.strip_prefix("norn.").is_some_and(|r| {
        r.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            && r.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
    })
}

fn derives_serde(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("derive")
            && a.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)
                .is_ok_and(|ps| {
                    ps.iter().any(|p| {
                        p.segments.last().is_some_and(|s| {
                            matches!(name(&s.ident).as_str(), "Serialize" | "Deserialize")
                        })
                    })
                })
    })
}

fn record_raw_json_segs(crates: &BTreeSet<String>, segs: &[String], out: &mut Vec<String>) {
    for pair in segs.windows(2) {
        if let [a, b] = pair
            && crates.contains(a)
            && RAW_JSON_BYTE_FNS.contains(&b.as_str())
        {
            out.push(format!("serde_json::{b}"));
        }
    }
}

pub fn raw_json_byte_calls(source: &str) -> Result<Vec<String>, syn::Error> {
    let file = syn::parse_file(source)?;
    let empty = BTreeSet::new();
    let mut pass = SinglePass {
        mode: SCAN_RAW_JSON,
        in_test: true,
        float_allows: &empty,
        serde_crates: BTreeSet::from(["serde_json".to_owned()]),
        ..SinglePass::empty(&empty)
    };
    pass.visit_file(&file);
    Ok(pass.facts.raw_json_calls)
}

struct SinglePass<'a> {
    mode: u8,
    in_test: bool,
    wire_owner: Option<String>,
    float_decl_line: usize,
    in_reserved: Option<bool>,
    float_allows: &'a BTreeSet<usize>,
    serde_crates: BTreeSet<String>,
    aliases: BTreeMap<String, u8>,
    reserved_refs: BTreeSet<String>,
    facts: AstFacts,
}

impl<'a> SinglePass<'a> {
    fn empty(float_allows: &'a BTreeSet<usize>) -> Self {
        Self {
            mode: 0,
            in_test: false,
            wire_owner: None,
            float_decl_line: 0,
            in_reserved: None,
            float_allows,
            serde_crates: BTreeSet::new(),
            aliases: BTreeMap::new(),
            reserved_refs: BTreeSet::new(),
            facts: AstFacts::default(),
        }
    }

    fn allows_float(&self, line: usize) -> bool {
        line != 0
            && (self.float_allows.contains(&line)
                || line
                    .checked_sub(1)
                    .is_some_and(|p| self.float_allows.contains(&p)))
    }

    fn record_use(&mut self, path: &[String], alias: &str) {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        if self.mode & SCAN_RAW_JSON != 0 {
            if refs.last() == Some(&"serde_json") {
                self.serde_crates.insert(alias.to_owned());
            }
            if let [.., prev, "*"] = refs.as_slice()
                && self.serde_crates.contains(*prev)
            {
                self.facts.raw_json_calls.push("serde_json::*".to_owned());
            } else {
                record_raw_json_segs(&self.serde_crates, path, &mut self.facts.raw_json_calls);
            }
        }
        if self.in_test {
            return;
        }
        if let Some(root) = path.first() {
            self.facts.imports.push(root.clone());
        }
        let rng = matches!(refs.first(), Some(&"rand" | &"getrandom"))
            || matches!(refs.last(), Some(&"thread_rng" | &"OsRng"));
        if rng {
            self.facts.flags |= FLAG_RNG;
        }
        match refs.as_slice() {
            ["std", "env"] => {
                self.aliases.insert(alias.to_owned(), ALIAS_ENV);
            }
            ["std", "env", f] | ["env", f]
                if matches!(*f, "var" | "var_os" | "vars" | "vars_os" | "*") =>
            {
                self.facts.flags |= FLAG_ENV;
            }
            [.., "time", "SystemTime"]
            | [.., "chrono", "Utc" | "Local"]
            | [.., "jiff", "Timestamp" | "Zoned"] => {
                self.aliases.insert(alias.to_owned(), ALIAS_CLOCK);
            }
            [.., "time", "OffsetDateTime"] => {
                self.aliases.insert(alias.to_owned(), ALIAS_OFFSET);
            }
            [.., "hash_map", "RandomState"] => {
                self.aliases.insert(alias.to_owned(), ALIAS_RNG);
            }
            _ => {}
        }
    }

    fn check_expr_path(&mut self, path: &syn::Path) {
        let segs: Vec<String> = path.segments.iter().map(|s| name(&s.ident)).collect();
        let refs: Vec<&str> = segs.iter().map(String::as_str).collect();
        if let Some(allow_kind) = self.in_reserved
            && let Some(&last) = refs.last()
        {
            if last.ends_with("_TYPE") {
                self.reserved_refs.insert(last.to_owned());
            } else if allow_kind
                && matches!(last, "from_name_ignore_ascii_case" | "from_name" | "ALL")
                && refs.contains(&"KernelRecordKind")
            {
                self.reserved_refs.insert(KERNEL_KIND_REF.to_owned());
            }
        }
        if matches!(refs.first(), Some(&"rand" | &"getrandom"))
            || matches!(refs.last(), Some(&"thread_rng" | &"OsRng"))
        {
            self.facts.flags |= FLAG_RNG;
        }
        if let [.., prev, last] = refs.as_slice() {
            let kind = self.aliases.get(*prev).copied();
            if (*prev == "env" || kind == Some(ALIAS_ENV))
                && matches!(*last, "var" | "var_os" | "vars" | "vars_os")
            {
                self.facts.flags |= FLAG_ENV;
            }
            let clock = (*last == "now"
                && (matches!(
                    *prev,
                    "SystemTime" | "Utc" | "Local" | "Timestamp" | "Zoned"
                ) || kind == Some(ALIAS_CLOCK)))
                || (matches!(*last, "now_utc" | "now_local")
                    && (*prev == "OffsetDateTime" || kind == Some(ALIAS_OFFSET)));
            if clock {
                self.facts.flags |= FLAG_CLOCK;
            }
            if matches!(*last, "new" | "default")
                && (*prev == "RandomState" || kind == Some(ALIAS_RNG))
            {
                self.facts.flags |= FLAG_RNG;
            }
        }
    }
}

macro_rules! scoped_visit {
    ($($method:ident : $ty:path),+ $(,)?) => {
        $(
            fn $method(&mut self, node: &'ast $ty) {
                let prev = self.in_test;
                if !node_is_production(node) {
                    self.in_test = true;
                }
                visit::$method(self, node);
                self.in_test = prev;
            }
        )+
    };
}

impl<'ast> Visit<'ast> for SinglePass<'_> {
    scoped_visit!(visit_item: Item, visit_expr: Expr, visit_impl_item: ImplItem, visit_trait_item: syn::TraitItem);

    fn visit_path(&mut self, node: &'ast syn::Path) {
        if self.mode & SCAN_RAW_JSON != 0 {
            let segs: Vec<String> = node.segments.iter().map(|s| s.ident.to_string()).collect();
            record_raw_json_segs(&self.serde_crates, &segs, &mut self.facts.raw_json_calls);
        }
        visit::visit_path(self, node);
    }

    fn visit_type_path(&mut self, node: &'ast syn::TypePath) {
        if !self.in_test
            && node.qself.is_none()
            && let Some(seg) = node.path.segments.last()
        {
            let (id, line) = (name(&seg.ident), seg.ident.span().start().line);
            if self.mode & SCAN_FLOATS != 0
                && matches!(id.as_str(), "f32" | "f64")
                && !self.allows_float(line)
                && !self.allows_float(self.float_decl_line)
            {
                self.facts
                    .float_types
                    .push((line, id.clone(), self.mode & SCAN_MONEY_MOD != 0));
            }
            if let Some(owner) = &self.wire_owner
                && matches!(id.as_str(), "usize" | "isize")
            {
                self.facts.wire_usize.push((line, owner.clone(), id));
            }
        }
        visit::visit_type_path(self, node);
    }

    fn visit_field(&mut self, node: &'ast syn::Field) {
        let (pt, pl) = (self.in_test, self.float_decl_line);
        if !production(&node.attrs) {
            self.in_test = true;
        }
        self.float_decl_line = node.ident.as_ref().map_or(0, |i| i.span().start().line);
        visit::visit_field(self, node);
        (self.in_test, self.float_decl_line) = (pt, pl);
    }

    fn visit_variant(&mut self, node: &'ast syn::Variant) {
        let prev = self.in_test;
        if !production(&node.attrs) {
            self.in_test = true;
        }
        visit::visit_variant(self, node);
        self.in_test = prev;
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        let prev = self.mode;
        if monetary(&node.ident.to_string()) {
            self.mode |= SCAN_MONEY_MOD;
        }
        visit::visit_item_mod(self, node);
        self.mode = prev;
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        imports(&item.tree, &mut Vec::new(), &mut |path, alias| {
            self.record_use(path, alias);
        });
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        if self.mode & SCAN_RAW_JSON != 0
            && item.ident == "serde_json"
            && let Some((_, rename)) = &item.rename
        {
            self.serde_crates.insert(rename.to_string());
        }
        if !self.in_test {
            let id = name(&item.ident);
            self.facts.imports.push(id.clone());
            if matches!(id.as_str(), "rand" | "getrandom") {
                self.facts.flags |= FLAG_RNG;
            }
        }
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if !self.in_test && matches!(item.vis, Visibility::Public(_)) {
            let id = name(&item.ident);
            if id.ends_with("_TYPE")
                && let Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(lit),
                    ..
                }) = item.expr.as_ref()
                && is_kernel_type_literal(&lit.value())
            {
                self.facts.system_type_consts.push((id, lit.value()));
            }
        }
        visit::visit_item_const(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let prev = self.in_reserved;
        if !self.in_test && name(&item.sig.ident) == "is_reserved_kernel_name" {
            self.in_reserved = Some(true);
        }
        visit::visit_item_fn(self, item);
        self.in_reserved = prev;
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let is_kind = !self.in_test
            && matches!(item.self_ty.as_ref(), Type::Path(tp) if tp.path.segments.last().is_some_and(|s| name(&s.ident) == "KernelRecordKind"));
        let prev = self.in_reserved;
        for m in &item.items {
            self.in_reserved =
                if is_kind && matches!(m, ImplItem::Fn(f) if name(&f.sig.ident) == "as_str") {
                    Some(false)
                } else {
                    prev
                };
            self.visit_impl_item(m);
        }
        self.in_reserved = prev;
    }

    fn visit_item_struct(&mut self, node: &'ast syn::ItemStruct) {
        let prev = self.wire_owner.take();
        if !self.in_test && self.mode & SCAN_WIRE != 0 && derives_serde(&node.attrs) {
            self.wire_owner = Some(name(&node.ident));
        }
        visit::visit_item_struct(self, node);
        self.wire_owner = prev;
    }

    fn visit_item_enum(&mut self, node: &'ast syn::ItemEnum) {
        let prev = self.wire_owner.take();
        if !self.in_test && self.mode & SCAN_WIRE != 0 && derives_serde(&node.attrs) {
            self.wire_owner = Some(name(&node.ident));
        }
        visit::visit_item_enum(self, node);
        self.wire_owner = prev;
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if !self.in_test && node.qself.is_none() {
            self.check_expr_path(&node.path);
        }
        visit::visit_expr_path(self, node);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if !self.in_test
            && call.args.is_empty()
            && let Expr::Path(f) = call.func.as_ref()
            && f.qself.is_none()
            && f.path.segments.len() == 1
            && f.path
                .segments
                .first()
                .is_some_and(|s| name(&s.ident) == "rng")
        {
            self.facts.flags |= FLAG_RNG;
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.mode & SCAN_RAW_JSON != 0 {
            let compact: String = mac
                .tokens
                .to_string()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let sep = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            for krate in &self.serde_crates {
                for func in RAW_JSON_BYTE_FNS {
                    let needle = format!("{krate}::{func}");
                    for (start, _) in compact.match_indices(&needle) {
                        let before = compact.get(..start).and_then(|s| s.chars().next_back());
                        let after = compact
                            .get(start.saturating_add(needle.len())..)
                            .and_then(|s| s.chars().next());
                        if sep(before) && sep(after) {
                            self.facts
                                .raw_json_calls
                                .push(format!("serde_json::{func}"));
                        }
                    }
                }
            }
        }
        visit::visit_macro(self, mac);
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        if self.in_test {
            return;
        }
        let val = lit.value();
        if self.in_reserved.is_some() && is_kernel_type_literal(&val) {
            self.reserved_refs.insert(val.clone());
        }
        if self.facts.flags & FLAG_OUTBOX == 0
            && (val.contains("_norn_outbox") || val.contains("{OUTBOX}"))
        {
            let u = val.to_ascii_uppercase();
            if u.contains("UPDATE ") || u.contains("INSERT ") || u.contains("DELETE ") {
                self.facts.flags |= FLAG_OUTBOX;
            }
        }
    }
}

pub(crate) fn scan_file(path: &Path, text: &str, syntax: &syn::File) -> AstFacts {
    let krate = source_crate(path);
    let is_prod = production(&syntax.attrs) && krate.is_some();
    let mut mode = 0u8;
    if is_prod {
        if krate.is_some_and(|k| !matches!(k, GUARD_CRATE | "norn-testkit"))
            && (text.contains("f32") || text.contains("f64"))
        {
            mode |= SCAN_FLOATS;
        }
        if krate.is_some_and(|k| WIRE_USIZE_CRATES.contains(&k)) {
            mode |= SCAN_WIRE;
        }
    }
    let mut serde_crates = BTreeSet::new();
    if text.contains("serde_json") {
        mode |= SCAN_RAW_JSON;
        serde_crates.insert("serde_json".to_owned());
    }
    let float_allows: BTreeSet<usize> = if mode & SCAN_FLOATS != 0 {
        text.lines()
            .enumerate()
            .filter(|(_, l)| l.contains("norn-guard: allow-float"))
            .map(|(i, _)| i.saturating_add(1))
            .collect()
    } else {
        BTreeSet::new()
    };
    let mut pass = SinglePass {
        mode,
        in_test: !is_prod,
        float_allows: &float_allows,
        serde_crates,
        ..SinglePass::empty(&float_allows)
    };
    pass.visit_file(syntax);
    pass.facts.imports.sort_unstable();
    pass.facts.imports.dedup();
    pass.facts.reserved_kernel_refs = pass.reserved_refs.into_iter().collect();
    pass.facts
}

fn check_kernel_sync(
    const_to_type: &BTreeMap<&str, &str>,
    kernel_types: &BTreeSet<&str>,
    kind_refs: &BTreeSet<&str>,
    def_refs: &[&str],
    out: &mut Vec<Violation>,
) {
    let mut reserved = BTreeSet::new();
    for &r in def_refs {
        let items: Vec<&str> = if r == KERNEL_KIND_REF {
            kind_refs.iter().copied().collect()
        } else {
            vec![r]
        };
        for item in items {
            if item.starts_with("norn.") {
                reserved.insert(item);
            } else if let Some(&ty) = const_to_type.get(item) {
                reserved.insert(ty);
            }
        }
    }
    for &ty in kernel_types {
        if !reserved.contains(ty) {
            let m = format!("{DEF_SCOPE}: `{ty}` missing from `is_reserved_kernel_name`");
            out.push(violation("kernel-record-registry-sync", m));
        }
    }
}

pub(crate) fn check_production_ast(
    root: &Path,
    summaries: &crate::ci::cache::Summaries,
    graph: &ModuleGraph<'_>,
) -> Vec<Violation> {
    let mut out = Vec::new();
    for (rel, sum) in summaries {
        let parts: Vec<&str> = rel
            .components()
            .filter_map(|p| {
                if let Component::Normal(s) = p {
                    s.to_str()
                } else {
                    None
                }
            })
            .collect();
        if matches!(parts.as_slice(), ["crates", k, "src", ..] if *k != RAW_JSON_BYTES_OWNER) {
            for c in &sum.facts.ast.raw_json_calls {
                out.push(violation(
                    "raw-json-bytes",
                    format!("{}: {c}", root.join(rel).display()),
                ));
            }
        }
    }
    let mut const_to_type = BTreeMap::new();
    let mut kernel_types = BTreeSet::new();
    let mut kind_refs = BTreeSet::new();
    let mut def_refs = Vec::new();
    for (&rel, &scoped_money) in graph.production_files() {
        let (Some(sum), Some(krate)) = (graph.file(rel), source_crate(rel)) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let ast = &sum.facts.ast;
        let test_stem = rel_str.ends_with("_tests.rs")
            || rel_str.ends_with("_test.rs")
            || rel_str.ends_with("/tests.rs");
        if krate != GUARD_CRATE && !test_stem {
            let ambient = [
                (
                    FLAG_ENV,
                    ALLOWED_ENV_READERS,
                    "no-ambient-env",
                    "ambient env read",
                ),
                (
                    FLAG_CLOCK,
                    ALLOWED_WALL_CLOCK_READERS,
                    "no-ambient-wall-clock",
                    "ambient wall-clock",
                ),
                (
                    FLAG_RNG,
                    ALLOWED_RNG_READERS,
                    "no-ambient-rng",
                    "ambient RNG",
                ),
                (
                    FLAG_OUTBOX,
                    ALLOWED_OUTBOX_WRITERS,
                    "outbox-write-boundary",
                    "outbox SQL write",
                ),
            ];
            for (bit, allowed, rule, detail) in ambient {
                if ast.flags & bit != 0 && !allowed.contains(&rel_str.as_str()) {
                    out.push(violation(rule, format!("{rel_str}: forbidden {detail}")));
                }
            }
        }
        if matches!(krate, "norn-kernel" | "norn-cell") {
            for (id, ty) in &ast.system_type_consts {
                const_to_type.insert(id.as_str(), ty.as_str());
                kernel_types.insert(ty.as_str());
            }
            if rel_str == SYS_TYPES {
                kind_refs.extend(ast.reserved_kernel_refs.iter().map(String::as_str));
            }
            if rel_str == DEF_SCOPE {
                def_refs.extend(ast.reserved_kernel_refs.iter().map(String::as_str));
            }
        }
        for (line, ty, in_mod) in &ast.float_types {
            if scoped_money || *in_mod {
                out.push(violation(
                    "no-float-money",
                    format!("{rel_str}:{line}: `{ty}` in monetary mod"),
                ));
            }
        }
        for (line, owner, ty) in &ast.wire_usize {
            let m = format!("{rel_str}:{line}: `{ty}` in wire type `{owner}`");
            out.push(violation("no-wire-usize", m));
        }
    }
    check_kernel_sync(
        &const_to_type,
        &kernel_types,
        &kind_refs,
        &def_refs,
        &mut out,
    );
    out
}

pub fn lint_config(root: &Path, paths: &[PathBuf]) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for path in paths {
        let kind = path.extension().and_then(std::ffi::OsStr::to_str);
        if !matches!(kind, Some("json" | "toml")) {
            continue;
        }
        let src = crate::workspace_policy::read(&root.join(path))?;
        let err = match kind {
            Some("json") => serde_json::from_str::<serde_json::Value>(&src)
                .err()
                .map(|e| e.to_string()),
            _ => toml::from_str::<toml::Table>(&src)
                .err()
                .map(|e| e.to_string()),
        };
        if let Some(err) = err {
            findings.push(violation(
                "invalid-config",
                format!("{}: {err}", path.display()),
            ));
        }
    }
    Ok(findings)
}
