#![doc = " Fast consistency checks for checker diagnostic records and CLI snapshots."]

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{Violation, violation};

const GUARD: &str = "diagnostic-registry";
const CODES: &str = "crates/norn-checker/conformance/diagnostics";
const CODES_MOD: &str = "crates/norn-checker/conformance/diagnostics/mod.rs";
const GUIDANCE: &str = "crates/norn-checker/conformance/diagnostic-guidance.json";
const ENGLISH: &str = "crates/norn-checker/conformance/messages/en.json";
const ARABIC: &str = "crates/norn-checker/conformance/messages/ar.json";
const CLI_SNAPSHOT: &str = "tools/norn-ts/generated/diagnostics.json";
const NON_CODES: &str = "crates/norn-checker/tests/non_code_literals.baseline.json";

fn read_json(root: &Path, path: &str) -> Result<Value, String> {
    serde_json::from_str(&fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}"))?)
        .map_err(|e| format!("{path}: {e}"))
}

fn read_ast(root: &Path, path: &str) -> Result<syn::File, String> {
    syn::parse_file(&fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}"))?)
        .map_err(|e| format!("{path}: {e}"))
}

fn jstr<'a>(v: &'a Value, field: &str) -> Option<&'a str> {
    v.get(field).and_then(Value::as_str)
}

fn msg(out: &mut Vec<Violation>, path: &str, detail: impl AsRef<str>) {
    out.push(violation(GUARD, format!("{path}: {}", detail.as_ref())));
}

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let p = entry.map_err(|e| e.to_string())?.path();
        if p.is_dir() {
            rust_files(&p, files)?;
        } else if p.extension().is_some_and(|e| e == "rs") {
            files.push(p);
        }
    }
    Ok(())
}

fn is_code_seg(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn unwrap_ref(mut expr: &syn::Expr) -> &syn::Expr {
    while let syn::Expr::Reference(r) = expr {
        expr = &r.expr;
    }
    expr
}

fn path_pair(expr: &syn::Expr) -> Option<(String, String)> {
    let syn::Expr::Path(p) = expr else {
        return None;
    };
    if p.qself.is_some() || p.path.leading_colon.is_some() || p.path.segments.len() != 2 {
        return None;
    }
    let mut segs = p.path.segments.iter();
    let (a, b) = (segs.next()?, segs.next()?);
    (a.arguments.is_empty() && b.arguments.is_empty())
        .then(|| (a.ident.to_string(), b.ident.to_string()))
}

fn str_lit(expr: &syn::Expr) -> Option<String> {
    if let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Str(s),
        ..
    }) = expr
    {
        Some(s.value())
    } else {
        None
    }
}

fn declared_modules(root: &Path, out: &mut Vec<Violation>) -> Result<Vec<String>, String> {
    let syntax = read_ast(root, CODES_MOD)?;
    let (mut mods, mut groups, mut seen, mut found) =
        (BTreeSet::new(), Vec::new(), BTreeSet::new(), false);
    for item in &syntax.items {
        if let syn::Item::Mod(d) = item
            && d.content.is_none()
        {
            mods.insert(d.ident.to_string());
        } else if let syn::Item::Const(d) = item
            && d.ident == "GROUPS"
        {
            found = true;
            let syn::Expr::Array(arr) = unwrap_ref(&d.expr) else {
                msg(out, CODES_MOD, "GROUPS must be a slice of module CODES");
                continue;
            };
            for elem in &arr.elems {
                if let Some((m, c)) = path_pair(elem)
                    && c == "CODES"
                {
                    if seen.insert(m.clone()) {
                        groups.push(m);
                    } else {
                        msg(out, CODES_MOD, format!("duplicate group {m}::CODES"));
                    }
                } else {
                    msg(
                        out,
                        CODES_MOD,
                        "GROUPS entries must reference `<module>::CODES`",
                    );
                }
            }
        }
    }
    if !found {
        msg(out, CODES_MOD, "missing GROUPS constant");
    }
    let mut disk = BTreeSet::new();
    for entry in fs::read_dir(root.join(CODES)).map_err(|e| format!("{CODES}: {e}"))? {
        let p = entry.map_err(|e| e.to_string())?.path();
        let rel = p
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .display()
            .to_string();
        if !p.is_file() || p.extension().is_none_or(|e| e != "rs") {
            msg(out, &rel, "unexpected non-Rust entry in diagnostics");
        } else if let Some(stem) = p.file_stem().and_then(std::ffi::OsStr::to_str) {
            if stem != "mod" {
                disk.insert(stem.to_owned());
            }
        } else {
            msg(out, &rel, "invalid diagnostic module filename");
        }
    }
    for n in &disk {
        if !mods.contains(n) || !seen.contains(n) {
            msg(
                out,
                CODES_MOD,
                format!("{n}.rs must be declared and listed in GROUPS"),
            );
        }
    }
    for n in mods.iter().filter(|n| !seen.contains(*n)) {
        msg(
            out,
            CODES_MOD,
            format!("declared module {n} missing from GROUPS"),
        );
    }
    for n in groups.iter().filter(|n| !mods.contains(*n)) {
        msg(
            out,
            CODES_MOD,
            format!("GROUPS entry {n}::CODES has no mod {n};"),
        );
    }
    Ok(groups)
}

fn validate_decl(
    fields: (&str, &str, &str, &str, &str),
    valid: bool,
    rel: &str,
    out: &mut Vec<Violation>,
) -> Value {
    let (code, tier, severity, text, since) = fields;
    if !valid
        || code.split('.').count() != 3
        || !code.split('.').all(is_code_seg)
        || !matches!(tier, "T0" | "T1" | "T2" | "T3" | "T4" | "T5" | "T6" | "T7")
        || text.trim().is_empty()
        || since.trim().is_empty()
    {
        msg(
            out,
            rel,
            format!("{code}: invalid code identity or diagnostic metadata"),
        );
    }
    json!({ "code": code, "tier": tier, "severity": severity, "message": text, "since": since })
}

fn severity_str(name: &str) -> Option<&'static str> {
    match name {
        "Error" => Some("error"),
        "Warning" => Some("warning"),
        "Info" => Some("info"),
        _ => None,
    }
}

fn parse_macro_decls(
    tokens: &proc_macro2::TokenStream,
    rel: &str,
    out: &mut Vec<Violation>,
) -> Vec<Value> {
    struct Row {
        code: syn::LitStr,
        tier: syn::Ident,
        sev: syn::Ident,
        text: syn::LitStr,
        since: syn::LitStr,
    }
    struct Rows(Vec<Row>);
    impl syn::parse::Parse for Rows {
        fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
            let mut rows = Vec::new();
            while !input.is_empty() {
                let code: syn::LitStr = input.parse()?;
                let _ = input.parse::<syn::Token![,]>()?;
                let tier: syn::Ident = input.parse()?;
                let _ = input.parse::<syn::Token![,]>()?;
                let sev: syn::Ident = input.parse()?;
                let _ = input.parse::<syn::Token![,]>()?;
                let text: syn::LitStr = input.parse()?;
                let _ = input.parse::<syn::Token![,]>()?;
                let since: syn::LitStr = input.parse()?;
                let _ = input.parse::<syn::Token![;]>()?;
                rows.push(Row {
                    code,
                    tier,
                    sev,
                    text,
                    since,
                });
            }
            Ok(Self(rows))
        }
    }
    let Ok(Rows(rows)) = syn::parse2::<Rows>(tokens.clone()) else {
        msg(out, rel, "invalid decls! macro row syntax");
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|row| {
            let Some(sev) = severity_str(&row.sev.to_string()) else {
                msg(out, rel, format!("{}: invalid severity", row.code.value()));
                return None;
            };
            Some(validate_decl(
                (
                    &row.code.value(),
                    &row.tier.to_string(),
                    sev,
                    &row.text.value(),
                    &row.since.value(),
                ),
                true,
                rel,
                out,
            ))
        })
        .collect()
}

fn parse_decl(expr: &syn::Expr, rel: &str, out: &mut Vec<Violation>) -> Option<Value> {
    let syn::Expr::Struct(rec) = expr else {
        msg(out, rel, "expected CodeDecl struct literal");
        return None;
    };
    if rec.qself.is_some() || rec.rest.is_some() || !rec.path.is_ident("CodeDecl") {
        msg(out, rel, "expected plain CodeDecl struct literal");
        return None;
    }
    let (mut code, mut tier, mut severity, mut text, mut since, mut valid) =
        (None, None, None, None, None, true);
    for f in &rec.fields {
        let syn::Member::Named(id) = &f.member else {
            valid = false;
            continue;
        };
        match id.to_string().as_str() {
            "code" if code.is_none() => code = str_lit(&f.expr),
            "tier" if tier.is_none() => {
                tier = path_pair(&f.expr)
                    .filter(|(o, _)| o == "Tier")
                    .map(|(_, v)| v);
            }
            "severity" if severity.is_none() => {
                severity = path_pair(&f.expr)
                    .filter(|(o, _)| o == "Severity")
                    .and_then(|(_, v)| severity_str(&v));
            }
            "message" if text.is_none() => text = str_lit(&f.expr),
            "since" if since.is_none() => since = str_lit(&f.expr),
            _ => valid = false,
        }
    }
    let (Some(code), Some(tier), Some(severity), Some(text), Some(since)) =
        (code, tier, severity, text, since)
    else {
        msg(out, rel, "incomplete or invalid CodeDecl fields");
        return None;
    };
    Some(validate_decl(
        (&code, &tier, severity, &text, &since),
        valid,
        rel,
        out,
    ))
}

fn read_codes(root: &Path, out: &mut Vec<Violation>) -> Result<BTreeMap<String, Value>, String> {
    let mut codes = BTreeMap::new();
    for module in declared_modules(root, out)? {
        let rel = format!("{CODES}/{module}.rs");
        let syntax = read_ast(root, &rel)?;
        let mut found = false;
        let mut insert_val = |val: Value, out: &mut Vec<Violation>| {
            let Some(code) = jstr(&val, "code").map(str::to_owned) else {
                return;
            };
            match codes.entry(code) {
                Entry::Vacant(s) => {
                    s.insert(val);
                }
                Entry::Occupied(s) => msg(out, &rel, format!("duplicate code {}", s.key())),
            }
        };
        for item in &syntax.items {
            if let syn::Item::Macro(m) = item
                && m.mac.path.is_ident("decls")
            {
                if found {
                    msg(out, &rel, "duplicate CODES constant");
                    continue;
                }
                found = true;
                for val in parse_macro_decls(&m.mac.tokens, &rel, out) {
                    insert_val(val, out);
                }
                continue;
            }
            let syn::Item::Const(d) = item else { continue };
            if d.ident != "CODES" {
                continue;
            }
            if found {
                msg(out, &rel, "duplicate CODES constant");
                continue;
            }
            found = true;
            let syn::Expr::Array(arr) = unwrap_ref(&d.expr) else {
                msg(out, &rel, "CODES must be a slice of CodeDecl");
                continue;
            };
            for elem in &arr.elems {
                let Some(val) = parse_decl(elem, &rel, out) else {
                    continue;
                };
                insert_val(val, out);
            }
        }
        if !found {
            msg(out, &rel, "missing CODES constant");
        }
    }
    if codes.is_empty() {
        msg(out, CODES, "no diagnostic codes registered");
    }
    Ok(codes)
}

fn check_emissions(
    root: &Path,
    codes: &BTreeMap<String, Value>,
    out: &mut Vec<Violation>,
) -> Result<(), String> {
    let non_codes: BTreeSet<String> = read_json(root, NON_CODES)?
        .get("non_code_literals")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{NON_CODES}: missing non_code_literals array"))?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let mut files = Vec::new();
    for dir in ["crates/norn-checker/src", "crates/norn-ui-checker/src"] {
        rust_files(&root.join(dir), &mut files)?;
    }
    files.sort();
    let mut emitted = BTreeMap::<String, BTreeSet<String>>::new();
    for file in files
        .into_iter()
        .filter(|f| f.file_name().is_none_or(|n| n != "codes.rs"))
    {
        let rel = file
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .display()
            .to_string();
        for line in fs::read_to_string(&file)
            .map_err(|e| e.to_string())?
            .lines()
        {
            if line.starts_with("#[cfg(test)]") {
                break;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            let mut rest = line;
            while let Some((_, after)) = rest.split_once('"') {
                let Some((inside, tail)) = after.split_once('"') else {
                    break;
                };
                let parts: Vec<&str> = inside.split('.').collect();
                if parts.len() >= 3
                    && parts
                        .first()
                        .is_some_and(|p| p.as_bytes().first().is_some_and(u8::is_ascii_lowercase))
                    && parts.iter().all(|p| is_code_seg(p))
                    && !non_codes.contains(inside)
                {
                    emitted
                        .entry(inside.to_owned())
                        .or_default()
                        .insert(rel.clone());
                }
                rest = tail;
            }
        }
    }
    for (code, locs) in emitted {
        if !codes.contains_key(&code) {
            msg(
                out,
                locs.first().map_or(CODES, String::as_str),
                format!("emitted diagnostic {code} is unregistered"),
            );
        }
    }
    Ok(())
}

pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let mut out = Vec::new();
    let codes = read_codes(root, &mut out)?;
    let guide_val = read_json(root, GUIDANCE)?;
    let rows = guide_val
        .as_array()
        .ok_or_else(|| format!("{GUIDANCE}: expected an array"))?;
    let mut guidance = BTreeMap::new();
    for row in rows {
        let Some(code) = jstr(row, "code") else {
            msg(&mut out, GUIDANCE, "entry has no string code");
            continue;
        };
        if jstr(row, "fix").is_some_and(|v| !v.trim().is_empty())
            == jstr(row, "no_fix").is_some_and(|v| !v.trim().is_empty())
        {
            msg(
                &mut out,
                GUIDANCE,
                format!("{code}: supply exactly one non-empty fix or no_fix"),
            );
        }
        if !codes.contains_key(code) {
            msg(
                &mut out,
                GUIDANCE,
                format!("{code}: guidance has no diagnostic record"),
            );
        }
        if guidance.insert(code.to_owned(), row.clone()).is_some() {
            msg(&mut out, GUIDANCE, format!("{code}: duplicate guidance"));
        }
    }
    for code in codes.keys().filter(|c| !guidance.contains_key(*c)) {
        msg(
            &mut out,
            GUIDANCE,
            format!("{code}: diagnostic has no guidance"),
        );
    }
    let expected: Vec<_> = codes
        .iter()
        .filter_map(|(code, rec)| {
            let g = guidance.get(code)?;
            Some(json!({ "code": code, "tier": rec.get("tier"), "severity": rec.get("severity"), "message": rec.get("message"), "fix": g.get("fix"), "no_fix": g.get("no_fix") }))
        })
        .collect();
    if read_json(root, CLI_SNAPSHOT)? != json!({"codes": expected}) {
        msg(
            &mut out,
            CLI_SNAPSHOT,
            "generated CLI diagnostics do not match registered codes and guidance",
        );
    }
    let (en_val, ar_val) = (read_json(root, ENGLISH)?, read_json(root, ARABIC)?);
    let en = en_val
        .get("messages")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{ENGLISH}: missing messages"))?;
    let ar = ar_val
        .get("messages")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{ARABIC}: missing messages"))?;
    let keys: BTreeSet<_> = codes.keys().collect();
    if en.keys().collect::<BTreeSet<_>>() != keys || ar.keys().collect::<BTreeSet<_>>() != keys {
        msg(
            &mut out,
            ENGLISH,
            "English and Arabic diagnostic message keys must match registered codes",
        );
    }
    for (loc, msgs, path) in [("en", en, ENGLISH), ("ar", ar, ARABIC)] {
        for code in codes.keys() {
            if msgs
                .get(code)
                .and_then(|r| jstr(r, "message"))
                .is_none_or(|t| t.trim().is_empty())
            {
                msg(
                    &mut out,
                    path,
                    format!("{code}: missing or empty {loc} message"),
                );
            }
        }
    }
    check_emissions(root, &codes, &mut out)?;
    Ok(out)
}
