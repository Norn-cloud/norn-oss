use std::collections::BTreeSet;

pub use norn_ui_checker::coverage;
use norn_ui_checker::coverage::{Capability, Mode, Need};
use serde::Deserialize;

use crate::route_table::{ROUTE_TABLE, RouteEffect};

const ENGINE_MODULES: &str = include_str!("../engine-modules.json");
const ENGINE_MODULES_FORMAT: &str = "norn-engine-modules/1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoScreen {
    Probe,
    Contract,
    Protocol,
    Process,
    SourceText,
    AliasOf(&'static str),
}

const WITHOUT_A_SCREEN: &[(&str, NoScreen)] = &[
    ("route:GET /healthz", NoScreen::Probe),
    ("route:GET /readyz", NoScreen::Probe),
    ("route:GET /v1/openapi.json", NoScreen::Contract),
    ("route:POST /v1/mcp", NoScreen::Protocol),
    (
        "route:GET /git/{org}/{env}/{repo}/info/refs",
        NoScreen::Protocol,
    ),
    (
        "route:POST /git/{org}/{env}/{repo}/git-upload-pack",
        NoScreen::Protocol,
    ),
    (
        "route:POST /git/{org}/{env}/{repo}/git-receive-pack",
        NoScreen::Protocol,
    ),
    (
        "route:GET /v1/defs",
        NoScreen::AliasOf("route:GET /v1/definitions"),
    ),
    (
        "route:POST /v1/objects/{type}/{id}:reveal",
        NoScreen::AliasOf("route:POST /v1/objects/{type}/{id}/reveal"),
    ),
    (
        "route:GET /v1/issues/{id}",
        NoScreen::AliasOf("route:GET /v1/issues"),
    ),
    (
        "tool:report_issue",
        NoScreen::AliasOf("route:POST /v1/issues/report"),
    ),
    (
        "tool:norn_plan_capacity",
        NoScreen::AliasOf("route:POST /v1/views/{viewId}/decision"),
    ),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineModules {
    format: String,
    modules: Vec<EngineModule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineModule {
    id: String,
    #[serde(rename = "source")]
    _source: String,
    reachable: bool,
}

pub fn classify(
    mut capabilities: Vec<Capability>,
    without_a_screen: &[(&str, NoScreen)],
) -> Result<Vec<Capability>, String> {
    let known: BTreeSet<String> = capabilities.iter().map(|c| c.id.clone()).collect();
    for (id, reason) in without_a_screen {
        if !known.contains(*id) {
            return Err(format!(
                "{id} is classified but the engine does not declare it"
            ));
        }
        if let NoScreen::AliasOf(target) = reason
            && (!known.contains(*target)
                || without_a_screen.iter().any(|(other, _)| other == target))
        {
            return Err(format!(
                "{id} is an alias of {target}, which needs no screen"
            ));
        }
    }
    for capability in &mut capabilities {
        if without_a_screen.iter().any(|(id, _)| *id == capability.id) {
            capability.need = Need::None;
        }
    }
    Ok(capabilities)
}

fn value_kinds() -> Result<Vec<String>, String> {
    let schema = serde_json::to_value(schemars::schema_for!(norn_ir::v2::ty::CoreType))
        .map_err(|error| error.to_string())?;
    let kinds: Vec<String> = schema
        .get("oneOf")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|variant| variant.pointer("/properties/kind/const"))
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    if kinds.is_empty() {
        return Err("the value type schema lists no kinds".to_owned());
    }
    Ok(kinds)
}

pub fn host_inventory(
    commands: Vec<Capability>,
    commands_without_a_screen: &[(&str, NoScreen)],
) -> Result<Vec<Capability>, String> {
    let modules: EngineModules =
        serde_json::from_str(ENGINE_MODULES).map_err(|error| error.to_string())?;
    if modules.format != ENGINE_MODULES_FORMAT {
        return Err(format!("engine modules must be {ENGINE_MODULES_FORMAT}"));
    }
    let mut capabilities = commands;
    capabilities.extend(ROUTE_TABLE.iter().map(|route| {
        let mode = match route.effect {
            RouteEffect::Reads => Mode::See,
            RouteEffect::Commits => Mode::Do,
        };
        Capability::new(
            format!("route:{} {}", route.method, route.template),
            Need::Screen(mode),
        )
    }));
    for tool in crate::mcp::host_tools().map_err(|refusal| refusal.message)? {
        capabilities.push(Capability::new(
            format!("tool:{}", tool.name),
            Need::Screen(Mode::See),
        ));
    }
    for kind in value_kinds()? {
        capabilities.push(Capability::new(
            format!("value:{kind}"),
            Need::Screen(Mode::See),
        ));
        capabilities.push(Capability::new(
            format!("type:{kind}"),
            Need::Screen(Mode::Author),
        ));
    }
    capabilities.extend(modules.modules.into_iter().map(|module| {
        let need = if module.reachable {
            Need::None
        } else {
            Need::Host(Mode::See)
        };
        Capability::new(format!("module:{}", module.id), need)
    }));
    let exempt: Vec<(&str, NoScreen)> = WITHOUT_A_SCREEN
        .iter()
        .chain(commands_without_a_screen)
        .copied()
        .collect();
    classify(capabilities, &exempt)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), String>;

    fn need(inventory: &[Capability], id: &str) -> Option<Need> {
        inventory
            .iter()
            .find(|capability| capability.id == id)
            .map(|capability| capability.need.clone())
    }

    #[test]
    fn every_route_is_in_the_inventory_and_unclassified_ones_need_a_screen() -> TestResult {
        let inventory = host_inventory(Vec::new(), &[])?;
        for route in ROUTE_TABLE {
            let id = format!("route:{} {}", route.method, route.template);
            let found = need(&inventory, &id).ok_or_else(|| id.clone())?;
            let exempt = WITHOUT_A_SCREEN.iter().any(|(known, _)| *known == id);
            assert_eq!(found == Need::None, exempt, "{id}");
        }
        Ok(())
    }

    #[test]
    fn values_need_both_a_display_and_an_editor() -> TestResult {
        let inventory = host_inventory(Vec::new(), &[])?;
        assert_eq!(
            need(&inventory, "value:decimal"),
            Some(Need::Screen(Mode::See))
        );
        assert_eq!(
            need(&inventory, "type:decimal"),
            Some(Need::Screen(Mode::Author))
        );
        Ok(())
    }

    #[test]
    fn a_module_no_host_reaches_needs_a_host() -> TestResult {
        let inventory = host_inventory(Vec::new(), &[])?;
        assert_eq!(
            need(&inventory, "module:norn-cell/compose"),
            Some(Need::Host(Mode::See))
        );
        assert_eq!(need(&inventory, "module:norn-api/routes"), Some(Need::None));
        Ok(())
    }

    #[test]
    fn stale_and_circular_classifications_are_refused() {
        let route = || vec![Capability::new("route:GET /a", Need::Screen(Mode::See))];
        assert!(classify(route(), &[("route:GET /gone", NoScreen::Probe)]).is_err());
        assert!(
            classify(
                route(),
                &[("route:GET /a", NoScreen::AliasOf("route:GET /b"))]
            )
            .is_err()
        );
        assert!(
            classify(
                route(),
                &[("route:GET /a", NoScreen::AliasOf("route:GET /a"))]
            )
            .is_err()
        );
        assert!(classify(route(), &[("route:GET /a", NoScreen::Probe)]).is_ok());
    }
}
