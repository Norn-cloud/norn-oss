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

fn pay_mod(states: &str, endings: &str, create_cmd: &str, actions: &[&str]) -> String {
    let body = actions.join("\n");
    format!(
        "import {{ Norn, T }} from \"@norn/authoring/v2\"\n\
export const pay = Norn.domain({{ namespace: \"pay\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"pay.ops\" }})\n\
export const Transfer = Norn.object(pay, {{ name: \"Transfer\", implements: [\"finance.CashContainer\"], properties: {{ row_id: T.text({{ maxBytes: 64 }}), position: T.int({{ lo: 1, hi: 3 }}), receipt_digest: T.text({{ maxBytes: 128 }}), note: T.text({{ maxBytes: 64 }}) }}, lifecycle: {{ states: [{states}], initial: \"pending\"{endings} }} }})\n\
export const BadState = Norn.refusal(pay, {{ code: \"bad_state\", status: \"precondition\" }})\n\
export const create = Norn.action(pay, {{ id: \"create\", produces: {{ transfer: Transfer }}, {create_cmd} decide: (_ctx) => ({{ write: {{ transfer: {{ status: \"pending\", row_id: \"r1\", position: 1, receipt_digest: \"none\", note: \"init\" }} }} }}) }})\n\
{body}\n\
export const ops = Norn.access(pay, {{ id: \"ops\", roles: [\"operator\"] }})\n"
    )
}

fn act(id: &str, attrs: &str, guard: &str, write: &str) -> String {
    format!(
        "export const {id} = Norn.action(pay, {{ id: \"{id}\", pins: {{ transfer: Transfer }}, {attrs} decide: (ctx) => ({{ refuse: [Norn.refuseIf({guard}, BadState)], write: {{ transfer: {{ {write} }} }} }}) }})"
    )
}

fn check_pay(
    name: &str,
    src: &str,
    flagged: Option<&str>,
    clean: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let scratch = TempWorkspace::new(name)?;
    let file = scratch.write("pay.ts", src)?;
    let out = check_source(&file, Some("org_demo"), Some("dev"), false, None);
    let code = "red_team.admission.unauthenticated_settlement";
    if let Some(action) = flagged {
        assert_eq!(out.exit_code, 1, "{name}: {} {}", out.stdout, out.stderr);
        assert!(
            out.stdout.contains(code) && out.stdout.contains(action),
            "{name}: {}",
            out.stdout
        );
        if let Some(ok_act) = clean {
            assert!(
                !out.stdout.contains(&format!("fired by `{ok_act}`")),
                "{name}: {}",
                out.stdout
            );
        }
    } else {
        assert_eq!(out.exit_code, 0, "{name}: {} {}", out.stdout, out.stderr);
        assert!(!out.stdout.contains(code), "{name}: {}", out.stdout);
    }
    Ok(())
}

#[test]
fn typed_local_cancellation_vs_external_settlement_admission()
-> Result<(), Box<dyn std::error::Error>> {
    let rcpt = "acceptReceipt: { referenceField: \"provider_ref\", manifestDigest: \"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\", digestProperty: \"receipt_digest\" },";
    let rcpt_st = "acceptReceipt: { referenceField: \"provider_ref\", manifestDigest: \"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\", digestProperty: \"receipt_digest\", resultBindings: { status: \"provider_status\" } },";
    let cmd = "commands: [{ connector: \"bank\", operation: \"create\", doctype: \"Transfer\", fields: { transfer_id: \"ids.transfer\" } }],";
    let s4 = "\"pending\", \"dispatched\", \"settled\", \"rejected\"";
    let e4 = ", endings: { settled: \"completed\", rejected: \"cancelled\" }";
    let s5 = "\"pending\", \"dispatched\", \"settled\", \"rejected\", \"aborted\"";
    let e5 =
        ", endings: { settled: \"completed\", rejected: \"cancelled\", aborted: \"cancelled\" }";
    let sp = "\"pending\", \"queued\", \"approved\", \"rejected\"";
    let ep = ", endings: { approved: \"completed\", rejected: \"cancelled\" }";
    let gp = "ctx.transfer.status !== \"pending\"";
    let gd = "ctx.transfer.status !== \"dispatched\"";
    let gq = "ctx.transfer.status !== \"queued\"";
    let gm = "ctx.transfer.status !== \"pending\" && ctx.transfer.status !== \"dispatched\"";
    let gpq = "ctx.transfer.status !== \"pending\" && ctx.transfer.status !== \"queued\"";
    let d = act("dispatch", cmd, gp, "status: \"dispatched\"");
    let r = act("reject", "", gp, "status: \"rejected\"");
    let ok = act("settle", rcpt, gd, "status: \"settled\"");
    let raw = act("settle", "", gd, "status: \"settled\"");
    let after = act("cancel_after", "", gd, "status: \"aborted\"");
    let mixed = act("reject", "", gm, "status: \"rejected\"");
    let prov = act("provider_reject", rcpt, gd, "status: \"rejected\"");
    let xw = "status: \"rejected\", note: \"provider_err\"";
    let extra = act("reject", "", gp, xw);
    let retry = act("retry", "", gd, "status: \"pending\"");
    let stage = act("stage", "", gp, "status: \"queued\"");
    let appr = act("approve", cmd, gq, "status: \"approved\"");
    let pre = act("reject", "", gpq, "status: \"rejected\"");
    let rows = "export const Batch = Norn.object(pay, { name: \"Batch\", implements: [\"finance.Receivable\"], properties: { label: T.text({ maxBytes: 32 }) }, ownedRows: { items: { of: Transfer, max: 3 } } })\n\
export const sync_batch = Norn.action(pay, { id: \"sync_batch\", pins: { batch: Batch }, ownedRows: { batch: { items: \"items\" } }, decide: (_ctx) => ({ refuse: [], write: { batch: { label: \"synced\" } } }) })";
    let reopen = act("reopen", rcpt_st, gd, "note: \"reopened\"");
    let m4 = |e: &str, a: &[&str]| pay_mod(s4, e, "", a);
    let rej = Some("pay.reject");
    let refuse = |n: &str, src: &str| check_pay(n, src, rej, None);
    let s2 = "\"pending\", \"rejected\"";
    let e2 = ", endings: { rejected: \"cancelled\" }";
    check_pay("admit_pending", &m4(e4, &[&d, &r, &ok]), None, None)?;
    check_pay(
        "no_receipt",
        &m4(e4, &[&d, &r, &raw]),
        Some("pay.settle"),
        rej,
    )?;
    check_pay(
        "after_disp",
        &pay_mod(s5, e5, "", &[&d, &r, &ok, &after]),
        Some("pay.cancel_after"),
        rej,
    )?;
    refuse("mixed_cancel", &m4(e4, &[&d, &mixed, &ok]))?;
    refuse("ambig_end", &m4(e4, &[&d, &r, &prov, &ok]))?;
    refuse("no_endings", &m4("", &[&d, &r, &ok]))?;
    refuse("extra_write", &m4(e4, &[&d, &extra, &ok]))?;
    refuse("retry_loop", &m4(e4, &[&d, &retry, &r, &ok]))?;
    refuse("owned_rows", &m4(e4, &[&d, &r, &ok, rows]))?;
    refuse("rcpt_status", &m4(e4, &[&d, &r, &reopen, &ok]))?;
    check_pay(
        "multi_pre",
        &pay_mod(sp, ep, "", &[&stage, &appr, &pre]),
        None,
        None,
    )?;
    refuse("create_cmd", &pay_mod(s2, e2, cmd, &[&r]))?;
    Ok(())
}
