//! ZEN expression lowering, law lambda lowering, and subject-schema projection
//! split out of [`super::def_helpers`].

use std::collections::{BTreeMap, HashSet};

use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::CoreType;
use serde_json::Value;
use tsrs_ast::{Kind, Node, SourceFile, get_source_file_of_node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_helpers::{
    ANY_TYPE, CALLER_ID, COMMIT_TIME, COMMIT_TIME_MILLIS, DefinitionCompiler, DefinitionSource,
    INTERFACE, INTERFACES, Members, OBJECT_TYPES, SubjectSchema,
};
use super::expr::{Binding, Expr, Scope, TemporalKind, parsed_temporal, render, type_of};
use super::flow_syntax::{SyntaxCompiler, SyntaxConfig};
use super::law_core::{
    SubjectCoreMember, core_program_to_json, lower_law_expr, property_type_to_core,
    refine_subject_from_declared, refine_subject_from_schema_node, resolve_law_property_type,
    subject_from_value_schema, validate_law_core_program,
};
use super::types::{CompileError, diagnostic_for_node, is_string_literal_like};
use super::value_schema::{ExpansionBudget, ObjectSchema, ValueSchema};
use super::value_types::PropertyType;

struct SubjectAcc<'a> {
    seen: &'a mut HashSet<P<Node>>,
    properties: &'a mut BTreeMap<String, ValueSchema>,
    temporal: &'a mut BTreeMap<String, TemporalKind>,
    core_fields: &'a mut BTreeMap<String, SubjectCoreMember>,
}

impl<'a> DefinitionCompiler<'a> {
    pub(crate) fn syntax_compiler(&self, sf: P<SourceFile>) -> SyntaxCompiler<'a> {
        SyntaxCompiler::new(&SyntaxConfig {
            intrinsics_module: self.intrinsics_module,
            effect_dist_prefix: self.effect_dist_prefix,
            vfs: self.vfs,
            source: sf,
            started: self.started,
            limits: self.limits,
            source_root: self.tool_root,
            tool_root: self.tool_root,
            forbid_unsafe_zen: self.forbid_unsafe_zen,
        })
    }
}

impl DefinitionCompiler<'_> {
    pub(crate) fn zen_at(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        artifact_id: &str,
        pointer: &str,
        root: &str,
    ) -> Result<String, CompileError> {
        self.source_map.push(DefinitionSource {
            artifact_id: artifact_id.to_owned(),
            pointer: pointer.to_owned(),
            at: self.at(input),
        });
        self.zen(checker, expansion, input, root)
    }

    pub(crate) fn zen(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        root: &str,
    ) -> Result<String, CompileError> {
        let e = self.deref(checker, input)?;
        if e.kind() == Kind::CallExpression {
            let id = self.call_id(checker, e);
            let args = e.as_call_expression().arguments().nodes();
            if id.as_deref() == Some(CALLER_ID) {
                if !args.is_empty() {
                    return Err(CompileError::new(
                        "NORN-FLOW-EXPRESSION",
                        "Norn.callerId() takes no argument",
                        e,
                    ));
                }
                return Ok("actor.subjectId".to_owned());
            }
            if id.as_deref() == Some(COMMIT_TIME) {
                if !args.is_empty() {
                    return Err(CompileError::new(
                        "NORN-FLOW-EXPRESSION",
                        "Norn.commitTime() takes no argument",
                        e,
                    ));
                }
                return Ok("clock.nowIso".to_owned());
            }
            if id.as_deref() == Some(COMMIT_TIME_MILLIS) {
                if !args.is_empty() {
                    return Err(CompileError::new(
                        "NORN-FLOW-EXPRESSION",
                        "Norn.commitTimeMillis() takes no argument",
                        e,
                    ));
                }
                return Ok("clock.nowMillis".to_owned());
            }
            if id.as_deref() == Some("@norn/authoring#Norn.unsafeZen") {
                return self.zen_unsafe(checker, e, args);
            }
            if id.as_deref() == Some("@norn/authoring#Norn.expression") {
                return self.zen_expression(checker, expansion, e, args, root);
            }
        }
        Err(CompileError::new(
            "NORN-FLOW-EXPRESSION",
            "raw ZEN is not typed authoring; use Norn.expression(Schema, input => ...) or the explicit unsafeZen escape",
            input,
        ))
    }

    fn zen_unsafe(
        &mut self,
        checker: &mut Checker,
        e: P<Node>,
        args: &[P<Node>],
    ) -> Result<String, CompileError> {
        if self.forbid_unsafe_zen {
            return Err(CompileError::new(
                "NORN-AUTHORING-UNSAFE-ZEN",
                "unsafeZen is forbidden (--forbid-unsafe-zen); replace it with a typed TypeScript expression callback",
                e,
            ));
        }
        self.warnings.push(diagnostic_for_node(
            e,
            "NORN-AUTHORING-UNSAFE-ZEN",
            "unsafeZen bypasses typed authoring; replace it with a TypeScript expression callback",
        ));
        let Some(&a0) = args.first() else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "unsafeZen requires a string literal",
                e,
            ));
        };
        self.string(checker, a0)
    }

    fn zen_expression(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        e: P<Node>,
        args: &[P<Node>],
        root: &str,
    ) -> Result<String, CompileError> {
        let (Some(&schema_arg), Some(&body)) = (args.first(), args.get(1)) else {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                e,
            ));
        };
        let read = self.schemas.read(checker, schema_arg)?;
        let schema = self.schemas.expression_input(&read, expansion)?;
        let bk = body.kind();
        if bk != Kind::ArrowFunction && bk != Kind::FunctionExpression {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                e,
            ));
        }
        let Some(sf) = get_source_file_of_node(e) else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "missing source file",
                e,
            ));
        };
        let mut syntax = self.syntax_compiler(sf);
        let rows = syntax.decision_rows(body, checker, expansion, None)?;
        self.warnings.extend(syntax.warnings);
        let Some(row) = rows.first() else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                body,
            ));
        };
        if rows.len() != 1 {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                body,
            ));
        }
        if let Some(&options) = args.get(2) {
            return self.render_context_expression(checker, options, schema, &row.value, body);
        }
        let mut scope = Scope::new();
        scope.insert(
            "input".to_owned(),
            Binding::Zen {
                zen: root.to_owned(),
                schema,
            },
        );
        render(&row.value, &scope).map_err(|err| CompileError::new(err.code, err.message, body))
    }

    fn render_context_expression(
        &self,
        checker: &mut Checker,
        options: P<Node>,
        schema: ValueSchema,
        value: &Expr,
        body: P<Node>,
    ) -> Result<String, CompileError> {
        let opts = self.closed_record(checker, options, &["root"], &["root"])?;
        let root_val = self.string(checker, Self::member(&opts, "root", options)?)?;
        let ValueSchema::Object(obj) = &schema else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "a context expression needs a record schema and root: context",
                options,
            ));
        };
        if root_val != "context" {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "a context expression needs a record schema and root: context",
                options,
            ));
        }
        let mut context = Scope::new();
        let mut inline_fields = Vec::new();
        for (name, member) in &obj.properties {
            context.insert(
                name.clone(),
                Binding::Zen {
                    zen: name.clone(),
                    schema: member.clone(),
                },
            );
            inline_fields.push((name.clone(), Expr::input(name.clone(), Vec::new())));
        }
        let mut outer = Scope::new();
        outer.insert(
            "input".to_owned(),
            Binding::Inline {
                inline: Expr::Record(inline_fields),
                scope: context,
                schema,
            },
        );
        render(value, &outer).map_err(|err| CompileError::new(err.code, err.message, body))
    }

    pub(crate) fn context_lambda(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        context_schema: &ObjectSchema,
        require_boolean: bool,
    ) -> Result<String, CompileError> {
        let fn_node = self.deref(checker, input)?;
        if !matches!(
            fn_node.kind(),
            Kind::ArrowFunction | Kind::FunctionExpression
        ) {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                input,
            ));
        }
        if fn_node.parameters().len() > 1 {
            return Err(CompileError::new(
                "NORN-FLOW-UNSUPPORTED-SYNTAX",
                "an action expression callback takes at most one context parameter (ctx => ...)",
                fn_node,
            ));
        }
        let Some(sf) = get_source_file_of_node(fn_node) else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "missing source file",
                fn_node,
            ));
        };
        let mut syntax = self.syntax_compiler(sf);
        let rows = syntax.decision_rows(fn_node, checker, expansion, None)?;
        self.warnings.append(&mut syntax.warnings);
        let Some(row) = rows.first() else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                fn_node,
            ));
        };
        if rows.len() != 1 {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a scalar expression",
                fn_node,
            ));
        }
        let src_node = syntax.find_expression_source(&row.value).unwrap_or(fn_node);
        let mut context = Scope::new();
        let mut inline_fields = Vec::new();
        for (name, member) in &context_schema.properties {
            context.insert(
                name.clone(),
                Binding::Zen {
                    zen: name.clone(),
                    schema: member.clone(),
                },
            );
            inline_fields.push((name.clone(), Expr::input(name.clone(), Vec::new())));
        }
        let mut outer = Scope::new();
        outer.insert(
            "input".to_owned(),
            Binding::Inline {
                inline: Expr::Record(inline_fields),
                scope: context,
                schema: ValueSchema::object(context_schema.clone()),
            },
        );
        if require_boolean {
            let inferred = type_of(&row.value, &outer)
                .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
            if !matches!(inferred, ValueSchema::Boolean { .. }) {
                return Err(CompileError::new(
                    "NORN-FLOW-EXPRESSION",
                    "an action precondition lambda must be Boolean",
                    src_node,
                ));
            }
        }
        render(&row.value, &outer).map_err(|err| CompileError::new(err.code, err.message, src_node))
    }

    pub(crate) fn law_predicate_core_at(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        artifact_id: &str,
        pointer: &str,
        declared_subject: Option<&SubjectSchema>,
    ) -> Result<Value, CompileError> {
        self.source_map.push(DefinitionSource {
            artifact_id: artifact_id.to_owned(),
            pointer: pointer.to_owned(),
            at: self.at(input),
        });
        let e = self.deref(checker, input)?;
        if is_string_literal_like(e) {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "a law predicate must be a typed CoreProgram or Norn.expression callback, not a ZEN string",
                input,
            ));
        }
        if e.kind() == Kind::CallExpression {
            let id = self.call_id(checker, e);
            let args = e.as_call_expression().arguments().nodes();
            if id.as_deref() == Some("@norn/authoring#Norn.unsafeZen") {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "a law predicate must be a typed CoreProgram or Norn.expression callback, never unsafeZen",
                    e,
                ));
            }
            if id.as_deref() == Some("@norn/authoring#Norn.expression") {
                let program =
                    self.law_expression_core(checker, expansion, e, args, declared_subject)?;
                return core_program_to_json(&program, e);
            }
        }
        let value = self.core_wire_json(checker, expansion, input, 0)?;
        let program: CoreProgram = serde_json::from_value(value).map_err(|error| {
            CompileError::new(
                "NORN-FLOW-LITERAL",
                format!("a law predicate is a typed CoreProgram: {error}"),
                input,
            )
        })?;
        validate_law_core_program(&program, input)?;
        core_program_to_json(&program, input)
    }

    fn match_declared_subject(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        candidate: P<Node>,
        subject_name: &str,
    ) -> Result<Option<SubjectSchema>, CompileError> {
        let Ok((call, members)) =
            self.referenced(checker, candidate, ANY_TYPE, "a type definition")
        else {
            return Ok(None);
        };
        let Ok(name_node) = Self::member(&members, "name", call) else {
            return Ok(None);
        };
        if self.string(checker, name_node).ok().as_deref() != Some(subject_name) {
            return Ok(None);
        }
        let mut seen = HashSet::new();
        self.subject_schema(checker, expansion, call, &members, true, &mut seen)
            .map(Some)
    }

    pub(super) fn resolve_declared_subject_by_name(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        anchor: P<Node>,
        subject_name: &str,
    ) -> Result<Option<SubjectSchema>, CompileError> {
        let Some(sf) = get_source_file_of_node(anchor) else {
            return Ok(None);
        };
        for &stmt in sf.as_node().statements() {
            if stmt.kind() == Kind::VariableStatement {
                let decls = stmt
                    .as_variable_statement()
                    .declaration_list
                    .as_variable_declaration_list()
                    .declarations
                    .nodes();
                for &decl in decls {
                    let Some(init) = decl.as_variable_declaration().initializer() else {
                        continue;
                    };
                    if let Some(found) =
                        self.match_declared_subject(checker, expansion, init, subject_name)?
                    {
                        return Ok(Some(found));
                    }
                }
            } else if stmt.kind() == Kind::ImportDeclaration
                && let Some(named) = stmt
                    .as_import_declaration()
                    .import_clause
                    .and_then(|clause| clause.as_import_clause().named_bindings())
                    .filter(|bindings| bindings.kind() == Kind::NamedImports)
            {
                for &spec in named.as_named_imports().elements.nodes() {
                    let local = spec.as_import_specifier().name();
                    if let Some(found) =
                        self.match_declared_subject(checker, expansion, local, subject_name)?
                    {
                        return Ok(Some(found));
                    }
                }
            }
        }
        Ok(None)
    }

    fn law_expression_core(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        e: P<Node>,
        args: &[P<Node>],
        declared_subject: Option<&SubjectSchema>,
    ) -> Result<CoreProgram, CompileError> {
        let (Some(&schema_arg), Some(&body)) = (args.first(), args.get(1)) else {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                e,
            ));
        };
        if args.len() > 2 {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "a law Norn.expression predicate binds self and takes no root options",
                e,
            ));
        }
        let read = self.schemas.read(checker, schema_arg)?;
        let schema = self.schemas.expression_input(&read, expansion)?;
        let bk = body.kind();
        if bk != Kind::ArrowFunction && bk != Kind::FunctionExpression {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "use an inline expression callback",
                e,
            ));
        }
        let Some(sf) = get_source_file_of_node(e) else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "missing source file",
                e,
            ));
        };
        let mut syntax = self.syntax_compiler(sf);
        let rows = syntax.decision_rows(body, checker, expansion, None)?;
        self.warnings.extend(syntax.warnings);
        let [row] = rows.as_slice() else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a law predicate",
                body,
            ));
        };
        let src_node = syntax.find_expression_source(&row.value).unwrap_or(body);
        let mut subject = subject_from_value_schema(schema.clone())
            .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
        refine_subject_from_schema_node(&mut subject, &read);
        if let Some(declared) = declared_subject {
            refine_subject_from_declared(&mut subject, declared);
        }
        let mut scope = Scope::new();
        scope.insert(
            "input".to_owned(),
            Binding::Zen {
                zen: "self".to_owned(),
                schema,
            },
        );
        let value = parsed_temporal(row.value.clone(), &subject.temporal)
            .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
        let inferred = type_of(&value, &scope)
            .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
        if !matches!(inferred, ValueSchema::Boolean { .. }) {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "a law predicate must be Boolean",
                src_node,
            ));
        }
        lower_law_expr(&value, &subject)
            .map_err(|err| CompileError::new(err.code, err.message, src_node))
    }

    pub(crate) fn lambda_core(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        self_schema: &SubjectSchema,
    ) -> Result<CoreProgram, CompileError> {
        Ok(self
            .lambda_core_expr(checker, expansion, input, self_schema)?
            .1)
    }

    pub(crate) fn lambda_core_expr(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        self_schema: &SubjectSchema,
    ) -> Result<(Expr, CoreProgram), CompileError> {
        let fn_node = self.deref(checker, input)?;
        let fk = fn_node.kind();
        if fk != Kind::ArrowFunction && fk != Kind::FunctionExpression {
            return Err(CompileError::new(
                "NORN-FLOW-CAPTURE",
                "a law predicate is an inline lambda (self => ...)",
                input,
            ));
        }
        let param_count = fn_node.parameters().len();
        let max_params = if self_schema.settings.is_some() { 2 } else { 1 };
        if param_count == 0 || param_count > max_params {
            return Err(CompileError::new(
                "NORN-FLOW-UNSUPPORTED-SYNTAX",
                if self_schema.settings.is_some() {
                    "a setting-bound law predicate takes (self) or (self, settings)"
                } else {
                    "a law predicate takes one parameter, the subject"
                },
                fn_node,
            ));
        }
        let Some(sf) = get_source_file_of_node(fn_node) else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "missing source file",
                fn_node,
            ));
        };
        let mut syntax = self.syntax_compiler(sf);
        let rows = syntax.decision_rows(fn_node, checker, expansion, None)?;
        self.warnings.append(&mut syntax.warnings);
        let [row] = rows.as_slice() else {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "use a conditional expression for a law predicate",
                fn_node,
            ));
        };
        let src_node = syntax.find_expression_source(&row.value).unwrap_or(fn_node);
        let mut scope = Scope::new();
        scope.insert(
            "input".to_owned(),
            Binding::Zen {
                zen: "self".to_owned(),
                schema: self_schema.schema.clone(),
            },
        );
        if let Some(settings) = &self_schema.settings {
            scope.insert(
                "settings".to_owned(),
                Binding::Zen {
                    zen: "settings".to_owned(),
                    schema: ValueSchema::object(settings.clone()),
                },
            );
        }
        let value = parsed_temporal(row.value.clone(), &self_schema.temporal)
            .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
        let inferred = type_of(&value, &scope)
            .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
        if !matches!(inferred, ValueSchema::Boolean { .. }) {
            return Err(CompileError::new(
                "NORN-FLOW-EXPRESSION",
                "a law predicate must be Boolean",
                src_node,
            ));
        }
        let program = lower_law_expr(&value, self_schema)
            .map_err(|err| CompileError::new(err.code, err.message, src_node))?;
        Ok((value, program))
    }

    pub(crate) fn subject_schema(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        members: &Members,
        include_links: bool,
        seen: &mut HashSet<P<Node>>,
    ) -> Result<SubjectSchema, CompileError> {
        if !seen.insert(call) {
            return Err(CompileError::new(
                "NORN-FLOW-VALUE",
                "cyclic type inheritance",
                call,
            ));
        }
        let mut properties: BTreeMap<String, ValueSchema> = BTreeMap::new();
        let mut temporal: BTreeMap<String, TemporalKind> = BTreeMap::new();
        let mut core_fields: BTreeMap<String, SubjectCoreMember> = BTreeMap::new();
        let is_iface = self.call_id(checker, call).as_deref() == Some(INTERFACE);
        {
            let mut acc = SubjectAcc {
                seen,
                properties: &mut properties,
                temporal: &mut temporal,
                core_fields: &mut core_fields,
            };
            if is_iface {
                self.inherit_subject(
                    checker,
                    expansion,
                    members.get("extends"),
                    INTERFACES,
                    true,
                    &mut acc,
                )?;
            } else {
                self.inherit_subject(
                    checker,
                    expansion,
                    members.get("implements"),
                    INTERFACES,
                    true,
                    &mut acc,
                )?;
                self.inherit_subject(
                    checker,
                    expansion,
                    members.get("extends"),
                    OBJECT_TYPES,
                    false,
                    &mut acc,
                )?;
            }
        }
        self.subject_properties(
            checker,
            expansion,
            call,
            members,
            &mut properties,
            &mut temporal,
            &mut core_fields,
        )?;
        if include_links && let Some(links_node) = members.get("links") {
            self.subject_links(
                checker,
                expansion,
                links_node,
                &mut properties,
                &mut temporal,
                &mut core_fields,
            )?;
        }
        seen.remove(&call);
        Ok(SubjectSchema {
            schema: ValueSchema::object(ObjectSchema::record(properties, &[])),
            temporal,
            settings: None,
            core_fields,
            core_settings: BTreeMap::new(),
        })
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "accumulates value, temporal and Core schemas"
    )]
    fn subject_properties(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        members: &Members,
        properties: &mut BTreeMap<String, ValueSchema>,
        temporal: &mut BTreeMap<String, TemporalKind>,
        core_fields: &mut BTreeMap<String, SubjectCoreMember>,
    ) -> Result<(), CompileError> {
        for prop in self.project_members(checker, expansion, members, call)? {
            let declared = prop.projection.prop_type;
            let core_ty = property_type_to_core(&declared, prop.projection.nullable);
            core_fields.insert(prop.id.clone(), SubjectCoreMember::Property(core_ty));
            let resolved = resolve_law_property_type(&declared);
            match &resolved {
                PropertyType::Date => {
                    temporal.insert(prop.id.clone(), TemporalKind::Date);
                }
                PropertyType::Timestamp { .. } => {
                    temporal.insert(prop.id.clone(), TemporalKind::Timestamp);
                }
                PropertyType::Text { .. }
                | PropertyType::Integer { .. }
                | PropertyType::Decimal(_)
                | PropertyType::DecimalBinding { .. }
                | PropertyType::Boolean
                | PropertyType::Duration
                | PropertyType::JsonExt
                | PropertyType::Enum { .. }
                | PropertyType::Ref { .. } => {
                    temporal.remove(&prop.id);
                }
            }
            let base = match resolved {
                PropertyType::Integer { .. } => ValueSchema::integer(),
                PropertyType::Decimal(_) | PropertyType::DecimalBinding { .. } => {
                    ValueSchema::number()
                }
                PropertyType::Boolean => ValueSchema::boolean(),
                PropertyType::JsonExt => ValueSchema::json_value(),
                PropertyType::Enum { values } => {
                    ValueSchema::text_enum(values.into_iter().map(|v| v.value).collect())
                }
                PropertyType::Text { .. }
                | PropertyType::Timestamp { .. }
                | PropertyType::Date
                | PropertyType::Duration
                | PropertyType::Ref { .. } => ValueSchema::text(),
            };
            properties.insert(
                prop.id,
                if prop.projection.nullable {
                    ValueSchema::nullable(base)
                } else {
                    base
                },
            );
        }
        Ok(())
    }

    fn subject_links(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        links_node: P<Node>,
        properties: &mut BTreeMap<String, ValueSchema>,
        temporal: &mut BTreeMap<String, TemporalKind>,
        core_fields: &mut BTreeMap<String, SubjectCoreMember>,
    ) -> Result<(), CompileError> {
        for link_node in self.list(checker, links_node)? {
            let m = self.record(checker, link_node)?;
            let target = self.deref(checker, Self::member(&m, "target", link_node)?)?;
            if is_string_literal_like(target) {
                continue;
            }
            let (t_call, t_members) =
                self.referenced(checker, target, ANY_TYPE, "a type definition")?;
            let mut inner_seen = HashSet::new();
            let linked = self.subject_schema(
                checker,
                expansion,
                t_call,
                &t_members,
                false,
                &mut inner_seen,
            )?;
            let link_id = self.string(checker, Self::member(&m, "id", link_node)?)?;
            let card = self.closed_record(
                checker,
                Self::member(&m, "cardinality", link_node)?,
                &["to", "from", "required"],
                &["to", "from"],
            )?;
            let to = self.string(checker, Self::member(&card, "to", link_node)?)?;
            let required = match card.get("required") {
                Some(r) => self.boolean(checker, r)?,
                None => false,
            };
            let target_fields: BTreeMap<String, CoreType> = linked
                .core_fields
                .into_iter()
                .filter_map(|(k, v)| match v {
                    SubjectCoreMember::Property(ty) => Some((k, ty)),
                    SubjectCoreMember::LinkOne { .. } | SubjectCoreMember::LinkMany { .. } => None,
                })
                .collect();
            let link_schema = if to == "many" {
                core_fields.insert(
                    link_id.clone(),
                    SubjectCoreMember::LinkMany {
                        fields: target_fields,
                    },
                );
                ValueSchema::array(linked.schema)
            } else if required {
                core_fields.insert(
                    link_id.clone(),
                    SubjectCoreMember::LinkOne {
                        fields: target_fields,
                    },
                );
                linked.schema
            } else {
                core_fields.insert(
                    link_id.clone(),
                    SubjectCoreMember::LinkOne {
                        fields: target_fields,
                    },
                );
                ValueSchema::nullable(linked.schema)
            };
            properties.insert(link_id.clone(), link_schema);
            for (k, v) in linked.temporal {
                temporal.insert(format!("{link_id}.{k}"), v);
            }
        }
        Ok(())
    }

    fn inherit_subject(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        node: Option<P<Node>>,
        kinds: &[&str],
        many: bool,
        acc: &mut SubjectAcc<'_>,
    ) -> Result<(), CompileError> {
        let Some(node) = node else {
            return Ok(());
        };
        let parents = if many {
            self.list(checker, node)?
        } else {
            vec![node]
        };
        for parent in parents {
            let e = self.deref(checker, parent)?;
            if is_string_literal_like(e) || self.is_trait_handle(checker, parent)? {
                continue;
            }
            let (p_call, p_members) =
                self.referenced(checker, parent, kinds, "a type definition")?;
            let inherited =
                self.subject_schema(checker, expansion, p_call, &p_members, false, acc.seen)?;
            if let ValueSchema::Object(obj) = inherited.schema {
                for (k, v) in obj.properties {
                    acc.properties.insert(k, v);
                }
            }
            for (k, v) in inherited.temporal {
                acc.temporal.insert(k, v);
            }
            for (k, v) in inherited.core_fields {
                acc.core_fields.insert(k, v);
            }
        }
        Ok(())
    }
}
