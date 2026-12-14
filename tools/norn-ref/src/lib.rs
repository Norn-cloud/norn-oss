//! Independent evaluation of structured v2 JSON programs, views, and action traces.
//!
//! Standalone workspace (`serde`, `serde_json`, `sha2` only; verified by `tests/independence.rs`).
//! CLI subcommands: `eval-program`, `eval-view`, `replay-trace`, and `diff-fixtures`.

mod action;
mod calendar;
mod catalog;
mod decimal;
mod eval;
mod fixtures;
mod ir;
mod labels;
mod laws;
mod ops;
mod rational;
mod state;
mod store;
mod tzdb;
pub mod value;
mod view;

use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};

pub use fixtures::diff_fixtures;
pub use rational::Rat;

/// An interpreter trap or a refusal declared by the application.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Fault {
    Code(&'static str),
    /// Safe context for debugging. Only the stable code crosses the CLI boundary.
    Input {
        code: &'static str,
        detail: String,
    },
    Refused(String),
}

impl Fault {
    fn number<E: std::fmt::Display>(code: &'static str) -> impl FnOnce(E) -> Self {
        move |error| Self::Input {
            code,
            detail: error.to_string(),
        }
    }

    pub fn io(code: &'static str) -> impl FnOnce(std::io::Error) -> Self {
        move |error| Self::Input {
            code,
            detail: error.kind().to_string(),
        }
    }

    pub fn json(code: &'static str) -> impl FnOnce(serde_json::Error) -> Self {
        move |error| Self::Input {
            code,
            detail: format!(
                "{:?} at {}:{}",
                error.classify(),
                error.line(),
                error.column()
            ),
        }
    }

    #[must_use]
    pub fn code(&self) -> &str {
        match self {
            Self::Code(code) | Self::Input { code, .. } => code,
            Self::Refused(code) => code,
        }
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(self.code())
    }
}

impl std::error::Error for Fault {}

pub type Result<T> = std::result::Result<T, Fault>;

fn ensure(ok: bool, code: &'static str) -> Result<()> {
    ok.then_some(()).ok_or(Fault::Code(code))
}

fn decode<T: DeserializeOwned>(v: &Json) -> Result<T> {
    serde_json::from_value(v.clone()).map_err(Fault::json("invalid-ir"))
}

fn optional<T: DeserializeOwned + Default>(v: &Json, name: &str) -> Result<T> {
    v.get(name).map_or_else(|| Ok(T::default()), decode)
}

fn array(v: &Json) -> Result<&[Json]> {
    v.as_array().map(Vec::as_slice).ok_or(Fault::Code("array"))
}

fn items<'a>(v: &'a Json, field: &str) -> Result<&'a [Json]> {
    v.get(field).map_or(Ok(&[]), array)
}

fn string(v: &Json) -> Result<&str> {
    v.as_str().ok_or(Fault::Code("string"))
}

fn opt_date(v: &Json, field: &str) -> Result<Option<i32>> {
    v.get(field).map(|s| calendar::date(string(s)?)).transpose()
}

fn lookup_read(reads: &Json, p: &ir::Path) -> Option<Json> {
    let mut cur = reads.get(&p.alias);
    for hop in &p.hops {
        cur = cur.and_then(|v| v.get(hop));
    }
    cur.and_then(|v| v.get(&p.property)).cloned()
}

fn program(request: &Json, fuel: &mut u64) -> Result<Json> {
    let read = |p: &ir::Path| Ok(lookup_read(&request["reads"], p));
    let settings = optional::<Vec<ir::Setting>>(request, "settings")?;
    let ctx = eval::Context {
        input: &request["input"],
        read: &read,
        settings: &settings,
        today: opt_date(request, "today")?,
    };
    let prog = if request.get("ruleVersion").is_some() {
        request
    } else {
        request.get("program").unwrap_or(request)
    };
    Ok(eval::rule(prog, &ctx, fuel)?.wire())
}

/// Execute one JSON request in a fresh evaluator.
///
/// # Errors
/// Returns the trap code or application refusal when evaluation fails.
pub fn execute(command: &str, request: &Json) -> Result<Json> {
    let initial = request
        .get("fuel")
        .map(decode)
        .transpose()?
        .unwrap_or(1_000_000);
    let mut fuel = initial;
    match command {
        "eval-program" => {
            let value = program(request, &mut fuel)?;
            Ok(json!({"value": value, "fuelUsed": initial - fuel}))
        }
        "eval-view" => Ok(json!({"rows": view::evaluate(request, &mut fuel)?})),
        "replay-trace" => state::replay(request, &mut fuel),
        _ => Err(Fault::Code("unknown-command")),
    }
}
