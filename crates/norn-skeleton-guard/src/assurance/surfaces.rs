use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;
use syn::{Attribute, Expr, Item, Lit, Meta, Visibility};

use crate::cli_compat;
use crate::production_ast::{ModuleGraph, name, production, source_crate};
use crate::route_authz::{self, Routes};
use crate::workspace_policy::read;
use crate::{Violation, violation};

use super::{CONTRACTS, Contracts};

const CLI: &str = "crates/norn-cli/src/main.rs";
const MCP: &str = "crates/norn-cli/src/mcp_tools.rs";
pub(super) const OPENAPI: &str = "sdks/openapi/norn-api.openapi.json";
const SDK: &str = "packages/norn-sdk/src/generated/norn-api.ts";
pub(super) const LEGACY_API: &str = "sdks/openapi/norn-api.legacy.openapi.json";
const LEGACY_SDK: &str = "packages/norn-sdk/src/legacy/generated/norn-api.ts";
type Operations = BTreeMap<String, String>;

#[derive(Default, Serialize)]
pub(super) struct Inventory {
    pub(super) entries: BTreeMap<String, String>,
    pub(super) dispatch_sites: BTreeMap<String, BTreeSet<String>>,
    #[serde(skip)]
    pub(super) dispatches: Vec<route_authz::Dispatch>,
    pub(super) commands: BTreeSet<String>,
    pub(super) client: Operations,
    pub(super) legacy_client: Operations,
    pub(super) legacy_committing_operations: BTreeSet<String>,
    pub(super) committing_operations: BTreeSet<String>,
    pub(super) client_only: BTreeSet<String>,
    pub(super) server_only: BTreeSet<String>,
}

fn syntax(root: &Path, path: &str) -> Result<syn::File, String> {
    syn::parse_file(&read(&root.join(path))?).map_err(|e| format!("{path}: {e}"))
}

fn commands(prefix: &str, cli: &cli_compat::Command, out: &mut BTreeSet<String>) {
    for (name, child) in &cli.subcommands {
        let path = format!("{prefix} {name}");
        commands(&path, child, out);
        out.insert(path);
    }
}

fn command_name(ident: &syn::Ident) -> String {
    let mut result = String::new();
    for c in name(ident).chars() {
        if c.is_uppercase() && !result.is_empty() {
            result.push('-');
        }
        result.push(c.to_ascii_lowercase());
    }
    result
}

fn cli(root: &Path, inventory: &mut Inventory) -> Result<(), String> {
    let snapshot: cli_compat::Command = serde_json::from_str(&read(&root.join(cli_compat::PATH))?)
        .map_err(|e| format!("{}: {e}", cli_compat::PATH))?;
    commands("cli", &snapshot, &mut inventory.commands);
    let parsed = syntax(root, CLI)?;
    let mut names = BTreeSet::new();
    for item in &parsed.items {
        if let Item::Enum(cmd) = item
            && cmd.ident == "Command"
            && production(&cmd.attrs)
        {
            for v in cmd.variants.iter().filter(|v| production(&v.attrs)) {
                let key = command_name(&v.ident);
                inventory.insert(format!("cli {key}"), CLI, &v.ident)?;
                names.insert(key);
            }
        }
    }
    if names.is_empty() || !snapshot.subcommands.keys().eq(&names) {
        return Err(format!(
            "{CLI}: Command variants disagree with {}",
            cli_compat::PATH
        ));
    }
    for key in &inventory.commands {
        inventory
            .entries
            .entry(key.clone())
            .or_insert_with(|| cli_compat::PATH.to_owned());
    }
    Ok(())
}

fn literal(expr: &Expr) -> Option<String> {
    if let Expr::Lit(e) = expr
        && let Lit::Str(s) = &e.lit
    {
        return Some(s.value());
    }
    None
}

fn mcp(root: &Path, inventory: &mut Inventory) -> Result<(), String> {
    let parsed = syntax(root, MCP)?;
    let mut catalog = BTreeSet::new();
    let mut specs = BTreeSet::new();
    for item in &parsed.items {
        let Item::Const(c) = item else { continue };
        if !production(&c.attrs) || (c.ident != "PLATFORM_TOOLS" && c.ident != "TOOL_SPECS") {
            continue;
        }
        let Expr::Reference(reference) = c.expr.as_ref() else {
            return Err(format!("{MCP}: unsupported catalog declaration"));
        };
        let Expr::Array(entries) = reference.expr.as_ref() else {
            return Err(format!("{MCP}: expected literal catalog"));
        };
        for entry in &entries.elems {
            if c.ident == "PLATFORM_TOOLS" {
                let tool = literal(entry).ok_or("expected literal MCP tool")?;
                if !catalog.insert(tool) {
                    return Err(format!("{MCP}: duplicate platform tool"));
                }
            } else {
                let Expr::Struct(s) = entry else {
                    return Err(format!("{MCP}: unsupported tool entry"));
                };
                let tool = s
                    .fields
                    .iter()
                    .find_map(|f| {
                        matches!(&f.member, syn::Member::Named(n) if n == "op")
                            .then(|| literal(&f.expr))
                            .flatten()
                    })
                    .ok_or("missing MCP operation")?;
                inventory.insert(format!("mcp {tool}"), MCP, &c.ident)?;
                specs.insert(tool);
            }
        }
    }
    if catalog.is_empty() || catalog != specs {
        return Err(format!(
            "{MCP}: exposed catalog differs from tool specifications"
        ));
    }
    Ok(())
}

fn wasm_name(attrs: &[Attribute], ident: &syn::Ident) -> Result<Option<String>, String> {
    let Some(export) = attrs.iter().find(|a| {
        a.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "wasm_bindgen")
    }) else {
        return Ok(None);
    };
    let mut result = name(ident);
    if let Meta::List(_) = &export.meta {
        export
            .parse_nested_meta(|meta| {
                if meta.path.is_ident("js_name") {
                    result = name(&meta.value()?.parse()?);
                    Ok(())
                } else {
                    Err(meta.error("unmodeled export attribute"))
                }
            })
            .map_err(|e| format!("WASM {ident}: {e}"))?;
    }
    Ok(Some(result))
}

fn cfg_matches(attrs: &[Attribute], feature: Option<&str>) -> bool {
    let mut cfgs = attrs.iter().filter(|a| a.path().is_ident("cfg"));
    let Some(cfg) = cfgs.next() else {
        return feature.is_none();
    };
    cfgs.next().is_none()
        && cfg.parse_args::<Meta>().is_ok_and(|value| {
            if let Meta::NameValue(kv) = value {
                kv.path.is_ident("feature")
                    && literal(&kv.value)
                        .as_deref()
                        .is_some_and(|f| Some(f) == feature)
            } else {
                false
            }
        })
}

pub(super) fn wasm_file(
    path: &str,
    prefix: &str,
    file: &syn::File,
    inventory: &mut Inventory,
) -> Result<(), String> {
    for item in &file.items {
        if let Item::Fn(f) = item
            && production(&f.attrs)
            && let Some(exported) = wasm_name(&f.attrs, &f.sig.ident)?
        {
            let feature = if prefix == "checker" {
                Some("checker")
            } else {
                (exported == "conformance").then_some("conformance")
            };
            if !matches!(f.vis, Visibility::Public(_)) || !cfg_matches(&f.attrs, feature) {
                return Err(format!(
                    "{path}: changed visibility or target for {exported}"
                ));
            }
            inventory.insert(format!("{prefix} {exported}"), path, &f.sig.ident)?;
        }
        if let Item::Impl(i) = item
            && production(&i.attrs)
            && i.attrs.iter().any(|a| a.path().is_ident("wasm_bindgen"))
        {
            let syn::Type::Path(t) = i.self_ty.as_ref() else {
                return Err(format!("{path}: unresolved exported type"));
            };
            let owner = t.path.get_ident().ok_or("unresolved exported type")?;
            for member in &i.items {
                if let syn::ImplItem::Fn(f) = member
                    && production(&f.attrs)
                    && matches!(f.vis, Visibility::Public(_))
                {
                    if !cfg_matches(&i.attrs, None) || !cfg_matches(&f.attrs, None) {
                        return Err(format!(
                            "{path}: conditional export {owner}.{}",
                            f.sig.ident
                        ));
                    }
                    let js =
                        wasm_name(&f.attrs, &f.sig.ident)?.unwrap_or_else(|| name(&f.sig.ident));
                    inventory.insert(format!("{prefix} {owner}.{js}"), path, &f.sig.ident)?;
                }
            }
        }
    }
    Ok(())
}

fn renames_actor(tree: &syn::UseTree) -> bool {
    match tree {
        syn::UseTree::Path(path) => renames_actor(&path.tree),
        syn::UseTree::Group(group) => group.items.iter().any(renames_actor),
        syn::UseTree::Rename(new) => {
            (new.ident == "Actor" || new.ident == "Handler") && new.rename != "_"
        }
        syn::UseTree::Name(_) | syn::UseTree::Glob(_) => false,
    }
}

pub(super) fn actor_file(
    path: &str,
    file: &syn::File,
    inventory: &mut Inventory,
) -> Result<(), String> {
    actor_items(path, &file.items, inventory)
}

fn actor_items(path: &str, items: &[Item], inventory: &mut Inventory) -> Result<(), String> {
    for item in items {
        if let Item::Mod(module) = item
            && production(&module.attrs)
            && let Some((_, inner)) = &module.content
        {
            actor_items(path, inner, inventory)?;
        }
        if let Item::Use(import) = item
            && production(&import.attrs)
            && renames_actor(&import.tree)
        {
            return Err(format!(
                "{path}: an actor trait is imported under another name"
            ));
        }
        let Item::Impl(i) = item else { continue };
        let Some((_, interface, _)) = &i.trait_ else {
            continue;
        };
        if !production(&i.attrs)
            || !interface
                .segments
                .last()
                .is_some_and(|s| s.ident == "Actor" || s.ident == "Handler")
        {
            continue;
        }
        let syn::Type::Path(t) = i.self_ty.as_ref() else {
            return Err(format!("{path}: unsupported actor type"));
        };
        let owner = t.path.get_ident().ok_or("unresolved actor type")?;
        let action = handled(path, interface)?;
        for method in &i.items {
            let syn::ImplItem::Fn(f) = method else {
                continue;
            };
            if !production(&f.attrs) {
                continue;
            }
            let entry = format!("actor {owner}.{}", f.sig.ident);
            if let Some(action) = &action {
                inventory.insert(format!("{entry}<{action}>"), path, &f.sig.ident)?;
                if inventory.entries.contains_key(&entry) {
                    continue;
                }
            }
            inventory.insert(entry, path, &f.sig.ident)?;
        }
    }
    Ok(())
}

fn handled(path: &str, interface: &syn::Path) -> Result<Option<String>, String> {
    let unresolved = || format!("{path}: unresolved actor action");
    let last = interface.segments.last().ok_or_else(unresolved)?;
    if last.ident != "Handler" {
        return Ok(None);
    }
    let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return Err(unresolved());
    };
    let mut arguments = arguments.args.iter();
    let (Some(syn::GenericArgument::Type(syn::Type::Path(action))), None) =
        (arguments.next(), arguments.next())
    else {
        return Err(unresolved());
    };
    let action = action.path.segments.last().ok_or_else(unresolved)?;
    if !action.arguments.is_none() {
        return Err(unresolved());
    }
    Ok(Some(action.ident.to_string()))
}

fn screens(root: &Path, inventory: &mut Inventory) -> Result<(), String> {
    for item in walkdir::WalkDir::new(root.join("apps/studio/exact")) {
        let item = item.map_err(|e| e.to_string())?;
        let rel = item.path().strip_prefix(root).map_err(|e| e.to_string())?;
        let Some(screen) = rel.to_str().and_then(|s| s.strip_suffix(".screen.ts")) else {
            continue;
        };
        if !item.file_type().is_file() {
            return Err(format!("{screen}: expected screen source"));
        }
        inventory
            .entries
            .insert(format!("screen {screen}"), rel.display().to_string());
    }
    Ok(())
}

fn dispatch(inventory: &mut Inventory, routes: &Routes, graph: &ModuleGraph<'_>) {
    for path in graph.production_files().keys().copied() {
        let Some(file) = graph.file(path) else {
            continue;
        };
        inventory
            .dispatches
            .extend(file.facts.route_dispatches.iter().cloned());
        for site in &file.facts.route_dispatches {
            for (method, template) in routes.keys() {
                if site.method.as_ref().is_none_or(|m| m == method)
                    && route_authz::template_matches(template, &site.path)
                {
                    inventory
                        .dispatch_sites
                        .entry(format!("{method} {template}"))
                        .or_default()
                        .insert(format!("{}:{}", path.display(), site.line));
                }
            }
        }
    }
}

pub(super) fn api(raw: &str) -> Result<(Operations, BTreeSet<String>), String> {
    let doc: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("{OPENAPI}: {e}"))?;
    let paths = doc
        .get("paths")
        .and_then(serde_json::Value::as_object)
        .ok_or("OpenAPI: no paths")?;
    let mut operations = Operations::new();
    let mut ids = BTreeSet::new();
    let mut committing = BTreeSet::new();
    for (path, body) in paths {
        let methods = body.as_object().ok_or("malformed OpenAPI path")?;
        let writes = methods
            .get("x-norn-commits")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("{OPENAPI}: missing commit metadata for {path}"))?;
        for entry in writes {
            let verb = entry
                .as_str()
                .ok_or("commit metadata must name HTTP verbs")?;
            if methods
                .get(verb)
                .is_none_or(|op| op.get("operationId").is_none())
                || !committing.insert(format!("{} {path}", verb.to_ascii_uppercase()))
            {
                return Err(format!(
                    "{OPENAPI}: unknown or duplicate commit operation {verb} {path}"
                ));
            }
        }
        for (verb, op) in methods {
            if matches!(
                verb.as_str(),
                "parameters" | "description" | "servers" | "summary" | "x-norn-commits"
            ) {
                continue;
            }
            let id = op
                .get("operationId")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("{OPENAPI}: unresolved operation {verb} {path}"))?;
            let key = format!("{} {path}", verb.to_ascii_uppercase());
            if !ids.insert(id) || operations.insert(key, id.to_owned()).is_some() {
                return Err(format!("{OPENAPI}: duplicate operation {verb} {path}"));
            }
        }
    }
    if operations.is_empty() {
        return Err(format!("{OPENAPI}: empty operation set"));
    }
    Ok((operations, committing))
}

pub(super) fn client(raw: &str) -> Result<Operations, String> {
    let (_, after) = raw
        .split_once("export interface paths {")
        .ok_or("SDK paths not found")?;
    let (body, _) = after.split_once("\n}").ok_or("SDK paths have no end")?;
    let mut operations = Operations::new();
    let mut path = None;
    for line in body.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(key) = line.strip_suffix(": {") {
            let value: String = serde_json::from_str(key).map_err(|e| format!("{SDK}: {e}"))?;
            if !value.starts_with('/') || path.replace(value).is_some() {
                return Err(format!("{SDK}: malformed path"));
            }
        } else if line == "}" {
            path.take().ok_or("unexpected end of SDK path")?;
        } else if let Some((verb, tail)) = line.split_once(": operations[") {
            let id: String =
                serde_json::from_str(tail.strip_suffix(']').ok_or("malformed SDK operation")?)
                    .map_err(|e| format!("{SDK}: {e}"))?;
            let route = path.as_deref().ok_or("operation outside SDK path")?;
            let key = format!("{} {route}", verb.to_ascii_uppercase());
            if operations.insert(key, id).is_some() {
                return Err(format!("{SDK}: duplicate operation {verb} {route}"));
            }
        } else if !(line.starts_with("parameters: {") || line.ends_with("?: never")) {
            return Err(format!("{SDK}: unsupported generated path member {line}"));
        }
    }
    if path.is_some() || operations.is_empty() {
        return Err(format!("{SDK}: missing or incomplete paths"));
    }
    Ok(operations)
}

fn generated_client(
    root: &Path,
    sdk: &str,
    api_path: &str,
    expected: &Operations,
    out: &mut Vec<Violation>,
) -> Result<Operations, String> {
    let found = client(&read(&root.join(sdk))?).map_err(|error| error.replace(SDK, sdk))?;
    for key in expected
        .keys()
        .chain(found.keys().filter(|key| !expected.contains_key(*key)))
    {
        if expected.get(key) != found.get(key) {
            out.push(violation(
                "client-operation",
                format!("{sdk}: {key} differs from {api_path}"),
            ));
        }
    }
    Ok(found)
}

impl Inventory {
    fn insert(&mut self, key: String, path: &str, ident: &syn::Ident) -> Result<(), String> {
        let source = format!("{path}:{}", ident.span().start().line);
        if self.entries.contains_key(&key) {
            return Err(format!("{path}: duplicate entry {key}"));
        }
        self.entries.insert(key, source);
        Ok(())
    }

    pub(super) fn scan(
        root: &Path,
        graph: &ModuleGraph<'_>,
        out: &mut Vec<Violation>,
    ) -> Result<Self, String> {
        let mut inventory = Self::default();
        let routes = route_authz::validate_table(&syntax(root, route_authz::TABLE)?, out);
        let (expected, committing) = api(&read(&root.join(OPENAPI))?)?;
        inventory.committing_operations = committing;
        let mut server = BTreeSet::new();
        for ((method, path), (auth, effect)) in &routes {
            let route = format!("{method} {path}");
            inventory.entries.insert(
                format!("{route} {auth} {effect}"),
                route_authz::TABLE.to_owned(),
            );
            if expected.contains_key(&route)
                && inventory.committing_operations.contains(&route) != (effect == "Commits")
            {
                out.push(violation(
                    "client-effect",
                    format!(
                        "{OPENAPI}: {route} commit classification disagrees with {}",
                        route_authz::TABLE
                    ),
                ));
            }
            server.insert(route);
        }
        dispatch(&mut inventory, &routes, graph);
        cli(root, &mut inventory)?;
        mcp(root, &mut inventory)?;
        screens(root, &mut inventory)?;
        for path in graph.production_files().keys().copied() {
            let prefix = match source_crate(path) {
                Some("norn-cell-rivet") => {
                    let source = path.to_string_lossy();
                    actor_file(&source, &syntax(root, &source)?, &mut inventory)?;
                    continue;
                }
                Some("norn-checker-wasm") => "checker",
                Some("norn-cell-wasm") => "replica",
                _ => continue,
            };
            let raw = read(&root.join(path))?;
            if raw.contains("wasm_bindgen") {
                let file = syn::parse_file(&raw).map_err(|e| e.to_string())?;
                wasm_file(&path.to_string_lossy(), prefix, &file, &mut inventory)?;
            }
        }
        inventory.client = generated_client(root, SDK, OPENAPI, &expected, out)?;
        let (legacy, writes) = api(&read(&root.join(LEGACY_API))?)
            .map_err(|error| error.replace(OPENAPI, LEGACY_API))?;
        inventory.legacy_client = generated_client(root, LEGACY_SDK, LEGACY_API, &legacy, out)?;
        inventory.legacy_committing_operations = writes;
        for operation in inventory.client.values() {
            inventory
                .entries
                .insert(format!("sdk {operation}"), SDK.to_owned());
        }
        let operations: BTreeSet<_> = expected.into_keys().collect();
        inventory.server_only = server.difference(&operations).cloned().collect();
        inventory.client_only = operations.difference(&server).cloned().collect();
        Ok(inventory)
    }

    pub(super) fn reconcile(&self, contracts: &Contracts, out: &mut Vec<Violation>) {
        let mut promised = BTreeSet::new();
        for (id, feature) in &contracts.features {
            for entry in &feature.entries {
                if !promised.insert(entry) {
                    out.push(violation(
                        "duplicate-entry",
                        format!("{CONTRACTS}: {entry} assigned more than once"),
                    ));
                }
                if !self.entries.contains_key(entry) {
                    out.push(violation(
                        "missing-entry",
                        format!("{CONTRACTS}: {id} requires {entry}"),
                    ));
                }
            }
        }
        for (key, source) in &self.entries {
            if !promised.contains(key) {
                out.push(violation(
                    "unregistered-entry",
                    format!("{source}: {key} has no independent contract"),
                ));
            }
        }
    }
}
