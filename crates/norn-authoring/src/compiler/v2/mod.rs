mod anf;
mod base;
mod client;
mod core_ty;
mod defs;
mod dx;
mod dx_abac;
mod dx_action;
mod dx_catalog;
mod dx_count;
mod dx_effects;
mod dx_intent;
mod dx_lexicon;
mod dx_object;
mod dx_policy;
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
    AbacDecl, AbacRuleDecl, AccessDecl, ActionDecl, CollaborativeDecl, CommandDecl, CompiledV2Rule,
    DistinctFromDecl, DomainDecl, GuardDecl, LedgerDecl, LexiconDecl, LexiconLayer, LifecycleDecl,
    LinkDecl, LinkWriteDecl, MakerCheckerDecl, NamingSeriesDecl, NoOverlapDecl, ObjectDecl,
    OwnedRowsDecl, OwnedRowsWriteDecl, PropertyContract, PropertyDecl, ReceiptDecl, RefusalDecl,
    SettingDecl, TimerDecl, TransferDecl, WriteDecl,
};
use self::syntax::{Builder, Exports, Scope};

pub const SDK_MODULE: &str = "@norn/authoring/v2";

#[derive(Clone, Debug)]
pub struct Options {
    pub tool_root: String,
    pub limits: CompilerLimits,
    pub base_objects: BTreeMap<ObjectTypeName, BaseObjectSchema>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tool_root: "/".to_owned(),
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
    Intent,
    Lexicon,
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
    Intent(Box<norn_ir::v2::intent::Intent>),
    Lexicon(Box<LexiconDecl>),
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
                | Payload::Intent(_)
                | Payload::Lexicon(_) => {}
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
    let group = files.iter().map(|file| (*file).to_owned()).collect();
    compile_groups(program, &[group], options)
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
    let mut session = Session::default();
    session.registry.base_objects = options
        .base_objects
        .iter()
        .map(|(name, schema)| (name.0.clone(), schema.to_object_decl()))
        .collect();
    let collect_schemas = components.len() > 1 || components.iter().any(|c| c.sources.len() > 1);
    let mut pending = Vec::new();
    let mut project_objects = BTreeMap::new();
    for component in components {
        let mut bodies = Vec::new();
        for &source in &component.sources {
            let scope = match Scope::new(source, &options.tool_root, component.exports.as_ref()) {
                Ok(scope) => scope,
                Err(err) => {
                    diagnostics.push(err.into_diagnostic());
                    continue;
                }
            };
            let declarations = definitions(&scope, source, &mut diagnostics);
            if !collect_schemas {
                session.lower(
                    &scope,
                    declarations,
                    component.exports.is_some(),
                    &mut diagnostics,
                );
                continue;
            }
            let (schema, body) = declarations.into_iter().partition(|(_, _, builder)| {
                matches!(
                    builder,
                    Builder::Domain | Builder::Object | Builder::Setting | Builder::Refusal
                )
            });
            session.lower(&scope, schema, true, &mut diagnostics);
            bodies.push((scope, body));
        }
        if collect_schemas {
            project_objects.extend(std::mem::take(&mut session.registry.objects));
            pending.push((std::mem::take(&mut session.registry.locals), bodies));
        }
    }
    if !pending.is_empty() {
        session.registry.objects = project_objects;
        for (locals, bodies) in pending {
            session.registry.locals = locals;
            for (scope, body) in bodies {
                session.lower(&scope, body, true, &mut diagnostics);
            }
            session.close_access(&mut diagnostics);
        }
    } else if diagnostics.is_empty() {
        session.close_access(&mut diagnostics);
    }
    if diagnostics.is_empty() {
        session.close(&mut diagnostics);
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
    ids: BTreeSet<String>,
    registry: dx::Registry,
    access: Vec<(String, P<Node>)>,
    policies: BTreeSet<String>,
    grants: Vec<(String, P<Node>)>,
    laws: Vec<(String, String, P<Node>)>,
    lifecycles: Vec<(String, P<Node>)>,
}

impl Session {
    fn lower(
        &mut self,
        scope: &Scope,
        declarations: Vec<Declaration>,
        graph: bool,
        diagnostics: &mut Vec<ProfileDiagnostic>,
    ) {
        for (binding, call, builder) in declarations {
            let lowered = if is_domain_form(builder, call) {
                dx::lower(
                    scope,
                    &mut self.registry,
                    builder,
                    &binding,
                    call,
                    &mut self.output.origins,
                )
            } else {
                defs::lower(
                    scope,
                    &self.registry,
                    builder,
                    &binding,
                    call,
                    &mut self.output.origins,
                )
                .map(|(kind, id, payload)| dx::Declared {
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
                        | Payload::Intent(_)
                        | Payload::Lexicon(_) => Vec::new(),
                    },
                    payload,
                })
            };
            let declared = match lowered {
                Ok(declared) => declared,
                Err(err) => {
                    diagnostics.push(err.into_diagnostic());
                    continue;
                }
            };
            let clash = declared
                .cores
                .iter()
                .map(|(rule_id, _)| rule_id)
                .find(|rule_id| self.output.core_programs.contains_key(*rule_id));
            if let Some(id) =
                clash.or_else(|| (!self.ids.insert(declared.id.clone())).then_some(&declared.id))
            {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-NAME",
                        format!("duplicate definition id {id:?}"),
                        call,
                    )
                    .into_diagnostic(),
                );
                continue;
            }
            self.registry.locals.references.insert(&binding, &declared);
            if let Payload::ActionDecl(action) = &declared.payload {
                self.access.push((action.access.clone(), call));
            } else if let Payload::Access(policy) = &declared.payload {
                self.policies.insert(policy.policy_id.clone());
                self.grants.extend(
                    policy
                        .grants
                        .values()
                        .flatten()
                        .map(|id| (id.clone(), call)),
                );
            } else if let Payload::Object(object) = &declared.payload
                && object.lifecycle.is_some()
            {
                self.lifecycles.push((object.name.0.clone(), call));
            } else if let Payload::Rule(rule) = &declared.payload
                && declared.kind == DefinitionKind::Law
                && let Some(row) = rule.slice.first()
            {
                self.laws
                    .push((rule.rule_id.clone(), row.object_type.0.clone(), call));
            }
            if graph {
                self.output
                    .modules
                    .insert(declared.id.clone(), scope.file().to_owned());
            }
            self.output.core_programs.extend(declared.cores);
            self.output.definitions.push(Definition {
                binding,
                kind: declared.kind,
                payload: declared.payload,
            });
        }
    }

    fn close_access(&mut self, diagnostics: &mut Vec<ProfileDiagnostic>) {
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
    }

    fn close(&self, diagnostics: &mut Vec<ProfileDiagnostic>) {
        let mut declared: BTreeMap<&str, DefinitionKind> = BTreeMap::new();
        for definition in &self.output.definitions {
            if let Payload::Object(object) = &definition.payload {
                declared.insert(object.name.0.as_str(), definition.kind);
            } else if let Payload::Domain(domain) = &definition.payload {
                declared.insert(domain.namespace.as_str(), definition.kind);
            }
        }
        let is = |id: &str, kind: DefinitionKind| declared.get(id) == Some(&kind);
        for (rule_id, object_type, call) in &self.laws {
            let owned = object_type
                .rsplit_once('.')
                .is_some_and(|(namespace, _)| is(namespace, DefinitionKind::Domain));
            if owned && !is(object_type, DefinitionKind::Object) {
                diagnostics.push(
                    CompileError::new(
                        "NORN-V2-LAW",
                        format!("law {rule_id} constrains {object_type}, which no Norn.object of this module declares; the law would bind no rows"),
                        *call,
                    )
                    .into_diagnostic(),
                );
            }
        }
        if !self.lifecycles.is_empty() {
            let mut object_map: BTreeMap<&str, &ObjectDecl> = BTreeMap::new();
            let mut action_list: Vec<&ActionDecl> = Vec::new();
            for definition in &self.output.definitions {
                if let Payload::Object(object) = &definition.payload {
                    object_map.insert(object.name.0.as_str(), object);
                } else if let Payload::ActionDecl(action) = &definition.payload {
                    action_list.push(action);
                }
            }
            for (object_name, call) in &self.lifecycles {
                let Some(object) = object_map.get(object_name.as_str()).copied() else {
                    continue;
                };
                if let Err(message) = lifecycle::validate_object(object, &action_list) {
                    diagnostics.push(
                        CompileError::new("NORN-V2-LIFECYCLE", message, *call).into_diagnostic(),
                    );
                }
            }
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
        | Builder::Intent(_)
        | Builder::View => true,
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
