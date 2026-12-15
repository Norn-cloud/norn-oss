//! Unified Core v2 typed `WidgetUx` admission pass.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_instance::{
    EffectiveCatalog, EffectiveKind, EffectiveLink, EffectiveObjectType, EffectiveProperty,
};
use norn_checker::entity_lowering::entity_object_type;
use norn_checker::entity_scopes::{ScopedViews, scope_visible};
use norn_checker::graph::{cycle_groups, topological_order};
use norn_checker::{
    Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity,
    EntityArtifactSetContext, Span,
};
use norn_core::{Abs, AdmittedCore, CoreEnv, Totality, admit_core};
use norn_expr::schema::Schema;
use norn_expr::{EnvOptions, Type, ZenTypeEnv, check_core_reads, core_type_matches};
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, ReadSource};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, JsonValue, LinkId, PropertyRef, PropertyType,
    TimezonePolicy, WidgetActionConfirmation, WidgetComponent, WidgetCondition,
    WidgetConfirmationStrength, WidgetDataBinding, WidgetDataQuery, WidgetExpressionInputs,
    WidgetFieldTarget, WidgetFilterValue, WidgetNode, WidgetPage, WidgetPageBounds, WidgetUx,
    WidgetValueType,
};

use crate::ui_laws::LawFacts;
use crate::ui_machine::DeclaredCodes;

const CODE: &str = "widget.validation.invalid_payload";
const MAX_DEPTH: usize = 64;
const MAX_EXPANSIONS: usize = 128;

/// Check every candidate widget's typed UX contract against the resolved set.
#[must_use]
pub fn check_widget_ux_set(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    let views = ScopedViews::new(artifacts, context.base, context.registry);
    check_widget_ux_set_in(artifacts, context, &views)
}

pub(crate) fn check_widget_ux_set_in<'a>(
    artifacts: &'a [ArtifactEnvelope],
    context: &EntityArtifactSetContext<'a>,
    views: &ScopedViews<'a>,
) -> Vec<Diagnostic> {
    if !artifacts.iter().any(
        |art| matches!(&art.payload, ArtifactPayload::Widget(pl) if pl.ux.as_value().is_some()),
    ) {
        return Vec::new();
    }
    let combined: Vec<&'a ArtifactEnvelope> = context.base.iter().chain(artifacts).collect();
    let mut diagnostics = Vec::new();
    for artifact in artifacts {
        let ArtifactPayload::Widget(payload) = &artifact.payload else {
            continue;
        };
        let Some(raw_ux) = payload.ux.as_value() else {
            continue;
        };
        let ux: WidgetUx = match serde_json::to_value(raw_ux).and_then(serde_json::from_value) {
            Ok(ux) => ux,
            Err(err) => {
                diagnostics.push(finding(
                    artifact,
                    "/payload/ux",
                    format!("invalid UX: {err}"),
                ));
                continue;
            }
        };
        if let Some(path) = exceeds_depth(&ux) {
            diagnostics.push(finding(
                artifact,
                &path,
                format!("depth exceeds {MAX_DEPTH}"),
            ));
            continue;
        }
        let Some(view) = views.get(artifact) else {
            diagnostics.push(finding(artifact, "/payload/ux", "widget scope has no view"));
            continue;
        };
        let mut checker = UxChecker::new(
            artifact,
            &combined,
            view.catalog(),
            views,
            &ux,
            &mut diagnostics,
        );
        checker.check();
        let (facts, nullable, codes) = checker.finish();
        diagnostics.extend(crate::ui_laws::check(artifact, &ux, &nullable, facts));
        diagnostics.extend(crate::ui_machine::check(
            artifact,
            &ux,
            &codes,
            view.catalog(),
        ));
        diagnostics.extend(crate::ui_ontology::check_in(
            artifact,
            &ux,
            view.pool().iter().copied(),
        ));
    }
    diagnostics
}

struct ParsedAction {
    fields: BTreeMap<String, (Schema, bool)>,
    refusal_codes: BTreeSet<String>,
    has_v2_consume: bool,
}

struct UxChecker<'a, 's, 'u, 'd> {
    owner: &'a ArtifactEnvelope,
    all: &'a [&'a ArtifactEnvelope],
    exact: BTreeMap<(&'a str, &'a str, ArtifactKind), &'a ArtifactEnvelope>,
    deps: BTreeSet<(&'a str, &'a str, ArtifactKind)>,
    catalog: &'a EffectiveCatalog,
    views: &'a ScopedViews<'s>,
    ux: &'u WidgetUx,
    diags: &'d mut Vec<Diagnostic>,
    pages: BTreeMap<&'u str, &'u WidgetPage>,
    bindings: BTreeMap<&'u str, &'u WidgetDataBinding>,
    action_bindings: BTreeMap<&'u str, &'u norn_ir::WidgetUxActionBinding>,
    forms: BTreeMap<&'u str, &'u norn_ir::WidgetForm>,
    actions: BTreeMap<String, ParsedAction>,
    law_facts: LawFacts,
    expansions: usize,
}

impl<'a, 's, 'u, 'd> UxChecker<'a, 's, 'u, 'd> {
    fn new(
        owner: &'a ArtifactEnvelope,
        all: &'a [&'a ArtifactEnvelope],
        catalog: &'a EffectiveCatalog,
        views: &'a ScopedViews<'s>,
        ux: &'u WidgetUx,
        diags: &'d mut Vec<Diagnostic>,
    ) -> Self {
        let mut exact: BTreeMap<(&'a str, &'a str, ArtifactKind), &'a ArtifactEnvelope> =
            BTreeMap::new();
        for art in all.iter().rev().copied() {
            let key = (art.artifact_id.as_str(), art.version.as_str(), art.kind());
            let vis = scope_visible(&owner.scope, &art.scope);
            if exact
                .get(&key)
                .is_none_or(|ex| vis && !scope_visible(&owner.scope, &ex.scope))
            {
                exact.insert(key, art);
            }
        }
        let deps = owner
            .dependencies
            .iter()
            .filter_map(|dep| {
                let ver = dep.required.then_some(dep.version.as_deref()?)?;
                Some((dep.artifact_id.as_str(), ver, dep.kind.clone()))
            })
            .collect();
        Self {
            owner,
            all,
            exact,
            deps,
            catalog,
            views,
            ux,
            diags,
            pages: ux
                .pages
                .iter()
                .map(|pg| (pg.page_id.as_str(), pg))
                .collect(),
            bindings: ux
                .data_bindings
                .iter()
                .map(|bnd| (bnd.binding_id.as_str(), bnd))
                .collect(),
            action_bindings: ux
                .action_bindings
                .iter()
                .map(|bnd| (bnd.binding_id.as_str(), bnd))
                .collect(),
            forms: ux
                .forms
                .iter()
                .map(|fm| (fm.form_id.as_str(), fm))
                .collect(),
            actions: BTreeMap::new(),
            law_facts: LawFacts::default(),
            expansions: 0,
        }
    }

    fn finish(mut self) -> (LawFacts, BTreeSet<(String, String)>, DeclaredCodes) {
        let mut codes = DeclaredCodes::new();
        for (bid, parsed) in &self.actions {
            for code in &parsed.refusal_codes {
                self.law_facts
                    .add("refusal_code", [bid.as_str(), code.as_str()]);
            }
            codes.insert(bid.clone(), parsed.refusal_codes.clone());
        }
        let nullable = self.nullable_form_inputs();
        (self.law_facts, nullable, codes)
    }

    fn err(&mut self, path: &str, msg: impl Into<String>) {
        self.diags.push(finding(self.owner, path, msg));
    }

    fn err_sub(&mut self, base: &str, suf: &str, msg: impl Into<String>) {
        self.err(&format!("{base}/{suf}"), msg);
    }

    fn check(&mut self) {
        self.check_binding_cycles();
        self.check_data_bindings();
        self.check_action_bindings();
        self.check_fields();
        for (idx, page) in self.ux.pages.iter().enumerate() {
            self.walk_node(&page.root, &format!("/payload/ux/pages/{idx}/root"));
        }
        for (idx, item) in self.ux.navigation_items.iter().enumerate() {
            let ptr = format!("/payload/ux/navigationItems/{idx}");
            if item.required_capability.trim().is_empty() {
                self.err_sub(
                    &ptr,
                    "requiredCapability",
                    "navigation capability must not be blank",
                );
            }
            if let Some(cond) = &item.visible_when {
                self.check_cond(cond, &format!("{ptr}/visibleWhen"));
            }
        }
        for (idx, pl) in self.ux.action_placements.iter().enumerate() {
            if !self
                .actions
                .get(pl.binding_id.as_str())
                .is_some_and(|act| act.has_v2_consume)
            {
                continue;
            }
            let form_ok = pl
                .form_id
                .as_deref()
                .and_then(|fid| self.forms.get(fid).copied())
                .is_some_and(|fm| confirmed(&fm.submit.confirmation));
            if !form_ok && !confirmed(&pl.confirmation) {
                let ptr = format!("/payload/ux/actionPlacements/{idx}");
                self.law_facts.add(
                    "unconfirmed_effect",
                    [ptr.as_str(), pl.binding_id.as_str(), "consume"],
                );
            }
        }
    }

    fn resolve_ref(
        &mut self,
        id: &str,
        ver: &str,
        kind: &ArtifactKind,
        path: &str,
    ) -> Option<&'a ArtifactEnvelope> {
        let key = (id, ver, kind.clone());
        if !BTreeSet::contains(&self.deps, &key) {
            self.err(
                path,
                format!("reference {id:?}@{ver:?} must be a required dependency"),
            );
            return None;
        }
        let Some(art) = self.exact.get(&key).copied() else {
            self.err(path, format!("artifact {id:?}@{ver:?} does not resolve"));
            return None;
        };
        if !scope_visible(&self.owner.scope, &art.scope) {
            self.err(
                path,
                format!("artifact {id:?}@{ver:?} is not visible in scope"),
            );
            return None;
        }
        Some(art)
    }

    fn object_of(&self, id: &str, ver: &str) -> Option<&'a EffectiveObjectType> {
        let ent = self
            .exact
            .get(&(id, ver, ArtifactKind::Entity))
            .copied()
            .filter(|art| scope_visible(&self.owner.scope, &art.scope))?;
        self.catalog.object_type(&ent.artifact_id)?.ok()
    }

    fn resolve_prop(&mut self, prop: &PropertyRef, path: &str) -> Option<&'a EffectiveProperty> {
        let Some(bnd) = self.bindings.get(prop.binding_id.as_str()).copied() else {
            self.err_sub(path, "bindingId", "unknown data binding");
            return None;
        };
        let Some(obj) = self.object_of(&bnd.object.id, &bnd.object.version) else {
            self.err(path, "binding object type unavailable");
            return None;
        };
        let Some(found) = obj.property(&prop.property_id) else {
            self.err_sub(
                path,
                "propertyId",
                "property id does not exist on the bound object",
            );
            return None;
        };
        Some(found)
    }

    fn check_binding_cycles(&mut self) {
        let bs = &self.ux.data_bindings;
        let idx: BTreeMap<&str, usize> = bs
            .iter()
            .enumerate()
            .map(|(ix, bnd)| (bnd.binding_id.as_str(), ix))
            .collect();
        let mut req: BTreeMap<usize, BTreeSet<usize>> =
            (0..bs.len()).map(|ix| (ix, BTreeSet::new())).collect();
        let mut refs = Vec::new();
        for (ix, bnd) in bs.iter().enumerate() {
            for (src, ptr) in binding_deps(bnd, ix) {
                if let Some(&si) = idx.get(src) {
                    req.entry(ix).or_default().insert(si);
                    refs.push((ix, si, ptr));
                }
            }
        }
        let (_, blocked) = topological_order(&req, |ix| ix);
        for group in cycle_groups(&req, &blocked) {
            if let Some(ptr) = find_cycle_ptr(&refs, &group) {
                self.err(ptr, "data bindings have a query record dependency cycle");
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single-pass validation over all data query variants"
    )]
    fn check_data_bindings(&mut self) {
        for (ix, bnd) in self.ux.data_bindings.iter().enumerate() {
            let path = format!("/payload/ux/dataBindings/{ix}");
            let obj_ptr = format!("{path}/object");
            let Some(entity) = self.resolve_ref(
                &bnd.object.id,
                &bnd.object.version,
                &ArtifactKind::Entity,
                &obj_ptr,
            ) else {
                continue;
            };
            let ArtifactPayload::Entity(payload) = &entity.payload else {
                continue;
            };
            let (Ok(Some(obj)), Some(Ok(eff))) = (
                entity_object_type(payload),
                self.catalog.object_type(&entity.artifact_id),
            ) else {
                self.err(&obj_ptr, "binding entity object type unavailable");
                continue;
            };
            if eff.name.as_str() != obj.root.object_type.name.as_str() {
                self.err(&obj_ptr, "artifact does not own resolved object type");
                continue;
            }
            let qp = format!("{path}/query");
            match &bnd.query {
                WidgetDataQuery::ObjectList {
                    filters,
                    sort,
                    page,
                } => {
                    self.check_page_bounds(page, &format!("{qp}/page"), None);
                    for (fi, flt) in filters.iter().enumerate() {
                        self.resolve_prop(&flt.property, &format!("{qp}/filters/{fi}/property"));
                    }
                    for (si, srt) in sort.iter().enumerate() {
                        self.resolve_prop(&srt.property, &format!("{qp}/sort/{si}/property"));
                    }
                }
                WidgetDataQuery::LinkTraversal {
                    source_binding_id,
                    link_id,
                    max_depth,
                    max_rows,
                    page,
                } => {
                    if max_depth.0 == 0 {
                        self.err_sub(&qp, "maxDepth", "maxDepth must be positive");
                    }
                    if max_rows.0 == 0 {
                        self.err_sub(&qp, "maxRows", "maxRows must be positive");
                    }
                    self.check_page_bounds(page, &format!("{qp}/page"), Some(max_rows.0));
                    let Some(src) = self.bindings.get(source_binding_id.as_str()).copied() else {
                        self.err_sub(&qp, "sourceBindingId", "unknown source binding");
                        continue;
                    };
                    let ok = self
                        .object_of(&src.object.id, &src.object.version)
                        .and_then(|ob| self.catalog.links_for_object_type(ob.name.as_str()))
                        .and_then(|ls| find_link(ls, link_id))
                        .is_some_and(|lk| lk.target.as_str() == eff.name.as_str());
                    if !ok {
                        self.err_sub(&qp, "linkId", "link does not exist or target mismatches");
                    }
                }
                WidgetDataQuery::ObjectDetail { key } => {
                    if key.is_empty() {
                        self.err_sub(&qp, "key", "detail query requires key");
                    }
                    for (ki, part) in key.iter().enumerate() {
                        if eff.property(&part.property_id).is_none() {
                            self.err(
                                &format!("{qp}/key/{ki}/propertyId"),
                                "detail key property missing",
                            );
                        }
                    }
                }
                WidgetDataQuery::ObjectRuntimeDetail {
                    page_id,
                    parameter_id,
                } => {
                    let ok = self
                        .pages
                        .get(page_id.as_str())
                        .and_then(|pg| find_param(pg, parameter_id))
                        .is_some_and(|pm| {
                            pm.required
                                && pm.value_type == WidgetValueType::Text
                                && pm.runtime_key_of.as_ref() == Some(&bnd.object)
                        });
                    if !ok {
                        self.err_sub(
                            &qp,
                            "parameterId",
                            "runtime detail requires required text param for entity",
                        );
                    }
                }
            }
        }
    }

    fn check_page_bounds(&mut self, page: &WidgetPageBounds, path: &str, max_rows: Option<u64>) {
        for (bad, suf, msg) in [
            (page.size.0 == 0, "size", "page size must be positive"),
            (
                page.max_size.0 == 0,
                "maxSize",
                "page maxSize must be positive",
            ),
            (
                page.size.0 > page.max_size.0,
                "size",
                "page size must not exceed maxSize",
            ),
            (
                max_rows.is_some_and(|rows| page.max_size.0 > rows),
                "maxSize",
                "page maxSize must not exceed maxRows",
            ),
        ] {
            if bad {
                self.err_sub(path, suf, msg);
            }
        }
    }

    fn check_action_bindings(&mut self) {
        for (ix, bnd) in self.ux.action_bindings.iter().enumerate() {
            let path = format!("/payload/ux/actionBindings/{ix}");
            if bnd.required_capability.trim().is_empty() {
                self.err_sub(
                    &path,
                    "requiredCapability",
                    "required capability must not be blank",
                );
            }
            let act_ptr = format!("{path}/action");
            let Some(art) = self.resolve_ref(
                &bnd.action.id,
                &bnd.action.version,
                &ArtifactKind::Action,
                &act_ptr,
            ) else {
                continue;
            };
            let ArtifactPayload::Action(payload) = &art.payload else {
                continue;
            };
            let (refusal_codes, has_v2_consume) = extract_v2_contract(payload);
            let Some(schema) = payload
                .input_schema
                .as_value()
                .and_then(|val| Schema::parse_action(val, "$.inputSchema").ok())
            else {
                self.err(&act_ptr, "ActionIR input schema is missing or invalid");
                continue;
            };
            let Some(props) = schema.properties() else {
                self.err(&act_ptr, "inputSchema must be a closed object");
                continue;
            };
            let req = schema.required().cloned().unwrap_or_default();
            let parsed = ParsedAction {
                fields: props
                    .iter()
                    .map(|(nm, sc)| (nm.clone(), (sc.clone(), BTreeSet::contains(&req, nm))))
                    .collect(),
                refusal_codes,
                has_v2_consume,
            };
            let env = self.expr_env(&bnd.inputs);
            for (name, (fs, is_req)) in &parsed.fields {
                if let Some(expr) = bnd.input_mapping.get(name) {
                    let ep = format!("{path}/inputMapping/{name}");
                    if let Err(err) = admit_ui_program(expr, env.as_ref()) {
                        self.err(&ep, err);
                    } else if let Some(actual) = result_core_type(expr) {
                        if let Err(err) = program_matches_schema(expr, actual, fs, &ep) {
                            self.err(&ep, err);
                        }
                    } else {
                        self.err(&ep, "Core program result missing");
                    }
                } else if *is_req {
                    self.err_sub(
                        &path,
                        "inputMapping",
                        format!("required input {name:?} unmapped"),
                    );
                }
            }
            for name in bnd.input_mapping.keys() {
                if !parsed.fields.contains_key(name) {
                    self.err(
                        &format!("{path}/inputMapping/{name}"),
                        format!("undeclared input {name:?}"),
                    );
                }
            }
            self.actions.insert(bnd.binding_id.clone(), parsed);
        }
    }

    fn expr_env(&self, inputs: &WidgetExpressionInputs) -> Option<ZenTypeEnv> {
        let (mut recs, mut root) = (BTreeMap::new(), BTreeMap::new());
        if let Some(bid) = &inputs.record_binding_id
            && let Some(bnd) = self.bindings.get(bid.as_str()).copied()
            && let Some(obj) = self.object_of(&bnd.object.id, &bnd.object.version)
        {
            recs.insert("ux.record".to_owned(), object_record_fields(obj));
            root.insert("record".to_owned(), Type::Record("ux.record".to_owned()));
        }
        if let Some(fid) = &inputs.draft_form_id
            && let Some(fm) = self.forms.get(fid.as_str()).copied()
        {
            recs.insert(
                "ux.draft".to_owned(),
                fm.input_names
                    .iter()
                    .map(|nm| (nm.clone(), Type::Json))
                    .collect(),
            );
            root.insert("draft".to_owned(), Type::Record("ux.draft".to_owned()));
        }
        if let Some(pid) = &inputs.context_page_id
            && let Some(pg) = self.pages.get(pid.as_str()).copied()
        {
            let ctx = pg
                .context_params
                .iter()
                .map(|cp| {
                    (
                        cp.param_id.clone(),
                        crate::ui_machine::value_type(cp.value_type, cp.required),
                    )
                })
                .collect();
            recs.insert("ux.context".to_owned(), ctx);
            root.insert("context".to_owned(), Type::Record("ux.context".to_owned()));
        }
        ZenTypeEnv::input_only_with_records(recs, root, EnvOptions::default()).ok()
    }

    fn check_cond(&mut self, cond: &WidgetCondition, path: &str) {
        if let Some(env) = self.expr_env(&cond.inputs)
            && let Err(err) = check_core_program(&cond.expression, &env, &Type::Bool)
        {
            self.err_sub(path, "expression", err);
        }
    }

    fn check_fields(&mut self) {
        for (ix, fld) in self.ux.fields.iter().enumerate() {
            let path = format!("/payload/ux/fields/{ix}");
            if let Some(cond) = &fld.conditions.visible_when {
                self.check_cond(cond, &format!("{path}/visibleWhen"));
            }
            match &fld.target {
                WidgetFieldTarget::Property { property } => {
                    let tp = format!("{path}/target/property");
                    if let Some(prop) = self.resolve_prop(property, &tp)
                        && !prop.markings.is_empty()
                        && let Some(entry) = first_rendering_entry(&self.ux.catalog)
                    {
                        self.law_facts
                            .add("marked_render", [tp.as_str(), &property.property_id, entry]);
                    }
                }
                WidgetFieldTarget::FormInput {
                    initial: Some(init),
                    ..
                } => {
                    self.resolve_prop(init, &format!("{path}/target/initial"));
                }
                WidgetFieldTarget::FormInput { initial: None, .. }
                | WidgetFieldTarget::ParentProperty { .. }
                | WidgetFieldTarget::ChildRowProperty { .. } => {}
            }
        }
    }

    fn walk_node(&mut self, node: &WidgetNode, path: &str) {
        if let WidgetComponent::List { fields, .. } = &node.component {
            for (fi, prop) in fields.iter().enumerate() {
                self.resolve_prop(prop, &format!("{path}/component/fields/{fi}"));
            }
        } else if let WidgetComponent::Section { section } = &node.component {
            for (fi, prop) in section.fields.iter().enumerate() {
                self.resolve_prop(prop, &format!("{path}/component/section/fields/{fi}"));
            }
        } else if let WidgetComponent::Composition {
            widget, page_id, ..
        } = &node.component
        {
            self.check_composition(widget, page_id, &format!("{path}/component"));
        }
        for (ci, child) in node.children.iter().enumerate() {
            self.walk_node(child, &format!("{path}/children/{ci}"));
        }
    }

    fn check_composition(&mut self, wref: &norn_ir::WidgetArtifactRef, page_id: &str, path: &str) {
        self.expansions = self.expansions.saturating_add(1);
        if self.expansions > MAX_EXPANSIONS {
            self.err(path, "composition exceeds expansion budget");
            return;
        }
        let wp = format!("{path}/widget");
        let Some(target) = self.resolve_ref(&wref.id, &wref.version, &ArtifactKind::Widget, &wp)
        else {
            return;
        };
        let ArtifactPayload::Widget(payload) = &target.payload else {
            return;
        };
        let Some(Ok(cux)) = payload
            .ux
            .as_value()
            .map(|raw| serde_json::to_value(raw).and_then(serde_json::from_value::<WidgetUx>))
        else {
            self.err(&wp, "composed widget has no valid ux");
            return;
        };
        if !cux.pages.iter().any(|pg| pg.page_id == page_id) {
            self.err_sub(path, "pageId", "composed widget lacks page");
            return;
        }
        let Some(view) = self.views.get(target) else {
            self.err(&wp, "composed widget scope has no view");
            return;
        };
        let mut sub_diags = Vec::new();
        let mut sub = UxChecker::new(
            target,
            self.all,
            view.catalog(),
            self.views,
            &cux,
            &mut sub_diags,
        );
        sub.expansions = self.expansions;
        sub.check();
        if sub_diags.iter().any(Diagnostic::is_error) {
            self.err(&wp, "composed widget is invalid under its own scope");
        }
    }

    fn nullable_form_inputs(&self) -> BTreeSet<(String, String)> {
        let mut out = BTreeSet::new();
        for form in &self.ux.forms {
            let Some(bnd) = self.action_bindings.get(form.submit_binding_id.as_str()) else {
                continue;
            };
            let Some(action) = self.actions.get(bnd.binding_id.as_str()) else {
                continue;
            };
            let mut by_draft: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (input, expr) in &bnd.input_mapping {
                if let Some(member) = direct_draft_member(expr) {
                    by_draft.entry(member).or_default().push(input.as_str());
                }
            }
            for name in &form.input_names {
                if by_draft
                    .get(name.as_str())
                    .is_some_and(|fed| !fed.is_empty() && all_nullable(fed, &action.fields))
                {
                    out.insert((form.form_id.clone(), name.clone()));
                }
            }
        }
        out
    }
}

const fn confirmed(conf: &WidgetActionConfirmation) -> bool {
    matches!(
        conf.strength,
        WidgetConfirmationStrength::Click | WidgetConfirmationStrength::Typed
    )
}
fn first_rendering_entry(cat: &[norn_ir::WidgetCatalogEntry]) -> Option<&str> {
    cat.iter()
        .find(|en| en.rendering.renders.is_some())
        .map(|en| en.entry_id.as_str())
}
fn find_param<'a>(page: &'a WidgetPage, id: &str) -> Option<&'a norn_ir::WidgetContextParam> {
    page.context_params.iter().find(|cp| cp.param_id == id)
}
fn find_link<'a>(ls: &'a [EffectiveLink], id: &str) -> Option<&'a EffectiveLink> {
    ls.iter().find(|lk| lk.id.as_str() == id)
}
fn find_cycle_ptr<'a>(
    refs: &'a [(usize, usize, String)],
    grp: &BTreeSet<usize>,
) -> Option<&'a str> {
    refs.iter()
        .find(|(fr, to, _)| BTreeSet::contains(grp, fr) && BTreeSet::contains(grp, to))
        .map(|(_, _, pt)| pt.as_str())
}
fn all_nullable(fed: &[&str], fields: &BTreeMap<String, (Schema, bool)>) -> bool {
    fed.iter()
        .all(|nm| matches!(fields.get(*nm), Some((Schema::Nullable(_), _))))
}

fn push_codes(
    codes: &mut BTreeSet<String>,
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    field: &str,
) {
    for item in obj
        .get(key)
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(cd) = item.as_string().or_else(|| {
            item.as_object()
                .and_then(|ob| ob.get(field))
                .and_then(JsonValue::as_string)
        }) {
            codes.insert(cd.to_owned());
        }
    }
}

fn extract_v2_contract(payload: &norn_ir::ActionPayload) -> (BTreeSet<String>, bool) {
    let (mut codes, mut consume) = (BTreeSet::new(), false);
    let raw = payload.to_json_value();
    let Some(v2) = raw
        .as_object()
        .and_then(|ob| ob.get("extensions"))
        .and_then(JsonValue::as_object)
        .and_then(|ex| ex.get("norn.v2/1.0.0"))
        .and_then(JsonValue::as_object)
    else {
        return (codes, false);
    };
    push_codes(&mut codes, v2, "refusals", "code");
    if let Some(act) = v2.get("action").and_then(JsonValue::as_object) {
        push_codes(&mut codes, act, "refusals", "refusal");
        push_codes(&mut codes, act, "preconditions", "refusal");
        if let Some(raw_c) = act.get("contract")
            && let Ok(ct) =
                serde_json::to_value(raw_c).and_then(serde_json::from_value::<ActionContractV2>)
        {
            consume = ct.bindings.iter().any(|bn| bn.mode == BindingMode::Consume);
        }
    }
    (codes, consume)
}

fn binding_deps(bnd: &WidgetDataBinding, ix: usize) -> Vec<(&str, String)> {
    let mut deps = Vec::new();
    let base = format!("/payload/ux/dataBindings/{ix}/query");
    match &bnd.query {
        WidgetDataQuery::LinkTraversal {
            source_binding_id, ..
        } => {
            deps.push((
                source_binding_id.as_str(),
                format!("{base}/sourceBindingId"),
            ));
        }
        WidgetDataQuery::ObjectList { filters, .. } => {
            for (fi, flt) in filters.iter().enumerate() {
                if let WidgetFilterValue::Record { property } = &flt.value {
                    deps.push((
                        property.binding_id.as_str(),
                        format!("{base}/filters/{fi}/value/property/bindingId"),
                    ));
                }
            }
        }
        WidgetDataQuery::ObjectDetail { key } => {
            for (ki, part) in key.iter().enumerate() {
                if let WidgetFilterValue::Record { property } = &part.value {
                    deps.push((
                        property.binding_id.as_str(),
                        format!("{base}/key/{ki}/value/property/bindingId"),
                    ));
                }
            }
        }
        WidgetDataQuery::ObjectRuntimeDetail { .. } => {}
    }
    deps
}

fn object_record_fields(object: &EffectiveObjectType) -> BTreeMap<String, Type> {
    object
        .properties
        .iter()
        .map(|prop| {
            let base = if matches!(&prop.kind, EffectiveKind::Base(PropertyType::Boolean {})) {
                Type::Bool
            } else if matches!(
                &prop.kind,
                EffectiveKind::Base(
                    PropertyType::Integer { .. }
                        | PropertyType::Decimal { .. }
                        | PropertyType::DecimalBinding { .. }
                )
            ) {
                Type::Number
            } else if matches!(
                &prop.kind,
                EffectiveKind::Base(PropertyType::Timestamp { .. })
            ) {
                Type::Timestamp {
                    timezone: TimezonePolicy::Utc,
                }
            } else if matches!(
                &prop.kind,
                EffectiveKind::Base(PropertyType::JsonExt { .. } | PropertyType::Record { .. })
            ) {
                Type::Json
            } else {
                Type::text()
            };
            (
                prop.id.as_str().to_owned(),
                if prop.nullable {
                    Type::Optional(Box::new(base))
                } else {
                    base
                },
            )
        })
        .collect()
}

fn exceeds_depth(ux: &WidgetUx) -> Option<String> {
    for (ix, pg) in ux.pages.iter().enumerate() {
        let mut stack = vec![(&pg.root, 1usize)];
        while let Some((nd, dep)) = stack.pop() {
            if dep > MAX_DEPTH {
                return Some(format!("/payload/ux/pages/{ix}/root"));
            }
            stack.extend(nd.children.iter().map(|ch| (ch, dep.saturating_add(1))));
        }
    }
    None
}

fn finding(owner: &ArtifactEnvelope, path: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(CODE),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        span: Some(Span::pointer(path)),
        artifact_id: Some(owner.artifact_id.clone()),
        remediation: norn_checker::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}

fn admit_ui_program(prog: &CoreProgram, env: Option<&ZenTypeEnv>) -> Result<AdmittedCore, String> {
    if !prog.params.is_empty() {
        return Err("UI Core program cannot declare parameters".to_owned());
    }
    let cenv = CoreEnv {
        aliases: BTreeMap::from([("input".to_owned(), ReadSource::Input)]),
        budget: norn_ir::ResourceLimitProfile::norn_limits_v1()
            .decide
            .fuel_units,
    };
    let core = admit_core(prog.clone(), &cenv).map_err(|err| err.to_string())?;
    if let Totality::Fallible { kinds, over_budget } = core.totality() {
        return Err(format!(
            "UI Core program must be total (over_budget {over_budget}, traps {kinds:?})"
        ));
    }
    if let Some(te) = env {
        check_core_reads(&core, te, false)?;
    }
    Ok(core)
}

pub(crate) fn check_core_program(
    prog: &CoreProgram,
    env: &ZenTypeEnv,
    exp: &Type,
) -> Result<AdmittedCore, String> {
    let core = admit_ui_program(prog, Some(env))?;
    if *exp == Type::Bool {
        return if core.range() == &Abs::Bool {
            Ok(core)
        } else {
            Err("Core program must produce a Boolean".to_owned())
        };
    }
    if *exp != Type::Json {
        let actual = result_core_type(prog).ok_or_else(|| "Core result missing".to_owned())?;
        if !ui_type_matches(actual, exp, env) {
            return Err(format!(
                "Core program produces {actual:?}, expected `{exp}`"
            ));
        }
    }
    Ok(core)
}

fn ui_type_matches(actual: &CoreType, exp: &Type, env: &ZenTypeEnv) -> bool {
    core_type_matches(actual, exp, env, false)
        || matches!(exp, Type::Optional(inner) if ui_type_matches(actual, inner, env))
}

fn result_core_type(prog: &CoreProgram) -> Option<&CoreType> {
    prog.body
        .lets
        .iter()
        .find(|lt| lt.id == prog.body.result)
        .map(|lt| &lt.ty)
}

fn direct_draft_member(prog: &CoreProgram) -> Option<&str> {
    if !prog.params.is_empty() || !prog.tables.is_empty() || prog.body.lets.is_empty() {
        return None;
    }
    let (mut path, mut prev) = (Vec::new(), None::<ValueId>);
    for lt in &prog.body.lets {
        if prev.is_none()
            && let Op::Read { path: rd } = &lt.op
            && rd.alias == "input"
        {
            path.extend(rd.hops.iter().map(LinkId::as_str));
            path.push(rd.property.as_str());
            prev = Some(lt.id);
        } else if let Some(pid) = prev
            && let Op::Field { record, field } = &lt.op
            && *record == pid
        {
            path.push(field.as_str());
            prev = Some(lt.id);
        } else {
            return None;
        }
    }
    (prev == Some(prog.body.result))
        .then_some(match path.as_slice() {
            ["draft", nm] => Some(*nm),
            _ => None,
        })
        .flatten()
}

pub(crate) fn each_binding(prog: &CoreProgram, visitor: &mut impl FnMut(&Let)) {
    fn visit(block: &Block, visitor: &mut impl FnMut(&Let)) {
        for lt in &block.lets {
            visitor(lt);
            if let Op::If {
                then, otherwise, ..
            } = &lt.op
            {
                visit(then, visitor);
                visit(otherwise, visitor);
            } else if let Op::Fold { step, .. } = &lt.op {
                visit(step, visitor);
            }
        }
    }
    visit(&prog.body, visitor);
    for tbl in prog.tables.iter() {
        for arm in tbl.arms.iter() {
            if let Some(gd) = &arm.guard {
                visit(gd, visitor);
            }
            visit(&arm.body, visitor);
        }
    }
}

fn program_matches_schema(
    prog: &CoreProgram,
    actual: &CoreType,
    schema: &Schema,
    path: &str,
) -> Result<(), String> {
    let map: BTreeMap<ValueId, &Let> = prog.body.lets.iter().map(|lt| (lt.id, lt)).collect();
    match_schema_node(actual, Some((&map, prog.body.result)), schema, path)
}

fn match_schema_node(
    actual: &CoreType,
    node: Option<(&BTreeMap<ValueId, &Let>, ValueId)>,
    schema: &Schema,
    path: &str,
) -> Result<(), String> {
    if matches!(schema, Schema::Json) {
        return Ok(());
    }
    let binding = node.and_then(|(mp, id)| mp.get(&id).copied());
    let literal = if let Some(Op::Const { value }) = binding.map(|it| &it.op) {
        Some(value)
    } else {
        None
    };
    if matches!(literal, Some(Literal::None)) {
        return matches!(schema, Schema::Null | Schema::Nullable(_))
            .then_some(())
            .ok_or_else(|| format!("{path} produces null"));
    }
    if let CoreType::Option { inner } = actual {
        return if let Schema::Nullable(ex) = schema {
            match_schema_node(inner, None, ex, path)
        } else {
            Err(format!("{path} may be null"))
        };
    }
    if let Schema::Nullable(ex) = schema {
        return match_schema_node(actual, node, ex, path);
    }
    match (actual, schema) {
        (
            CoreType::Record { members },
            Schema::Object {
                properties,
                required,
            },
        ) => {
            if let Some(ex) = members.keys().find(|nm| !properties.contains_key(*nm)) {
                return Err(format!("{path} undeclared member {ex:?}"));
            }
            if let Some(ms) = required.iter().find(|nm| !members.contains_key(*nm)) {
                return Err(format!("{path} missing member {ms:?}"));
            }
            let rf = if let Some(Op::Record { fields }) = binding.map(|it| &it.op) {
                Some(fields)
            } else {
                None
            };
            for (nm, mty) in members {
                if let Some(ex) = properties.get(nm) {
                    let sub = node.and_then(|(mp, _)| {
                        rf.and_then(|fl| fl.get(nm).copied()).map(|id| (mp, id))
                    });
                    match_schema_node(mty, sub, ex, &format!("{path}/{nm}"))?;
                }
            }
            Ok(())
        }
        (CoreType::List { elem, .. }, Schema::Array(ex)) => {
            if let (Some((mp, _)), Some(Op::List { items })) = (node, binding.map(|it| &it.op)) {
                for id in items {
                    let ty = mp.get(id).map_or_else(|| elem.as_ref(), |it| &it.ty);
                    match_schema_node(ty, Some((mp, *id)), ex, &format!("{path}/*"))?;
                }
                return Ok(());
            }
            match_schema_node(elem, None, ex, &format!("{path}/*"))
        }
        (CoreType::Bool, Schema::Boolean)
        | (CoreType::Int(_), Schema::Integer | Schema::Number)
        | (CoreType::Decimal(_) | CoreType::Quantity(_), Schema::Number)
        | (
            CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Currency
            | CoreType::Date
            | CoreType::Instant
            | CoreType::Duration,
            Schema::String(None),
        ) => Ok(()),
        (CoreType::Text { .. }, Schema::String(Some(allowed))) => {
            if let Some(Literal::Text(val) | Literal::Enum(val)) = literal
                && BTreeSet::contains(allowed, val)
            {
                Ok(())
            } else {
                Err(format!("{path} does not match closed string enum"))
            }
        }
        (CoreType::Enum { values }, Schema::String(Some(allowed))) => values
            .iter()
            .all(|val| BTreeSet::contains(allowed, val))
            .then_some(())
            .ok_or_else(|| format!("{path} enum outside schema")),
        (CoreType::Text { .. }, dec @ Schema::Decimal(_)) => {
            if let Some(Literal::Text(txt) | Literal::Enum(txt)) = literal {
                dec.decode_action_input(norn_ir::RuntimeValue::String(txt.clone()), path)
                    .map(|_| ())
                    .map_err(|err| err.reason)
            } else {
                Ok(())
            }
        }
        (CoreType::Enum { values }, dec @ Schema::Decimal(_)) => {
            for txt in values {
                dec.decode_action_input(norn_ir::RuntimeValue::String(txt.clone()), path)
                    .map_err(|err| err.reason)?;
            }
            Ok(())
        }
        (CoreType::Decimal(_) | CoreType::Quantity(_), Schema::Integer) => Err(format!(
            "{path} has no proof of an integer value; use an integer literal"
        )),
        (act, exp) => Err(format!(
            "{path} produces {act:?}, incompatible with {exp:?}"
        )),
    }
}
