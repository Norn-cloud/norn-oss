use std::collections::BTreeMap;

use clap::{ArgAction, CommandFactory as _};
use serde_json::{Value, json};

const SNAPSHOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/cli.contract.json");
fn arg(a: &clap::Arg) -> Value {
    let mut aliases = a.get_all_aliases().unwrap_or_default();
    aliases.sort_unstable();
    let choices = a.get_possible_values();
    let values: Vec<_> = choices
        .iter()
        .map(clap::builder::PossibleValue::get_name)
        .collect();
    let defaults = a.get_default_values().iter().map(|v| v.to_string_lossy());
    let mult = matches!(a.get_action(), ArgAction::Append | ArgAction::Count)
        || a.get_num_args().is_some_and(|r| r.max_values() > 1);
    json!({
        "long": a.get_long(), "short": a.get_short().map(String::from), "aliases": aliases,
        "positional": a.is_positional(), "takes_value": a.get_action().takes_values(),
        "multiple": mult, "required": a.is_required_set(), "default": defaults.collect::<Vec<_>>(), "values": values,
    })
}
fn command(cmd: &clap::Command) -> Value {
    let args: BTreeMap<_, _> = cmd
        .get_arguments()
        .map(|a| (a.get_id().to_string(), arg(a)))
        .collect();
    let subcommands: BTreeMap<_, _> = cmd
        .get_subcommands()
        .map(|c| (c.get_name().to_owned(), command(c)))
        .collect();
    json!({ "args": args, "subcommands": subcommands })
}
#[cfg(not(feature = "scenarios"))]
fn keep_recorded_scenarios(doc: &mut Value) {
    let text = std::fs::read_to_string(SNAPSHOT).unwrap_or_default();
    let snapshot: Value = serde_json::from_str(&text).unwrap_or_default();
    let recorded = snapshot.pointer("/subcommands/test").cloned();
    if let Some(slot) = doc.get_mut("subcommands") {
        let mut subcommands: BTreeMap<String, Value> =
            serde_json::from_value(slot.take()).unwrap_or_default();
        let built = subcommands.insert("test".to_owned(), recorded.unwrap_or_default());
        assert_eq!(built, None, "`norn test` needs the scenarios feature");
        *slot = json!(subcommands);
    }
}
fn contract() -> String {
    let mut doc = command(&super::Cli::command());
    #[cfg(not(feature = "scenarios"))]
    keep_recorded_scenarios(&mut doc);
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("format".to_owned(), json!("norn-cli-contract/2"));
    }
    let json = serde_json::to_string_pretty(&doc).unwrap_or_default();
    format!("{json}\n")
}
#[test]
fn the_cli_contract_matches_its_snapshot() {
    assert_oracle(&contract());
}
fn assert_oracle(current: &str) {
    let candidate = std::env::var_os("NORN_CLI_CONTRACT_CANDIDATE");
    if candidate.is_none() && std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        std::fs::write(SNAPSHOT, current).unwrap_or_else(|e| panic!("{SNAPSHOT}: {e}"));
        return;
    }
    if std::fs::read_to_string(SNAPSHOT).is_ok_and(|recorded| recorded == current) {
        return;
    }
    if let Some(path) = candidate {
        std::fs::write(path, current).unwrap_or_else(|e| panic!("CLI candidate: {e}"));
    }
    panic!(
        "cli.contract.json differs from Clap. Review the CI candidate or rerun with NORN_BLESS=1"
    );
}
