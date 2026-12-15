//! Declarative `norn-datalog` interaction rules over a server-driven UI document.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_checker::{Diagnostic, DiagnosticSeverity};
use norn_ir::{
    ArtifactEnvelope, WidgetArtifactRef, WidgetComponent, WidgetDismissalMethod,
    WidgetFieldControl, WidgetFieldTarget, WidgetNavigationDestination, WidgetNode,
    WidgetOverrideValue, WidgetSectionKind, WidgetText, WidgetUx,
};

use crate::ui_ontology::datalog::{
    CompiledProgram, EvalResult, FactBag, eval, has_str, parse_program, pointer_diag,
};

/// Deepest dialog nesting the renderer interaction statechart models.
pub const VERIFIED_MODAL_DEPTH: usize = 3;

const NULLABLE_WITHOUT_CLEAR: &str = "widget.interaction.nullable_without_clear";
const UNNAMED_CONTROL: &str = "widget.interaction.unnamed_control";
const DIALOG_NO_KEYBOARD_CLOSE: &str = "widget.interaction.dialog_no_keyboard_close";
const DIALOG_NO_RESTORE_TARGET: &str = "widget.interaction.dialog_no_restore_target";
const DIALOG_DEPTH: &str = "widget.interaction.dialog_depth_exceeds_verified_bound";
const UNREACHABLE_PAGE: &str = "widget.interaction.unreachable_page";
const CONTROL_MISSING: &str = "widget.interaction.control_missing_for_transition";
const CONTROL_ILLEGAL: &str = "widget.interaction.control_without_legal_transition";
const KEYBOARD_UNREACHABLE: &str = "widget.interaction.keyboard_unreachable_control";

const RULES: &str = "
ancestor(N, A) :- parent(N, A).
ancestor(N, A) :- parent(N, P), ancestor(P, A).
nest(D, A) :- ancestor(D, A), dialog(D), dialog(A).
unnamed(N) :- interactive(N), !labelled(N).
unnamed(N) :- interactive(N), bad_label(N).
restore(D) :- action(N), ancestor(N, D), dialog(D).
restore(D) :- dialog(D), ancestor(D, A), named_container(A).
restore(D) :- dialog(D), ancestor(D, A), named_scope(A).
restore(D) :- dialog(D), in_page(D, P), named_page(P).
no_restore(D) :- dialog(D), !restore(D).
pointer_only(D) :- dialog(D), dismissible(D), !key_close(D).
trapped(N) :- interactive(N), ancestor(N, D), pointer_only(D).
edge(P, Q) :- nav(N, I), in_page(N, P), destination(I, Q), !hidden(I).
reach(P) :- entry(P).
reach(P) :- routed(P).
reach(P) :- shell(I), destination(I, P), !hidden(I).
reach(Q) :- reach(P), edge(P, Q).
stranded_page(P) :- app_page(P), !reach(P).
keyboard_unreachable(N) :- interactive(N), in_page(N, P), stranded_page(P).
keyboard_unreachable(N) :- trapped(N).
rendered(I) :- nav(N, I), !hidden(I).
rendered(I) :- shell(I), !hidden(I).
missing_control(I) :- item(I), !rendered(I).
unused_binding(B) :- binding(B), !used(B).
outside(I) :- destination(I, P), !app_page(P).
illegal_control(N) :- nav(N, I), outside(I).
illegal_shell(I) :- shell(I), outside(I).
no_clear(N) :- nullable(N), !clear(N).
no_clear(N) :- nullable(N), required(N).
";

fn compiled_program() -> Option<&'static CompiledProgram> {
    static PROGRAM: OnceLock<Option<CompiledProgram>> = OnceLock::new();
    PROGRAM.get_or_init(|| parse_program(RULES)).as_ref()
}

type Pair = (String, String);

/// Resolves a pinned widget reference to its typed UX contract (composed baselines).
pub(crate) type ComposedUx<'r> = dyn Fn(&WidgetArtifactRef) -> Option<WidgetUx> + 'r;

#[derive(Default)]
struct Extracted {
    app_present: bool,
    facts: FactBag,
    dialogs: BTreeSet<String>,
    always_required: BTreeSet<String>,
    node_pointer: BTreeMap<String, String>,
    page_pointer: BTreeMap<String, String>,
    item_pointer: BTreeMap<String, String>,
    binding_pointer: BTreeMap<String, String>,
    expansions: usize,
}

/// Check the interaction rules of one widget's typed UX contract.
#[must_use]
pub(crate) fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    nullable_inputs: &BTreeSet<Pair>,
    composed: &ComposedUx<'_>,
) -> Vec<Diagnostic> {
    let extracted = Extracted::from_ux(ux, nullable_inputs, composed);
    derive(&extracted)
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

fn show(key: &str) -> String {
    fn split(rest: &str) -> Option<(&str, &str)> {
        let (len, tail) = rest.split_once(':')?;
        let len: usize = len.parse().ok()?;
        tail.is_char_boundary(len).then(|| tail.split_at(len))
    }
    match key.split_once(':') {
        Some(("n", id)) => id.to_owned(),
        Some(("s", item)) => format!("shell item {item}"),
        Some(("i", rest)) => {
            split(rest).map_or_else(|| key.to_owned(), |(g, f)| format!("{}#{f}", show(g)))
        }
        Some(("c", rest)) => {
            split(rest).map_or_else(|| key.to_owned(), |(h, id)| format!("{}::{id}", show(h)))
        }
        _ => key.to_owned(),
    }
}

fn text_is_named(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

fn locale_named(text: &WidgetText) -> bool {
    !text.is_empty() && text.entries().iter().all(|(_, v)| text_is_named(v))
}

fn const_bool(cond: Option<&norn_ir::WidgetCondition>, expected: bool) -> bool {
    cond.is_some_and(|c| {
        crate::ui_core::const_literal(&c.expression)
            == Some(&norn_ir::v2::core::Literal::Bool(expected))
    })
}

fn overrides_of(
    ux: &WidgetUx,
) -> (
    BTreeMap<&str, &WidgetText>,
    BTreeMap<&str, WidgetFieldControl>,
) {
    let (mut labels, mut controls) = (BTreeMap::new(), BTreeMap::new());
    for over in &ux.overrides {
        if let WidgetOverrideValue::Label { value } = &over.value {
            labels.insert(over.target_semantic_id.as_str(), value);
        } else if let WidgetOverrideValue::Control { control } = &over.value {
            controls.insert(over.target_semantic_id.as_str(), *control);
        }
    }
    (labels, controls)
}

struct UxIndex<'u> {
    placements: BTreeMap<&'u str, &'u norn_ir::WidgetActionPlacement>,
    items: BTreeMap<&'u str, &'u norn_ir::WidgetNavigationItem>,
    fields: BTreeMap<&'u str, &'u norn_ir::WidgetFieldPresentation>,
    forms: BTreeMap<&'u str, &'u norn_ir::WidgetForm>,
}

impl<'u> UxIndex<'u> {
    fn from_ux(ux: &'u WidgetUx) -> Self {
        Self {
            placements: ux
                .action_placements
                .iter()
                .map(|p| (p.placement_id.as_str(), p))
                .collect(),
            items: ux
                .navigation_items
                .iter()
                .map(|i| (i.item_id.as_str(), i))
                .collect(),
            fields: ux.fields.iter().map(|f| (f.field_id.as_str(), f)).collect(),
            forms: ux.forms.iter().map(|f| (f.form_id.as_str(), f)).collect(),
        }
    }
}

struct WalkCtx<'a> {
    index: &'a UxIndex<'a>,
    nullable: &'a BTreeSet<Pair>,
    labels: BTreeMap<&'a str, &'a WidgetText>,
    controls: BTreeMap<&'a str, WidgetFieldControl>,
    composed: &'a ComposedUx<'a>,
    stack: Vec<(String, String, String)>,
    host: Option<String>,
}

impl WalkCtx<'_> {
    fn effective<'t>(&'t self, node: &WidgetNode, declared: &'t WidgetText) -> &'t WidgetText {
        node.semantic_id
            .as_deref()
            .and_then(|s| self.labels.get(s).copied())
            .unwrap_or(declared)
    }

    fn effective_control(
        &self,
        semantic: Option<&str>,
        declared: WidgetFieldControl,
    ) -> WidgetFieldControl {
        semantic
            .and_then(|s| self.controls.get(s).copied())
            .unwrap_or(declared)
    }
}

struct NodeLoc<'a> {
    id: &'a str,
    pointer: &'a str,
    scope: Option<&'a str>,
    page: &'a str,
}

fn stack_has(stack: &[(String, String, String)], key: &(String, String, String)) -> bool {
    stack.contains(key)
}

impl Extracted {
    fn from_ux(ux: &WidgetUx, nullable: &BTreeSet<Pair>, composed: &ComposedUx<'_>) -> Self {
        let mut out = Self::default();
        let index = UxIndex::from_ux(ux);
        let (labels, controls) = overrides_of(ux);
        out.declare(ux, &index.items);
        let ctx = WalkCtx {
            index: &index,
            nullable,
            labels,
            controls,
            composed,
            stack: Vec::new(),
            host: None,
        };
        for (i, page) in ux.pages.iter().enumerate() {
            out.page_pointer
                .insert(page.page_id.clone(), format!("/payload/ux/pages/{i}"));
            out.facts.add_if(
                text_is_named(&page.name),
                "named_page",
                [page.page_id.as_str()],
            );
            out.walk(
                &ctx,
                &page.root,
                &format!("/payload/ux/pages/{i}/root"),
                None,
                &page.page_id,
            );
        }
        out
    }

    fn declare(&mut self, ux: &WidgetUx, items: &BTreeMap<&str, &norn_ir::WidgetNavigationItem>) {
        for (i, b) in ux.action_bindings.iter().enumerate() {
            self.facts.add("binding", [b.binding_id.as_str()]);
            self.binding_pointer.insert(
                b.binding_id.clone(),
                format!("/payload/ux/actionBindings/{i}"),
            );
        }
        for p in &ux.action_placements {
            self.facts.add("used", [p.binding_id.as_str()]);
        }
        for f in &ux.forms {
            self.facts.add("used", [f.submit_binding_id.as_str()]);
        }
        for (i, item) in ux.navigation_items.iter().enumerate() {
            let id = item.item_id.as_str();
            self.facts.add("item", [id]);
            self.item_pointer.insert(
                item.item_id.clone(),
                format!("/payload/ux/navigationItems/{i}"),
            );
            self.facts.add_if(
                const_bool(item.visible_when.as_ref(), false),
                "hidden",
                [id],
            );
            if let WidgetNavigationDestination::Page { page_id, .. } = &item.destination {
                self.facts.add("destination", [id, page_id.as_str()]);
            }
        }
        if let Some(app) = &ux.app {
            self.app_present = true;
            self.facts.add("entry", [app.entry_page_id.as_str()]);
            for p in &app.page_refs {
                self.facts.add("app_page", [p.page_id.as_str()]);
            }
            for r in &app.routes {
                self.facts.add("routed", [r.page_id.as_str()]);
            }
            for item_id in &app.navigation_item_ids {
                self.facts.add("shell", [item_id.as_str()]);
                if let Some(item) = items.get(item_id.as_str()) {
                    let elem = format!("s:{item_id}");
                    let ptr = ptr(&self.item_pointer, item_id);
                    self.facts.add("interactive", [elem.as_str()]);
                    self.add_label(&elem, &item.label);
                    self.node_pointer.insert(elem, ptr);
                }
            }
        }
    }

    fn add_label(&mut self, elem: &str, text: &WidgetText) {
        self.facts.add_if(!text.is_empty(), "labelled", [elem]);
        self.facts.add_if(
            text.entries().iter().any(|(_, v)| !text_is_named(v)),
            "bad_label",
            [elem],
        );
    }

    fn add_interactive(&mut self, loc: &NodeLoc<'_>, label: &WidgetText) {
        self.facts.add("interactive", [loc.id]);
        self.facts.add("in_page", [loc.id, loc.page]);
        if let Some(parent) = loc.scope {
            self.facts.add("parent", [loc.id, parent]);
        }
        self.add_label(loc.id, label);
    }

    fn walk(
        &mut self,
        ctx: &WalkCtx<'_>,
        node: &WidgetNode,
        pointer: &str,
        scope: Option<&str>,
        page: &str,
    ) {
        let id = match &ctx.host {
            Some(host) => format!("c:{}:{host}{}", host.len(), node.node_id),
            None => format!("n:{}", node.node_id),
        };
        self.node_pointer.insert(id.clone(), pointer.to_owned());
        let loc = NodeLoc {
            id: &id,
            pointer,
            scope,
            page,
        };
        let is_scope = self.classify(ctx, node, &loc);
        let next_scope = if is_scope { Some(id.as_str()) } else { scope };
        if let WidgetComponent::Composition { widget, page_id } = &node.component {
            self.walk_composed(
                ctx,
                &NodeLoc {
                    scope: next_scope,
                    ..loc
                },
                widget,
                page_id,
            );
        }
        for (i, child) in node.children.iter().enumerate() {
            let child_ptr = if ctx.host.is_some() {
                pointer.to_owned()
            } else {
                format!("{pointer}/children/{i}")
            };
            self.walk(ctx, child, &child_ptr, next_scope, page);
        }
    }

    fn walk_composed(
        &mut self,
        ctx: &WalkCtx<'_>,
        loc: &NodeLoc<'_>,
        widget: &WidgetArtifactRef,
        page_id: &str,
    ) {
        let identity = (
            widget.id.clone(),
            widget.version.clone(),
            page_id.to_owned(),
        );
        if stack_has(&ctx.stack, &identity)
            || self.expansions >= crate::widget_ux::MAX_COMPOSITION_EXPANSIONS
        {
            return;
        }
        self.expansions = self.expansions.saturating_add(1);
        let Some(baseline) = (ctx.composed)(widget) else {
            return;
        };
        let Some(selected) = baseline.pages.iter().find(|p| p.page_id == page_id) else {
            return;
        };
        let index = UxIndex::from_ux(&baseline);
        let (mut labels, mut controls) = overrides_of(&baseline);
        labels.extend(ctx.labels.iter().map(|(k, v)| (*k, *v)));
        controls.extend(ctx.controls.iter().map(|(k, v)| (*k, *v)));
        let no_nullable = BTreeSet::new();
        let mut stack = ctx.stack.clone();
        stack.push(identity);
        let nested = WalkCtx {
            index: &index,
            nullable: &no_nullable,
            labels,
            controls,
            composed: ctx.composed,
            stack,
            host: Some(loc.id.to_owned()),
        };
        let child_scope = if text_is_named(&selected.name) {
            self.facts.add("named_scope", [loc.id]);
            if let Some(parent) = loc.scope {
                self.facts.add("parent", [loc.id, parent]);
            }
            Some(loc.id)
        } else {
            loc.scope
        };
        self.walk(&nested, &selected.root, loc.pointer, child_scope, loc.page);
    }

    fn classify(&mut self, ctx: &WalkCtx<'_>, node: &WidgetNode, loc: &NodeLoc<'_>) -> bool {
        match &node.component {
            WidgetComponent::Section { section } => {
                let label = ctx.effective(node, &section.label);
                if matches!(section.kind, WidgetSectionKind::Tab) {
                    self.add_interactive(loc, label);
                }
                if locale_named(label) {
                    self.facts.add("named_container", [loc.id]);
                    if let Some(p) = loc.scope {
                        self.facts.add("parent", [loc.id, p]);
                    }
                    return true;
                }
                false
            }
            WidgetComponent::Dialog {
                binding_id,
                dismissal_methods,
                ..
            } => {
                self.dialogs.insert(loc.id.to_owned());
                self.facts.add("dialog", [loc.id]);
                self.facts.add("in_page", [loc.id, loc.page]);
                if let Some(p) = loc.scope {
                    self.facts.add("parent", [loc.id, p]);
                }
                for m in dismissal_methods {
                    self.facts.add("dismissible", [loc.id]);
                    self.facts.add_if(
                        matches!(
                            m,
                            WidgetDismissalMethod::Escape | WidgetDismissalMethod::VisibleClose
                        ),
                        "key_close",
                        [loc.id],
                    );
                }
                if let Some(b) = binding_id
                    && ctx.host.is_none()
                {
                    self.facts.add("used", [b.as_str()]);
                }
                true
            }
            WidgetComponent::Form { form_id } => {
                if let Some(f) = ctx.index.forms.get(form_id.as_str()) {
                    self.add_interactive(loc, ctx.effective(node, &f.submit.label));
                }
                false
            }
            WidgetComponent::ChildGrid {
                label, field_ids, ..
            } => self.classify_grid(ctx, node, loc, label, field_ids),
            WidgetComponent::Field { field_id } => {
                self.classify_field(ctx, node, loc, field_id);
                false
            }
            WidgetComponent::Action { placement_id } => {
                if let Some(p) = ctx.index.placements.get(placement_id.as_str()) {
                    self.facts.add("action", [loc.id]);
                    self.add_interactive(loc, ctx.effective(node, &p.label));
                }
                false
            }
            WidgetComponent::Navigation { item_id } => {
                if let Some(item) = ctx.index.items.get(item_id.as_str()) {
                    self.add_interactive(loc, ctx.effective(node, &item.label));
                    self.facts
                        .add_if(ctx.host.is_none(), "nav", [loc.id, item_id.as_str()]);
                }
                false
            }
            WidgetComponent::Control { label, .. } => {
                self.add_interactive(loc, ctx.effective(node, label));
                false
            }
            WidgetComponent::List { .. }
            | WidgetComponent::Detail { .. }
            | WidgetComponent::Composition { .. }
            | WidgetComponent::Catalog { .. } => false,
        }
    }

    fn classify_grid(
        &mut self,
        ctx: &WalkCtx<'_>,
        node: &WidgetNode,
        loc: &NodeLoc<'_>,
        label: &WidgetText,
        field_ids: &[String],
    ) -> bool {
        let eff = ctx.effective(node, label);
        self.add_interactive(loc, eff);
        let is_scope = locale_named(eff);
        self.facts.add_if(is_scope, "named_container", [loc.id]);
        let child_scope = if is_scope { Some(loc.id) } else { loc.scope };
        for fid in field_ids {
            if let Some(field) = ctx.index.fields.get(fid.as_str())
                && !matches!(
                    ctx.effective_control(Some(fid.as_str()), field.control),
                    WidgetFieldControl::Display
                )
            {
                let elem = format!("i:{}:{}{fid}", loc.id.len(), loc.id);
                let flabel = ctx
                    .labels
                    .get(fid.as_str())
                    .copied()
                    .unwrap_or(&field.label);
                self.add_interactive(
                    &NodeLoc {
                        id: &elem,
                        pointer: loc.pointer,
                        scope: child_scope,
                        page: loc.page,
                    },
                    flabel,
                );
                self.node_pointer.insert(elem, loc.pointer.to_owned());
            }
        }
        is_scope
    }

    fn classify_field(
        &mut self,
        ctx: &WalkCtx<'_>,
        node: &WidgetNode,
        loc: &NodeLoc<'_>,
        field_id: &str,
    ) {
        let Some(field) = ctx.index.fields.get(field_id) else {
            return;
        };
        let control = ctx.effective_control(node.semantic_id.as_deref(), field.control);
        if matches!(control, WidgetFieldControl::Display) {
            return;
        }
        self.add_interactive(loc, ctx.effective(node, &field.label));
        if let WidgetFieldTarget::FormInput {
            form_id,
            input_name,
            ..
        } = &field.target
            && ctx
                .nullable
                .contains(&(form_id.clone(), input_name.clone()))
        {
            self.facts.add("nullable", [loc.id]);
        }
        self.facts.add("clear", [loc.id]);
        if const_bool(field.conditions.required_when.as_ref(), true) {
            self.facts.add("required", [loc.id]);
            self.always_required.insert(loc.id.to_owned());
        }
    }
}

fn ptr(map: &BTreeMap<String, String>, id: &str) -> String {
    map.get(id)
        .cloned()
        .unwrap_or_else(|| "/payload/ux".to_owned())
}

fn derive(extracted: &Extracted) -> Vec<(&'static str, String, String)> {
    let Some(program) = compiled_program() else {
        return vec![(
            "widget.interaction.evaluation_refused",
            "/payload/ux".to_owned(),
            "interaction closure could not be evaluated: program parse failed".to_owned(),
        )];
    };
    let res = match eval(program, &extracted.facts) {
        Ok(res) => res,
        Err(err) => {
            return vec![(
                "widget.interaction.evaluation_refused",
                "/payload/ux".to_owned(),
                format!("interaction closure could not be evaluated: {err}"),
            )];
        }
    };
    let mut out = Vec::new();
    for elem in res.set1("unnamed") {
        out.push((UNNAMED_CONTROL, ptr(&extracted.node_pointer, &elem), format!("interactive control {:?} needs an accessible name: every localized label must contain a letter or digit", show(&elem))));
    }
    emit_dialog_findings(extracted, &res, &mut out);
    emit_nav_and_field_findings(extracted, &res, &mut out);
    out
}

fn emit_dialog_findings(
    extracted: &Extracted,
    res: &EvalResult,
    out: &mut Vec<(&'static str, String, String)>,
) {
    let mut depth: BTreeMap<String, usize> = BTreeMap::new();
    for row in res.tuples("nest") {
        if let [d, _] = row.as_slice() {
            let entry = depth.entry(res.text(d)).or_default();
            *entry = entry.saturating_add(1);
        }
    }
    let (pointer_only, no_restore) = (res.set1("pointer_only"), res.set1("no_restore"));
    for dialog in &extracted.dialogs {
        let p = ptr(&extracted.node_pointer, dialog);
        if has_str(&pointer_only, dialog) {
            out.push((
                DIALOG_NO_KEYBOARD_CLOSE,
                p.clone(),
                format!(
                    "dialog {:?} can only be dismissed by pointer; declare visible_close or escape",
                    show(dialog)
                ),
            ));
        }
        if has_str(&no_restore, dialog) {
            out.push((DIALOG_NO_RESTORE_TARGET, p.clone(), format!("dialog {:?} has no focus restore target in the document: it needs an action control inside it or a named enclosing region or page", show(dialog))));
        }
        if depth.get(dialog).copied().unwrap_or(0) >= VERIFIED_MODAL_DEPTH {
            out.push((DIALOG_DEPTH, p, format!("dialog {:?} nests deeper than the {VERIFIED_MODAL_DEPTH} stacked dialogs the renderer statechart models", show(dialog))));
        }
    }
}

fn emit_nav_and_field_findings(
    extracted: &Extracted,
    res: &EvalResult,
    out: &mut Vec<(&'static str, String, String)>,
) {
    for field in res.set1("no_clear") {
        let why = if has_str(&extracted.always_required, &field) {
            "its requiredWhen is always true, so a cleared value could never be submitted"
        } else {
            "its control has no clear affordance"
        };
        out.push((
            NULLABLE_WITHOUT_CLEAR,
            ptr(&extracted.node_pointer, &field),
            format!(
                "field {:?} is bound to a nullable input but cannot be cleared to null: {why}",
                show(&field)
            ),
        ));
    }
    for page in res.set1("stranded_page") {
        out.push((
            UNREACHABLE_PAGE,
            ptr(&extracted.page_pointer, &page),
            format!(
                "page {page:?} has no control or route that reaches it from the app entry page"
            ),
        ));
    }
    for item in res.set1("missing_control") {
        out.push((
            CONTROL_MISSING,
            ptr(&extracted.item_pointer, &item),
            format!("navigation item {item:?} is declared but no visible control renders it"),
        ));
    }
    for binding in res.set1("unused_binding") {
        out.push((
            CONTROL_MISSING,
            ptr(&extracted.binding_pointer, &binding),
            format!(
                "action binding {binding:?} is declared but no placement, form or dialog uses it"
            ),
        ));
    }
    if extracted.app_present {
        for node in res.set1("illegal_control") {
            out.push((
                CONTROL_ILLEGAL,
                ptr(&extracted.node_pointer, &node),
                format!(
                    "navigation control {:?} leads to a page the app does not declare",
                    show(&node)
                ),
            ));
        }
        for item in res.set1("illegal_shell") {
            out.push((
                CONTROL_ILLEGAL,
                ptr(&extracted.item_pointer, &item),
                format!("shell navigation item {item:?} leads to a page the app does not declare"),
            ));
        }
    }
    let trapped = res.set1("trapped");
    for elem in res.set1("keyboard_unreachable") {
        let cause = if has_str(&trapped, &elem) {
            "sits inside a dialog with no keyboard dismissal"
        } else {
            "is on a page no control or route reaches"
        };
        out.push((
            KEYBOARD_UNREACHABLE,
            ptr(&extracted.node_pointer, &elem),
            format!(
                "control {:?} is not keyboard reachable: it {cause}",
                show(&elem)
            ),
        ));
    }
}
