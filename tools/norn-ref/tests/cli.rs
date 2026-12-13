#![allow(
    clippy::disallowed_methods,
    reason = "CLI contract tests spawn the compiled interpreter"
)]

mod finite;
use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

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
