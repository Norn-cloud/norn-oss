//! Read a single authorized probe on stdin or emit the derived wire schemas.
use norn_ir::completeness::{probe_schema, report_schema};
use std::io::{self, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = io::stdout().lock();
    match std::env::args().nth(1).as_deref() {
        Some("probe-schema") => serde_json::to_writer_pretty(&mut out, &probe_schema())?,
        Some("report-schema") => serde_json::to_writer_pretty(&mut out, &report_schema())?,
        None => {
            let probe = serde_json::from_reader(io::stdin().lock())?;
            serde_json::to_writer_pretty(&mut out, &norn_checker::completeness::compare(&probe)?)?;
        }
        Some(_) => return Err("expected probe-schema, report-schema or stdin".into()),
    }
    writeln!(out)?;
    Ok(())
}
