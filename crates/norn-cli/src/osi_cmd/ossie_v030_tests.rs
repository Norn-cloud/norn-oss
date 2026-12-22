#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "Ossie 0.3 CLI tests"
)]

use super::*;
use crate::test_support::{TempWorkspace, repo_root};

const CONVERTED_SALES: &str = "fixtures/ir/metrics/ossie/sales.v030.yaml";

fn run_cli(args: &[&str]) -> CommandOutput {
    let cli = <crate::Cli as clap::Parser>::try_parse_from(args).expect("parse cli");
    crate::run(cli.command)
}

fn scaffold(input: &Path) -> CommandOutput {
    run_cli(&[
        "norn",
        "osi",
        "scaffold",
        input.to_str().expect("input path"),
        "--namespace",
        "sales",
        "--json",
    ])
}

#[test]
fn drafts_the_converter_sales_fixture_and_names_the_computed_fields() {
    let output = scaffold(&repo_root().join(CONVERTED_SALES));
    assert_eq!(output.exit_code, 0, "{}\n{}", output.stdout, output.stderr);
    let report: Value = serde_json::from_str(&output.stdout).expect("report");
    let typescript = report["typescript"].as_str().expect("typescript");
    assert!(typescript.contains("Order"));
    assert!(typescript.contains("Customer"));
    let pointers: Vec<&str> = report["conversionNotes"]
        .as_array()
        .expect("notes")
        .iter()
        .filter_map(|note| note["pointer"].as_str())
        .collect();
    assert_eq!(pointers, ["orders.net_total", "customers.customer_name"]);
    assert!(output.stderr.contains("subtotal - discount"));
}

#[test]
fn drafts_declared_types_instead_of_guessing_from_names() {
    let ws = TempWorkspace::new("ossie-v030-types").expect("workspace");
    let input = ws
        .write(
            "model.yaml",
            "version: 0.3.0.dev0\nname: buying\ndatasets:\n- name: orders\n  source: db.orders\n  primary_key: [reference]\n  fields:\n  - name: reference\n    datatype: String\n    expression: {sql: reference}\n  - name: units\n    datatype: Integer\n    expression: {sql: units}\n  - name: weight\n    datatype: Float\n    expression: {sql: weight}\n",
        )
        .expect("model");
    let output = scaffold(&input);
    assert_eq!(output.exit_code, 0, "{}\n{}", output.stdout, output.stderr);
    let report: Value = serde_json::from_str(&output.stdout).expect("report");
    let typescript = report["typescript"].as_str().expect("typescript");
    let units = typescript
        .lines()
        .find(|line| line.trim_start().starts_with("units:"))
        .expect("units field");
    assert!(units.contains("T.int("), "{units}");
    assert!(output.stderr.contains("changed orders.weight: Float"));
}

#[test]
fn import_reports_dropped_members() {
    let ws = TempWorkspace::new("ossie-v030-import").expect("workspace");
    let input = ws
        .write(
            "model.yaml",
            "version: 0.3.0.dev0\nname: buying\ndatasets:\n- name: orders\n  source: db.orders\n  fields:\n  - name: units\n    display_name: Units ordered\n    expression: {sql: units}\n",
        )
        .expect("model");
    let bundle = reader::parse_osi_path(&input, &mut InvocationBudget::new()).expect("reads");
    let output = with_notes(CommandOutput::ok(String::new()), &bundle.notes);
    assert!(
        output
            .stderr
            .contains("dropped /datasets/0/fields/0/display_name: Units ordered")
    );
}
