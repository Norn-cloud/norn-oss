use std::io::{self, Write};
use std::path::{Path, PathBuf};

use norn_skeleton_guard::release::{self, Row};

fn tag(node: roxmltree::Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name(name) && node.tag_name().namespace().is_none()
}

fn verify_junit(path: &Path, rows: &[Row]) -> Result<(), String> {
    let xml = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let report =
        roxmltree::Document::parse(&xml).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = report.root_element();
    if !tag(root, "testsuites") {
        return Err(format!(
            "{}: expected a nextest testsuites report",
            path.display()
        ));
    }
    for &row in rows {
        let binary = row.binary();
        let cases: Vec<_> = root
            .children()
            .filter(|s| tag(*s, "testsuite") && s.attribute("name") == Some(&binary))
            .flat_map(|s| s.children())
            .filter(|c| tag(*c, "testcase") && c.attribute("name") == Some(row.test))
            .collect();
        let [case] = cases.as_slice() else {
            return Err(format!(
                "{}: {binary} {}: expected one test case, found {}",
                path.display(),
                row.test,
                cases.len()
            ));
        };
        for bad in ["failure", "error", "skipped"] {
            if case.children().any(|n| tag(n, bad)) {
                return Err(format!("{}: {binary} {}: {bad}", path.display(), row.test));
            }
        }
    }
    Ok(())
}

pub(super) fn run(root: &Path, junit: Option<&Path>) -> Result<bool, String> {
    let junit = junit
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("NORN_NEXTEST_JUNIT").map(PathBuf::from));
    let res = release::check(root).and_then(|rows| {
        let path = junit
            .as_deref()
            .ok_or("runnable-status requires --junit PATH or NORN_NEXTEST_JUNIT")?;
        verify_junit(path, &rows)
    });
    if let Err(err) = res {
        writeln!(io::stderr().lock(), "{err}").map_err(|e| e.to_string())?;
        return Ok(false);
    }
    Ok(true)
}
