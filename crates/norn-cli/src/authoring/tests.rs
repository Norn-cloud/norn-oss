//! Integration tests for native Rust authoring subcommands in `norn-cli`.

use crate::test_support::{TempWorkspace, rx};
use norn_testkit::hegel::generators as gs;
use std::path::Path;

use super::{CheckSourceRequest, CommandOutput, FmtArgs, execute_check_source, execute_fmt};

pub(super) fn check_source(
    source: &Path,
    org: Option<&str>,
    env: Option<&str>,
    forbid_unsafe_zen: bool,
    tool_root: Option<&Path>,
) -> CommandOutput {
    execute_check_source(&CheckSourceRequest {
        source,
        context: None,
        base: &[],
        scope: crate::authoring::ExplicitScope { org, env },
        forbid_unsafe_zen,
        tool_root,
        boundary_root: None,
    })
}

pub(super) fn fmt(check: bool, path: &Path) -> CommandOutput {
    let path = path.to_path_buf();
    execute_fmt(&FmtArgs { check, path })
}

#[test]
fn fmt_check_and_write_for_ts() {
    crate::test_support::assert_hegel(6, |tc| {
        let rel = rx(&tc, "src/m[a-z]{5}[.]ts");
        let keys = tc.draw(
            gs::vecs(gs::from_regex("[a-z]{1,6}").fullmatch(true))
                .min_size(1)
                .max_size(3)
                .unique(true),
        );
        let vals: Vec<u16> = keys
            .iter()
            .map(|_| tc.draw(gs::integers::<u16>().max_value(999)))
            .collect();
        let mem = |sep: &str| {
            keys.iter()
                .zip(&vals)
                .map(|(k, v)| format!("{k}{sep}{v}"))
                .collect::<Vec<_>>()
        };
        let raw = format!("export const item={{{}}};\n", mem(":").join(","));
        let want = format!("export const item = {{ {} }}\n", mem(": ").join(", "));
        let scratch = TempWorkspace::new("fmt")?;
        let ts_file = scratch.write(&rel, &raw)?;
        let fmt_tree = |check| fmt(check, scratch.path());
        let read = |p: &Path| std::fs::read_to_string(p);
        let dirty = fmt_tree(true);
        assert!(dirty.exit_code == 1 && dirty.stdout.contains(&rel) && read(&ts_file)? == raw);
        assert!(fmt_tree(false).exit_code == 0 && read(&ts_file)? == want);
        let clean = fmt_tree(true);
        assert_eq!((clean.exit_code, clean.stdout.as_str()), (0, ""));
        let fs: Vec<_> = keys
            .iter()
            .take(2)
            .map(|k| format!("readonly {k}: string"))
            .collect();
        let body = format!("export type Foo = {{ {} }}", fs.join("; "));
        let dts = scratch.write("src/types.d.ts", &format!("{body};\n"))?;
        assert_eq!(
            (fmt_tree(true).exit_code, fmt(false, &dts).exit_code),
            (0, 0)
        );
        assert_eq!(read(&dts)?, format!("{body}\n"));
        Ok(())
    });
}
