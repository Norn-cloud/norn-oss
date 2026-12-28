use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

const LOCK: &str = "crates/norn-cell-rivet/Cargo.lock";
const CONFIG: &str = "crates/norn-cell-rivet/src/config.rs";
const CRATES: [&str; 3] = ["rivetkit", "rivetkit-core", "sqlite-embedded"];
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
    format: u32,
    entries: Vec<(String, u32)>,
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

fn parse_lock(lock_text: &str, loc: &str) -> Result<BTreeMap<String, (String, String)>, String> {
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
    Ok(lock)
}

fn parse_channel_entries(
    arr: &syn::ExprArray,
    field_name: &str,
    loc: &str,
) -> Result<Vec<(String, u32)>, String> {
    let mut entries = Vec::new();
    for elem in &arr.elems {
        let syn::Expr::Struct(st) = elem else {
            return Err(format!("{loc}: expected RivetkitRelease literals"));
        };
        if !st.path.is_ident("RivetkitRelease") || st.rest.is_some() {
            return Err(format!("{loc}: expected RivetkitRelease literals"));
        }
        let (mut rk, mut num) = (None, None);
        for f in &st.fields {
            if let syn::Member::Named(id) = &f.member {
                if id == "rivetkit" {
                    rk = str_lit(&f.expr);
                } else if id == field_name {
                    num = u32_lit(&f.expr);
                } else {
                    return Err(format!("{loc}: unexpected RivetkitRelease field `{id}`"));
                }
            }
        }
        let (Some(rk), Some(num)) = (rk, num) else {
            return Err(format!("{loc}: invalid RivetkitRelease literal"));
        };
        entries.push((rk, num));
    }
    if entries.is_empty() {
        return Err(format!("{loc}: RIVETKIT_CHANNEL is empty"));
    }
    Ok(entries)
}

fn load_tree(
    read: impl Fn(&str) -> Result<Option<String>, String>,
    loc: &str,
    allow_legacy_base: bool,
) -> Result<Option<TreeState>, String> {
    let Some(lock_text) = read(LOCK)? else {
        return Ok(None);
    };
    let Some(cfg) = read(CONFIG)? else {
        return Err(format!("{loc}: {LOCK} exists without {CONFIG}"));
    };
    let lock = parse_lock(&lock_text, loc)?;
    let cfg_ast = syn::parse_file(&cfg).map_err(|e| format!("{loc}: {CONFIG}: {e}"))?;
    let (mut vers, mut fmts, mut chans) = (Vec::new(), Vec::new(), Vec::new());
    for item in &cfg_ast.items {
        let syn::Item::Const(c) = item else { continue };
        if !matches!(c.vis, syn::Visibility::Public(_)) {
            continue;
        }
        if c.ident == "RIVETKIT_VERSION"
            && let Some(v) = str_lit(&c.expr)
        {
            vers.push(v);
        } else if c.ident == "RIVETKIT_FORMAT"
            && let Some(f) = u32_lit(&c.expr)
        {
            fmts.push(f);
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
    if allow_legacy_base && fmts.is_empty() {
        let legacy = parse_channel_entries(arr, "from_storage", loc)?;
        if version == "3.1.1" && legacy == [("3.1.1".to_owned(), 4)] {
            return Ok(Some(TreeState {
                lock,
                version: version.clone(),
                format: 1,
                entries: vec![("3.1.1".to_owned(), 1)],
            }));
        }
        return Err(format!("{loc}: {CONFIG} must declare RIVETKIT_FORMAT once"));
    }
    let &[format] = fmts.as_slice() else {
        return Err(format!("{loc}: {CONFIG} must declare RIVETKIT_FORMAT once"));
    };
    if format == 0 {
        return Err(format!("{loc}: RIVETKIT_FORMAT must be >= 1"));
    }
    let entries = parse_channel_entries(arr, "format", loc)?;
    Ok(Some(TreeState {
        lock,
        version: version.clone(),
        format,
        entries,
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
    let Some((last_ver, last_fmt)) = head.entries.last() else {
        return Err("head: RIVETKIT_CHANNEL is empty".to_owned());
    };
    if last_ver != &head.version || *last_fmt != head.format {
        return Err(format!(
            "head: RIVETKIT_CHANNEL tail ({last_ver}, {last_fmt}) mismatches ({}, {})",
            head.version, head.format
        ));
    }
    for pair in head.entries.windows(2) {
        let [o, n] = pair else { continue };
        if n.1 <= o.1 || parse_semver(&n.0, "head")? <= parse_semver(&o.0, "head")? {
            return Err(format!(
                "head: RivetKit {} at format {} does not exceed {} at format {}",
                n.0, n.1, o.0, o.1
            ));
        }
    }
    let Some(base) = base else { return Ok(()) };
    if !head.entries.starts_with(&base.entries) {
        return Err(format!(
            "RIVETKIT_CHANNEL removed or modified an earlier entry (base {:?}, head {:?})",
            base.entries, head.entries
        ));
    }
    let appended = head.entries.get(base.entries.len()..).unwrap_or(&[]);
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
    let changed: Vec<&str> = CRATES
        .iter()
        .copied()
        .filter(|n| base.lock.get(*n) != head.lock.get(*n))
        .collect();
    if changed.is_empty() {
        if head.format != base.format || !appended.is_empty() {
            return Err(format!(
                "RIVETKIT_FORMAT / RIVETKIT_CHANNEL changed without lock change (format {} -> {}, appended {appended:?})",
                base.format, head.format
            ));
        }
        return Ok(());
    }
    if head.format <= base.format {
        return Err(format!(
            "RivetKit changed ({}) without raising RIVETKIT_FORMAT ({} <= {})",
            changed.join(", "),
            head.format,
            base.format
        ));
    }
    if appended != [(head.version.clone(), head.format)] {
        return Err(format!(
            "RivetKit changed ({}): expected appended [({:?}, {})], got {appended:?}",
            changed.join(", "),
            head.version,
            head.format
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
        let Some(head) = load_tree(disk, "head", false)? else {
            return if require_lock {
                Err(format!("{LOCK} is absent and --require-lock needs it"))
            } else {
                Ok(format!("rivetkit channel: {LOCK} is absent"))
            };
        };
        let base_state = load_tree(|p| read_at(root, &mb, p), &format!("base {short}"), true)?;
        compare(base_state.as_ref(), &head)?;
        Ok(format!(
            "rivetkit channel: RivetKit {} at format {}, channel {:?}; checked against {short}",
            head.version, head.format, head.entries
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

#[cfg(test)]
mod tests {
    use super::*;

    const VERSIONS: [&str; 3] = ["3.1.1", "3.1.6", "3.1.7"];
    const WATCHED: [&str; 3] = ["rivetkit", "rivetkit-core", "sqlite-embedded"];

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct LockSpec {
        crates: [(usize, char); 3],
    }

    #[derive(Clone, PartialEq, Eq)]
    struct StateSpec {
        lock: LockSpec,
        ver: usize,
        format: u32,
        entries: Vec<(usize, u32)>,
    }

    #[derive(Default)]
    struct NoBaseCoverage {
        accepted: usize,
        refused_tail_ver: usize,
        refused_tail_fmt: usize,
        refused_order: usize,
        refused_crate_ver: [usize; 3],
    }

    #[derive(Default)]
    struct Coverage {
        accepted_unchanged: usize,
        accepted_upgrade: usize,
        refused_no_new_format: usize,
        refused_single_crate: [usize; 3],
        refused_repeated_format: usize,
        refused_lower_format: usize,
        refused_downgrade: usize,
        refused_removed_earlier: usize,
        refused_changed_earlier: usize,
        refused_bump_without_lock: usize,
        refused_tail_ver_mismatch: usize,
        refused_tail_fmt_mismatch: usize,
        refused_crate_ver_mismatch: usize,
    }

    fn lock_text(spec: LockSpec) -> String {
        let mut parts = Vec::with_capacity(WATCHED.len());
        for (idx, name) in WATCHED.iter().enumerate() {
            if let Some(&(ver_idx, ch)) = spec.crates.get(idx)
                && let Some(&ver) = VERSIONS.get(ver_idx)
            {
                let sum: String = std::iter::repeat_n(ch, 64).collect();
                parts.push(format!(
                    "[[package]]\nname = \"{name}\"\nversion = \"{ver}\"\nsource = \"{REGISTRY}\"\nchecksum = \"{sum}\""
                ));
            }
        }
        parts.join("\n\n")
    }

    fn config_text(ver: &str, format: Option<u32>, field: &str, entries: &[(&str, u32)]) -> String {
        let list: Vec<String> = entries
            .iter()
            .map(|(v, f)| format!("RivetkitRelease {{ rivetkit: \"{v}\", {field}: {f} }}"))
            .collect();
        let fmt_line =
            format.map_or_default(|f| format!("pub const RIVETKIT_FORMAT: u32 = {f};\n"));
        format!(
            "pub const RIVETKIT_VERSION: &str = \"{ver}\";\n\
             {fmt_line}\
             pub const RIVETKIT_CHANNEL: &[RivetkitRelease] = &[{}];\n",
            list.join(", ")
        )
    }

    fn parse_tree(
        lock: &str,
        cfg: &str,
        allow_legacy_base: bool,
    ) -> Result<Option<TreeState>, String> {
        load_tree(
            |path| match path {
                LOCK => Ok(Some(lock.to_owned())),
                CONFIG => Ok(Some(cfg.to_owned())),
                _ => Ok(None),
            },
            "test",
            allow_legacy_base,
        )
    }

    fn to_tree_state(
        spec: &StateSpec,
        parsed_lock: &BTreeMap<String, (String, String)>,
    ) -> Result<TreeState, String> {
        let version = (*VERSIONS
            .get(spec.ver)
            .ok_or_else(|| "invalid version index".to_owned())?)
        .to_owned();
        let mut entries = Vec::with_capacity(spec.entries.len());
        for &(v, f) in &spec.entries {
            let ver = (*VERSIONS
                .get(v)
                .ok_or_else(|| "invalid entry version index".to_owned())?)
            .to_owned();
            entries.push((ver, f));
        }
        Ok(TreeState {
            lock: parsed_lock.clone(),
            version,
            format: spec.format,
            entries,
        })
    }

    fn oracle_accepts_no_base(head: &StateSpec) -> bool {
        if !head.lock.crates.iter().all(|&(v, _)| v == head.ver) {
            return false;
        }
        if head.entries.last() != Some(&(head.ver, head.format)) {
            return false;
        }
        head.entries.windows(2).all(|pair| {
            let [o, n] = pair else { return true };
            n.0 > o.0 && n.1 > o.1
        })
    }

    fn oracle_accepts(base: &StateSpec, head: &StateSpec) -> bool {
        if !oracle_accepts_no_base(head) {
            return false;
        }
        if head.lock == base.lock {
            head.ver == base.ver && head.format == base.format && head.entries == base.entries
        } else {
            head.entries.starts_with(&base.entries)
                && head.entries.len() == base.entries.len().saturating_add(1)
                && head.ver > base.ver
                && head.format > base.format
        }
    }

    fn record_no_base_coverage(cov: &mut NoBaseCoverage, head: &StateSpec, accepted: bool) {
        if accepted {
            cov.accepted = cov.accepted.saturating_add(1);
            return;
        }
        let crates_ok = head.lock.crates.iter().all(|&(v, _)| v == head.ver);
        let tail_ver_ok = head.entries.last().is_some_and(|&(v, _)| v == head.ver);
        let tail_fmt_ok = head.entries.last().is_some_and(|&(_, f)| f == head.format);
        let order_ok = head.entries.windows(2).all(|pair| {
            let [o, n] = pair else { return true };
            n.0 > o.0 && n.1 > o.1
        });
        if crates_ok && !tail_ver_ok && tail_fmt_ok && order_ok {
            cov.refused_tail_ver = cov.refused_tail_ver.saturating_add(1);
        }
        if crates_ok && tail_ver_ok && !tail_fmt_ok && order_ok {
            cov.refused_tail_fmt = cov.refused_tail_fmt.saturating_add(1);
        }
        if crates_ok && tail_ver_ok && tail_fmt_ok && !order_ok {
            cov.refused_order = cov.refused_order.saturating_add(1);
        }
        if !crates_ok && tail_ver_ok && tail_fmt_ok && order_ok {
            for (idx, slot) in cov.refused_crate_ver.iter_mut().enumerate() {
                let only_idx = (0..3).all(|j| {
                    head.lock
                        .crates
                        .get(j)
                        .is_some_and(|&(v, _)| (v != head.ver) == (j == idx))
                });
                if only_idx {
                    *slot = slot.saturating_add(1);
                }
            }
        }
    }

    fn record_coverage(cov: &mut Coverage, base: &StateSpec, head: &StateSpec, accepted: bool) {
        let lock_changed = head.lock != base.lock;
        if accepted {
            if lock_changed {
                cov.accepted_upgrade = cov.accepted_upgrade.saturating_add(1);
            } else {
                cov.accepted_unchanged = cov.accepted_unchanged.saturating_add(1);
            }
            return;
        }
        if !head.lock.crates.iter().all(|&(v, _)| v == head.ver) {
            cov.refused_crate_ver_mismatch = cov.refused_crate_ver_mismatch.saturating_add(1);
        }
        if head.entries.last().is_some_and(|&(v, _)| v != head.ver) {
            cov.refused_tail_ver_mismatch = cov.refused_tail_ver_mismatch.saturating_add(1);
        }
        if head.entries.last().is_some_and(|&(_, f)| f != head.format) {
            cov.refused_tail_fmt_mismatch = cov.refused_tail_fmt_mismatch.saturating_add(1);
        }
        if head.ver < base.ver {
            cov.refused_downgrade = cov.refused_downgrade.saturating_add(1);
        }
        if head.format < base.format {
            cov.refused_lower_format = cov.refused_lower_format.saturating_add(1);
        }
        if head.entries.windows(2).any(|w| {
            let [o, n] = w else { return false };
            n.1 == o.1
        }) {
            cov.refused_repeated_format = cov.refused_repeated_format.saturating_add(1);
        }
        if !head.entries.starts_with(&base.entries) {
            let removed = base.entries.len() > 1
                && base
                    .entries
                    .get(1..)
                    .is_some_and(|tail| head.entries.starts_with(tail));
            if removed {
                cov.refused_removed_earlier = cov.refused_removed_earlier.saturating_add(1);
            } else {
                cov.refused_changed_earlier = cov.refused_changed_earlier.saturating_add(1);
            }
        }
        if lock_changed && head.format == base.format {
            cov.refused_no_new_format = cov.refused_no_new_format.saturating_add(1);
            for (i, slot) in cov.refused_single_crate.iter_mut().enumerate() {
                let only_i = (0..3)
                    .all(|j| (head.lock.crates.get(j) != base.lock.crates.get(j)) == (j == i));
                if only_i {
                    *slot = slot.saturating_add(1);
                }
            }
        }
        if !lock_changed && head.format > base.format {
            cov.refused_bump_without_lock = cov.refused_bump_without_lock.saturating_add(1);
        }
    }

    fn all_channels(max_ver: usize, max_fmt: u32, max_len: usize) -> Vec<Vec<(usize, u32)>> {
        let mut atoms = Vec::new();
        for v in 0..=max_ver {
            for f in 1..=max_fmt {
                atoms.push((v, f));
            }
        }
        let mut out = Vec::new();
        let mut layer: Vec<Vec<(usize, u32)>> = vec![Vec::new()];
        for _ in 0..max_len {
            let mut next = Vec::new();
            for prefix in &layer {
                for &atom in &atoms {
                    let mut entry = prefix.clone();
                    entry.push(atom);
                    next.push(entry);
                }
            }
            out.extend(next.iter().cloned());
            layer = next;
        }
        out
    }

    type LockMap = BTreeMap<String, (String, String)>;
    type ChannelPair = (Vec<(usize, u32)>, Vec<(String, u32)>);

    fn valid_bases() -> Vec<StateSpec> {
        let mut bases = Vec::new();
        for entries in all_channels(2, 3, 3) {
            let strict = entries.windows(2).all(|w| {
                let [o, n] = w else { return true };
                n.0 > o.0 && n.1 > o.1
            });
            if !strict {
                continue;
            }
            if let Some(&(ver, format)) = entries.last() {
                bases.push(StateSpec {
                    lock: LockSpec {
                        crates: [(ver, 'a'); 3],
                    },
                    ver,
                    format,
                    entries,
                });
            }
        }
        bases
    }

    fn build_entries(raw: &[(usize, u32)]) -> Result<Vec<(String, u32)>, String> {
        let mut out = Vec::with_capacity(raw.len());
        for &(v, f) in raw {
            let ver = (*VERSIONS
                .get(v)
                .ok_or_else(|| "invalid entry version index".to_owned())?)
            .to_owned();
            out.push((ver, f));
        }
        Ok(out)
    }

    const fn other_ver(ver: usize) -> usize {
        let next = ver.saturating_add(1);
        if next < VERSIONS.len() { next } else { 0 }
    }

    fn check_single_crate_mutations(
        base: &StateSpec,
        base_tree: &TreeState,
        intern_lock: &mut impl FnMut(LockSpec) -> Result<LockMap, String>,
        cov: &mut Coverage,
    ) -> Result<(), String> {
        for crate_idx in 0..3 {
            let mut mutated = base.lock.crates;
            if let Some(slot) = mutated.get_mut(crate_idx) {
                slot.1 = 'b';
            }
            let head = StateSpec {
                lock: LockSpec { crates: mutated },
                ver: base.ver,
                format: base.format,
                entries: base.entries.clone(),
            };
            let head_lock = intern_lock(head.lock)?;
            let head_tree = to_tree_state(&head, &head_lock)?;
            let expected = oracle_accepts(base, &head);
            let actual = compare(Some(base_tree), &head_tree).is_ok();
            assert_eq!(
                actual, expected,
                "single-crate checksum flip idx={crate_idx}"
            );
            record_coverage(cov, base, &head, actual);

            let mut version_mismatch = base.lock.crates;
            if let Some(slot) = version_mismatch.get_mut(crate_idx) {
                slot.0 = other_ver(base.ver);
            }
            let head_ver = StateSpec {
                lock: LockSpec {
                    crates: version_mismatch,
                },
                ver: base.ver,
                format: base.format,
                entries: base.entries.clone(),
            };
            let head_ver_lock = intern_lock(head_ver.lock)?;
            let head_ver_tree = to_tree_state(&head_ver, &head_ver_lock)?;
            let actual_ver = compare(Some(base_tree), &head_ver_tree).is_ok();
            assert_eq!(
                actual_ver,
                oracle_accepts(base, &head_ver),
                "single-crate version mismatch idx={crate_idx}"
            );
            record_coverage(cov, base, &head_ver, actual_ver);
        }
        Ok(())
    }

    type HeadLock = (usize, String, LockSpec, LockMap);

    fn check_no_base_exhaustively(
        bases: &[StateSpec],
        head_channels: &[ChannelPair],
        head_locks: &[HeadLock],
        intern_lock: &mut impl FnMut(LockSpec) -> Result<LockMap, String>,
    ) -> Result<(), String> {
        let mut cov = NoBaseCoverage::default();
        for (raw_entries, parsed_entries) in head_channels {
            for (ver, ver_str, lock_spec, parsed_lock) in head_locks {
                for format in 1..=3_u32 {
                    let head = StateSpec {
                        lock: *lock_spec,
                        ver: *ver,
                        format,
                        entries: raw_entries.clone(),
                    };
                    let head_tree = TreeState {
                        lock: parsed_lock.clone(),
                        version: ver_str.clone(),
                        format,
                        entries: parsed_entries.clone(),
                    };
                    let expected = oracle_accepts_no_base(&head);
                    let actual = compare(None, &head_tree).is_ok();
                    assert_eq!(
                        actual, expected,
                        "base=None head=({ver},{format},{raw_entries:?})"
                    );
                    record_no_base_coverage(&mut cov, &head, actual);
                }
            }
        }
        for base in bases {
            for crate_idx in 0..3 {
                let mut version_mismatch = base.lock.crates;
                if let Some(slot) = version_mismatch.get_mut(crate_idx) {
                    slot.0 = other_ver(base.ver);
                }
                let head = StateSpec {
                    lock: LockSpec {
                        crates: version_mismatch,
                    },
                    ver: base.ver,
                    format: base.format,
                    entries: base.entries.clone(),
                };
                let head_lock = intern_lock(head.lock)?;
                let head_tree = to_tree_state(&head, &head_lock)?;
                let expected = oracle_accepts_no_base(&head);
                let actual = compare(None, &head_tree).is_ok();
                assert_eq!(
                    actual, expected,
                    "base=None single-crate version mismatch idx={crate_idx}"
                );
                record_no_base_coverage(&mut cov, &head, actual);
            }
        }
        assert!(cov.accepted > 0);
        assert!(cov.refused_tail_ver > 0);
        assert!(cov.refused_tail_fmt > 0);
        assert!(cov.refused_order > 0);
        assert!(cov.refused_crate_ver.iter().all(|&count| count > 0));
        Ok(())
    }

    #[test]
    fn compare_matches_channel_law_exhaustively() -> Result<(), String> {
        let bases = valid_bases();
        assert_eq!(bases.len(), 19);
        let head_channels: Vec<ChannelPair> = all_channels(2, 3, 3)
            .into_iter()
            .map(|raw| {
                let parsed = build_entries(&raw)?;
                Ok((raw, parsed))
            })
            .collect::<Result<_, String>>()?;
        let mut locks: BTreeMap<[(usize, char); 3], LockMap> = BTreeMap::new();
        let mut intern_lock = |spec: LockSpec| -> Result<LockMap, String> {
            if let Some(found) = locks.get(&spec.crates) {
                return Ok(found.clone());
            }
            let parsed = parse_lock(&lock_text(spec), "test")?;
            locks.insert(spec.crates, parsed.clone());
            Ok(parsed)
        };

        let mut head_locks = Vec::new();
        for (ver, &ver_str) in VERSIONS.iter().enumerate() {
            for ch in ['a', 'b'] {
                let spec = LockSpec {
                    crates: [(ver, ch); 3],
                };
                head_locks.push((ver, ver_str.to_owned(), spec, intern_lock(spec)?));
            }
        }

        check_no_base_exhaustively(&bases, &head_channels, &head_locks, &mut intern_lock)?;

        let mut cov = Coverage::default();
        for base in &bases {
            let base_lock = intern_lock(base.lock)?;
            let base_tree = to_tree_state(base, &base_lock)?;
            for (raw_entries, parsed_entries) in &head_channels {
                for (ver, ver_str, lock_spec, parsed_lock) in &head_locks {
                    for format in 1..=3_u32 {
                        let head = StateSpec {
                            lock: *lock_spec,
                            ver: *ver,
                            format,
                            entries: raw_entries.clone(),
                        };
                        let head_tree = TreeState {
                            lock: parsed_lock.clone(),
                            version: ver_str.clone(),
                            format,
                            entries: parsed_entries.clone(),
                        };
                        let expected = oracle_accepts(base, &head);
                        let actual = compare(Some(&base_tree), &head_tree).is_ok();
                        assert_eq!(
                            actual, expected,
                            "base={:?} head=({ver},{format},{raw_entries:?})",
                            base.entries
                        );
                        record_coverage(&mut cov, base, &head, actual);
                    }
                }
            }
            check_single_crate_mutations(base, &base_tree, &mut intern_lock, &mut cov)?;
        }

        assert!(cov.accepted_unchanged > 0);
        assert!(cov.accepted_upgrade > 0);
        assert!(cov.refused_no_new_format > 0);
        assert!(cov.refused_single_crate.iter().all(|&count| count > 0));
        assert!(cov.refused_repeated_format > 0);
        assert!(cov.refused_lower_format > 0);
        assert!(cov.refused_downgrade > 0);
        assert!(cov.refused_removed_earlier > 0);
        assert!(cov.refused_changed_earlier > 0);
        assert!(cov.refused_bump_without_lock > 0);
        assert!(cov.refused_tail_ver_mismatch > 0);
        assert!(cov.refused_tail_fmt_mismatch > 0);
        assert!(cov.refused_crate_ver_mismatch > 0);
        Ok(())
    }

    #[test]
    fn notation_law_accepts_legacy_only_for_exact_main_base() {
        let mut legacy_accepted = 0_usize;
        let mut new_accepted = 0_usize;
        let mut refused = 0_usize;
        for allow_legacy_base in [false, true] {
            for format_const in [None, Some(0), Some(1), Some(2)] {
                for field in ["format", "from_storage"] {
                    for (ver_idx, &ver) in VERSIONS.iter().enumerate().take(2) {
                        let lock = lock_text(LockSpec {
                            crates: [(ver_idx, 'a'); 3],
                        });
                        for entry_num in [0_u32, 1, 2, 4] {
                            let cfg = config_text(ver, format_const, field, &[(ver, entry_num)]);
                            let res = parse_tree(&lock, &cfg, allow_legacy_base);
                            let expect_new =
                                format_const.is_some_and(|f| f >= 1) && field == "format";
                            let expect_legacy = allow_legacy_base
                                && format_const.is_none()
                                && field == "from_storage"
                                && ver == "3.1.1"
                                && entry_num == 4;
                            let expected = expect_new || expect_legacy;
                            assert_eq!(
                                res.is_ok(),
                                expected,
                                "allow_legacy={allow_legacy_base} fmt={format_const:?} field={field} ver={ver} entry={entry_num}"
                            );
                            if let Ok(Some(state)) = res {
                                if expect_legacy {
                                    assert_eq!(state.format, 1);
                                    assert_eq!(state.entries, vec![("3.1.1".to_owned(), 1)]);
                                    legacy_accepted = legacy_accepted.saturating_add(1);
                                } else {
                                    new_accepted = new_accepted.saturating_add(1);
                                }
                            } else {
                                refused = refused.saturating_add(1);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(legacy_accepted, 1);
        assert!(new_accepted > 0);
        assert!(refused > 0);
    }
}
