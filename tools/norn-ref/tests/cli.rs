#![allow(
    clippy::disallowed_methods,
    reason = "CLI contract tests spawn the compiled interpreter"
)]

mod finite;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use norn_ref::diff_fixtures as check_oracle;
use serde_json::{Value, json};

#[test]
fn fixture_oracle_exercises_every_committed_treasury_program() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/authoring_v2");
    let report = check_oracle(&root).unwrap();
    assert_eq!(
        report,
        json!({"files":1,"programs":13,"cases":273,"evaluations":546})
    );
    let out = Command::new(env!("CARGO_BIN_EXE_norn-ref"))
        .arg("diff-fixtures")
        .arg(root)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        report
    );
}

#[test]
fn stdin_traps_have_nonzero_exit_status() {
    finite::check_property(0..8, |result| {
        let input = json!({"program":{"params":[],"body":{"lets":[],"result":result}}});
        let valid = serde_json::to_vec(&input).unwrap();
        let trap = norn_ref::execute("eval-program", &input).unwrap_err();
        for (request, trap) in [
            (valid.as_slice(), trap.code()),
            (&valid[..valid.len() - 1], "input-json"),
        ] {
            let mut child = Command::new(env!("CARGO_BIN_EXE_norn-ref"))
                .arg("eval-program")
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(request).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(!out.status.success());
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stderr).unwrap(),
                json!({"trap":trap})
            );
        }
    });
}
