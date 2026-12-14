//! `RivetKit` channel gate: a `RivetKit` change ships only with a Norn storage version bump.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use regex::Regex;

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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    is_release: bool,
    pre: Vec<PrePart>,
}

fn parse_semver(version: &str, where_label: &str) -> Result<SemVer, String> {
    let re = Regex::new(
        r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$",
    )
    .map_err(|err| err.to_string())?;
    let caps = re
        .captures(version)
        .ok_or_else(|| format!("{where_label}: {version:?} is not a SemVer version"))?;
    let parse_num = |idx: usize| -> Result<u64, String> {
        caps.get(idx)
            .ok_or_else(|| format!("{where_label}: {version:?} is not a SemVer version"))?
            .as_str()
            .parse::<u64>()
            .map_err(|_err| format!("{where_label}: {version:?} is not a SemVer version"))
    };
    let major = parse_num(1)?;
    let minor = parse_num(2)?;
    let patch = parse_num(3)?;
    let (is_release, pre) = match caps.get(4) {
        None => (true, Vec::new()),
        Some(raw) => {
            let mut parts = Vec::new();
            for part in raw.as_str().split('.') {
                if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
                    let num = part.parse::<u64>().map_err(|_err| {
                        format!("{where_label}: {version:?} is not a SemVer version")
                    })?;
                    parts.push(PrePart::Numeric(num));
                } else {
                    parts.push(PrePart::Alpha(part.to_owned()));
                }
            }
            (false, parts)
        }
    };
    Ok(SemVer {
        major,
        minor,
        patch,
        is_release,
        pre,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    version: String,
    source: String,
    checksum: String,
}

impl std::fmt::Display for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "({:?}, {:?}, {:?})",
            self.version, self.source, self.checksum
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TreeState {
    lock: BTreeMap<String, Identity>,
    version: String,
    entries: Vec<(String, u32)>,
    storage: u32,
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse_identities(
    lock_text: &str,
    where_label: &str,
) -> Result<BTreeMap<String, Identity>, String> {
    let table: toml::Table = lock_text
        .parse()
        .map_err(|err| format!("{where_label}: {LOCK} does not parse: {err}"))?;
    let packages = table
        .get("package")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut found = BTreeMap::new();
    for name in CRATES {
        let entries: Vec<&toml::Table> = packages
            .iter()
            .filter_map(toml::Value::as_table)
            .filter(|pkg| pkg.get("name").and_then(toml::Value::as_str) == Some(name))
            .collect();
        let [entry] = entries.as_slice() else {
            return Err(format!(
                "{where_label}: {LOCK} has {} `{name}` entries; exactly one is allowed",
                entries.len()
            ));
        };
        let source = entry.get("source").and_then(toml::Value::as_str);
        if source != Some(REGISTRY) {
            return Err(format!(
                "{where_label}: `{name}` is locked from {}, not the crates.io registry",
                source.unwrap_or("a path")
            ));
        }
        let checksum = entry.get("checksum").and_then(toml::Value::as_str);
        let Some(checksum) = checksum.filter(|cs| is_hex64(cs)) else {
            return Err(format!("{where_label}: `{name}` has no checksum in {LOCK}"));
        };
        let version = entry
            .get("version")
            .and_then(toml::Value::as_str)
            .unwrap_or("None")
            .to_owned();
        found.insert(
            name.to_owned(),
            Identity {
                version,
                source: REGISTRY.to_owned(),
                checksum: checksum.to_owned(),
            },
        );
    }
    Ok(found)
}

fn parse_channel(
    config_text: &str,
    where_label: &str,
) -> Result<(String, Vec<(String, u32)>), String> {
    let version_re = Regex::new(r#"(?m)^pub const RIVETKIT_VERSION: &str = "([^"]+)";$"#)
        .map_err(|e| e.to_string())?;
    let channel_re =
        Regex::new(r"(?ms)^pub const RIVETKIT_CHANNEL: &\[RivetkitRelease\] = &\[(.*?)\];$")
            .map_err(|e| e.to_string())?;
    let entry_re = Regex::new(
        r#"RivetkitRelease\s*\{\s*rivetkit:\s*"([^"]+)",\s*from_storage:\s*(\d+),?\s*\}"#,
    )
    .map_err(|e| e.to_string())?;

    let versions: Vec<&str> = version_re
        .captures_iter(config_text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str()))
        .collect();
    let blocks: Vec<&str> = channel_re
        .captures_iter(config_text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str()))
        .collect();
    let ([version], [block]) = (versions.as_slice(), blocks.as_slice()) else {
        return Err(format!(
            "{where_label}: {CONFIG} must declare RIVETKIT_VERSION and RIVETKIT_CHANNEL once each, as literals"
        ));
    };
    let mut entries = Vec::new();
    for cap in entry_re.captures_iter(block) {
        if let (Some(name), Some(storage)) = (cap.get(1), cap.get(2)) {
            let storage = storage
                .as_str()
                .parse::<u32>()
                .map_err(|err| format!("{where_label}: invalid from_storage: {err}"))?;
            entries.push((name.as_str().to_owned(), storage));
        }
    }
    let leftover = entry_re.replace_all(block, "").replace(',', "");
    if !leftover.trim().is_empty() {
        return Err(format!(
            "{where_label}: RIVETKIT_CHANNEL holds something other than RivetkitRelease literals"
        ));
    }
    if entries.is_empty() {
        return Err(format!("{where_label}: RIVETKIT_CHANNEL is empty"));
    }
    Ok(((*version).to_owned(), entries))
}

fn parse_storage_version(release_text: &str, where_label: &str) -> Result<u32, String> {
    let re = Regex::new(r"(?m)^pub const STORAGE_VERSION: u32 = (\d+);$")
        .map_err(|err| err.to_string())?;
    let found: Vec<&str> = re
        .captures_iter(release_text)
        .filter_map(|cap| cap.get(1).map(|m| m.as_str()))
        .collect();
    let [value] = found.as_slice() else {
        return Err(format!(
            "{where_label}: {RELEASE} must declare STORAGE_VERSION once, as a literal"
        ));
    };
    value
        .parse::<u32>()
        .map_err(|err| format!("{where_label}: invalid STORAGE_VERSION: {err}"))
}

fn check_tree(state: &TreeState, where_label: &str) -> Result<(), String> {
    for (name, identity) in &state.lock {
        if identity.version != state.version {
            return Err(format!(
                "{where_label}: `{name}` is locked at {}, but RIVETKIT_VERSION is {}",
                identity.version, state.version
            ));
        }
    }
    let Some((last_ver, last_storage)) = state.entries.last() else {
        return Err(format!("{where_label}: RIVETKIT_CHANNEL is empty"));
    };
    if last_ver != &state.version {
        return Err(format!(
            "{where_label}: the last RIVETKIT_CHANNEL entry is {last_ver}, not RIVETKIT_VERSION {}",
            state.version
        ));
    }
    if *last_storage > state.storage {
        return Err(format!(
            "{where_label}: RIVETKIT_CHANNEL names storage version {last_storage}, above STORAGE_VERSION {}",
            state.storage
        ));
    }
    for pair in state.entries.windows(2) {
        let [old, new] = pair else {
            continue;
        };
        if new.1 <= old.1
            || parse_semver(&new.0, where_label)? <= parse_semver(&old.0, where_label)?
        {
            return Err(format!(
                "{where_label}: RivetKit {} at storage version {} does not start above {} at {}",
                new.0, new.1, old.0, old.1
            ));
        }
    }
    Ok(())
}

fn compare(base: Option<&TreeState>, head: &TreeState) -> Result<(), String> {
    check_tree(head, "head")?;
    let Some(base) = base else {
        return Ok(());
    };
    let old = base.entries.as_slice();
    let new = head.entries.as_slice();
    let dropped = (0..=old.len())
        .find(|&drop| {
            let keep = old.len().saturating_sub(drop);
            new.get(..keep) == old.get(drop..)
        })
        .unwrap_or(old.len());
    let keep = old.len().saturating_sub(dropped);
    let appended = new.get(keep..).unwrap_or(&[]);
    for name in CRATES {
        let base_id = base
            .lock
            .get(name)
            .ok_or_else(|| format!("base: missing `{name}`"))?;
        let head_id = head
            .lock
            .get(name)
            .ok_or_else(|| format!("head: missing `{name}`"))?;
        if parse_semver(&head_id.version, "head")? < parse_semver(&base_id.version, "base")? {
            return Err(format!(
                "`{name}` is downgraded from {} to {}; a RivetKit pin only moves up",
                base_id.version, head_id.version
            ));
        }
    }
    if let (Some(first_appended), Some(last_old)) = (appended.first(), old.last())
        && parse_semver(&first_appended.0, "head")? <= parse_semver(&last_old.0, "base")?
    {
        return Err(format!(
            "RIVETKIT_CHANNEL appends RivetKit {}, not above the base's last entry {}",
            first_appended.0, last_old.0
        ));
    }
    let changed: Vec<&str> = CRATES
        .iter()
        .copied()
        .filter(|name| base.lock.get(*name) != head.lock.get(*name))
        .collect();
    if changed.is_empty() {
        if !appended.is_empty() {
            return Err(format!(
                "RIVETKIT_CHANNEL appends {appended:?}, but neither {} changed in {LOCK}",
                CRATES.join(" nor ")
            ));
        }
        return Ok(());
    }
    let detail = changed
        .iter()
        .filter_map(|name| {
            Some(format!(
                "`{name}` {} -> {}",
                base.lock.get(*name)?,
                head.lock.get(*name)?
            ))
        })
        .collect::<Vec<_>>()
        .join(", ");
    if head.storage <= base.storage {
        return Err(format!(
            "RivetKit changed ({detail}) without a storage version bump: STORAGE_VERSION is {}, the base's is {}",
            head.storage, base.storage
        ));
    }
    if appended.is_empty() {
        return Err(format!(
            "RivetKit changed ({detail}) without a new RIVETKIT_CHANNEL entry"
        ));
    }
    if appended != [(head.version.clone(), head.storage)] {
        return Err(format!(
            "RivetKit changed ({detail}): append exactly one entry, ({:?}, {}), not {appended:?}",
            head.version, head.storage
        ));
    }
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "reads base commit files from git for comparison"
)]
fn git_output(root: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|err| err.to_string())
}

fn short_rev(rev: &str) -> &str {
    rev.get(..12).unwrap_or(rev)
}

fn read_at(root: &Path, rev: &str, path: &str) -> Result<Option<String>, String> {
    let listed = git_output(root, &["ls-tree", "--full-tree", rev, "--", path])?;
    if !listed.status.success() {
        return Err(format!(
            "cannot list {path} at {}: {}",
            short_rev(rev),
            String::from_utf8_lossy(&listed.stderr).trim()
        ));
    }
    if String::from_utf8_lossy(&listed.stdout).trim().is_empty() {
        return Ok(None);
    }
    let spec = format!("{rev}:{path}");
    let blob = git_output(root, &["cat-file", "blob", &spec])?;
    if !blob.status.success() {
        return Err(format!(
            "cannot read {path} at {}: {}",
            short_rev(rev),
            String::from_utf8_lossy(&blob.stderr).trim()
        ));
    }
    String::from_utf8(blob.stdout)
        .map(Some)
        .map_err(|err| format!("cannot decode {path} at {}: {err}", short_rev(rev)))
}

fn read_disk(root: &Path, path: &str) -> Result<Option<String>, String> {
    let full = root.join(path);
    if !full.is_file() {
        return Ok(None);
    }
    std::fs::read_to_string(&full)
        .map(Some)
        .map_err(|err| format!("cannot read {path}: {err}"))
}

fn load_tree(
    read: impl Fn(&str) -> Result<Option<String>, String>,
    where_label: &str,
) -> Result<Option<TreeState>, String> {
    let Some(lock) = read(LOCK)? else {
        return Ok(None);
    };
    let (Some(config), Some(release)) = (read(CONFIG)?, read(RELEASE)?) else {
        return Err(format!(
            "{where_label}: {LOCK} exists without {CONFIG} or {RELEASE}"
        ));
    };
    let (version, entries) = parse_channel(&config, where_label)?;
    Ok(Some(TreeState {
        lock: parse_identities(&lock, where_label)?,
        version,
        entries,
        storage: parse_storage_version(&release, where_label)?,
    }))
}

/// Runs `norn-gate rivetkit-channel [--base REV] [--require-lock]`.
///
/// Returns `Ok(true)` when valid and `Ok(false)` on any refusal (exit code 1).
pub fn run(root: &Path, base: Option<&str>, require_lock: bool) -> Result<bool, String> {
    let owned_base = base
        .map(str::to_owned)
        .or_else(|| std::env::var("NORN_CI_BASE").ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "origin/main".to_owned());
    let mut stdout = io::stdout().lock();
    let merge = git_output(root, &["merge-base", &owned_base, "HEAD"]);
    let merge_base = match merge {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        Ok(out) => {
            writeln!(
                stdout,
                "rivetkit channel: cannot resolve the merge-base of {owned_base} and HEAD; failing closed. {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )
            .map_err(|err| format!("output error: {err}"))?;
            return Ok(false);
        }
        Err(err) => {
            writeln!(
                stdout,
                "rivetkit channel: cannot resolve the merge-base of {owned_base} and HEAD; failing closed. {err}"
            )
            .map_err(|e| format!("output error: {e}"))?;
            return Ok(false);
        }
    };
    let check = (|| -> Result<String, String> {
        let Some(head) = load_tree(|p| read_disk(root, p), "head")? else {
            if require_lock {
                return Err(format!("{LOCK} is absent, and --require-lock needs it"));
            }
            return Ok(format!(
                "rivetkit channel: {LOCK} is absent; nothing to check"
            ));
        };
        let base_label = format!("base {}", short_rev(&merge_base));
        let base_state = load_tree(|p| read_at(root, &merge_base, p), &base_label)?;
        compare(base_state.as_ref(), &head)?;
        let suffix = if base_state.is_none() {
            "first introduction".to_owned()
        } else {
            format!("checked against {}", short_rev(&merge_base))
        };
        Ok(format!(
            "rivetkit channel: RivetKit {} at storage version {}, channel {:?}; {suffix}",
            head.version, head.storage, head.entries
        ))
    })();
    match check {
        Ok(line) => {
            writeln!(stdout, "{line}").map_err(|err| format!("output error: {err}"))?;
            Ok(true)
        }
        Err(refusal) => {
            writeln!(stdout, "rivetkit channel: {refusal}")
                .map_err(|err| format!("output error: {err}"))?;
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    use super::*;

    fn lock_doc(ver: &str, src: Option<&str>, cs: Option<&str>, extra: &str) -> String {
        let s = src.map_or_else(String::new, |v| format!("source = \"{v}\"\n"));
        let c = cs.map_or_else(String::new, |v| format!("checksum = \"{v}\"\n"));
        format!(
            "version = 4\n[[package]]\nname = \"rivetkit\"\nversion = \"{ver}\"\n{s}{c}[[package]]\nname = \"rivetkit-core\"\nversion = \"{ver}\"\n{s}{c}{extra}"
        )
    }

    fn state(ver: &str, cs_ch: char, entries: &[(&str, u32)], storage: u32) -> TreeState {
        let cs: String = std::iter::repeat_n(cs_ch, 64).collect();
        let body = entries
            .iter()
            .map(|(v, s)| format!("RivetkitRelease{{rivetkit:\"{v}\",from_storage:{s}}}"))
            .collect::<Vec<_>>()
            .join(",");
        let cfg = format!(
            "pub const RIVETKIT_VERSION: &str = \"{ver}\";\npub const RIVETKIT_CHANNEL: &[RivetkitRelease] = &[{body}];\n"
        );
        let (version, entries) = parse_channel(&cfg, "head").unwrap();
        TreeState {
            lock: parse_identities(&lock_doc(ver, Some(REGISTRY), Some(&cs), ""), "head").unwrap(),
            version,
            entries,
            storage: parse_storage_version(
                &format!("pub const STORAGE_VERSION: u32 = {storage};\n"),
                "head",
            )
            .unwrap(),
        }
    }

    #[test]
    fn validates_channel_transitions_and_locks() {
        Hegel::new(|tc| {
            let (minor, delta, cs_diff, s_delta) = tc.draw(hegel::tuples!(
                gs::integers::<u8>().min_value(1).max_value(3),
                gs::integers::<u8>().max_value(3),
                gs::booleans(),
                gs::integers::<u8>().max_value(2)
            ));
            let (extra, has_base, fault, bad_ch) = tc.draw(hegel::tuples!(
                gs::booleans(), gs::booleans(), gs::integers::<u8>().max_value(4), gs::booleans()
            ));
            let (bv, mv) = (format!("3.{minor}.1"), format!("3.{minor}.9"));
            let hv = match delta {
                0 => format!("3.{}.1", minor.saturating_sub(1)),
                1 => format!("3.{minor}.1-rc.1"),
                2 => bv.clone(),
                _ => format!("3.{}.0", minor.saturating_add(1)),
            };
            let hs = 4_u32.saturating_add(u32::from(s_delta));
            let base = state(&bv, 'a', &[(&bv, 4)], 4);
            let entries = if delta == 3 && s_delta == 2 && extra {
                vec![(bv.as_str(), 4), (mv.as_str(), 5), (hv.as_str(), 6)]
            } else if delta == 3 && s_delta > 0 {
                vec![(bv.as_str(), 4), (hv.as_str(), hs)]
            } else if delta == 2 && !cs_diff {
                vec![(bv.as_str(), 4)]
            } else {
                vec![(hv.as_str(), hs)]
            };
            let head = state(&hv, if cs_diff { 'b' } else { 'a' }, &entries, hs);
            let want = !has_base || (delta == 2 && !cs_diff) || (delta == 3 && s_delta > 0 && !(s_delta == 2 && extra));
            assert_eq!(compare(has_base.then_some(&base), &head).is_ok(), want);
            let hex_a: String = std::iter::repeat_n('a', 64).collect();
            let dup = format!("[[package]]\nname = \"rivetkit\"\nversion = \"3.0.0\"\nsource = \"{REGISTRY}\"\nchecksum = \"{hex_a}\"\n");
            let (doc, msg) = match fault {
                0 => (lock_doc(&bv, Some(REGISTRY), Some(&hex_a), ""), None),
                1 => (lock_doc(&bv, Some("git+https://x"), None, ""), Some("not the crates.io registry")),
                2 => (lock_doc(&bv, None, None, ""), Some("is locked from a path")),
                3 => (lock_doc(&bv, Some(REGISTRY), None, ""), Some("has no checksum")),
                _ => (lock_doc(&bv, Some(REGISTRY), Some(&hex_a), &dup), Some("2 `rivetkit` entries")),
            };
            let res = parse_identities(&doc, "head");
            if let Some(m) = msg {
                assert!(res.is_err_and(|e| e.contains(m)));
            } else {
                assert!(res.is_ok());
            }
            let body = if bad_ch { "OTHER".to_owned() } else { format!("RivetkitRelease{{rivetkit:\"{bv}\",from_storage:4}}") };
            let cfg = format!("pub const RIVETKIT_VERSION: &str = \"{bv}\";\npub const RIVETKIT_CHANNEL: &[RivetkitRelease] = &[{body}];\n");
            assert_eq!(parse_channel(&cfg, "head").is_ok(), !bad_ch);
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
