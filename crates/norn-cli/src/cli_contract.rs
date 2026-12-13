//! The CLI's commands and flags as a frozen, additive-only contract.
//!
//! CI exports the generated candidate on drift. Review the diff before
//! updating `cli.contract.json` with the candidate or locally with `NORN_BLESS=1`.
use std::collections::BTreeMap;

use clap::{ArgAction, CommandFactory as _};
use serde_json::{Value, json};

const SNAPSHOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/cli.contract.json");

fn arg(arg: &clap::Arg) -> Value {
    let mut aliases = arg.get_all_aliases().unwrap_or_default();
    aliases.sort_unstable();
    let values: Vec<String> = arg
        .get_possible_values()
        .iter()
        .map(|value| value.get_name().to_owned())
        .collect();
    let defaults: Vec<String> = arg
        .get_default_values()
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    json!({
        "long": arg.get_long(),
        "short": arg.get_short().map(String::from),
        "aliases": aliases,
        "positional": arg.is_positional(),
        "takes_value": arg.get_action().takes_values(),
        "multiple": matches!(arg.get_action(), ArgAction::Append | ArgAction::Count)
            || arg.get_num_args().is_some_and(|range| range.max_values() > 1),
        "required": arg.is_required_set(),
        "default": defaults,
        "values": values,
    })
}

fn command(cmd: &clap::Command) -> Value {
    let args: BTreeMap<String, Value> = cmd
        .get_arguments()
        .map(|a| (a.get_id().to_string(), arg(a)))
        .collect();
    let subcommands: BTreeMap<String, Value> = cmd
        .get_subcommands()
        .map(|c| (c.get_name().to_owned(), command(c)))
        .collect();
    json!({ "args": args, "subcommands": subcommands })
}

/// The contract document of the `norn` CLI.
fn contract() -> String {
    let mut document = command(&super::Cli::command());
    if let Some(object) = document.as_object_mut() {
        object.insert("format".to_owned(), json!("norn-cli-contract/1"));
    }
    let mut text = serde_json::to_string_pretty(&document).unwrap_or_default();
    text.push('\n');
    text
}

#[test]
fn the_cli_contract_matches_its_snapshot() {
    let current = contract();
    let rendered: Value = serde_json::from_str(&current).expect("contract");
    insta::assert_snapshot!(rendered["format"].as_str().expect("format"), @"norn-cli-contract/1");
    let candidate = std::env::var_os("NORN_CLI_CONTRACT_CANDIDATE");
    if candidate.is_none() && std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        std::fs::write(SNAPSHOT, &current).unwrap_or_else(|error| panic!("{SNAPSHOT}: {error}"));
        return;
    }
    if std::fs::read_to_string(SNAPSHOT).is_ok_and(|recorded| recorded == current) {
        return;
    }
    if let Some(path) = candidate {
        std::fs::write(path, current).unwrap_or_else(|error| panic!("CLI candidate: {error}"));
    }
    panic!(
        "cli.contract.json differs from Clap. Review the CI candidate or rerun with NORN_BLESS=1"
    );
}
