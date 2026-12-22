use std::path::Path;

use clap::CommandFactory as _;
use norn_api::screens::{
    NoScreen,
    coverage::{
        Capability, Day, Exceptions, Mode, Need, Surfaces, check_coverage, model_inventory,
    },
    host_inventory,
};
use norn_authoring::v2::DefinitionKind;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::CommandOutput;
use super::fs_io::{InvocationBudget, TrustedDir};
use crate::check_render::CheckRun;

const MS_PER_DAY: u64 = 86_400_000;

const COMMANDS_WITHOUT_A_SCREEN: &[(&str, NoScreen)] = &[
    ("command:mcp", NoScreen::Protocol),
    ("command:serve", NoScreen::Process),
    ("command:serve init-systemd", NoScreen::Process),
    ("command:dev", NoScreen::Process),
    ("command:version", NoScreen::Probe),
    ("command:openapi", NoScreen::Contract),
    ("command:capabilities", NoScreen::Contract),
    ("command:fmt", NoScreen::SourceText),
    ("command:compile", NoScreen::SourceText),
    ("command:profile", NoScreen::SourceText),
    ("command:source-digest", NoScreen::SourceText),
    (
        "command:perform",
        NoScreen::AliasOf("route:POST /v2/actions/{actionId}"),
    ),
    (
        "command:cell plan",
        NoScreen::AliasOf("route:POST /v1/cell/definitions:plan"),
    ),
    (
        "command:cell apply",
        NoScreen::AliasOf("route:POST /v1/cell/definitions:apply"),
    ),
    ("command:pack add", NoScreen::AliasOf("command:add")),
    (
        "command:serve backup",
        NoScreen::AliasOf("command:cell backup"),
    ),
];

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    surfaces: String,
    exceptions: String,
    engine: bool,
}

pub(super) struct Screens {
    surfaces: Surfaces,
    exceptions: Exceptions,
    engine: bool,
}

fn commands(parent: &clap::Command, prefix: &str, found: &mut Vec<String>) {
    for command in parent.get_subcommands() {
        let name = format!("{prefix}{}", command.get_name());
        if !command.has_subcommands() || !command.is_subcommand_required_set() {
            found.push(name.clone());
        }
        commands(command, &format!("{name} "), found);
    }
}

fn author_inventory() -> Result<Vec<Capability>, String> {
    let mut names = Vec::new();
    commands(&crate::Cli::command(), "", &mut names);
    let author = Need::Screen(Mode::Author);
    let mut found: Vec<Capability> = names
        .iter()
        .map(|name| Capability::new(format!("command:{name}"), author.clone()))
        .collect();
    for spec in crate::mcp_tools::TOOL_SPECS {
        if !names.iter().any(|name| name == spec.op) {
            found.push(Capability::new(format!("tool:{}", spec.op), author.clone()));
        }
    }
    found.push(Capability::new(
        format!("tool:{}", norn_checker_wasm::CHECK_ANSWERABLE_TOOL_NAME),
        author.clone(),
    ));
    for kind in DefinitionKind::ALL {
        let name = serde_json::to_value(kind).map_err(|error| error.to_string())?;
        let name = name.as_str().ok_or("a definition kind has no wire name")?;
        found.push(Capability::new(format!("kind:{name}"), author.clone()));
    }
    Ok(found)
}

fn engine_inventory() -> Result<Vec<Capability>, String> {
    host_inventory(author_inventory()?, COMMANDS_WITHOUT_A_SCREEN)
}

fn read(root: &TrustedDir, path: &str, budget: &mut InvocationBudget) -> Result<String, String> {
    root.try_read_regular_file_rel(Path::new(path), budget)?
        .ok_or_else(|| format!("uiCoverage: {path} is missing"))
}

fn decode<T: DeserializeOwned>(path: &str, text: &str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|error| format!("uiCoverage: {path}: {error}"))
}

fn today() -> Result<Day, String> {
    let now = norn_api::http_server::wall_clock_ms().ok_or("uiCoverage: no usable clock")?;
    i64::try_from(now / MS_PER_DAY)
        .map(Day::from_unix_days)
        .map_err(|error| error.to_string())
}

fn sources_are_current(
    surfaces: &Surfaces,
    root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<(), String> {
    if surfaces.sources.values().all(Vec::is_empty) {
        return Err("uiCoverage: the surfaces file names no source".to_owned());
    }
    let sources = surfaces
        .sources
        .iter()
        .flat_map(|(digest, paths)| paths.iter().map(move |path| (path, digest)));
    for (path, digest) in sources {
        let current = crate::cache::sha256_hex(read(root, path, budget)?.as_bytes());
        if current != *digest {
            return Err(format!(
                "uiCoverage: {path} changed after the surfaces file was written; generate it again"
            ));
        }
    }
    Ok(())
}

fn merge(report: &mut Value, coverage: Value, diagnostics: Vec<Value>) -> Result<(), String> {
    let object = report
        .as_object_mut()
        .ok_or("uiCoverage: the check report is not an object")?;
    if !diagnostics.is_empty() {
        let listed = match object
            .entry("diagnostics")
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            Value::Object(nested) => nested
                .entry("diagnostics")
                .or_insert_with(|| Value::Array(Vec::new())),
            listed => listed,
        };
        listed
            .as_array_mut()
            .ok_or("uiCoverage: the check report has no diagnostics list")?
            .extend(diagnostics);
        for key in ["admitted", "ok"] {
            if let Some(admitted) = object.get_mut(key) {
                *admitted = Value::Bool(false);
            }
        }
    }
    object.insert("uiCoverage".to_owned(), coverage);
    report.sort_all_objects();
    Ok(())
}

impl Policy {
    pub(super) fn from_manifest(value: &Value) -> Result<Option<Self>, String> {
        value
            .get("uiCoverage")
            .map(|raw| {
                serde_json::from_value(raw.clone())
                    .map_err(|error| format!("norn.json uiCoverage: {error}"))
            })
            .transpose()
    }

    pub(super) fn read(&self, root: &TrustedDir) -> Result<Screens, String> {
        let mut budget = InvocationBudget::new();
        let surfaces: Surfaces = decode(&self.surfaces, &read(root, &self.surfaces, &mut budget)?)?;
        let exceptions: Exceptions = decode(
            &self.exceptions,
            &read(root, &self.exceptions, &mut budget)?,
        )?;
        sources_are_current(&surfaces, root, &mut budget)?;
        Ok(Screens {
            surfaces,
            exceptions,
            engine: self.engine,
        })
    }
}

impl Screens {
    fn covered(&self, stdout: &str, artifacts: &str, today: Day) -> Result<(String, bool), String> {
        let artifacts: Vec<Value> = decode("compiled model", artifacts)?;
        let mut inventory = model_inventory(&artifacts);
        if self.engine {
            inventory.extend(engine_inventory()?);
        }
        let result = check_coverage(&inventory, &self.surfaces, &self.exceptions, today);
        let mut report: Value = decode("check report", stdout)?;
        let refused = !result.diagnostics.is_empty();
        merge(
            &mut report,
            json!({
                "needed": result.needed,
                "covered": result.covered,
                "excepted": result.excepted,
            }),
            result.diagnostics_json(),
        )?;
        Ok((report.to_string(), refused))
    }
}

pub(super) fn apply(
    screens: Result<Screens, String>,
    mut run: CheckRun,
    artifacts: &str,
) -> CheckRun {
    if run.output.stdout.is_empty() {
        return run;
    }
    let covered = screens.and_then(|screens| {
        today().and_then(|day| screens.covered(&run.output.stdout, artifacts, day))
    });
    match covered {
        Ok((stdout, refused)) => {
            run.output.stdout = stdout;
            if refused {
                run.output.exit_code = run.output.exit_code.max(1);
            }
            run
        }
        Err(error) => CommandOutput {
            stdout: String::new(),
            stderr: format!("norn: {error}"),
            exit_code: 1,
        }
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ORDERS: &str = "resource orders = readOrders()";

    fn surfaces(capability: &str) -> Value {
        json!({
            "format": "norn-ui-surfaces/1",
            "sources": { (crate::cache::sha256_hex(ORDERS.as_bytes())): ["orders.contract"] },
            "roots": ["App"],
            "links": {},
            "bindings": [{ "id": "orders", "admits": [
                { "capability": capability, "mode": "see", "site": "orders.ts:1" }
            ] }],
            "controls": [{ "page": "App", "binding": "orders", "site": "orders.contract:1", "outcomes": ["shown"] }]
        })
    }

    fn check(
        contract: &str,
        surfaces: &Value,
    ) -> Result<(Value, bool), Box<dyn std::error::Error>> {
        let workspace = crate::test_support::TempWorkspace::new("ui-coverage")?;
        workspace.write("orders.contract", contract)?;
        workspace.write("ui-surfaces.json", &surfaces.to_string())?;
        workspace.write(
            "ui-exceptions.json",
            r#"{"format":"norn-ui-exceptions/1","exceptions":[]}"#,
        )?;
        let policy = Policy {
            surfaces: "ui-surfaces.json".to_owned(),
            exceptions: "ui-exceptions.json".to_owned(),
            engine: false,
        };
        let artifacts = json!([{ "payload": { "extensions": { "norn.v2/1.0.0": {
            "object": { "name": "shop.Order" }
        } } } }]);
        let root = TrustedDir::open(workspace.path())?;
        let day = Day::parse("2026-12-24").ok_or("date")?;
        let (report, refused) = policy.read(&root)?.covered(
            r#"{"admitted":true,"diagnostics":[]}"#,
            &artifacts.to_string(),
            day,
        )?;
        Ok((serde_json::from_str(&report)?, refused))
    }

    #[test]
    fn a_covered_project_stays_admitted() -> TestResult {
        let (report, refused) = check(ORDERS, &surfaces("object:shop.Order"))?;
        assert!(!refused);
        assert_eq!(report["admitted"], true);
        assert_eq!(
            report["uiCoverage"],
            json!({ "needed": 1, "covered": 1, "excepted": 0 })
        );
        Ok(())
    }

    #[test]
    fn a_gap_and_a_call_to_nothing_refuse_the_project() -> TestResult {
        let (report, refused) = check(ORDERS, &surfaces("object:shop.Gone"))?;
        assert!(refused);
        assert_eq!(report["admitted"], false);
        let codes: BTreeSet<&str> = report["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["code"].as_str())
            .collect();
        assert_eq!(
            codes,
            BTreeSet::from(["ui.coverage.unbound", "ui.coverage.unknown"])
        );
        Ok(())
    }

    #[test]
    fn a_screen_edited_after_its_facts_were_written_is_refused() {
        assert!(check("text \"nothing\"", &surfaces("object:shop.Order")).is_err());
    }

    #[test]
    fn the_engine_inventory_lists_commands_kinds_and_tools_once() -> TestResult {
        let inventory = engine_inventory()?;
        let ids: BTreeSet<&str> = inventory.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), inventory.len());
        for id in [
            "command:check",
            "command:cell verify-proof inclusion",
            "kind:no-overlap",
            "tool:norn_check_answerable",
            "route:POST /v1/views/{viewId}/decision",
        ] {
            assert!(ids.contains(id), "{id}");
        }
        assert!(!ids.contains("tool:check"));
        Ok(())
    }

    #[test]
    fn the_manifest_entry_is_closed() {
        let entry = |value| Policy::from_manifest(&json!({ "uiCoverage": value }));
        assert!(entry(json!({ "surfaces": "a", "exceptions": "b", "engine": true })).is_ok());
        assert!(entry(json!({ "surfaces": "a", "exceptions": "b" })).is_err());
        assert!(
            entry(json!({ "surfaces": "a", "exceptions": "b", "engine": true, "allow": "*" }))
                .is_err()
        );
        assert!(matches!(Policy::from_manifest(&json!({})), Ok(None)));
    }
}
