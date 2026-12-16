#![doc = " `RivetKit` channel gate: a `RivetKit` change ships only with a Norn storage version bump."]

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

const LOCK: &str = "crates/norn-cell-rivet/Cargo.lock";
const CONFIG: &str = "crates/norn-cell-rivet/src/config.rs";
const RELEASE: &str = "crates/norn-cell/src/engine_release.rs";
const CRATES: [&str; 2] = ["rivetkit", "rivetkit-core"];
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PrePart {
    Numeric(u64),
    Alpha(String),
}
type SemVer = (u64, u64, u64, bool, Vec<PrePart>);

fn parse_semver(version: &str, loc: &str) -> Result<SemVer, String> {
    let bad = || format!("{loc}: {version:?} is not SemVer");
    let ok_id = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    };
    let no_build = match version.split_once('+') {
        Some((h, b)) if ok_id(b) => h,
        Some(_) => return Err(bad()),
        None => version,
    };
    let (core, pre_raw) = match no_build.split_once('-') {
        Some((c, p)) if ok_id(p) => (c, Some(p)),
        Some(_) => return Err(bad()),
        None => (no_build, None),
    };
    let nums: Vec<u64> = core
        .split('.')
        .map(|raw| {
            if raw.is_empty()
                || !raw.bytes().all(|b| b.is_ascii_digit())
                || (raw.len() > 1 && raw.starts_with('0'))
            {
                return Err(bad());
            }
            raw.parse().map_err(|_err| bad())
        })
        .collect::<Result<_, _>>()?;
    let &[maj, min, pat] = nums.as_slice() else {
        return Err(bad());
    };
    let pre = match pre_raw {
        None => Vec::new(),
        Some(raw) => raw
            .split('.')
            .map(|p| {
                if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
                    p.parse::<u64>().map(PrePart::Numeric).map_err(|_err| bad())
                } else {
                    Ok(PrePart::Alpha(p.to_owned()))
                }
            })
            .collect::<Result<_, _>>()?,
    };
    Ok((maj, min, pat, pre_raw.is_none(), pre))
}

struct TreeState {
    lock: BTreeMap<String, (String, String)>,
    version: String,
    entries: Vec<(String, u32)>,
    storage: u32,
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

fn u32_lit(expr: &syn::Expr) -> Option<u32> {
    if let syn::Expr::Lit(syn::ExprLit {
        lit: syn::Lit::Int(i),
        ..
    }) = expr
    {
        i.base10_parse().ok()
    } else {
        None
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "parses lock, channel, and release version in one pass"
)]
fn load_tree(
    read: impl Fn(&str) -> Result<Option<String>, String>,
    loc: &str,
) -> Result<Option<TreeState>, String> {
    let Some(lock_text) = read(LOCK)? else {
        return Ok(None);
    };
    let (Some(cfg), Some(rel)) = (read(CONFIG)?, read(RELEASE)?) else {
        return Err(format!(
            "{loc}: {LOCK} exists without {CONFIG} or {RELEASE}"
        ));
    };
    let table: toml::Table = lock_text
        .parse()
        .map_err(|e| format!("{loc}: {LOCK}: {e}"))?;
    let pkgs = table
        .get("package")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut lock = BTreeMap::new();
    for name in CRATES {
        let hits: Vec<_> = pkgs
            .iter()
            .filter_map(toml::Value::as_table)
            .filter(|p| p.get("name").and_then(toml::Value::as_str) == Some(name))
            .collect();
        let [e] = hits.as_slice() else {
            return Err(format!("{loc}: {LOCK} has {} `{name}` entries", hits.len()));
        };
        if e.get("source").and_then(toml::Value::as_str) != Some(REGISTRY) {
            return Err(format!("{loc}: `{name}` must come from crates.io"));
        }
        let Some(cs) = e
            .get("checksum")
            .and_then(toml::Value::as_str)
            .filter(|c| c.len() == 64 && c.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        else {
            return Err(format!("{loc}: `{name}` missing checksum in {LOCK}"));
        };
        let ver = e
            .get("version")
            .and_then(toml::Value::as_str)
            .unwrap_or("None")
            .to_owned();
        lock.insert(name.to_owned(), (ver, cs.to_owned()));
    }
    let cfg_ast = syn::parse_file(&cfg).map_err(|e| format!("{loc}: {CONFIG}: {e}"))?;
    let (mut vers, mut chans) = (Vec::new(), Vec::new());
    for item in &cfg_ast.items {
        let syn::Item::Const(c) = item else { continue };
        if !matches!(c.vis, syn::Visibility::Public(_)) {
            continue;
        }
        if c.ident == "RIVETKIT_VERSION"
            && let Some(v) = str_lit(&c.expr)
        {
            vers.push(v);
        } else if c.ident == "RIVETKIT_CHANNEL" {
            let mut ex = c.expr.as_ref();
            while let syn::Expr::Reference(r) = ex {
                ex = r.expr.as_ref();
            }
            if let syn::Expr::Array(a) = ex {
                chans.push(a);
            }
        }
    }
    let ([version], [arr]) = (vers.as_slice(), chans.as_slice()) else {
        return Err(format!(
            "{loc}: {CONFIG} must declare RIVETKIT_VERSION and RIVETKIT_CHANNEL once each"
        ));
    };
    let mut entries = Vec::new();
    for elem in &arr.elems {
        let syn::Expr::Struct(st) = elem else {
            return Err(format!("{loc}: expected RivetkitRelease literals"));
        };
        if !st.path.is_ident("RivetkitRelease") || st.rest.is_some() {
            return Err(format!("{loc}: expected RivetkitRelease literals"));
        }
        let (mut rk, mut stg) = (None, None);
        for f in &st.fields {
            if let syn::Member::Named(id) = &f.member {
                if id == "rivetkit" {
                    rk = str_lit(&f.expr);
                } else if id == "from_storage" {
                    stg = u32_lit(&f.expr);
                }
            }
        }
        let (Some(rk), Some(stg)) = (rk, stg) else {
            return Err(format!("{loc}: invalid RivetkitRelease literal"));
        };
        entries.push((rk, stg));
    }
    if entries.is_empty() {
        return Err(format!("{loc}: RIVETKIT_CHANNEL is empty"));
    }
    let rel_ast = syn::parse_file(&rel).map_err(|e| format!("{loc}: {RELEASE}: {e}"))?;
    let stgs: Vec<u32> = rel_ast
        .items
        .iter()
        .filter_map(|i| {
            let syn::Item::Const(c) = i else { return None };
            (matches!(c.vis, syn::Visibility::Public(_)) && c.ident == "STORAGE_VERSION")
                .then(|| u32_lit(&c.expr))
                .flatten()
        })
        .collect();
    let &[storage] = stgs.as_slice() else {
        return Err(format!(
            "{loc}: {RELEASE} must declare STORAGE_VERSION once"
        ));
    };
    Ok(Some(TreeState {
        lock,
        version: version.clone(),
        entries,
        storage,
    }))
}

fn compare(base: Option<&TreeState>, head: &TreeState) -> Result<(), String> {
    for (name, (ver, _)) in &head.lock {
        if ver != &head.version {
            return Err(format!(
                "head: `{name}` locked at {ver}, expected {}",
                head.version
            ));
        }
    }
    let Some((last_ver, last_stg)) = head.entries.last() else {
        return Err("head: RIVETKIT_CHANNEL is empty".to_owned());
    };
    if last_ver != &head.version || *last_stg > head.storage {
        return Err(format!(
            "head: RIVETKIT_CHANNEL tail ({last_ver}, {last_stg}) mismatches ({}, {})",
            head.version, head.storage
        ));
    }
    for pair in head.entries.windows(2) {
        let [o, n] = pair else { continue };
        if n.1 <= o.1 || parse_semver(&n.0, "head")? <= parse_semver(&o.0, "head")? {
            return Err(format!(
                "head: RivetKit {} at {} does not exceed {} at {}",
                n.0, n.1, o.0, o.1
            ));
        }
    }
    let Some(base) = base else { return Ok(()) };
    let (old, new) = (base.entries.as_slice(), head.entries.as_slice());
    let dropped = (0..=old.len())
        .find(|&d| new.get(..old.len().saturating_sub(d)) == old.get(d..))
        .unwrap_or(old.len());
    let appended = new.get(old.len().saturating_sub(dropped)..).unwrap_or(&[]);
    for name in CRATES {
        let b = base
            .lock
            .get(name)
            .ok_or_else(|| format!("base: missing `{name}`"))?;
        let h = head
            .lock
            .get(name)
            .ok_or_else(|| format!("head: missing `{name}`"))?;
        if parse_semver(&h.0, "head")? < parse_semver(&b.0, "base")? {
            return Err(format!("`{name}` downgraded from {} to {}", b.0, h.0));
        }
    }
    if let (Some(first), Some(last)) = (appended.first(), old.last())
        && parse_semver(&first.0, "head")? <= parse_semver(&last.0, "base")?
    {
        return Err(format!(
            "RIVETKIT_CHANNEL appends {}, not above base {}",
            first.0, last.0
        ));
    }
    let changed: Vec<&str> = CRATES
        .iter()
        .copied()
        .filter(|n| base.lock.get(*n) != head.lock.get(*n))
        .collect();
    if changed.is_empty() {
        if !appended.is_empty() {
            return Err(format!(
                "RIVETKIT_CHANNEL appends {appended:?} without lock change"
            ));
        }
        return Ok(());
    }
    if head.storage <= base.storage {
        return Err(format!(
            "RivetKit changed ({}) without bumping STORAGE_VERSION ({} <= {})",
            changed.join(", "),
            head.storage,
            base.storage
        ));
    }
    if appended != [(head.version.clone(), head.storage)] {
        return Err(format!(
            "RivetKit changed ({}): expected appended [({:?}, {})], got {appended:?}",
            changed.join(", "),
            head.version,
            head.storage
        ));
    }
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "reads base commit files from git for comparison"
)]
fn git_out(root: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|e| e.to_string())
}

fn read_at(root: &Path, rev: &str, path: &str) -> Result<Option<String>, String> {
    let ls = git_out(root, &["ls-tree", "--full-tree", rev, "--", path])?;
    if !ls.status.success() {
        return Err(format!(
            "list {path}: {}",
            String::from_utf8_lossy(&ls.stderr).trim()
        ));
    }
    if String::from_utf8_lossy(&ls.stdout).trim().is_empty() {
        return Ok(None);
    }
    let blob = git_out(root, &["cat-file", "blob", &format!("{rev}:{path}")])?;
    if !blob.status.success() {
        return Err(format!(
            "read {path}: {}",
            String::from_utf8_lossy(&blob.stderr).trim()
        ));
    }
    String::from_utf8(blob.stdout)
        .map(Some)
        .map_err(|e| format!("decode {path}: {e}"))
}

pub fn run(root: &Path, base: Option<&str>, require_lock: bool) -> Result<bool, String> {
    let owned_base = base
        .map(str::to_owned)
        .or_else(|| std::env::var("NORN_CI_BASE").ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "origin/main".to_owned());
    let mut stdout = io::stdout().lock();
    let merge = git_out(root, &["merge-base", &owned_base, "HEAD"]);
    let Some(out) = merge.ok().filter(|o| o.status.success()) else {
        writeln!(
            stdout,
            "rivetkit channel: cannot resolve merge-base of {owned_base} and HEAD; failing closed."
        )
        .map_err(|e| format!("output error: {e}"))?;
        return Ok(false);
    };
    let mb = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let short = mb.get(..12).unwrap_or(&mb);
    let res = (|| -> Result<String, String> {
        let disk = |p: &str| {
            let full = root.join(p);
            if !full.is_file() {
                return Ok(None);
            }
            std::fs::read_to_string(&full)
                .map(Some)
                .map_err(|e| format!("read {p}: {e}"))
        };
        let Some(head) = load_tree(disk, "head")? else {
            return if require_lock {
                Err(format!("{LOCK} is absent and --require-lock needs it"))
            } else {
                Ok(format!("rivetkit channel: {LOCK} is absent"))
            };
        };
        let base_state = load_tree(|p| read_at(root, &mb, p), &format!("base {short}"))?;
        compare(base_state.as_ref(), &head)?;
        Ok(format!(
            "rivetkit channel: RivetKit {} at storage {}, channel {:?}; checked against {short}",
            head.version, head.storage, head.entries
        ))
    })();
    match res {
        Ok(line) => writeln!(stdout, "{line}")
            .map(|()| true)
            .map_err(|e| format!("output error: {e}")),
        Err(refusal) => writeln!(stdout, "rivetkit channel: {refusal}")
            .map(|()| false)
            .map_err(|e| format!("output error: {e}")),
    }
}
