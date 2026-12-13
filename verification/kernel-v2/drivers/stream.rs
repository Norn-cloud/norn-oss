use serde_json::Value;
use std::io::{self, Write};

pub(super) type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn record(mut apply: impl FnMut(&str, &Value) -> Result<Value>) -> Result {
    let mut output = io::stdout().lock();
    for line in io::stdin().lines() {
        let input: Value = serde_json::from_str(&line?)?;
        let state = apply(
            input["action"].as_str().ok_or("missing action")?,
            &input["args"],
        )?;
        writeln!(output, "\n{state}")?;
    }
    Ok(())
}
