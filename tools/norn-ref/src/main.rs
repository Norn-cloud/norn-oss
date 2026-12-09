use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;

use norn_ref::{Fault, Result, diff_fixtures, execute};
use serde_json::{Value as Json, json};

fn run() -> Result<Json> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or(Fault::Code("missing-command"))?;
    let file = args.next();
    if args.next().is_some() {
        return Err(Fault::Code("too-many-arguments"));
    }
    if command == "diff-fixtures" {
        return diff_fixtures(Path::new(
            file.as_deref().unwrap_or("fixtures/authoring_v2"),
        ));
    }
    let input: Box<dyn Read> = match file.as_deref() {
        Some("-") | None => Box::new(io::stdin().lock()),
        Some(path) => Box::new(File::open(path).map_err(|_| Fault::Code("input-file"))?),
    };
    let request = serde_json::from_reader(input).map_err(|_| Fault::Code("input-json"))?;
    execute(&command, &request)
}

fn main() -> ExitCode {
    match run() {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"trap":error.code()}));
            ExitCode::FAILURE
        }
    }
}
