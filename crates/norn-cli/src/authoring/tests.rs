use super::{CheckSourceRequest, CommandOutput, FmtArgs, execute_check_source, execute_fmt};
use crate::test_support::{TempWorkspace, rx};
use norn_testkit::hegel::generators as gs;
use std::path::Path;

pub(super) fn check_source(
    source: &Path,
    org: Option<&str>,
    env: Option<&str>,
    forbid_unsafe_zen: bool,
    tool_root: Option<&Path>,
) -> CommandOutput {
    execute_check_source(&CheckSourceRequest {
        source: Some(source),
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
        let g = gs::from_regex("[a-z]{1,6}").fullmatch(true);
        let keys = tc.draw(gs::vecs(g).min_size(1).max_size(3).unique(true));
        let vals: Vec<_> = keys
            .iter()
            .map(|_| tc.draw(gs::integers::<u16>().max_value(999)))
            .collect();
        let mem = |sep: &str| -> Vec<_> {
            keys.iter()
                .zip(&vals)
                .map(|(k, v)| format!("{k}{sep}{v}"))
                .collect()
        };
        let raw = format!("export const item={{{}}};\n", mem(":").join(","));
        let want = format!("export const item = {{ {} }}\n", mem(": ").join(", "));
        let ws = TempWorkspace::new("fmt")?;
        let (ts, read) = (ws.write(&rel, &raw)?, |p: &Path| std::fs::read_to_string(p));
        let f = |c| fmt(c, ws.path());
        let dirty = f(true);
        assert!(dirty.exit_code == 1 && dirty.stdout.contains(&rel) && read(&ts)? == raw);
        assert!(f(false).exit_code == 0 && read(&ts)? == want);
        assert_eq!((f(true).exit_code, f(true).stdout.as_str()), (0, ""));
        let fs: Vec<_> = keys
            .iter()
            .take(2)
            .map(|k| format!("readonly {k}: string"))
            .collect();
        let body = format!("export type Foo = {{ {} }}", fs.join("; "));
        let dts = ws.write("src/types.d.ts", &format!("{body};\n"))?;
        assert_eq!((f(true).exit_code, fmt(false, &dts).exit_code), (0, 0));
        assert_eq!(read(&dts)?, format!("{body}\n"));
        Ok(())
    });
}

#[test]
fn typed_local_cancellation_vs_external_settlement_admission() {
    crate::test_support::assert_hegel(1, |tc| {
        let (org, env) = (rx(&tc, "org_[a-z]{3,6}"), rx(&tc, "[a-z]{3,6}"));
        let code = "red_team.admission.unauthenticated_settlement";
        let cases = include_str!("../../tests/fixtures/cancellation_cases.ts.txt");
        let blocks: Vec<_> = cases.split("// CASE ").skip(1).collect();
        assert_eq!(blocks.len(), 12);
        for block in blocks {
            let (head, src) = block.split_once('\n').ok_or("header")?;
            let (name, rest) = head.trim().split_once('|').ok_or("name")?;
            let (flagged, clean) = rest.split_once('|').ok_or("flagged")?;
            let ws = TempWorkspace::new(name)?;
            let f = ws.write("pay.ts", src)?;
            let o = check_source(&f, Some(&org), Some(&env), false, None);
            let (s, want) = (o.stdout.as_str(), !flagged.is_empty());
            let ok = o.exit_code == u8::from(want)
                && s.contains(code) == want
                && (!want || s.contains(flagged))
                && (clean.is_empty() || !s.contains(&format!("fired by `{clean}`")));
            assert!(ok, "{name}: {s} {}", o.stderr);
        }
        Ok(())
    });
}

#[derive(serde::Deserialize)]
struct StopStampCase {
    name: String,
    accepted: bool,
    problem: String,
    edits: Vec<(String, String)>,
}

#[test]
fn a_stop_may_record_only_who_stopped_it_and_when() {
    crate::test_support::assert_hegel(1, |tc| {
        let (org, env) = (rx(&tc, "org_[a-z]{3,6}"), rx(&tc, "[a-z]{3,6}"));
        let code = "red_team.admission.unauthenticated_settlement";
        let base = include_str!("../../tests/fixtures/stop_stamps.ts.txt");
        let cases: Vec<StopStampCase> =
            serde_json::from_str(include_str!("../../tests/fixtures/stop_stamps.json"))?;
        assert_eq!(cases.iter().filter(|case| case.accepted).count(), 4);
        for case in cases {
            let mut source = base.to_owned();
            for (from, to) in &case.edits {
                assert_eq!(source.matches(from).count(), 1, "{}: {from}", case.name);
                source = source.replace(from, to);
            }
            let ws = TempWorkspace::new(&case.name)?;
            let file = ws.write("pay.ts", &source)?;
            let out = check_source(&file, Some(&org), Some(&env), false, None);
            let refused = out.exit_code == 1
                && out.stdout.contains(code)
                && out.stdout.contains("fired by `pay.reject`")
                && out.stdout.contains(&case.problem);
            let right = if case.accepted {
                out.exit_code == 0
            } else {
                refused
            };
            assert!(right, "{}: {} {}", case.name, out.stdout, out.stderr);
        }
        Ok(())
    });
}
