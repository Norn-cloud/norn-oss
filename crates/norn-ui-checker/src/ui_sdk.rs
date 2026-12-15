//! The pinned UI SDK catalog parsed from `catalog/ui-sdk.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_ir::{
    LocaleText, WidgetBehavior, WidgetCallOutcome, WidgetCatalogEntry, WidgetCatalogEvent,
    WidgetComponent, WidgetMachineCall, WidgetMachineEffect, WidgetMachineEventSource,
    WidgetMachineField, WidgetNode, WidgetText, WidgetTrust, WidgetUx, WidgetValueType,
    WidgetViewKind,
};
use serde_json::Value;

use crate::ui_ontology::datalog::walk_nodes;

/// The generated catalog's exact bytes.
pub const CATALOG_JSON: &str = include_str!("../catalog/ui-sdk.json");
/// A catalog entry id naming a UI SDK primitive: `ui-sdk:<component>`.
pub const ENTRY_PREFIX: &str = "ui-sdk:";
/// Renderer capabilities every contract requires (L6).
pub const AGENT_CAPABILITIES: [&str; 2] = ["agent:confirm", "agent:redaction"];

/// What a document may set an option to.
#[derive(Debug, Clone, PartialEq)]
pub enum OptionKind {
    Boolean,
    Text,
    Number,
    Enum(Vec<Value>),
    Union(BTreeSet<String>, Vec<Value>),
    Callback(Option<Box<OptionKind>>),
    Other,
}

/// One UI SDK primitive as the catalog records it.
#[derive(Debug, Clone, Default)]
pub struct Primitive {
    pub options: BTreeMap<String, OptionKind>,
    pub dismiss_attempts: BTreeSet<String>,
    pub dismiss_reasons: BTreeSet<String>,
    pub item_dismiss_reasons: BTreeSet<String>,
    pub parts: BTreeSet<String>,
    pub behaviors: BTreeSet<String>,
    pub agent_actions: Vec<String>,
}

/// The parsed catalog.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub version: String,
    pub behaviors: BTreeSet<String>,
    pub primitives: BTreeMap<String, Primitive>,
}

/// The catalog, parsed once.
#[must_use]
pub fn catalog() -> Option<&'static Catalog> {
    static PARSED: OnceLock<Option<Catalog>> = OnceLock::new();
    PARSED.get_or_init(|| parse(CATALOG_JSON)).as_ref()
}

fn strings(value: Option<&Value>) -> BTreeSet<String> {
    value.and_then(Value::as_array).map_or_default(|a| {
        a.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

fn option_kind(spec: &Value) -> Option<OptionKind> {
    let values = || spec.get("values").and_then(Value::as_array).cloned();
    Some(match spec.get("type")?.as_str()? {
        "boolean" => OptionKind::Boolean,
        "string" => OptionKind::Text,
        "number" => OptionKind::Number,
        "enum" => OptionKind::Enum(values()?),
        "union" => OptionKind::Union(strings(spec.get("kinds")), values()?),
        "callback" => {
            OptionKind::Callback(spec.get("argument").and_then(option_kind).map(Box::new))
        }
        _ => OptionKind::Other,
    })
}

fn read_options(spec: Option<&Value>, into: &mut BTreeMap<String, OptionKind>) -> Option<()> {
    for (name, option) in spec?.as_object()? {
        into.insert(name.clone(), option_kind(option)?);
    }
    Some(())
}

/// Parse catalog bytes; `None` when they are not a catalog.
#[must_use]
pub fn parse(json: &str) -> Option<Catalog> {
    let root: Value = serde_json::from_str(json).ok()?;
    let mut primitives = BTreeMap::new();
    for (component, spec) in root.get("primitives")?.as_object()? {
        let mut primitive = Primitive {
            dismiss_attempts: strings(spec.get("dismissAttempts")),
            dismiss_reasons: strings(spec.get("dismissReasons")),
            item_dismiss_reasons: strings(spec.get("itemDismissReasons")),
            parts: strings(spec.get("parts")),
            behaviors: strings(spec.get("behaviors")),
            agent_actions: spec
                .get("agent")?
                .get("actions")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            ..Primitive::default()
        };
        read_options(spec.get("options"), &mut primitive.options)?;
        if spec.get("itemOptions").is_some() {
            read_options(spec.get("itemOptions"), &mut primitive.options)?;
        }
        primitives.insert(component.clone(), primitive);
    }
    Some(Catalog {
        version: root.get("version")?.as_str()?.to_owned(),
        behaviors: strings(root.get("behaviors")),
        primitives,
    })
}

/// The UI SDK component an entry id names, if it names one.
#[must_use]
pub fn component(entry_id: &str) -> Option<&str> {
    entry_id.strip_prefix(ENTRY_PREFIX)
}

/// The primitive a catalog node places, when it places a UI SDK primitive this catalog has.
#[must_use]
pub fn primitive_of(node: &WidgetNode) -> Option<(&str, &'static Primitive)> {
    let WidgetComponent::Catalog { entry, .. } = &node.component else {
        return None;
    };
    if entry.widget.is_some() {
        return None;
    }
    let name = component(&entry.entry_id)?;
    Some((name, catalog()?.primitives.get(name)?))
}

fn prop_type(kind: &OptionKind) -> Option<WidgetValueType> {
    match kind {
        OptionKind::Boolean => Some(WidgetValueType::Boolean),
        OptionKind::Text => Some(WidgetValueType::Text),
        OptionKind::Number => Some(WidgetValueType::Number),
        OptionKind::Enum(v) if !v.is_empty() && v.iter().all(Value::is_string) => {
            Some(WidgetValueType::Text)
        }
        OptionKind::Enum(v) if !v.is_empty() && v.iter().all(Value::is_boolean) => {
            Some(WidgetValueType::Boolean)
        }
        OptionKind::Enum(v) if !v.is_empty() && v.iter().all(Value::is_number) => {
            Some(WidgetValueType::Number)
        }
        OptionKind::Enum(_) | OptionKind::Union(..) => Some(WidgetValueType::Json),
        OptionKind::Callback(_) | OptionKind::Other => None,
    }
}

/// The catalog entry a `ui-sdk:<component>` reference resolves to.
#[must_use]
pub fn entry(entry_id: &str) -> Option<WidgetCatalogEntry> {
    let name = component(entry_id)?;
    let primitive = catalog()?.primitives.get(name)?;
    let field = |id: &str, value_type: WidgetValueType, required: bool| WidgetMachineField {
        field_id: id.to_owned(),
        value_type,
        required,
        initial: None,
    };
    let (mut props, mut events) = (Vec::new(), Vec::new());
    for (option, kind) in &primitive.options {
        if let OptionKind::Callback(arg) = kind {
            let payload = arg
                .as_deref()
                .and_then(prop_type)
                .filter(|t| *t != WidgetValueType::Json)
                .map(|t| field("value", t, true))
                .into_iter()
                .collect();
            events.push(WidgetCatalogEvent {
                event_id: option.clone(),
                payload,
            });
        } else if let Some(ty) = prop_type(kind) {
            props.push(field(option, ty, false));
        }
    }
    Some(WidgetCatalogEntry {
        entry_id: entry_id.to_owned(),
        label: WidgetText::Locales(LocaleText(BTreeMap::from([(
            "en".to_owned(),
            name.to_owned(),
        )]))),
        trust: WidgetTrust::Native,
        framework: Some("ui-sdk".to_owned()),
        props,
        events,
        machine: None,
        behaviors: primitive
            .behaviors
            .iter()
            .cloned()
            .map(WidgetBehavior)
            .collect(),
        rendering: norn_ir::widget_ux::WidgetCatalogRendering {
            density: None,
            renders: None,
        },
        handles: Vec::new(),
    })
}

/// The foundation behaviours the Norn renderer draws a native component with.
#[must_use]
pub fn native_behaviors(component: &WidgetComponent) -> BTreeSet<String> {
    let (primitives, direct): (&[&str], &[&str]) = match component {
        WidgetComponent::List { .. } => (
            &["listbox", "tree"],
            &["drag-and-drop/reorder", "platform/announce"],
        ),
        WidgetComponent::ChildGrid { .. } => {
            (&["listbox"], &["drag-and-drop/reorder", "focus/grid-focus"])
        }
        WidgetComponent::Navigation { .. } => (&["navigation-menu", "tabs", "menubar"], &[]),
        WidgetComponent::Control { .. } => (&["button", "select", "combobox", "input"], &[]),
        WidgetComponent::Dialog { .. } => (&["dialog", "alert-dialog", "drawer"], &[]),
        WidgetComponent::Section { .. } => (&["collapsible", "tabs"], &["platform/announce"]),
        WidgetComponent::Detail { .. } => (&[], &["platform/announce"]),
        WidgetComponent::Form { .. }
        | WidgetComponent::Field { .. }
        | WidgetComponent::Action { .. }
        | WidgetComponent::Catalog { .. }
        | WidgetComponent::Composition { .. } => (&[], &[]),
    };
    let mut out: BTreeSet<String> = direct.iter().map(|s| (*s).to_owned()).collect();
    if let Some(cat) = catalog() {
        for name in primitives {
            if let Some(p) = cat.primitives.get(*name) {
                out.extend(p.behaviors.iter().cloned());
            }
        }
    }
    out
}

fn component_tag(component: &WidgetComponent) -> &'static str {
    match component {
        WidgetComponent::Section { .. } => "section",
        WidgetComponent::List { .. } => "list",
        WidgetComponent::Detail { .. } => "detail",
        WidgetComponent::Dialog { .. } => "dialog",
        WidgetComponent::Form { .. } => "form",
        WidgetComponent::ChildGrid { .. } => "child_grid",
        WidgetComponent::Field { .. } => "field",
        WidgetComponent::Action { .. } => "action",
        WidgetComponent::Navigation { .. } => "navigation",
        WidgetComponent::Catalog { .. } => "catalog",
        WidgetComponent::Control { .. } => "control",
        WidgetComponent::Composition { .. } => "composition",
    }
}

fn machine_caps(machine: &norn_ir::WidgetMachine, out: &mut BTreeSet<String>) {
    for ev in &machine.events {
        let ek = match &ev.source {
            WidgetMachineEventSource::PageOpened => "page_opened",
            WidgetMachineEventSource::User { .. } => "user",
            WidgetMachineEventSource::Subscription { .. } => "subscription",
            WidgetMachineEventSource::Timer { .. } => "timer",
            WidgetMachineEventSource::Outcome { outcome, .. } => {
                let ok = match outcome {
                    WidgetCallOutcome::Accepted => "accepted",
                    WidgetCallOutcome::Refused => "refused",
                    WidgetCallOutcome::PendingApproval => "pending_approval",
                    WidgetCallOutcome::AnswerMoved => "answer_moved",
                    WidgetCallOutcome::NetworkFailure => "network_failure",
                    WidgetCallOutcome::NotServed => "not_served",
                    WidgetCallOutcome::Stale => "stale",
                    WidgetCallOutcome::SubscriptionRefused => "subscription_refused",
                    WidgetCallOutcome::Timeout => "timeout",
                    WidgetCallOutcome::Cancelled => "cancelled",
                };
                out.insert(format!("outcome:{ok}"));
                "outcome"
            }
        };
        out.insert(format!("event:{ek}"));
    }
    for tr in &machine.transitions {
        for eff in &tr.effects {
            let tag = match eff {
                WidgetMachineEffect::Start {
                    call: WidgetMachineCall::Action { .. },
                    ..
                } => "effect:start:action",
                WidgetMachineEffect::Start {
                    call: WidgetMachineCall::Read { .. },
                    ..
                } => "effect:start:read",
                WidgetMachineEffect::Start {
                    call: WidgetMachineCall::Operation { .. },
                    ..
                } => "effect:start:operation",
                WidgetMachineEffect::Cancel => "effect:cancel",
                WidgetMachineEffect::Navigate { .. } => "effect:navigate",
            };
            out.insert(tag.to_owned());
        }
    }
}

/// The renderer capability catalog a contract requires (UI-VIEW-1).
#[must_use]
pub fn renderer_capabilities(ux: &WidgetUx) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = AGENT_CAPABILITIES.iter().map(|c| (*c).to_owned()).collect();
    if !ux.context_reads.is_empty() {
        out.insert("read:context".to_owned());
    }
    for page in &ux.pages {
        walk_nodes(&page.root, &mut |node| {
            out.insert(format!("component:{}", component_tag(&node.component)));
            if let Some((comp, _)) = primitive_of(node) {
                out.insert(format!("ui-sdk:{comp}"));
            }
            out.extend(node.behaviors.iter().map(|b| format!("behavior:{}", b.0)));
        });
        if let Some(view) = &page.view {
            let vk = match view.kind {
                WidgetViewKind::Collection => "collection",
                WidgetViewKind::Record => "record",
                WidgetViewKind::Form => "form",
                WidgetViewKind::Question => "question",
                WidgetViewKind::Dashboard => "dashboard",
                WidgetViewKind::Run => "run",
                WidgetViewKind::DecisionInbox => "decision_inbox",
                WidgetViewKind::Lineage => "lineage",
                WidgetViewKind::Lifecycle => "lifecycle",
            };
            out.insert(format!("view:{vk}"));
        }
        if let Some(machine) = &page.machine {
            machine_caps(machine, &mut out);
        }
    }
    out
}

/// The capabilities `ux` requires that a renderer declaring `declared` lacks.
#[must_use]
pub fn missing_renderer_capabilities(
    ux: &WidgetUx,
    declared: &BTreeSet<String>,
) -> BTreeSet<String> {
    renderer_capabilities(ux)
        .into_iter()
        .filter(|c| !BTreeSet::contains(declared, c))
        .collect()
}

/// The page-level steps UI SDK's agent can take on each UI SDK node of `ux`.
#[must_use]
pub fn agent_steps(ux: &WidgetUx) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for page in &ux.pages {
        walk_nodes(&page.root, &mut |node| {
            if let Some((_, p)) = primitive_of(node) {
                out.insert(node.node_id.clone(), p.agent_actions.clone());
            }
        });
    }
    out
}
