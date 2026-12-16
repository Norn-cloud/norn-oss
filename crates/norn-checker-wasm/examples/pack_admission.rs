#![doc = " One native checker ABI request for the scoped pack replay."]
use std::io::{self, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let artifacts = io::read_to_string(io::stdin().lock())?;
    let result = norn_checker_wasm::check_artifact_set_json(&artifacts, r#"{"base":[]}"#)?;
    writeln!(io::stdout().lock(), "{result}")?;
    Ok(())
}
