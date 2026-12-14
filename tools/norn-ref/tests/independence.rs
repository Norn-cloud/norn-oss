//! Verifies `tools/norn-ref` resolves to crates.io packages only, with no `norn-*` crate but itself.

const ALLOWED: [&str; 3] = ["serde", "serde_json", "sha2"];
const CRATES_IO: &str = "\"registry+https://github.com/rust-lang/crates.io-index\"";

#[test]
fn standalone_workspace_has_zero_shared_norn_dependencies() {
    check_guard(include_str!("../Cargo.lock"));
}

fn check_guard(lock: &str) {
    let mut roots = 0_usize;
    for package in lock.split("[[package]]").skip(1) {
        let field = |key: &str| {
            package
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .map(str::trim)
        };
        let name = field("name = ").expect("locked package name");
        let deps = package
            .split_once("dependencies = [")
            .map_or("", |(_, rest)| rest.split(']').next().unwrap_or(""));
        let deps = deps.split(',').map(|dep| dep.trim().trim_matches('"'));
        if name == "\"norn-ref\"" && field("source = ").is_none() {
            roots += 1;
            for dep in deps.filter(|dep| !dep.is_empty()) {
                let dep = dep.split_whitespace().next().unwrap_or(dep);
                assert!(ALLOWED.contains(&dep), "root dependency {dep}");
            }
            continue;
        }
        assert!(!name.starts_with("\"norn-"), "locked crate {name}");
        assert_eq!(field("source = "), Some(CRATES_IO), "{name}");
        for dep in deps {
            assert!(!dep.starts_with("norn-"), "{name} depends on {dep}");
        }
    }
    assert_eq!(roots, 1, "exactly one root norn-ref package");
}
