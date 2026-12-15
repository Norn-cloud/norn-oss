//! Declarative `norn-datalog` interaction laws over UI SDK layers and notification surfaces.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_checker::{Diagnostic, DiagnosticSeverity};
use norn_ir::v2::core::{CoreProgram, Literal};
use norn_ir::{
    ArtifactEnvelope, WidgetComponent, WidgetMachine, WidgetMachineEffect,
    WidgetMachineEventSource, WidgetNode, WidgetPage, WidgetStateRole, WidgetUx,
};
use serde_json::Value;

use crate::ui_ontology::datalog::{
    CompiledProgram, FactBag, eval, has_ref, has_str, parse_program, pointer_diag, walk_nodes,
};
use crate::ui_sdk::{OptionKind, Primitive, primitive_of};

const DISMISSAL_REFUSED: &str = "widget.layer.dismissal_refused_without_cause";
const NOTIFICATION_INTRUSIVE: &str = "widget.layer.notification_intrusive";
const INVALID_PROP: &str = "widget.catalog.invalid_prop";

/// Every code these laws can emit.
pub const CODES: [&str; 2] = [DISMISSAL_REFUSED, NOTIFICATION_INTRUSIVE];

/// Host operations the `OpenAPI` document marks `x-norn-commits`.
pub const COMMIT_OPERATIONS: [&str; 23] = [
    "abort_definition_stage",
    "admit_definition_stage",
    "apply_cell_definitions",
    "begin_definition_stage",
    "call_action",
    "decide",
    "discard_scenario",
    "fork_scenario",
    "guard_prompt",
    "guard_restore",
    "import_iceberg",
    "install_definition",
    "install_definition_stage",
    "load_dataset",
    "post_message",
    "propose_scenario",
    "provision_cell",
    "put_definition_stage_part",
    "refresh_transform",
    "retire_definition",
    "reveal_object_property",
    "scenario_action",
    "start_run",
];

pub const CELL_READ_OPERATIONS: [&str; 12] = [
    "export_objects",
    "get_object",
    "get_object_facets",
    "get_object_findings",
    "get_object_history",
    "get_object_lineage",
    "get_object_links",
    "get_object_profile",
    "get_quarantined_objects",
    "query_objects",
    "scenario_object",
    "scenario_objects",
];

const DISMISS_ATTEMPT: &str = "onDismissAttempt";
const OPEN_CHANGE: &str = "onOpenChange";
const WAY_OUT: &str = "a way out: Escape (`onOpenChange` where Escape closes the layer, `onDismissAttempt` where it refuses Escape, and each where a computed `dismissible` decides which) or a control inside the layer, reaching a state it is not held in without starting a call or entering a pending state";

const LAYER_RULES: &str = "
has_way_out(L, K, S) :- layer_held(L, S), layer_step(L, K, S, T), !layer_held(L, T).
has_way_out(L, K, S) :- layer_held(L, S), layer_step(L, K, S, M), layer_held(L, M), has_way_out(L, K, M).
full_out(L, S) :- layer_held(L, S), !layer_needs_both(L), has_way_out(L, 'primary', S).
full_out(L, S) :- layer_held(L, S), layer_needs_both(L), has_way_out(L, 'primary', S), has_way_out(L, 'open_change', S).
err_undeclared(L, I, S) :- layer_held_at(L, I, S), !declared_state(S).
err_illegal(L, I, S) :- layer_held_at(L, I, S), state_role(S, 'idle'), !full_out(L, S).
err_illegal(L, I, S) :- layer_held_at(L, I, S), state_role(S, 'other'), layer_locks(L).
err_illegal(L, I, S) :- layer_held_at(L, I, S), state_role(S, 'other'), !full_out(L, S).
";

fn layer_program() -> Option<&'static CompiledProgram> {
    static PROGRAM: OnceLock<Option<CompiledProgram>> = OnceLock::new();
    PROGRAM.get_or_init(|| parse_program(LAYER_RULES)).as_ref()
}

struct LayerMeta<'a> {
    id: &'a str,
    pointer: String,
    flags: u8,
}

impl LayerMeta<'_> {
    const LOCKS: u8 = 1;
    const ESCAPE_CLOSES: u8 = 2;
    const ESCAPE_MAY_CLOSE: u8 = 4;

    fn has(&self, bit: u8) -> bool {
        (self.flags & bit) != 0
    }
}

/// Check the layers, notification surfaces and action paths of one widget's UX contract.
#[must_use]
pub(crate) fn check(owner: &ArtifactEnvelope, ux: &WidgetUx) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for (index, page) in ux.pages.iter().enumerate() {
        check_page(page, index, &mut findings);
    }
    findings
        .into_iter()
        .map(|(code, ptr, msg)| {
            pointer_diag(
                Some(owner.artifact_id.clone()),
                DiagnosticSeverity::Error,
                code,
                &ptr,
                msg,
            )
        })
        .collect()
}

fn check_page(page: &WidgetPage, index: usize, findings: &mut Vec<(&'static str, String, String)>) {
    let mut nodes = Vec::new();
    collect_nodes(
        &page.root,
        &format!("/payload/ux/pages/{index}/root"),
        &mut nodes,
    );
    let mut facts = FactBag::default();
    let mut held_layers: BTreeMap<String, LayerMeta<'_>> = BTreeMap::new();
    if let Some(m) = &page.machine {
        for s in &m.states {
            let role = match s.role {
                WidgetStateRole::Pending => "pending",
                WidgetStateRole::Idle => "idle",
                WidgetStateRole::Error | WidgetStateRole::Terminal => "other",
            };
            facts.add("declared_state", [s.state_id.as_str()]);
            facts.add("state_role", [s.state_id.as_str(), role]);
        }
    }
    for (li, (node, pointer)) in nodes.iter().enumerate() {
        check_notification(node, pointer, findings);
        let Some((comp, prim)) = primitive_of(node) else {
            continue;
        };
        let WidgetComponent::Catalog { props, held_in, .. } = &node.component else {
            continue;
        };
        check_literals(comp, prim, props, pointer, findings);
        if prim.dismiss_attempts.is_empty() {
            continue;
        }
        let dismissible = surely(props, "dismissible", true);
        let escape_closes = dismissible && has_str(&prim.dismiss_reasons, "escape-key");
        let outside_closes = dismissible
            && has_str(&prim.dismiss_reasons, "outside-press")
            && surely(props, "closeOnOutsidePress", true);
        let locks =
            !escape_closes || (!outside_closes && has_str(&prim.dismiss_attempts, "outside-press"));
        check_opened(&node.node_id, pointer, props, held_in, locks, findings);
        if held_in.is_empty() {
            if locks {
                findings.push((
                    DISMISSAL_REFUSED,
                    format!("{pointer}/component/heldIn"),
                    format!("layer `{}` refuses a dismissal whenever it is open: hold it (`heldIn`) only in a pending state, or in an idle state with {WAY_OUT}", node.node_id),
                ));
            }
            continue;
        }
        record_held_layer(
            page,
            node,
            (li, pointer),
            (prim, props, held_in),
            (locks, escape_closes),
            &mut facts,
            &mut held_layers,
        );
    }
    emit_held_findings(&held_layers, &facts, findings);
}

fn record_held_layer<'a>(
    page: &'a WidgetPage,
    node: &'a WidgetNode,
    (li, pointer): (usize, &str),
    (prim, props, held_in): (&Primitive, &BTreeMap<String, CoreProgram>, &[String]),
    (locks, escape_closes): (bool, bool),
    facts: &mut FactBag,
    held_layers: &mut BTreeMap<String, LayerMeta<'a>>,
) {
    let escape_may_close = literal(props, "dismissible") == Prop::Computed
        && has_str(&prim.dismiss_reasons, "escape-key");
    let lkey = format!("l:{li}");
    facts.add_if(locks, "layer_locks", [lkey.as_str()]);
    facts.add_if(escape_may_close, "layer_needs_both", [lkey.as_str()]);
    for (hi, sid) in held_in.iter().enumerate() {
        let hs = hi.to_string();
        facts.add("layer_held", [lkey.as_str(), sid.as_str()]);
        facts.add("layer_held_at", [lkey.as_str(), hs.as_str(), sid.as_str()]);
    }
    if let Some(m) = &page.machine {
        let inside = descendants(node);
        let primary_esc = if escape_closes {
            Some(OPEN_CHANGE)
        } else {
            has_str(&prim.dismiss_attempts, "escape-key").then_some(DISMISS_ATTEMPT)
        };
        emit_layer_steps(
            m,
            &lkey,
            "primary",
            &node.node_id,
            primary_esc,
            &inside,
            facts,
        );
        if escape_may_close {
            emit_layer_steps(
                m,
                &lkey,
                "open_change",
                &node.node_id,
                Some(OPEN_CHANGE),
                &inside,
                facts,
            );
        }
    }
    let flags = if locks { LayerMeta::LOCKS } else { 0 }
        | if escape_closes {
            LayerMeta::ESCAPE_CLOSES
        } else {
            0
        }
        | if escape_may_close {
            LayerMeta::ESCAPE_MAY_CLOSE
        } else {
            0
        };
    held_layers.insert(
        lkey,
        LayerMeta {
            id: &node.node_id,
            pointer: pointer.to_owned(),
            flags,
        },
    );
}

fn emit_held_findings(
    held_layers: &BTreeMap<String, LayerMeta<'_>>,
    facts: &FactBag,
    findings: &mut Vec<(&'static str, String, String)>,
) {
    if held_layers.is_empty() {
        return;
    }
    let Some(res) = layer_program().and_then(|p| eval(p, facts).ok()) else {
        return;
    };
    let full_outs: BTreeSet<(String, String)> = res
        .tuples("full_out")
        .iter()
        .filter_map(|t| match t.as_slice() {
            [l, s] => Some((res.text(l), res.text(s))),
            _ => None,
        })
        .collect();
    for row in res.tuples("err_undeclared") {
        if let [l, i, s] = row.as_slice()
            && let Some(meta) = held_layers.get(&res.text(l))
        {
            findings.push((
                DISMISSAL_REFUSED,
                format!("{}/component/heldIn/{}", meta.pointer, res.text(i)),
                format!(
                    "layer `{}` is held in `{}`, which is not declared",
                    meta.id,
                    res.text(s)
                ),
            ));
        }
    }
    for row in res.tuples("err_illegal") {
        if let [l, i, s] = row.as_slice()
            && let Some(meta) = held_layers.get(&res.text(l))
        {
            let (l_key, idx, state_id) = (res.text(l), res.text(i), res.text(s));
            let out = BTreeSet::contains(&full_outs, &(l_key, state_id.clone()));
            let msg = if meta.has(LayerMeta::LOCKS) {
                let level = if meta.has(LayerMeta::ESCAPE_CLOSES) || out {
                    "locks out an outside press or swipe"
                } else if meta.has(LayerMeta::ESCAPE_MAY_CLOSE) {
                    "may close on Escape or refuse it (its `dismissible` is computed)"
                } else {
                    "cannot be dismissed at all"
                };
                format!(
                    "layer `{}` {level} in `{state_id}`: that is legal only while a call is pending, or in an idle state with {WAY_OUT}",
                    meta.id
                )
            } else {
                format!(
                    "layer `{}` is held open in `{state_id}`, so Escape or Close leaves it open unless a transition hears it: give it {WAY_OUT}",
                    meta.id
                )
            };
            findings.push((
                DISMISSAL_REFUSED,
                format!("{}/component/heldIn/{idx}", meta.pointer),
                msg,
            ));
        }
    }
}

fn collect_nodes<'n>(node: &'n WidgetNode, pointer: &str, out: &mut Vec<(&'n WidgetNode, String)>) {
    let mut stack = vec![(node, pointer.to_owned())];
    while let Some((cur, p)) = stack.pop() {
        for (i, child) in cur.children.iter().enumerate().rev() {
            stack.push((child, format!("{p}/children/{i}")));
        }
        out.push((cur, p));
    }
}

fn descendants(node: &WidgetNode) -> BTreeSet<&str> {
    let mut out = BTreeSet::new();
    for child in &node.children {
        walk_nodes(child, &mut |n| {
            out.insert(n.node_id.as_str());
        });
    }
    out
}

fn emit_layer_steps(
    machine: &WidgetMachine,
    lkey: &str,
    kind: &str,
    layer: &str,
    escape: Option<&str>,
    inside: &BTreeSet<&str>,
    facts: &mut FactBag,
) {
    let pending: BTreeSet<&str> = machine
        .states
        .iter()
        .filter(|s| s.role == WidgetStateRole::Pending)
        .map(|s| s.state_id.as_str())
        .collect();
    let person_events: BTreeSet<&str> = machine
        .events
        .iter()
        .filter(|e| matches!(&e.source, WidgetMachineEventSource::User { node_id, emits } if (node_id == layer && emits.is_some() && emits.as_deref() == escape) || has_ref(inside, node_id.as_str())))
        .map(|e| e.event_id.as_str())
        .collect();
    for tr in &machine.transitions {
        if tr.guard.is_none()
            && tr.component_guard.is_none()
            && has_ref(&person_events, tr.on.as_str())
            && !tr
                .effects
                .iter()
                .any(|e| matches!(e, WidgetMachineEffect::Start { .. }))
            && !has_ref(&pending, tr.target.as_str())
        {
            facts.add(
                "layer_step",
                [lkey, kind, tr.from.as_str(), tr.target.as_str()],
            );
        }
    }
}

#[derive(Debug, PartialEq)]
enum Prop {
    Absent,
    Computed,
    Literal(Value),
}

impl Prop {
    fn is(&self, value: &Value) -> bool {
        matches!(self, Self::Literal(lit) if lit == value)
    }
}

fn literal(props: &BTreeMap<String, CoreProgram>, name: &str) -> Prop {
    let Some(program) = props.get(name) else {
        return Prop::Absent;
    };
    let Some(value) = crate::ui_core::const_literal(program) else {
        return Prop::Computed;
    };
    match value {
        Literal::Bool(b) => Prop::Literal(Value::Bool(*b)),
        Literal::Int(n) => Prop::Literal(Value::Number((*n).into())),
        Literal::Decimal(d) => d
            .as_str()
            .parse::<serde_json::Number>()
            .map_or(Prop::Computed, |n| Prop::Literal(Value::Number(n))),
        Literal::Text(t) | Literal::Enum(t) | Literal::Date(t) => {
            Prop::Literal(Value::String(t.clone()))
        }
        Literal::None => Prop::Literal(Value::Null),
    }
}

fn surely(props: &BTreeMap<String, CoreProgram>, name: &str, default: bool) -> bool {
    match literal(props, name) {
        Prop::Absent => default,
        prop @ (Prop::Computed | Prop::Literal(_)) => prop.is(&Value::Bool(true)),
    }
}

fn option_admits(kind: Option<&OptionKind>, value: &Value) -> bool {
    if let Some(OptionKind::Enum(values)) = kind {
        return values.contains(value);
    }
    if let Some(OptionKind::Union(kinds, values)) = kind {
        return values.contains(value)
            || match value {
                Value::Bool(_) => kinds.contains("boolean"),
                Value::Number(_) => kinds.contains("number"),
                Value::String(_) => kinds.contains("string"),
                Value::Null | Value::Array(_) | Value::Object(_) => false,
            };
    }
    true
}

fn check_literals(
    comp: &str,
    prim: &Primitive,
    props: &BTreeMap<String, CoreProgram>,
    pointer: &str,
    findings: &mut Vec<(&'static str, String, String)>,
) {
    for name in props.keys() {
        if let Prop::Literal(value) = literal(props, name)
            && !option_admits(prim.options.get(name), &value)
        {
            findings.push((
                INVALID_PROP,
                format!("{pointer}/component/props/{name}"),
                format!("`ui-sdk:{comp}` option `{name}` does not admit {value}"),
            ));
        }
    }
}

fn check_opened(
    id: &str,
    pointer: &str,
    props: &BTreeMap<String, CoreProgram>,
    held_in: &[String],
    locks: bool,
    findings: &mut Vec<(&'static str, String, String)>,
) {
    if props.contains_key("open") {
        findings.push((DISMISSAL_REFUSED, format!("{pointer}/component/props/open"), format!("layer `{id}` sets `open`, so it stays as `open` says whatever Escape, an outside press or Cancel asks, in every state: name the states it is open in with `heldIn` instead")));
    }
    if props.contains_key("defaultOpen")
        && !literal(props, "defaultOpen").is(&Value::Bool(false))
        && (locks || !held_in.is_empty())
    {
        findings.push((DISMISSAL_REFUSED, format!("{pointer}/component/props/defaultOpen"), format!("layer `{id}` sets `defaultOpen`, so it opens on load outside its `heldIn` states: a layer that refuses a dismissal or names `heldIn` is open only in its `heldIn` states")));
    }
}

fn check_notification(
    node: &WidgetNode,
    pointer: &str,
    findings: &mut Vec<(&'static str, String, String)>,
) {
    let behaviors: BTreeSet<&str> = node.behaviors.iter().map(|b| b.0.as_str()).collect();
    if let Some((comp, prim)) = primitive_of(node)
        && prim.options.contains_key("priority")
        && let WidgetComponent::Catalog { props, held_in, .. } = &node.component
    {
        let mut problems = Vec::new();
        if !held_in.is_empty() {
            problems.push("it is held open");
        }
        if props.contains_key("modal") && !literal(props, "modal").is(&Value::Bool(false)) {
            problems.push("it may be modal");
        }
        let kind = literal(props, "type");
        let expires = match literal(props, "duration") {
            Prop::Absent => {
                kind != Prop::Computed && !kind.is(&Value::String("loading".to_owned()))
            }
            Prop::Computed => false,
            Prop::Literal(v) => v.as_f64().is_some_and(|ms| ms > 0.0),
        };
        if !expires && !surely(props, "dismissible", true) {
            problems.push("it neither expires nor can be dismissed");
        }
        if behaviors.contains("popups/modal") {
            problems.push("it traps focus");
        }
        if !problems.is_empty() {
            findings.push((
                NOTIFICATION_INTRUSIVE,
                pointer.to_owned(),
                format!(
                    "notification `{}` (`ui-sdk:{comp}`) must not hold the page: {}",
                    node.node_id,
                    problems.join("; ")
                ),
            ));
        }
        return;
    }
    if behaviors.contains("platform/announce") && behaviors.contains("popups/modal") {
        findings.push((
            NOTIFICATION_INTRUSIVE,
            format!("{pointer}/behaviors"),
            format!(
                "node `{}` announces changes and traps focus: a live region is never modal",
                node.node_id
            ),
        ));
    }
}

fn operation_key(operation_id: &str) -> String {
    let chars: Vec<char> = operation_id.trim().chars().collect();
    let mut out = String::with_capacity(chars.len());
    for (i, &c) in chars.iter().enumerate() {
        if matches!(c, '_' | '-' | '.') {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
        } else if c.is_ascii_uppercase() {
            let prev = i.checked_sub(1).and_then(|p| chars.get(p));
            let next = i.checked_add(1).and_then(|n| chars.get(n));
            let split = prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
                || (prev.is_some_and(char::is_ascii_uppercase)
                    && next.is_some_and(char::is_ascii_lowercase));
            if !out.is_empty() && !out.ends_with('_') && split {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

fn names(operations: &[&str], operation_id: &str) -> bool {
    let key = operation_key(operation_id);
    let compact: String = key.chars().filter(|c| *c != '_').collect();
    operations
        .iter()
        .any(|op| *op == key || op.chars().filter(|c| *c != '_').eq(compact.chars()))
}

pub(crate) fn host_route(operation_id: &str) -> Option<&'static str> {
    if names(&COMMIT_OPERATIONS, operation_id) {
        Some("commit-operation")
    } else if names(&CELL_READ_OPERATIONS, operation_id) {
        Some("read-operation")
    } else {
        None
    }
}
