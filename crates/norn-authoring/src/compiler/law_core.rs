//! Typed `CoreProgram` lowering and wire validation for `LawIR` predicates
//! (`LawIR.condition`, `LawModality::Until.predicate`, `LawException.condition`, and
//! `LawResponse::Predicate`).
//!
//! No ZEN text shims or runtime expression parsing: every law predicate lowers
//! directly to a parameter-free, boolean-returning [`CoreProgram`] over `self`
//! and declared `settings` aliases.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{LinkId, PropertyId};
use serde_json::{Map, Value};
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_helpers::{DefinitionCompiler, SubjectSchema};
use super::expr::{BinaryOp, BinderId, CompareOp, Expr, ExprError};
use super::law_core_ty::{
    arith_result_type, default_collection_max_items, expect_bool, parse_decimal_literal,
    untyped_none,
};
use super::types::CompileError;
use super::value_schema::ExpansionBudget;

pub(crate) use super::law_core_ty::{
    property_type_to_core, refine_subject_from_declared, refine_subject_from_schema_node,
    resolve_law_property_type, setting_value_type_to_core, subject_from_value_schema,
};

const MAX_LOWER_DEPTH: usize = 64;

/// Core type metadata for one member on a law subject (`self`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SubjectCoreMember {
    /// A direct property on `self`.
    Property(CoreType),
    /// A declared `to: "one"` link on `self`, with the target's direct properties.
    LinkOne {
        /// Target object's direct properties.
        fields: BTreeMap<String, CoreType>,
    },
    /// A declared `to: "many"` link or inverse collection on `self`.
    LinkMany {
        /// Target object's direct properties.
        fields: BTreeMap<String, CoreType>,
    },
}

/// Core type metadata for one declared `LawIR.settings` binding (`settings.<alias>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LawSettingCore {
    /// Local alias bound under `settings.<alias>` (emitted as `ReadSetting.key`).
    pub(crate) alias: String,
    /// Core value type of the resolved setting.
    pub(crate) ty: CoreType,
}

/// Validates a wire [`CoreProgram`] supplied directly in a law definition.
pub(crate) fn validate_law_core_program(
    program: &CoreProgram,
    node: P<Node>,
) -> Result<(), CompileError> {
    if !program.params.is_empty() {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a law CoreProgram has no parameters",
            node,
        ));
    }
    let result_type = program
        .body
        .lets
        .iter()
        .find(|binding| binding.id == program.body.result)
        .map(|binding| &binding.ty);
    if result_type != Some(&CoreType::Bool) {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a law CoreProgram returns boolean",
            node,
        ));
    }
    if !core_program_allowed_in_law(program) {
        return Err(CompileError::new(
            "NORN-FLOW-LITERAL",
            "a law CoreProgram reads only self paths and declared settings, with no params or policy transforms",
            node,
        ));
    }
    Ok(())
}

pub(super) fn core_program_allowed_in_law(program: &CoreProgram) -> bool {
    block_allowed_in_law(&program.body)
        && program.tables.iter().all(|table| {
            table.arms.iter().all(|arm| {
                arm.guard.as_ref().is_none_or(block_allowed_in_law)
                    && block_allowed_in_law(&arm.body)
            })
        })
}

fn block_allowed_in_law(block: &Block) -> bool {
    block.lets.iter().all(|binding| match &binding.op {
        Op::Read { path } | Op::Exists { path } => path.alias == "self",
        Op::Param { .. } | Op::Declassify { .. } | Op::Endorse { .. } => false,
        Op::If {
            then, otherwise, ..
        } => block_allowed_in_law(then) && block_allowed_in_law(otherwise),
        Op::Fold { step, .. } => block_allowed_in_law(step),
        Op::Const { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
        | Op::DateAddMonths { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::IntervalsOverlap { .. }
        | Op::Match { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Tally { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => true,
    })
}

/// Serializes a typed [`CoreProgram`] to its canonical JSON wire value.
pub(crate) fn core_program_to_json(
    program: &CoreProgram,
    node: P<Node>,
) -> Result<Value, CompileError> {
    serde_json::to_value(program).map_err(|error| {
        CompileError::new(
            "NORN-FLOW-LITERAL",
            format!("failed to serialize law CoreProgram: {error}"),
            node,
        )
    })
}

impl DefinitionCompiler<'_> {
    pub(super) fn compile_law_body(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        input: P<Node>,
        artifact_id: &str,
    ) -> Result<Value, CompileError> {
        let members = self.record(checker, input)?;
        let declared_subject = match members.get("subject") {
            Some(subj_node) => match self.string(checker, subj_node) {
                Ok(subj_name) => {
                    self.resolve_declared_subject_by_name(checker, expansion, input, &subj_name)?
                }
                Err(_) => None,
            },
            None => None,
        };
        let mut out = Map::new();
        for (key, value) in members.iter() {
            if key == "__proto__" {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "__proto__ is not a portable JSON member name",
                    value.parent().unwrap_or(value),
                ));
            }
            if key == "condition" {
                let cond = self.law_predicate_core_at(
                    checker,
                    expansion,
                    value,
                    artifact_id,
                    "/payload/condition",
                    declared_subject.as_ref(),
                )?;
                out.insert(key.to_owned(), cond);
            } else if key == "modality" {
                let modality = self.compile_law_modality(
                    checker,
                    expansion,
                    value,
                    artifact_id,
                    declared_subject.as_ref(),
                )?;
                out.insert(key.to_owned(), modality);
            } else if key == "response"
                && self.deref(checker, value)?.kind() == Kind::ObjectLiteralExpression
            {
                let resp = self.compile_law_response(
                    checker,
                    expansion,
                    value,
                    artifact_id,
                    declared_subject.as_ref(),
                )?;
                out.insert(key.to_owned(), resp);
            } else if key == "exceptions" {
                let exs = self.compile_law_v1_exceptions(
                    checker,
                    expansion,
                    value,
                    artifact_id,
                    declared_subject.as_ref(),
                )?;
                out.insert(key.to_owned(), exs);
            } else {
                out.insert(key.to_owned(), self.json(checker, expansion, value, 0)?);
            }
        }
        Ok(Value::Object(out))
    }

    fn compile_law_modality(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        value: P<Node>,
        artifact_id: &str,
        declared_subject: Option<&SubjectSchema>,
    ) -> Result<Value, CompileError> {
        let modality = self.record(checker, value)?;
        let kind_node = Self::member(&modality, "kind", value)?;
        let kind = self.string(checker, kind_node)?;
        let mut out = Map::new();
        out.insert("kind".to_owned(), Value::String(kind.clone()));
        match kind.as_str() {
            "until" => {
                for (field, member) in modality.iter() {
                    if field == "__proto__" {
                        return Err(CompileError::new(
                            "NORN-FLOW-LITERAL",
                            "__proto__ is not a portable JSON member name",
                            member.parent().unwrap_or(member),
                        ));
                    }
                    if field != "kind" && field != "predicate" {
                        return Err(CompileError::new(
                            "NORN-FLOW-LITERAL",
                            format!("unknown modality member {field:?}"),
                            member.parent().unwrap_or(member),
                        ));
                    }
                }
                let pred_node = modality.get("predicate").ok_or_else(|| {
                    CompileError::new(
                        "NORN-FLOW-LITERAL",
                        "until modality requires a typed CoreProgram predicate",
                        value,
                    )
                })?;
                let predicate = self.law_predicate_core_at(
                    checker,
                    expansion,
                    pred_node,
                    artifact_id,
                    "/payload/modality/predicate",
                    declared_subject,
                )?;
                out.insert("predicate".to_owned(), predicate);
            }
            "always" | "never" | "eventually" => {
                for (field, member) in modality.iter() {
                    if field != "kind" {
                        return Err(CompileError::new(
                            "NORN-FLOW-LITERAL",
                            format!("modality kind {kind:?} does not accept member {field:?}"),
                            member.parent().unwrap_or(member),
                        ));
                    }
                }
            }
            _ => {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    format!("unsupported law modality kind {kind:?}"),
                    kind_node,
                ));
            }
        }
        Ok(Value::Object(out))
    }

    fn compile_law_response(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        value: P<Node>,
        artifact_id: &str,
        declared_subject: Option<&SubjectSchema>,
    ) -> Result<Value, CompileError> {
        let mut resp = Map::new();
        for (field, member) in self.record(checker, value)?.iter() {
            if field == "__proto__" {
                return Err(CompileError::new(
                    "NORN-FLOW-LITERAL",
                    "__proto__ is not a portable JSON member name",
                    member.parent().unwrap_or(member),
                ));
            }
            let v = if field == "expression" {
                self.law_predicate_core_at(
                    checker,
                    expansion,
                    member,
                    artifact_id,
                    "/payload/response/expression",
                    declared_subject,
                )?
            } else {
                self.json(checker, expansion, member, 0)?
            };
            resp.insert(field.to_owned(), v);
        }
        Ok(Value::Object(resp))
    }

    fn compile_law_v1_exceptions(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        value: P<Node>,
        artifact_id: &str,
        declared_subject: Option<&SubjectSchema>,
    ) -> Result<Value, CompileError> {
        let mut exs = Vec::new();
        for (idx, ex_node) in self.list(checker, value)?.into_iter().enumerate() {
            let mut ex = Map::new();
            for (field, member) in self.record(checker, ex_node)?.iter() {
                if field == "__proto__" {
                    return Err(CompileError::new(
                        "NORN-FLOW-LITERAL",
                        "__proto__ is not a portable JSON member name",
                        member.parent().unwrap_or(member),
                    ));
                }
                let v = if field == "condition" {
                    let ptr = format!("/payload/exceptions/{idx}/condition");
                    self.law_predicate_core_at(
                        checker,
                        expansion,
                        member,
                        artifact_id,
                        &ptr,
                        declared_subject,
                    )?
                } else {
                    self.json(checker, expansion, member, 0)?
                };
                ex.insert(field.to_owned(), v);
            }
            exs.push(Value::Object(ex));
        }
        Ok(Value::Array(exs))
    }
}

/// Lowers a type-checked boolean law [`Expr`] into a parameter-free [`CoreProgram`].
pub(crate) fn lower_law_expr(
    expr: &Expr,
    subject: &SubjectSchema,
) -> Result<CoreProgram, ExprError> {
    let mut referenced_collections: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut binder_collections: BTreeMap<BinderId, String> = BTreeMap::new();
    collect_collection_reads(
        expr,
        subject,
        &mut binder_collections,
        &mut referenced_collections,
    );

    let mut lowerer = LawLowerer {
        subject,
        lets: Vec::new(),
        next: 0,
        binders: Vec::new(),
        collection_reads: BTreeMap::new(),
    };

    for (coll_name, accessed_fields) in referenced_collections {
        let Some(SubjectCoreMember::LinkMany { fields }) = subject.core_fields.get(&coll_name)
        else {
            continue;
        };
        let mut projected = BTreeMap::new();
        for field_name in accessed_fields {
            let ty = fields.get(&field_name).ok_or_else(|| {
                ExprError::new(
                    "NORN-FLOW-SLICE",
                    format!("linked collection {coll_name:?} has no property {field_name:?}"),
                )
            })?;
            projected.insert(field_name, ty.clone());
        }
        let list_ty = CoreType::List {
            elem: Box::new(CoreType::Record { members: projected }),
            max_len: default_collection_max_items(),
        };
        let path = ReadPath {
            alias: "self".to_owned(),
            hops: Vec::new(),
            property: PropertyId(coll_name.clone()),
        };
        let (id, ty) = lowerer.bind(list_ty, Op::Read { path })?;
        lowerer.collection_reads.insert(coll_name, (id, ty));
    }

    let (result, ty) = lowerer.lower(expr, 0)?;
    if ty != CoreType::Bool {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            "a law predicate must lower to a boolean CoreProgram",
        ));
    }
    Ok(CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: lowerer.lets,
            result,
        },
    })
}

fn collect_collection_reads(
    expr: &Expr,
    subject: &SubjectSchema,
    binder_collections: &mut BTreeMap<BinderId, String>,
    out: &mut BTreeMap<String, BTreeSet<String>>,
) {
    match expr {
        Expr::Input { name, path } => {
            if name == "input"
                && let [coll] = path.as_slice()
                && matches!(
                    subject.core_fields.get(coll),
                    Some(SubjectCoreMember::LinkMany { .. })
                )
            {
                out.entry(coll.clone()).or_default();
            }
        }
        Expr::Bound { binder, path } => {
            if let Some(coll) = binder_collections.get(binder)
                && let Some(first) = path.first()
            {
                out.entry(coll.clone()).or_default().insert(first.clone());
            }
        }
        Expr::Closure {
            list, binder, body, ..
        } => {
            collect_collection_reads(list, subject, binder_collections, out);
            let mapped = if let Expr::Input { name, path } = list.as_ref()
                && name == "input"
                && let [coll] = path.as_slice()
                && matches!(
                    subject.core_fields.get(coll),
                    Some(SubjectCoreMember::LinkMany { .. })
                ) {
                Some(coll.clone())
            } else {
                None
            };
            if let Some(coll) = mapped {
                out.entry(coll.clone()).or_default();
                binder_collections.insert(*binder, coll);
                collect_collection_reads(body, subject, binder_collections, out);
                binder_collections.remove(binder);
            } else {
                collect_collection_reads(body, subject, binder_collections, out);
            }
        }
        Expr::Binary { left, right, .. }
        | Expr::Compare { left, right, .. }
        | Expr::Logical { left, right, .. } => {
            collect_collection_reads(left, subject, binder_collections, out);
            collect_collection_reads(right, subject, binder_collections, out);
        }
        Expr::Call { args, .. } | Expr::List(args) => {
            for arg in args {
                collect_collection_reads(arg, subject, binder_collections, out);
            }
        }
        Expr::Conditional { condition, yes, no } => {
            collect_collection_reads(condition, subject, binder_collections, out);
            collect_collection_reads(yes, subject, binder_collections, out);
            collect_collection_reads(no, subject, binder_collections, out);
        }
        Expr::Coalesce { value, fallback } => {
            collect_collection_reads(value, subject, binder_collections, out);
            collect_collection_reads(fallback, subject, binder_collections, out);
        }
        Expr::Not(inner) => collect_collection_reads(inner, subject, binder_collections, out),
        Expr::Record(entries) => {
            for (_, val) in entries {
                collect_collection_reads(val, subject, binder_collections, out);
            }
        }
        Expr::Literal(_) => {}
    }
}

pub(super) type Lowered = (ValueId, CoreType);

pub(super) struct LawLowerer<'a> {
    pub(super) subject: &'a SubjectSchema,
    pub(super) lets: Vec<Let>,
    pub(super) next: u32,
    pub(super) binders: Vec<(BinderId, ValueId, CoreType)>,
    pub(super) collection_reads: BTreeMap<String, Lowered>,
}

impl LawLowerer<'_> {
    pub(super) fn fresh(&mut self) -> Result<ValueId, ExprError> {
        let id = ValueId::from_raw(self.next);
        self.next = self.next.checked_add(1).ok_or_else(|| {
            ExprError::new(
                "NORN-FLOW-UNBOUNDED",
                "law CoreProgram exceeds value id space",
            )
        })?;
        Ok(id)
    }

    pub(super) fn bind(&mut self, ty: CoreType, op: Op) -> Result<Lowered, ExprError> {
        let id = self.fresh()?;
        self.lets.push(Let {
            id,
            ty: ty.clone(),
            op,
        });
        Ok((id, ty))
    }

    pub(super) fn lower_block(
        &mut self,
        expr: &Expr,
        depth: usize,
    ) -> Result<(Block, CoreType), ExprError> {
        let outer = std::mem::take(&mut self.lets);
        let lowered = self.lower(expr, depth);
        let inner_lets = std::mem::replace(&mut self.lets, outer);
        let (result, ty) = lowered?;
        Ok((
            Block {
                lets: inner_lets,
                result,
            },
            ty,
        ))
    }

    pub(super) fn lower(&mut self, expr: &Expr, depth: usize) -> Result<Lowered, ExprError> {
        if depth > MAX_LOWER_DEPTH {
            return Err(ExprError::new(
                "NORN-FLOW-UNBOUNDED",
                "law expression nests deeper than the compiler bound",
            ));
        }
        let next = depth.saturating_add(1);
        match expr {
            Expr::Literal(val) => self.lower_literal(val),
            Expr::Input { name, path } => self.lower_input(name, path),
            Expr::Bound { binder, path } => self.lower_bound(*binder, path),
            Expr::Not(inner) => {
                let (arg, ty) = self.lower(inner, next)?;
                expect_bool(&ty)?;
                self.bind(
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::Not,
                        arg,
                    },
                )
            }
            Expr::Logical { op, left, right } => self.lower_logical(*op, left, right, next),
            Expr::Compare { op, left, right } => self.lower_compare(*op, left, right, next),
            Expr::Binary { op, left, right } => self.lower_binary(*op, left, right, next),
            Expr::Conditional { condition, yes, no } => {
                self.lower_conditional(condition, yes, no, next)
            }
            Expr::Coalesce { value, fallback } => self.lower_coalesce(value, fallback, next),
            Expr::Record(entries) => self.lower_record(entries, next),
            Expr::List(items) => self.lower_list(items, next),
            Expr::Closure {
                func,
                list,
                binder,
                body,
            } => self.lower_closure(*func, list, *binder, body, next),
            Expr::Call { func, args } => self.lower_call(*func, args, next),
        }
    }

    fn lower_literal(&mut self, val: &Value) -> Result<Lowered, ExprError> {
        match val {
            Value::Bool(flag) => self.bind(
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(*flag),
                },
            ),
            Value::Number(num) => {
                if let Some(n) = num.as_i64() {
                    let ty = CoreType::Int(IntRange { lo: n, hi: n });
                    self.bind(
                        ty,
                        Op::Const {
                            value: Literal::Int(n),
                        },
                    )
                } else {
                    let text = num.to_string();
                    let (scale, dec_lit) = parse_decimal_literal(&text)?;
                    let ty = CoreType::Decimal(Box::new(DecimalTy {
                        scale,
                        lo: dec_lit.clone(),
                        hi: dec_lit.clone(),
                        rounding: None,
                    }));
                    self.bind(
                        ty,
                        Op::Const {
                            value: Literal::Decimal(dec_lit),
                        },
                    )
                }
            }
            Value::String(text) => {
                let max_bytes = u32::try_from(text.len()).map_err(|_err| {
                    ExprError::new("NORN-FLOW-UNBOUNDED", "string literal exceeds byte bound")
                })?;
                self.bind(
                    CoreType::Text { max_bytes },
                    Op::Const {
                        value: Literal::Text(text.clone()),
                    },
                )
            }
            Value::Null => self.bind(
                untyped_none(),
                Op::Const {
                    value: Literal::None,
                },
            ),
            Value::Array(_) | Value::Object(_) => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "composite JSON literals are not CoreProgram constants",
            )),
        }
    }

    fn lower_input(&mut self, name: &str, path: &[String]) -> Result<Lowered, ExprError> {
        if name == "settings" {
            let [alias] = path else {
                return Err(ExprError::new(
                    "NORN-FLOW-SLICE",
                    "law setting reads must name a single declared alias (settings.<alias>)",
                ));
            };
            let setting = self.subject.core_settings.get(alias).ok_or_else(|| {
                ExprError::new(
                    "NORN-FLOW-SLICE",
                    format!("undeclared law setting alias {alias:?}"),
                )
            })?;
            return self.bind(
                setting.ty.clone(),
                Op::ReadSetting {
                    key: setting.alias.clone(),
                    as_of: None,
                },
            );
        }
        if name != "input" {
            return Err(ExprError::new(
                "NORN-FLOW-SLICE",
                format!("unsupported law binding root {name:?}"),
            ));
        }
        match path {
            [prop] => {
                if let Some(cached) = self.collection_reads.get(prop) {
                    return Ok(cached.clone());
                }
                match self.subject.core_fields.get(prop) {
                    Some(SubjectCoreMember::Property(ty)) => {
                        let read_path = ReadPath {
                            alias: "self".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId(prop.clone()),
                        };
                        self.bind(ty.clone(), Op::Read { path: read_path })
                    }
                    Some(SubjectCoreMember::LinkOne { .. }) => Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        format!(
                            "link {prop:?} may only be tested for presence (self.{prop} !== null) or projected to a property"
                        ),
                    )),
                    Some(SubjectCoreMember::LinkMany { .. }) => Err(ExprError::new(
                        "NORN-FLOW-SLICE",
                        format!("uncollected linked collection {prop:?}"),
                    )),
                    None => Err(ExprError::new(
                        "NORN-FLOW-SLICE",
                        format!("unknown subject property {prop:?}"),
                    )),
                }
            }
            [link, prop] => match self.subject.core_fields.get(link) {
                Some(SubjectCoreMember::LinkOne { fields, .. }) => {
                    let ty = fields.get(prop).ok_or_else(|| {
                        ExprError::new(
                            "NORN-FLOW-SLICE",
                            format!("linked type {link:?} has no property {prop:?}"),
                        )
                    })?;
                    let read_path = ReadPath {
                        alias: "self".to_owned(),
                        hops: vec![LinkId(link.clone())],
                        property: PropertyId(prop.clone()),
                    };
                    self.bind(ty.clone(), Op::Read { path: read_path })
                }
                Some(SubjectCoreMember::Property(CoreType::Record { members })) => {
                    let record_path = ReadPath {
                        alias: "self".to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(link.clone()),
                    };
                    let (rec_id, _) = self.bind(
                        CoreType::Record {
                            members: members.clone(),
                        },
                        Op::Read { path: record_path },
                    )?;
                    let field_ty = members.get(prop).ok_or_else(|| {
                        ExprError::new(
                            "NORN-FLOW-SLICE",
                            format!("record property {link:?} has no field {prop:?}"),
                        )
                    })?;
                    self.bind(
                        field_ty.clone(),
                        Op::Field {
                            record: rec_id,
                            field: prop.clone(),
                        },
                    )
                }
                Some(
                    SubjectCoreMember::Property(
                        CoreType::Bool
                        | CoreType::Int(_)
                        | CoreType::Decimal(_)
                        | CoreType::Quantity(_)
                        | CoreType::Currency
                        | CoreType::Text { .. }
                        | CoreType::Enum { .. }
                        | CoreType::Instant
                        | CoreType::Date
                        | CoreType::Duration
                        | CoreType::Option { .. }
                        | CoreType::List { .. }
                        | CoreType::JsonExt,
                    )
                    | SubjectCoreMember::LinkMany { .. },
                )
                | None => Err(ExprError::new(
                    "NORN-FLOW-SLICE",
                    format!("cannot traverse {link}.{prop} in typed law CoreProgram"),
                )),
            },
            _ => Err(ExprError::new(
                "NORN-FLOW-SLICE",
                "nested property paths beyond one declared link hop are not supported in law CoreProgram",
            )),
        }
    }

    fn lower_bound(&mut self, binder: BinderId, path: &[String]) -> Result<Lowered, ExprError> {
        let (_, mut id, mut ty) = self
            .binders
            .iter()
            .rev()
            .find(|(b, _, _)| *b == binder)
            .cloned()
            .ok_or_else(|| ExprError::new("NORN-FLOW-EXPRESSION", "unbound closure variable"))?;
        for segment in path {
            let CoreType::Record { members } = &ty else {
                return Err(ExprError::new(
                    "NORN-FLOW-TYPE",
                    format!("cannot read field {segment:?} on non-record closure element"),
                ));
            };
            let field_ty = members.get(segment).cloned().ok_or_else(|| {
                ExprError::new(
                    "NORN-FLOW-SLICE",
                    format!("closure record has no field {segment:?}"),
                )
            })?;
            (id, ty) = self.bind(
                field_ty,
                Op::Field {
                    record: id,
                    field: segment.clone(),
                },
            )?;
        }
        Ok((id, ty))
    }

    fn link_one_null_check(&self, expr: &Expr) -> Option<String> {
        let Expr::Input { name, path } = expr else {
            return None;
        };
        if name != "input" {
            return None;
        }
        let [link] = path.as_slice() else {
            return None;
        };
        matches!(
            self.subject.core_fields.get(link),
            Some(SubjectCoreMember::LinkOne { .. })
        )
        .then(|| link.clone())
    }

    pub(super) fn lower_compare(
        &mut self,
        op: CompareOp,
        left: &Expr,
        right: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        if matches!(op, CompareOp::Eq | CompareOp::Ne) {
            let null_target = if matches!(right, Expr::Literal(Value::Null)) {
                Some(left)
            } else if matches!(left, Expr::Literal(Value::Null)) {
                Some(right)
            } else {
                None
            };
            if let Some(target) = null_target {
                if let Some(link) = self.link_one_null_check(target) {
                    let (exists_id, _) = self.bind(
                        CoreType::Bool,
                        Op::Exists {
                            path: ReadPath {
                                alias: "self".to_owned(),
                                hops: Vec::new(),
                                property: PropertyId(link),
                            },
                        },
                    )?;
                    return if op == CompareOp::Ne {
                        Ok((exists_id, CoreType::Bool))
                    } else {
                        self.bind(
                            CoreType::Bool,
                            Op::Un {
                                fun: UnOp::Not,
                                arg: exists_id,
                            },
                        )
                    };
                }
                let (val_id, val_ty) = self.lower(target, depth)?;
                if matches!(val_ty, CoreType::Option { .. }) {
                    let (is_some, _) = self.bind(
                        CoreType::Bool,
                        Op::Un {
                            fun: UnOp::IsSome,
                            arg: val_id,
                        },
                    )?;
                    return if op == CompareOp::Ne {
                        Ok((is_some, CoreType::Bool))
                    } else {
                        self.bind(
                            CoreType::Bool,
                            Op::Un {
                                fun: UnOp::Not,
                                arg: is_some,
                            },
                        )
                    };
                }
            }
        }

        if let Some(lowered) = self.lower_sum_compare(op, left, right, depth)? {
            return Ok(lowered);
        }
        let lhs = self.lower(left, depth)?;
        let rhs = self.lower(right, depth)?;
        self.bind_compare(op, lhs, rhs)
    }

    pub(super) fn lower_binary(
        &mut self,
        op: BinaryOp,
        left: &Expr,
        right: &Expr,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        match op {
            BinaryOp::In => self.lower_in(left, right, depth),
            BinaryOp::Div => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "division in typed CoreProgram laws requires an explicit scale and rounding mode",
            )),
            BinaryOp::Rem => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "remainder (%) is not supported in typed CoreProgram laws",
            )),
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let mut lhs = self.lower(left, depth)?;
                let mut rhs = self.lower(right, depth)?;
                if op == BinaryOp::Mul {
                    let subject = self.subject;
                    let root = |name: &str| (name == "input").then_some(&subject.schema);
                    super::law_core_ty::cancel_rate_unit(
                        left,
                        right,
                        root,
                        &mut lhs,
                        &mut rhs,
                        |ty, op| self.bind(ty, op),
                    )?;
                }
                let (lhs_id, lhs_ty) = lhs;
                let (rhs_id, rhs_ty) = rhs;
                let fun = match op {
                    BinaryOp::Add => {
                        if let (CoreType::Text { max_bytes: a }, CoreType::Text { max_bytes: b }) =
                            (&lhs_ty, &rhs_ty)
                        {
                            return self.bind(
                                CoreType::Text {
                                    max_bytes: a.saturating_add(*b),
                                },
                                Op::Bin {
                                    fun: BinOp::Add,
                                    lhs: lhs_id,
                                    rhs: rhs_id,
                                },
                            );
                        }
                        BinOp::Add
                    }
                    BinaryOp::Sub => BinOp::Sub,
                    BinaryOp::Mul => BinOp::Mul,
                    BinaryOp::Div | BinaryOp::Rem | BinaryOp::In => {
                        return Err(ExprError::new(
                            "NORN-FLOW-EXPRESSION",
                            "unsupported binary operator in typed CoreProgram law",
                        ));
                    }
                };
                let result_ty = arith_result_type(fun, &lhs_ty, &rhs_ty).ok_or_else(|| {
                    ExprError::new(
                        "NORN-FLOW-TYPE",
                        "arithmetic operands must share compatible exact numeric types",
                    )
                })?;
                self.bind(
                    result_ty,
                    Op::Bin {
                        fun,
                        lhs: lhs_id,
                        rhs: rhs_id,
                    },
                )
            }
        }
    }
}
