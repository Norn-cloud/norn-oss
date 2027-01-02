mod anf;
mod base;
mod client;
mod core_ty;
mod cse;
mod defs;
mod dx;
mod dx_abac;
mod dx_action;
mod dx_agg_rev;
mod dx_catalog;
mod dx_count;
mod dx_effects;
mod dx_goal;
mod dx_lexicon;
mod dx_membership;
mod dx_object;
mod dx_policy;
mod dx_presentation;
mod dx_prose;
mod dx_review;
mod dx_rows;
mod dx_sod;
mod dx_view;
mod envelope;
mod envelope_ext;
mod expr;
mod graph;
mod guard;
mod invariant;
mod lambda;
mod lifecycle;
mod model;
mod pattern;
mod syntax;
mod types;
mod used;

#[cfg(test)]
mod boundary_tests;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ObjectTypeName;
use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::core::{CoreProgram, RulePayloadV3};
use norn_ir::v2::proof::OriginMap;
use serde::Serialize;
use tsrs_ast::{Kind, Node, NodeFlags, SourceFile};
use tsrs_core::P;

use crate::compiler::types::{CompileError, CompilerLimits};
use crate::{AuthoringError, AuthoringProgram, BoundedVfs, Profile, ProfileDiagnostic};

pub use self::base::{BaseObjectSchema, base_objects_from_envelopes};
pub use self::client::render_client;
pub use self::envelope::{EXTENSION_KEY, envelopes, envelopes_with_base};
pub use self::model::{
    AbacDecl, AbacRuleDecl, AccessDecl, ActionDecl, CommandDecl, CompiledV2Rule, DistinctFromDecl,
    DomainDecl, GuardDecl, LedgerDecl, LexiconDecl, LexiconLayer, LifecycleDecl, LinkDecl,
    LinkWriteDecl, MakerCheckerDecl, MembershipDecl, NamingSeriesDecl, NoOverlapDecl, ObjectDecl,
    OwnedRowsDecl, OwnedRowsWriteDecl, PropertyContract, PropertyDecl, ReceiptDecl, RefusalDecl,
    SettingDecl, TimerDecl, TransferDecl, WriteDecl,
};
use self::syntax::{Builder, Exports, Scope};

pub const SDK_MODULE: &str = "@norn/authoring/v2";

#[derive(Clone, Debug)]
pub struct Options {
    pub tool_root: String,
    pub timezone: Option<String>,
    pub limits: CompilerLimits,
    pub base_objects: BTreeMap<ObjectTypeName, BaseObjectSchema>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tool_root: "/".to_owned(),
            timezone: None,
            limits: CompilerLimits::default(),
            base_objects: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DefinitionKind {
    Rule,
    Law,
    Affine,
    Domain,
    Object,
    Refusal,
    Action,
    Setting,
    Ledger,
    Access,
    NoOverlap,
    View,
    Goal,
    Lexicon,
    Membership,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Payload {
    Rule(RulePayloadV3),
    Action(ActionContractV2),
    Domain(DomainDecl),
    Object(Box<ObjectDecl>),
    Refusal(RefusalDecl),
    ActionDecl(Box<ActionDecl>),
    Setting(SettingDecl),
    Ledger(Box<LedgerDecl>),
    Access(AccessDecl),
    NoOverlap(NoOverlapDecl),
    View(Box<norn_ir::v2::view::ViewIrV2>),
    Goal(Box<norn_ir::v2::goal::GoalIr>),
    Lexicon(Box<LexiconDecl>),
    Membership(Box<MembershipDecl>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Definition {
    pub binding: String,
    pub kind: DefinitionKind,
    pub payload: Payload,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub definitions: Vec<Definition>,
    pub origins: OriginMap,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub core_programs: BTreeMap<String, CoreProgram>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modules: BTreeMap<String, String>,
    #[serde(skip)]
    pub(super) components: BTreeMap<String, usize>,
}

impl Output {
    #[must_use]
    pub fn compiled_rule_refs(&self) -> Vec<(&RulePayloadV3, &CoreProgram)> {
        let mut out = Vec::with_capacity(self.core_programs.len());
        for definition in &self.definitions {
            match &definition.payload {
                Payload::Rule(rule) => {
                    if let Some(core) = self.core_programs.get(&rule.rule_id) {
                        out.push((rule, core));
                    }
                }
                Payload::Object(object) => {
                    for rule in &object.invariants {
                        if let Some(core) = self.core_programs.get(&rule.rule_id) {
                            out.push((rule, core));
                        }
                    }
                }
                Payload::ActionDecl(action) => {
                    for rule in model::action_rules(action) {
                        if let Some(core) = self.core_programs.get(&rule.rule_id) {
                            out.push((rule, core));
                        }
                    }
                }
                Payload::Ledger(ledger) => {
                    if let Some(rule) = &ledger.law
                        && let Some(core) = self.core_programs.get(&rule.rule_id)
                    {
                        out.push((rule, core));
                    }
                }
                Payload::View(view) => {
                    for (_, rule) in view.rules() {
                        if let Some(core) = self.core_programs.get(&rule.rule_id) {
                            out.push((rule, core));
                        }
                    }
                }
                Payload::Action(_)
                | Payload::Domain(_)
                | Payload::Refusal(_)
                | Payload::Setting(_)
                | Payload::Access(_)
                | Payload::NoOverlap(_)
                | Payload::Goal(_)
                | Payload::Lexicon(_)
                | Payload::Membership(_) => {}
            }
        }
        out
    }

    #[must_use]
    pub fn compiled_rules(&self) -> Vec<CompiledV2Rule> {
        self.compiled_rule_refs()
            .into_iter()
            .map(|(payload, core)| CompiledV2Rule {
                payload: payload.clone(),
                core: core.clone(),
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum Outcome {
    Ok(Box<Output>),
    Err { diagnostics: Vec<ProfileDiagnostic> },
}

#[must_use]
pub fn is_timezone_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| byte.is_ascii_graphic())
        && !name.starts_with('/')
        && !name.ends_with('/')
}

#[must_use]
pub fn is_v2_module(program: &AuthoringProgram, file: &str) -> bool {
    program.source_file(file).is_ok_and(|source| {
        source.as_node().statements().iter().any(|stmt| {
            stmt.kind() == Kind::ImportDeclaration
                && stmt.as_import_declaration().module_specifier.text() == SDK_MODULE
        })
    })
}

pub fn compile_program(
    program: &AuthoringProgram,
    file: &str,
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    let component = Component {
        sources: vec![program.source_file(file)?],
        exports: None,
    };
    Ok(compile_sources(&[component], options))
}

pub fn compile_source(
    file: &str,
    text: &str,
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    let mut vfs = BoundedVfs::default();
    let path = vfs.add_file(file, text)?;
    let program = AuthoringProgram::new(vfs, &[path.as_str()], Profile::load()?)?;
    compile_program(&program, &path, options)
}

pub fn compile_module_graph(
    files: &[(&str, &str)],
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    let mut vfs = BoundedVfs::default();
    let mut paths = Vec::new();
    for (file, text) in files {
        paths.push(vfs.add_file(file, *text)?);
    }
    let roots: Vec<&str> = paths.iter().map(String::as_str).collect();
    let program = AuthoringProgram::new(vfs, &roots, Profile::load()?)?;
    compile_program_graph(&program, &roots, options)
}

pub fn module_groups(
    program: &AuthoringProgram,
    files: &[&str],
) -> Result<Vec<Vec<String>>, AuthoringError> {
    let mut sources = Vec::new();
    for file in files {
        sources.push((
            crate::vfs::normalize_virtual_path(file)?,
            program.source_file(file)?,
        ));
    }
    Ok(graph::groups(&sources))
}

pub fn compile_program_graph(
    program: &AuthoringProgram,
    files: &[&str],
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    let groups = module_groups(program, files)?;
    if groups.len() > 1 {
        let mut exports = Exports::new();
        for file in files {
            exports.insert(
                crate::vfs::normalize_virtual_path(file)?,
                graph::top_consts(program.source_file(file)?),
            );
        }
        let diagnostics = graph::duplicates(&exports);
        if !diagnostics.is_empty() {
            return Ok(Outcome::Err { diagnostics });
        }
    }
    compile_groups(program, &groups, options)
}

pub fn compile_project(
    program: &AuthoringProgram,
    files: &[&str],
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    if let [only] = files {
        return compile_program(program, only, options);
    }
    compile_groups(program, &module_groups(program, files)?, options)
}

struct Component {
    sources: Vec<P<SourceFile>>,
    exports: Option<Exports>,
}

fn compile_groups(
    program: &AuthoringProgram,
    groups: &[Vec<String>],
    options: &Options,
) -> Result<Outcome, AuthoringError> {
    let mut components = Vec::new();
    let mut diagnostics = Vec::new();
    for group in groups {
        let mut sources = BTreeMap::new();
        for file in group {
            sources.insert(
                crate::vfs::normalize_virtual_path(file)?,
                program.source_file(file)?,
            );
        }
        let order = match graph::order(&sources, &options.tool_root) {
            Ok(order) => order,
            Err(errors) => {
                diagnostics.extend(errors);
                continue;
            }
        };
        let exports: Exports = sources
            .iter()
            .map(|(path, source)| (path.clone(), graph::top_consts(*source)))
            .collect();
        diagnostics.extend(graph::duplicates(&exports));
        components.push(Component {
            sources: order
                .iter()
                .filter_map(|path| sources.get(path).copied())
                .collect(),
            exports: Some(exports),
        });
    }
    if !diagnostics.is_empty() {
        return Ok(Outcome::Err { diagnostics });
    }
    Ok(compile_sources(&components, options))
}

type Declaration = (String, P<Node>, Builder);

struct PendingInvariants {
    def_idx: usize,
    call: P<Node>,
    deferred: dx::DeferredInvariants,
}

struct PendingFile {
    scope: Scope,
    body: Vec<Declaration>,
    invariants: Vec<PendingInvariants>,
}

struct PendingComponent {
    locals: dx::LocalNames,
    lifecycles: Vec<(String, P<Node>)>,
    files: Vec<PendingFile>,
    had_error: bool,
}

fn compile_sources(components: &[Component], options: &Options) -> Outcome {
    let limits = options.limits.clamped();
    let mut diagnostics: Vec<ProfileDiagnostic> = components
        .iter()
        .flat_map(|component| &component.sources)
        .flat_map(|source| guard::check(*source, limits))
        .collect();
    if !diagnostics.is_empty() {
        return Outcome::Err { diagnostics };
    }
    let mut session = Session {
        record_modules: components
            .iter()
            .any(|component| component.exports.is_some()),
        ..Session::default()
    };
    session.registry.base_objects = options
        .base_objects
        .iter()
        .map(|(name, schema)| (name.0.clone(), schema.to_object_decl()))
        .collect();
    let single = matches!(components, [component] if component.sources.len() == 1);
    let mut declaration_order = BTreeMap::new();
    let mut pending = Vec::new();
    for (component_idx, component) in components.iter().enumerate() {
        let before_component = diagnostics.len();
        let mut files = Vec::new();
        for &source in &component.sources {
            let scope = match Scope::new(source, options, component.exports.as_ref()) {
                Ok(scope) => scope,
                Err(err) => {
                    diagnostics.push(err.into_diagnostic());
                    continue;
                }
            };
            let declarations = definitions(&scope, source, &mut diagnostics);
            if single {
                declaration_order.extend(
                    declarations
                        .iter()
                        .enumerate()
                        .map(|(i, (name, _, _))| (name.clone(), i)),
                );
            }
            let (schema, body) = declarations.into_iter().partition(|(_, _, builder)| {
                matches!(
                    builder,
                    Builder::Domain | Builder::Object | Builder::Setting | Builder::Refusal
                )
            });
            let mut invariants = Vec::new();
            session.lower(
                &scope,
                schema,
                component_idx,
                &mut invariants,
                &mut diagnostics,
            );
            files.push(PendingFile {
                scope,
                body,
                invariants,
            });
        }
        pending.push(PendingComponent {
            locals: std::mem::take(&mut session.registry.locals),
            lifecycles: std::mem::take(&mut session.lifecycles),
            files,
            had_error: diagnostics.len() > before_component,
        });
    }
    session.lower_pending(pending, &mut diagnostics);
    if single {
        session.output.definitions.sort_by_key(|def| {
            let declared = def.binding.split('.').next()?;
            declaration_order.get(declared).copied()
        });
        diagnostics.sort_by_key(|diagnostic| diagnostic.start);
    }
    if diagnostics.is_empty() {
        Outcome::Ok(Box::new(session.output))
    } else {
        Outcome::Err { diagnostics }
    }
}

#[derive(Default)]
struct Session {
    output: Output,
    record_modules: bool,
    ids: BTreeSet<String>,
    registry: dx::Registry,
    access: Vec<(String, P<Node>)>,
    policies: BTreeSet<String>,
    project_policies: BTreeMap<String, (usize, P<Node>)>,
    domain_access: Vec<(String, usize, P<Node>)>,
    project_domains: BTreeSet<String>,
    namespaced: Vec<(String, usize, P<Node>)>,
    grants: Vec<(String, P<Node>)>,
    approval_actions: Vec<(String, P<Node>)>,
    timers: Vec<(String, P<Node>)>,
    laws: Vec<(String, String, P<Node>)>,
    lifecycles: Vec<(String, P<Node>)>,
}

impl Session {
    fn lower_pending(
        &mut self,
        pending: Vec<PendingComponent>,
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        let mut failed_components = BTreeSet::new();
        for (component_idx, mut component) in pending.into_iter().enumerate() {
            self.registry.locals = component.locals;
            self.lifecycles = component.lifecycles;
            let before = diagnostics.len();
            for file in &mut component.files {
                self.apply_parent_chains(&file.invariants, diagnostics);
            }
            for file in &mut component.files {
                self.lower_aggregates(&file.scope, &file.invariants, diagnostics);
            }
            for file in &mut component.files {
                self.lower_invariants(
                    &file.scope,
                    std::mem::take(&mut file.invariants),
                    diagnostics,
                );
            }
            for mut file in component.files {
                self.lower(
                    &file.scope,
                    file.body,
                    component_idx,
                    &mut file.invariants,
                    diagnostics,
                );
            }
            component.had_error |= diagnostics.len() > before;
            if component.had_error {
                failed_components.insert(component_idx);
                self.clear_component_checks();
            } else {
                let before_close = diagnostics.len();
                self.close_component(component_idx, diagnostics);
                if diagnostics.len() > before_close {
                    failed_components.insert(component_idx);
                }
            }
        }
        self.close_namespaces(diagnostics);
        self.close_domain_access(&failed_components, diagnostics);
        self.close_access(diagnostics);
    }

    fn apply_parent_chains(
        &mut self,
        tasks: &[PendingInvariants],
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        for task in tasks {
            let Some(pending) = &task.deferred.parent_chain else {
                continue;
            };
            let parent_name = &pending.parent.0;
            if !self.registry.objects.contains_key(parent_name) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-REVERSAL",
                        format!(
                            "latest_first reversal parent {} must be a Norn.object declared in this module",
                            parent_name
                        ),
                        pending.node,
                    )
                    .into_diagnostic(),
                );
                continue;
            }
            let targets: Vec<String> = self
                .registry
                .objects
                .keys()
                .filter(|name| {
                    dx_agg_rev::is_subtype_of(
                        &self.registry,
                        &norn_ir::ObjectTypeName((*name).clone()),
                        &pending.parent,
                    )
                })
                .cloned()
                .collect();
            for target_name in targets {
                if let Some(obj) = self.registry.objects.get_mut(&target_name) {
                    if let Err(err) = dx_agg_rev::apply_parent_chain(obj, pending) {
                        diagnostics.push(err.into_diagnostic());
                        continue;
                    }
                    let is_subtype = target_name != *parent_name;
                    if is_subtype {
                        obj.inherited.links.insert(pending.latest_link.clone());
                        obj.inherited
                            .properties
                            .insert(pending.revision_property.clone());
                    }
                    let updated_links = obj.links.clone();
                    let updated_props = obj.properties.clone();
                    let updated_inherited = obj.inherited.clone();
                    if let Some(Definition {
                        payload: Payload::Object(decl),
                        ..
                    }) = self.output.definitions.iter_mut().find(
                        |def| matches!(&def.payload, Payload::Object(o) if o.name.0 == target_name),
                    ) {
                        decl.links = updated_links;
                        decl.properties = updated_props;
                        decl.inherited = updated_inherited;
                    }
                }
            }
        }
    }

    fn lower_aggregates(
        &mut self,
        scope: &Scope,
        tasks: &[PendingInvariants],
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        for task in tasks {
            let mut lowered = Vec::new();
            for pending in &task.deferred.aggregates {
                match dx_agg_rev::lower_pending_aggregate(scope, &self.registry, pending) {
                    Ok(agg) => lowered.push(agg),
                    Err(err) => diagnostics.push(err.into_diagnostic()),
                }
            }
            if lowered.is_empty() {
                continue;
            }
            let type_name = &task.deferred.object_type.0;
            if let Some(project) = self.registry.objects.get_mut(type_name) {
                project.derived_aggregates.extend(lowered.clone());
            }
            if let Some(Definition {
                payload: Payload::Object(decl),
                ..
            }) = self.output.definitions.iter_mut().find(
                |def| matches!(&def.payload, Payload::Object(obj) if obj.name.0 == *type_name),
            ) {
                decl.derived_aggregates.extend(lowered);
            }
        }
    }

    fn lower_invariants(
        &mut self,
        scope: &Scope,
        tasks: Vec<PendingInvariants>,
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        for task in tasks {
            let lowered = match dx::lower_deferred_invariants(scope, &self.registry, &task.deferred)
            {
                Ok(lowered) => lowered,
                Err(err) => {
                    diagnostics.push(err.into_diagnostic());
                    continue;
                }
            };
            if let Some(id) = lowered
                .cores
                .iter()
                .map(|(rule_id, _)| rule_id)
                .find(|rule_id| self.output.core_programs.contains_key(*rule_id))
            {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-NAME",
                        format!("duplicate definition id {id:?}"),
                        task.call,
                    )
                    .into_diagnostic(),
                );
                continue;
            }
            let type_name = &task.deferred.object_type.0;
            if let Some(project) = self.registry.objects.get_mut(type_name) {
                project.invariants.clone_from(&lowered.invariants);
                project.inherited.invariants.clone_from(&lowered.inherited);
            }
            if let Some(Definition {
                payload: Payload::Object(decl),
                ..
            }) = self.output.definitions.get_mut(task.def_idx)
            {
                decl.invariants = lowered.invariants;
                decl.inherited.invariants = lowered.inherited;
            }
            self.output.core_programs.extend(lowered.cores);
        }
    }

    fn lower(
        &mut self,
        scope: &Scope,
        declarations: Vec<Declaration>,
        component: usize,
        invariants: &mut Vec<PendingInvariants>,
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        for (binding, call, builder) in declarations {
            let (declared, deferred_inv) = match self.lower_decl(scope, builder, &binding, call) {
                Ok(pair) => pair,
                Err(err) => {
                    if builder == Builder::Action {
                        self.registry.locals.failed_actions.insert(binding);
                    } else if builder == Builder::Access
                        && err.code == "NORN-V2-ACCESS"
                        && dx_policy::is_failed_action(scope, &self.registry, err.node)
                    {
                        continue;
                    }
                    diagnostics.push(err.into_diagnostic());
                    continue;
                }
            };
            if let Err(err) = self.claim(&declared, call) {
                if builder == Builder::Action {
                    self.registry.locals.failed_actions.insert(binding);
                }
                diagnostics.push(err.into_diagnostic());
                continue;
            }
            let edits = if let Payload::Object(object) = &declared.payload {
                dx_prose::edits(&self.registry, object, call)
            } else {
                Ok(Vec::new())
            };
            if matches!(
                declared.kind,
                DefinitionKind::Rule | DefinitionKind::Law | DefinitionKind::Affine
            ) {
                self.namespaced.push((declared.id.clone(), component, call));
            }
            let def_idx = self.output.definitions.len();
            if let Some(deferred) = deferred_inv {
                invariants.push(PendingInvariants {
                    def_idx,
                    call,
                    deferred,
                });
            }
            let object = binding.clone();
            self.store(scope, binding, declared, component, call);
            if let Err(err) =
                edits.and_then(|edits| self.store_edits(scope, &object, edits, component, call))
            {
                diagnostics.push(err.into_diagnostic());
            }
        }
    }

    fn claim(&mut self, declared: &dx::Declared, call: P<Node>) -> Result<(), CompileError> {
        let clash = declared
            .cores
            .iter()
            .map(|(rule_id, _)| rule_id)
            .find(|rule_id| self.output.core_programs.contains_key(*rule_id));
        clash
            .or_else(|| (!self.ids.insert(declared.id.clone())).then_some(&declared.id))
            .map_or(Ok(()), |id| {
                Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!("duplicate definition id {id:?}"),
                    call,
                ))
            })
    }

    fn store(
        &mut self,
        scope: &Scope,
        binding: String,
        declared: dx::Declared,
        component: usize,
        call: P<Node>,
    ) {
        self.registry.locals.references.insert(&binding, &declared);
        self.record_definition(&declared, component, call);
        if self.record_modules {
            self.output
                .modules
                .insert(declared.id.clone(), scope.file().to_owned());
        }
        self.output
            .components
            .insert(declared.id.clone(), component);
        self.output.core_programs.extend(declared.cores);
        self.output.definitions.push(Definition {
            binding,
            kind: declared.kind,
            payload: declared.payload,
        });
    }

    fn store_edits(
        &mut self,
        scope: &Scope,
        object: &str,
        edits: Vec<(String, dx::Declared)>,
        component: usize,
        call: P<Node>,
    ) -> Result<(), CompileError> {
        for (member, declared) in edits {
            let shared = declared.kind == DefinitionKind::Refusal
                && self
                    .output
                    .definitions
                    .iter()
                    .any(|known| known.payload == declared.payload);
            if shared {
                continue;
            }
            self.claim(&declared, call)?;
            if let Payload::ActionDecl(action) = &declared.payload {
                self.registry
                    .locals
                    .action_bindings
                    .insert(declared.id.clone(), action.contract.bindings.clone());
            }
            self.output
                .origins
                .spans
                .insert(scope.origin_key(object, &member), scope.span(call));
            self.store(
                scope,
                format!("{object}.{member}"),
                declared,
                component,
                call,
            );
        }
        Ok(())
    }

    fn lower_decl(
        &mut self,
        scope: &Scope,
        builder: Builder,
        binding: &str,
        call: P<Node>,
    ) -> Result<(dx::Declared, Option<dx::DeferredInvariants>), CompileError> {
        if is_domain_form(builder, call) {
            return dx::lower(
                scope,
                &mut self.registry,
                builder,
                binding,
                call,
                &mut self.output.origins,
            );
        }
        defs::lower(
            scope,
            &self.registry,
            builder,
            binding,
            call,
            &mut self.output.origins,
        )
        .map(|(kind, id, payload)| {
            (
                dx::Declared {
                    kind,
                    id,
                    cores: match &payload {
                        Payload::Rule(rule) => vec![(rule.rule_id.clone(), rule.program.clone())],
                        Payload::Action(_)
                        | Payload::Domain(_)
                        | Payload::Object(_)
                        | Payload::Refusal(_)
                        | Payload::ActionDecl(_)
                        | Payload::Setting(_)
                        | Payload::Ledger(_)
                        | Payload::Access(_)
                        | Payload::NoOverlap(_)
                        | Payload::View(_)
                        | Payload::Goal(_)
                        | Payload::Lexicon(_)
                        | Payload::Membership(_) => Vec::new(),
                    },
                    payload,
                },
                None,
            )
        })
    }

    fn record_definition(&mut self, declared: &dx::Declared, component: usize, call: P<Node>) {
        match &declared.payload {
            Payload::Domain(domain) => {
                self.project_domains.insert(domain.namespace.clone());
                self.domain_access
                    .push((domain.access.clone(), component, call));
            }
            Payload::ActionDecl(action) => {
                if action.prose.is_none() {
                    self.access.push((action.access.clone(), call));
                }
                for timer in &action.timers {
                    self.timers.push((timer.action.clone(), call));
                }
            }
            Payload::View(view) => {
                if let Some(policy) = &view.access {
                    self.access.push((policy.clone(), call));
                }
            }
            Payload::Goal(goal) => self.access.push((goal.access.clone(), call)),
            Payload::Access(policy) => {
                self.policies.insert(policy.policy_id.clone());
                self.project_policies
                    .insert(policy.policy_id.clone(), (component, call));
                self.grants.extend(
                    policy
                        .grants
                        .values()
                        .flatten()
                        .map(|id| (id.clone(), call)),
                );
                for sod in &policy.separation_of_duties {
                    if let norn_ir::access::SeparationOfDutiesDecl::PriorApproval {
                        approval_actions,
                        ..
                    } = sod
                    {
                        self.approval_actions
                            .extend(approval_actions.iter().map(|id| (id.clone(), call)));
                    }
                }
            }
            Payload::Object(object) => {
                if object.lifecycle.is_some() {
                    self.lifecycles.push((object.name.0.clone(), call));
                }
            }
            Payload::Rule(rule) => {
                if declared.kind == DefinitionKind::Law
                    && let Some(row) = rule.slice.first()
                {
                    self.laws
                        .push((rule.rule_id.clone(), row.object_type.0.clone(), call));
                }
            }
            Payload::Action(_)
            | Payload::Refusal(_)
            | Payload::Setting(_)
            | Payload::Ledger(_)
            | Payload::NoOverlap(_)
            | Payload::Lexicon(_)
            | Payload::Membership(_) => {}
        }
    }

    fn clear_component_checks(&mut self) {
        self.access.clear();
        self.policies.clear();
        self.grants.clear();
        self.approval_actions.clear();
        self.timers.clear();
        self.laws.clear();
        self.lifecycles.clear();
    }

    fn close_component(&mut self, component: usize, diagnostics: &mut Vec<ProfileDiagnostic>) {
        for (policy, call) in self.access.drain(..) {
            if !self.policies.contains(&policy) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-ACCESS",
                        format!("this action is governed by access policy {policy}, which no Norn.access of this module declares; an undeclared policy permits nothing"),
                        call,
                    )
                    .into_diagnostic(),
                );
            }
        }
        self.policies.clear();
        for (action, call) in self.grants.drain(..) {
            if !self.registry.locals.action_bindings.contains_key(&action) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-ACCESS",
                        format!("this policy grants {action}, which no Norn.action of this module declares"),
                        call,
                    )
                    .into_diagnostic(),
                );
            }
        }
        for (action, call) in self.approval_actions.drain(..) {
            if !self.registry.locals.action_bindings.contains_key(&action) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-ACCESS",
                        format!("this policy requires approval action {action}, which no Norn.action of this module declares"),
                        call,
                    )
                    .into_diagnostic(),
                );
            }
        }
        for (action, call) in self.timers.drain(..) {
            if !self.registry.locals.action_bindings.contains_key(&action) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-EFFECT",
                        format!("this timer invokes {action}, which no Norn.action of this module declares"),
                        call,
                    )
                    .into_diagnostic(),
                );
            }
        }
        self.close_laws_and_lifecycles(component, diagnostics);
    }

    fn close_laws_and_lifecycles(
        &mut self,
        component: usize,
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        for (rule_id, object_type, call) in self.laws.drain(..) {
            let owned = object_type
                .rsplit_once('.')
                .is_some_and(|(namespace, _)| self.project_domains.contains(namespace));
            let local = self.registry.local_object(&object_type).is_some();
            if owned && !self.registry.objects.contains_key(&object_type) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-LAW",
                        format!("law {rule_id} constrains {object_type}, which no Norn.object of this module declares; the law would bind no rows"),
                        call,
                    )
                    .into_diagnostic(),
                );
            } else if !local && self.registry.objects.contains_key(&object_type) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-LAW",
                        format!("law {rule_id} constrains {object_type}, which belongs to another module; import its module to attach a law"),
                        call,
                    )
                    .into_diagnostic(),
                );
            }
        }
        if !self.lifecycles.is_empty() {
            let action_list: Vec<&ActionDecl> = self
                .output
                .definitions
                .iter()
                .filter_map(|definition| {
                    if let Payload::ActionDecl(action) = &definition.payload
                        && self.output.components.get(&action.contract.action_id)
                            == Some(&component)
                    {
                        Some(action.as_ref())
                    } else {
                        None
                    }
                })
                .collect();
            for (object_name, call) in self.lifecycles.drain(..) {
                let Some(object) = self.registry.local_object(&object_name) else {
                    continue;
                };
                if let Err(message) = lifecycle::validate_object(object, &action_list) {
                    diagnostics.push(
                        CompileError::new("NORN-V2-LIFECYCLE", message, call).into_diagnostic(),
                    );
                }
            }
        }
    }

    fn close_namespaces(&self, diagnostics: &mut Vec<ProfileDiagnostic>) {
        for (id, component, call) in &self.namespaced {
            if let Some((namespace, _)) = id.rsplit_once('.')
                && self
                    .output
                    .components
                    .get(namespace)
                    .is_some_and(|owner| owner != component)
            {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-NAME",
                        format!("definition {id} belongs to a different module's namespace"),
                        *call,
                    )
                    .into_diagnostic(),
                );
            }
        }
    }

    fn close_access(&self, diagnostics: &mut Vec<ProfileDiagnostic>) {
        for (policy, message) in dx_abac::conflicts(&self.output.definitions) {
            if let Some((_, call)) = self.project_policies.get(policy) {
                diagnostics
                    .push(CompileError::new("NORN-V2-ACCESS", message, *call).into_diagnostic());
            }
        }
    }

    fn close_domain_access(
        &self,
        failed_components: &BTreeSet<usize>,
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        let mut undeclared = BTreeSet::new();
        for (policy, component, call) in &self.domain_access {
            if failed_components.contains(component) {
                continue;
            }
            let message = match self.project_policies.get(policy) {
                Some((owner, _)) if owner != component => format!(
                    "this domain references access policy {policy}, which belongs to another module"
                ),
                None if !undeclared.insert(policy) => {
                    format!("multiple domains cannot share undeclared access policy {policy}")
                }
                Some(_) | None => continue,
            };
            diagnostics.push(CompileError::new("NORN-V2-ACCESS", message, *call).into_diagnostic());
        }
    }
}

fn is_domain_form(builder: Builder, call: P<Node>) -> bool {
    match builder {
        Builder::Domain
        | Builder::Object
        | Builder::Refusal
        | Builder::Action
        | Builder::Setting
        | Builder::Ledger
        | Builder::Access
        | Builder::NoOverlap
        | Builder::View
        | Builder::Goal
        | Builder::Membership => true,
        Builder::Law | Builder::Lexicon => call.as_call_expression().arguments().nodes().len() == 2,
        Builder::Rule | Builder::Affine => false,
    }
}

fn definitions(
    scope: &Scope,
    source: P<SourceFile>,
    diagnostics: &mut Vec<ProfileDiagnostic>,
) -> Vec<Declaration> {
    let mut out = Vec::new();
    for &stmt in source.as_node().statements() {
        let kind = stmt.kind();
        if kind == Kind::ImportDeclaration
            || kind == Kind::TypeAliasDeclaration
            || kind == Kind::InterfaceDeclaration
        {
            continue;
        }
        if kind != Kind::VariableStatement {
            diagnostics.push(statement_error(stmt));
            continue;
        }
        let list = stmt.as_variable_statement().declaration_list;
        if !list.flags().intersects(NodeFlags::Const) {
            diagnostics.push(statement_error(stmt));
            continue;
        }
        for &decl in list.as_variable_declaration_list().declarations.nodes() {
            let declaration = decl.as_variable_declaration();
            let Some(init) = declaration.initializer() else {
                diagnostics.push(statement_error(decl));
                continue;
            };
            if declaration.name().kind() != Kind::Identifier {
                diagnostics.push(statement_error(decl));
                continue;
            }
            let call = Scope::unwrap(init);
            if let Some(builder) = scope.definition_builder(call) {
                out.push((declaration.name().text().to_owned(), call, builder));
            } else {
                check_helper_const(scope, init, diagnostics);
            }
        }
    }
    out
}

fn check_helper_const(scope: &Scope, init: P<Node>, diagnostics: &mut Vec<ProfileDiagnostic>) {
    let mut pending = vec![init];
    while let Some(node) = pending.pop() {
        let kind = node.kind();
        if matches!(
            kind,
            Kind::NewExpression | Kind::ArrowFunction | Kind::FunctionExpression
        ) || (kind == Kind::CallExpression && scope.builder_call(node).is_none())
        {
            diagnostics.push(
                CompileError::new(
                    "NORN-V2-LITERAL",
                    "v2 authoring modules allow only SDK builder calls and exact literals; arbitrary calls and constructors are forbidden",
                    node,
                )
                .into_diagnostic(),
            );
            continue;
        }
        node.for_each_child(&mut |child| {
            pending.push(child);
            false
        });
    }
}

fn statement_error(node: P<Node>) -> ProfileDiagnostic {
    CompileError::new(
        "NORN-V2-STATEMENT",
        "a v2 authoring module holds only imports, type declarations and initialized const bindings",
        node,
    )
    .into_diagnostic()
}

#[cfg(test)]
mod tests {
    use norn_testkit::hegel::generators::from_regex;
    use norn_testkit::hegel::{Database, Hegel, Settings};
    use serde_json::Value;

    #[test]
    fn fixtures_lower_to_golden_payloads_and_probes_under_any_tool_root() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v2");
        let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
        Hegel::new(|tc| {
            let root = format!("/{}", tc.draw(from_regex("[a-z]{1,8}").fullmatch(true)));
            for case in serde_json::from_str::<Vec<Value>>(&read("probes.json")).unwrap() {
                let files: Vec<&str> = case["files"].as_array().map_or_else(
                    || case["file"].as_str().into_iter().collect(),
                    |files| files.iter().filter_map(Value::as_str).collect(),
                );
                let name = files[0].rsplit('/').next().unwrap();
                let texts: Vec<(String, String)> = files
                    .iter()
                    .map(|file| {
                        (
                            format!(
                                "{root}/{}",
                                if files.len() == 1 {
                                    name
                                } else {
                                    file.rsplit("../").next().unwrap()
                                }
                            ),
                            read(file),
                        )
                    })
                    .collect();
                let bases: Vec<Value> = case["baseFiles"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|f| serde_json::from_str(&read(f)).unwrap())
                    .collect();
                let opts = super::Options {
                    tool_root: root.clone(),
                    base_objects: super::base_objects_from_envelopes(&bases),
                    ..super::Options::default()
                };
                let graph: Vec<(&str, &str)> = texts
                    .iter()
                    .map(|(path, text)| (path.as_str(), text.as_str()))
                    .collect();
                let out = if let [(path, text)] = graph.as_slice() {
                    super::compile_source(path, text, &opts)
                } else {
                    super::compile_module_graph(&graph, &opts)
                }
                .unwrap();
                let envelopes = if let super::Outcome::Ok(output) = &out {
                    let rules = output.compiled_rules();
                    assert_eq!(rules.len(), output.core_programs.len(), "{name}");
                    assert!(rules.iter().all(|r| r.payload.program == r.core), "{name}");
                    super::envelopes(output, &crate::compiler::types::EnvelopeOptions::default())
                        .unwrap()
                } else {
                    Vec::new()
                };
                let mut actual = serde_json::to_value(out).unwrap();
                if let Some(golden) = case["golden"].as_str() {
                    assert_eq!(
                        crate::canonical_json(&actual).unwrap(),
                        read(golden),
                        "{name}"
                    );
                }
                actual["base"] =
                    serde_json::to_value(super::base_objects_from_envelopes(&envelopes)).unwrap();
                actual["envelopes"] = Value::from(envelopes);
                for (pointer, expected) in case["probes"].as_object().into_iter().flatten() {
                    assert_eq!(
                        actual.pointer(pointer).unwrap_or(&Value::Null),
                        expected,
                        "{name} {pointer}"
                    );
                }
            }
        })
        .settings(Settings::new().test_cases(2).database(Database::Disabled))
        .run();
    }
}
