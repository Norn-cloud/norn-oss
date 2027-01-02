use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Literal, Op, Param, ReadPath, UnOp,
};
use norn_ir::v2::idx::{ArmId, Idx, IdxVec, ParamId, TableId, ValueId};
use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{LinkId, ObjectTypeName, PropertyId, UnitRef};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::core_ty;
use super::expr::is_iso_date;
use super::lambda::Lambda;
use super::model::ObjectDecl;
use super::pattern::pattern;
use super::syntax::{Namespace, Scope, decimal_scale, is_dotted_id, is_member_id};
use super::types::{MAX_DECIMAL_SCALE, rounding};
use crate::compiler::types::{CompileError, is_string_literal_like};

#[path = "anf_ext.rs"]
mod ext;
#[path = "anf_lists.rs"]
mod lists;
#[path = "anf_lit.rs"]
mod lit;
#[path = "anf_money.rs"]
mod money;
#[path = "anf_resolve.rs"]
mod resolve;

const MAX_DEPTH: usize = 64;
const CALENDAR_DAYS: i64 = 3_652_058;

pub(super) enum LexicalScope<'a> {
    Rule,
    Row(&'a Lambda),
    Decision(&'a Lambda),
}

impl LexicalScope<'_> {
    fn lambda(&self) -> Option<&Lambda> {
        match self {
            Self::Rule => None,
            Self::Row(lambda) | Self::Decision(lambda) => Some(lambda),
        }
    }

    fn local(&self, name: P<Node>) -> Option<P<Node>> {
        let lambda = self.lambda()?;
        let &init = lambda.locals.get(name.text())?;
        lambda.contains(name).then_some(init)
    }

    fn ctx_path(&self, node: P<Node>) -> Option<Vec<&'static str>> {
        match self {
            Self::Decision(decide) => decide.ctx_path(node),
            Self::Rule | Self::Row(_) => None,
        }
    }
}

pub(super) struct Env<'a> {
    pub(super) lexical: LexicalScope<'a>,
    pub(super) aliases: &'a BTreeMap<String, ObjectTypeName>,
    pub(super) inputs: &'a BTreeMap<String, CoreType>,
    pub(super) objects: &'a BTreeMap<String, ObjectDecl>,
    pub(super) base_objects: &'a BTreeMap<String, ObjectDecl>,
    pub(super) settings: &'a BTreeMap<String, SettingConst>,
    pub(super) money: Option<&'a BTreeSet<String>>,
}

pub(super) struct SettingConst {
    pub(super) key: String,
    pub(super) ty: CoreType,
    pub(super) value: Option<Literal>,
}

type Lowered = (ValueId, CoreType);

#[derive(Clone)]
enum Binding {
    Value(Lowered),
    Present(BTreeMap<&'static str, Lowered>),
}

impl Binding {
    fn value(self, at: P<Node>) -> Result<Lowered, CompileError> {
        match self {
            Self::Value(value) => Ok(value),
            Self::Present(_) => Err(resolve::refused(
                at,
                "read one present source at a time, such as v.<source>",
            )),
        }
    }

    fn member<'s>(
        self,
        segments: &'s [&'static str],
        at: P<Node>,
    ) -> Result<(Lowered, &'s [&'static str]), CompileError> {
        match (self, segments) {
            (Self::Value(value), _) => Ok((value, segments)),
            (Self::Present(mut present), [name, rest @ ..]) => {
                let value = present.remove(name).ok_or_else(|| {
                    resolve::refused(
                        at,
                        format!("{name:?} is not a source this case requires to be present"),
                    )
                })?;
                Ok((value, rest))
            }
            (present @ Self::Present(_), []) => Ok((present.value(at)?, segments)),
        }
    }
}

struct ListBinding {
    name: &'static str,
    owner: P<Node>,
    value: Binding,
}

pub(super) struct Core<'a> {
    scope: &'a Scope,
    env: &'a Env<'a>,
    params: IdxVec<ParamId, Param>,
    param_of: BTreeMap<String, ParamId>,
    tables: IdxVec<TableId, MatchTable>,
    lets: Vec<Let>,
    next: u32,
    active: Vec<&'static str>,
    folds: Vec<ListBinding>,
    amounts: BTreeMap<ValueId, money::Money>,
}

impl<'a> Core<'a> {
    pub(super) fn program(
        scope: &'a Scope,
        env: &'a Env<'a>,
        node: P<Node>,
    ) -> Result<(CoreProgram, CoreType), CompileError> {
        Self::program_with(scope, env, node, |core| core.lower(node, 0))
    }

    fn program_with(
        scope: &'a Scope,
        env: &'a Env<'a>,
        node: P<Node>,
        build: impl FnOnce(&mut Self) -> Result<Lowered, CompileError>,
    ) -> Result<(CoreProgram, CoreType), CompileError> {
        let mut core = Self {
            scope,
            env,
            params: IdxVec::new(),
            param_of: BTreeMap::new(),
            tables: IdxVec::new(),
            lets: Vec::new(),
            next: 0,
            active: Vec::new(),
            folds: Vec::new(),
            amounts: BTreeMap::new(),
        };
        for (name, ty) in env.inputs {
            let id = core
                .params
                .push(Param {
                    name: name.clone(),
                    ty: ty.clone(),
                })
                .map_err(|error| unbounded(node, &error.to_string()))?;
            core.param_of.insert(name.clone(), id);
        }
        let (result, ty) = build(&mut core)?;
        let mut program = CoreProgram {
            params: core.params,
            tables: core.tables,
            body: Block {
                lets: core.lets,
                result,
            },
        };
        super::cse::deduplicate(&mut program);
        Ok((program, ty))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "existing v2 ANF expression dispatcher preserved intact"
    )]
    fn lower(&mut self, input: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let unwrapped = Scope::unwrap(input);
        if depth > MAX_DEPTH {
            return Err(unbounded(
                unwrapped,
                "expressions nest deeper than the compiler bound",
            ));
        }
        let next = depth.saturating_add(1);
        if unwrapped.kind() == Kind::Identifier
            && let Some(binding) = self.list_binding(unwrapped)?
        {
            return binding.value(unwrapped);
        }
        if unwrapped.kind() == Kind::Identifier
            && let Some(init) = self.env.lexical.local(unwrapped)
        {
            return self.local(unwrapped, init, next);
        }
        if unwrapped.kind() == Kind::Identifier
            && let Some(segments) = self.env.lexical.ctx_path(unwrapped)
        {
            return self.ctx_read(&segments, unwrapped);
        }
        let env = self.env;
        if unwrapped.kind() == Kind::Identifier
            && let Some(setting) = self
                .scope
                .symbol(unwrapped.text())
                .and_then(|key| env.settings.get(key))
        {
            let value = setting.value.clone().ok_or_else(|| {
                CompileError::new(
                    "NORN-V2-SETTING",
                    format!(
                        "setting {} is not a value a lambda computes with",
                        setting.key
                    ),
                    unwrapped,
                )
            })?;
            return self.bind(setting.ty.clone(), constant(value), unwrapped);
        }
        if unwrapped.kind() == Kind::PropertyAccessExpression {
            if let Some(resolved) = self.resolution(unwrapped, next)? {
                return Ok(resolved);
            }
            return self.path(unwrapped);
        }
        let node = self.scope.deref(unwrapped);
        if let Some((negative, text)) = Scope::numeric(node) {
            if text.contains(['.', 'e', 'E']) {
                let sign = if negative { "-" } else { "" };
                return Err(CompileError::new(
                    "NORN-V2-NUMERIC",
                    format!(
                        "{sign}{text} is an imprecise binary float; write E.dec(\"{sign}{text}\")"
                    ),
                    node,
                ));
            }
            let value = self.scope.integer(node)?;
            let ty = CoreType::Int(IntRange {
                lo: value,
                hi: value,
            });
            return self.bind(ty, constant(Literal::Int(value)), node);
        }
        if is_string_literal_like(node) {
            let text = node.text().to_owned();
            let ty = CoreType::Enum {
                values: BTreeSet::from([text.clone()]),
            };
            return self.bind(ty, constant(Literal::Enum(text)), node);
        }
        if node.kind() == Kind::TrueKeyword || node.kind() == Kind::FalseKeyword {
            let value = self.scope.boolean(node)?;
            return self.bind(CoreType::Bool, constant(Literal::Bool(value)), node);
        }
        if node.kind() == Kind::NullKeyword {
            return self.bind(lit::untyped_none(), constant(Literal::None), node);
        }
        if node.kind() == Kind::BinaryExpression {
            return self.native_binary(node, next);
        }
        if node.kind() == Kind::PrefixUnaryExpression {
            return self.native_unary(node, next);
        }
        if node.kind() == Kind::ConditionalExpression {
            let ternary = node.as_conditional_expression();
            let (cond, then, otherwise) =
                (ternary.condition, ternary.when_true, ternary.when_false);
            return self.conditional(cond, then, otherwise, node, next);
        }
        match self.scope.builder_call(node) {
            Some((Namespace::Expr, name, call)) => self.expr(name, call, next),
            Some((Namespace::Norn, "declassify", call)) => self.declassify(call, next),
            Some((Namespace::Norn, "endorse", call)) => self.endorse(call, next),
            Some((Namespace::Norn, "match", call)) => self.matching(call, next),
            Some((Namespace::Norn, "setting", call)) => Err(CompileError::new(
                "NORN-V2-SETTING",
                "declare Norn.setting at module scope and reference its binding in the lambda",
                call,
            )),
            Some((
                Namespace::Norn | Namespace::Type | Namespace::Pat | Namespace::Agg,
                name,
                call,
            )) => Err(CompileError::new(
                "NORN-V2-LAMBDA",
                format!("{name} is not an expression a lambda can compute"),
                call,
            )),
            None if self.chain(node).is_some() => Err(resolve::refused(
                node,
                "read a resolution through value, source, outcome, reason or disagreed",
            )),
            None => Err(CompileError::new(
                "NORN-V2-LAMBDA",
                "a pure lambda computes with native operators, E.*, Norn.match, Norn.declassify, Norn.endorse, exact literals, local consts and ctx paths; this construct does not lower",
                node,
            )),
        }
    }

    fn local(
        &mut self,
        name_node: P<Node>,
        init: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        self.guarded(name_node, |core| core.lower(init, depth))
    }

    fn guarded(
        &mut self,
        name_node: P<Node>,
        lower: impl FnOnce(&mut Self) -> Result<Lowered, CompileError>,
    ) -> Result<Lowered, CompileError> {
        let name = name_node.text();
        if self.active.contains(&name) {
            return Err(CompileError::new(
                "NORN-V2-LAMBDA",
                format!("local {name:?} depends on itself"),
                name_node,
            ));
        }
        self.active.push(name);
        let lowered = lower(self);
        self.active.pop();
        lowered
    }

    fn bind(&mut self, ty: CoreType, op: Op, at: P<Node>) -> Result<Lowered, CompileError> {
        let id = ValueId::from_raw(self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| unbounded(at, "the program exceeds the value id space"))?;
        if let Some(money) = self.money(&op, &ty) {
            self.amounts.insert(id, money);
        }
        self.lets.push(Let {
            id,
            ty: ty.clone(),
            op,
        });
        Ok((id, ty))
    }

    fn block(&mut self, node: P<Node>, depth: usize) -> Result<(Block, CoreType), CompileError> {
        let outer = std::mem::take(&mut self.lets);
        let lowered = self.lower(node, depth);
        let lets = std::mem::replace(&mut self.lets, outer);
        let (result, ty) = lowered?;
        Ok((Block { lets, result }, ty))
    }

    fn path(&mut self, node: P<Node>) -> Result<Lowered, CompileError> {
        let Some((root, segments)) = flatten(node) else {
            return Err(CompileError::new(
                "NORN-V2-LAMBDA",
                "paths are plain name.member chains rooted at the lambda parameter",
                node,
            ));
        };
        let root_name = root.text();
        if let Some(binding) = self.list_binding(root)? {
            let (value, rest) = binding.member(&segments, node)?;
            return self.fields(value, rest, node);
        }
        if let Some(segments) = self.env.lexical.ctx_path(node) {
            return self.ctx_read(&segments, node);
        }
        if self.env.aliases.contains_key(root_name)
            && self
                .env
                .lexical
                .lambda()
                .is_none_or(|lambda| lambda.contains(root))
        {
            return self.read(root_name, &segments, node, false);
        }
        Err(CompileError::new(
            "NORN-V2-NAME",
            format!("{root_name:?} is not the lambda parameter or a local const"),
            root,
        ))
    }

    fn ctx_read(&mut self, segments: &[&str], node: P<Node>) -> Result<Lowered, CompileError> {
        if let Some(name) = super::dx_effects::system_param(segments) {
            return self.input(name, node);
        }
        match segments {
            ["input", name] if name.starts_with(super::dx_effects::RESERVED) => {
                Err(CompileError::new(
                    "NORN-V2-INPUT",
                    format!("input {name:?} uses the reserved __norn_ prefix"),
                    node,
                ))
            }
            ["input", name] => self.input(name, node),
            [alias, rest @ ..] if *alias != "input" => self.read(alias, rest, node, false),
            [..] => Err(CompileError::new(
                "NORN-V2-LAMBDA",
                "read an input as ctx.input.<name> and state as ctx.<binding>.<property>",
                node,
            )),
        }
    }

    fn input(&mut self, name: &str, at: P<Node>) -> Result<Lowered, CompileError> {
        let (Some(&param), Some(ty)) = (self.param_of.get(name), self.env.inputs.get(name)) else {
            return Err(CompileError::new(
                "NORN-V2-INPUT",
                format!("input {name:?} has no derivable type"),
                at,
            ));
        };
        self.bind(ty.clone(), Op::Param { param }, at)
    }

    fn read(
        &mut self,
        alias: &str,
        segments: &[&str],
        at: P<Node>,
        exists: bool,
    ) -> Result<Lowered, CompileError> {
        let (path, ty) = self.read_path(alias, segments, at)?;
        if exists {
            self.bind(CoreType::Bool, Op::Exists { path }, at)
        } else {
            self.bind(ty, Op::Read { path }, at)
        }
    }

    fn object(&self, name: &str) -> Option<&ObjectDecl> {
        self.env
            .objects
            .get(name)
            .or_else(|| self.env.base_objects.get(name))
    }

    fn read_path(
        &self,
        alias: &str,
        segments: &[&str],
        at: P<Node>,
    ) -> Result<(ReadPath, CoreType), CompileError> {
        let Some(start) = self.env.aliases.get(alias) else {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                format!(
                    "{alias:?} is not a readable binding; consumed and pinned bindings are readable, produced ones are not"
                ),
                at,
            ));
        };
        let Some((property, hops)) = segments.split_last() else {
            return Err(CompileError::new(
                "NORN-V2-LAMBDA",
                format!("read a property of {alias}, not the object itself"),
                at,
            ));
        };
        let mut current = self.object(&start.0);
        let mut links = Vec::new();
        let mut optional = false;
        for &hop in hops {
            if let Some(decl) = current {
                let Some(link) = decl.link(hop) else {
                    return Err(CompileError::new(
                        "NORN-V2-NAME",
                        format!("{} has no link {hop:?}", decl.name.0),
                        at,
                    ));
                };
                if link.cardinality.to == norn_ir::Multiplicity::Many {
                    return Err(CompileError::new(
                        "NORN-V2-NAME",
                        format!(
                            "{}.{hop} is a many link; cannot read a single property through it",
                            decl.name.0
                        ),
                        at,
                    ));
                }
                if !link.cardinality.required {
                    optional = true;
                }
                current = self.object(&link.target.0);
            }
            links.push(LinkId(hop.to_owned()));
        }
        let mut leaf_property = PropertyId((*property).to_owned());
        let mut ty = match current {
            Some(decl) => {
                if let Some(prop) = decl.properties.get(*property) {
                    prop.ty.clone()
                } else if let Some(through) = decl.through.get(*property) {
                    links.extend(through.path.hops.iter().cloned());
                    leaf_property = through.path.property.clone();
                    through.ty.clone()
                } else {
                    return Err(CompileError::new(
                        "NORN-V2-NAME",
                        format!("{} has no property {property:?}", decl.name.0),
                        at,
                    ));
                }
            }
            None => CoreType::JsonExt,
        };
        if optional && !matches!(ty, CoreType::Option { .. } | CoreType::JsonExt) {
            ty = CoreType::Option {
                inner: Box::new(ty),
            };
        }
        let path = ReadPath {
            alias: alias.to_owned(),
            hops: links,
            property: leaf_property,
        };
        Ok((path, ty))
    }

    fn expr(&mut self, name: &str, call: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let args = call.as_call_expression().arguments().nodes();
        if let Some(fun) = core_ty::bin_op(name)
            && let [lhs, rhs] = args
        {
            return self.binary(fun, *lhs, *rhs, call, depth);
        }
        match (name, args) {
            ("param", [param]) => {
                let input = self.scope.string(*param)?;
                self.input(input, *param)
            }
            ("read" | "exists", [alias, path @ ..]) if !path.is_empty() => {
                let alias_name = self.scope.string(*alias)?;
                let mut segments = Vec::new();
                for &segment in path {
                    let id = self.scope.string(segment)?;
                    if !is_member_id(id) {
                        return Err(CompileError::new(
                            "NORN-V2-NAME",
                            format!("{id:?} is not a link or property id"),
                            segment,
                        ));
                    }
                    segments.push(id);
                }
                self.read(alias_name, &segments, call, name == "exists")
            }
            ("bool", [value]) => {
                self.scope.boolean(*value)?;
                self.lower(*value, depth)
            }
            ("int", [value]) => {
                self.scope.integer(*value)?;
                self.lower(*value, depth)
            }
            ("dec", [value]) => self.decimal(*value),
            ("text" | "date", [value]) => self.text_or_date(name, *value),
            ("neg", [value]) => self.unary(UnOp::Neg, *value, call, depth),
            ("abs", [value]) => self.unary(UnOp::Abs, *value, call, depth),
            ("not", [value]) => self.unary(UnOp::Not, *value, call, depth),
            ("isSome", [value]) => self.unary(UnOp::IsSome, *value, call, depth),
            ("len", [value]) => self.unary(UnOp::Len, *value, call, depth),
            ("trim", [value]) => self.unary(UnOp::Trim, *value, call, depth),
            ("if", [cond, then, otherwise]) => {
                self.conditional(*cond, *then, *otherwise, call, depth)
            }
            ("div", [num, den, spec]) => self.divide(*num, *den, *spec, call, depth),
            ("scaledBinary", [fun, lhs, rhs, spec]) => {
                self.scaled_binary(*fun, *lhs, *rhs, *spec, call, depth)
            }
            ("round", [value, scale, mode]) => self.round(*value, *scale, *mode, call, depth),
            ("dateAddMonths", [_, _]) => Err(super::expr::missing_overflow_mode(call)),
            ("dateAddMonths", [date, months, mode]) => {
                self.date_add_months(*date, *months, *mode, call, depth)
            }
            ("addDays", [date, days]) => self.add_days(*date, *days, call, depth),
            ("daysBetween", [from, to]) => self.days_between(*from, *to, call, depth),
            ("intervalsOverlap", [a_start, a_end, b_start, b_end]) => {
                self.intervals_overlap(*a_start, *a_end, *b_start, *b_end, call, depth)
            }
            ("record" | "list", [ty, values]) => self.construct(name, *ty, *values, call, depth),
            ("listConcat", [lhs, rhs]) => self.list_concat(*lhs, *rhs, call, depth),
            ("at" | "hasKey" | "lookup" | "distinctCount", _) => {
                self.list_query(name, args, call, depth)
            }
            ("agreeBy", [list, fields, step]) => self.agree_by(*list, *fields, *step, call, depth),
            ("fold", [list, init, step]) => self.fold(*list, *init, *step, call, depth),
            ("orElse", [value, fallback]) => self.or_else(*value, *fallback, call, depth),
            ("div", [_, _]) => Err(CompileError::new(
                "NORN-V2-ROUNDING",
                "a division states its result: E.div(num, den, { scale, rounding })",
                call,
            )),
            _ => Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!(
                    "E.{name} with {} arguments is not a v2 expression",
                    args.len()
                ),
                call,
            )),
        }
    }

    fn native_binary(&mut self, node: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let binary = node.as_binary_expression();
        let operator = binary.operator_token().kind();
        if operator == Kind::QuestionQuestionToken {
            return self.or_else(binary.left(), binary.right(), node, depth);
        }
        let Some(&(_, fun)) = NATIVE_BINARY.iter().find(|(kind, _)| *kind == operator) else {
            return Err(CompileError::new(
                "NORN-V2-LAMBDA",
                "native operators are + - * === !== < <= > >= && || ??; divide with E.div and compare with === or !==",
                node,
            ));
        };
        self.binary(fun, binary.left(), binary.right(), node, depth)
    }

    fn native_unary(&mut self, node: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let prefix = node.as_prefix_unary_expression();
        let fun = if prefix.operator == Kind::ExclamationToken {
            UnOp::Not
        } else if prefix.operator == Kind::MinusToken {
            UnOp::Neg
        } else {
            return Err(CompileError::new(
                "NORN-V2-LAMBDA",
                "the native prefix operators are ! and -",
                node,
            ));
        };
        self.unary(fun, prefix.operand, node, depth)
    }

    fn conditional(
        &mut self,
        cond: P<Node>,
        then: P<Node>,
        otherwise: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let (cond, cond_ty) = self.lower(cond, depth)?;
        lit::boolean(&cond_ty, at)?;
        let (mut then, then_ty) = self.block(then, depth)?;
        let (mut otherwise, else_ty) = self.block(otherwise, depth)?;
        let ty = lit::join_branches((&mut then, then_ty), (&mut otherwise, else_ty))
            .ok_or_else(|| ill_typed(at, "a conditional"))?;
        self.bind(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
            at,
        )
    }

    fn text_or_date(&mut self, name: &str, value: P<Node>) -> Result<Lowered, CompileError> {
        let text = self.scope.string(value)?;
        if name == "text" {
            let max_bytes =
                u32::try_from(text.len()).map_err(|error| unbounded(value, &error.to_string()))?;
            let ty = CoreType::Text { max_bytes };
            return self.bind(ty, constant(Literal::Text(text.to_owned())), value);
        }
        if !is_iso_date(text) {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("{text:?} is not a YYYY-MM-DD date"),
                value,
            ));
        }
        self.bind(
            CoreType::Date,
            constant(Literal::Date(text.to_owned())),
            value,
        )
    }

    fn date_add_months(
        &mut self,
        date: P<Node>,
        months: P<Node>,
        mode: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let mode = match self.scope.string(mode)? {
            "clamp" => DateOverflowMode::Clamp,
            "reject" => DateOverflowMode::Reject,
            other => {
                return Err(CompileError::new(
                    "NORN-V2-OVERFLOW-MODE",
                    format!("{other:?} is not \"clamp\" or \"reject\""),
                    mode,
                ));
            }
        };
        let (date, _) = self.lower(date, depth)?;
        let (months, _) = self.lower(months, depth)?;
        let op = Op::DateAddMonths { date, months, mode };
        self.bind(CoreType::Date, op, at)
    }

    fn plain_date(&mut self, value: P<Node>, depth: usize) -> Result<ValueId, CompileError> {
        let (id, ty) = self.lower(value, depth)?;
        if ty == CoreType::Date {
            return Ok(id);
        }
        let message = if matches!(&ty, CoreType::Option { inner } if **inner == CoreType::Date) {
            "day arithmetic takes a plain date; give an optional date a value with E.orElse first"
        } else {
            "day arithmetic takes a plain date"
        };
        Err(CompileError::new("NORN-V2-TYPE", message, value))
    }

    fn plain_instant(&mut self, value: P<Node>, depth: usize) -> Result<ValueId, CompileError> {
        let (id, ty) = self.lower(value, depth)?;
        if ty == CoreType::Instant {
            return Ok(id);
        }
        let message = if matches!(&ty, CoreType::Option { inner } if **inner == CoreType::Instant) {
            "E.intervalsOverlap takes plain instants; give an optional instant a value with E.orElse first"
        } else {
            "E.intervalsOverlap takes plain instants"
        };
        Err(CompileError::new("NORN-V2-TYPE", message, value))
    }

    fn intervals_overlap(
        &mut self,
        a_start: P<Node>,
        a_end: P<Node>,
        b_start: P<Node>,
        b_end: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let a_start = self.plain_instant(a_start, depth)?;
        let a_end = self.plain_instant(a_end, depth)?;
        let b_start = self.plain_instant(b_start, depth)?;
        let b_end = self.plain_instant(b_end, depth)?;
        self.bind(
            CoreType::Bool,
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            },
            at,
        )
    }

    fn add_days(
        &mut self,
        date: P<Node>,
        days: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let date = self.plain_date(date, depth)?;
        let (days, ty) = self.lower(days, depth)?;
        if !matches!(ty, CoreType::Int(_)) {
            return Err(CompileError::new(
                "NORN-V2-TYPE",
                "E.addDays(date, days) takes a whole number of days",
                at,
            ));
        }
        self.bind(CoreType::Date, Op::AddDays { date, days }, at)
    }

    fn days_between(
        &mut self,
        from: P<Node>,
        to: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let from = self.plain_date(from, depth)?;
        let to = self.plain_date(to, depth)?;
        let ty = CoreType::Int(IntRange {
            lo: -CALENDAR_DAYS,
            hi: CALENDAR_DAYS,
        });
        self.bind(ty, Op::DaysBetween { from, to }, at)
    }

    fn decimal(&mut self, value: P<Node>) -> Result<Lowered, CompileError> {
        let literal = self.scope.decimal(value)?;
        let scale = u8::try_from(decimal_scale(literal.as_str()))
            .ok()
            .filter(|scale| *scale <= MAX_DECIMAL_SCALE)
            .ok_or_else(|| {
                CompileError::new(
                    "NORN-V2-NUMERIC",
                    format!("{} exceeds scale {MAX_DECIMAL_SCALE}", literal.as_str()),
                    value,
                )
            })?;
        let ty = CoreType::Decimal(Box::new(DecimalTy {
            scale,
            lo: literal.clone(),
            hi: literal.clone(),
            rounding: None,
        }));
        self.bind(ty, constant(Literal::Decimal(literal)), value)
    }

    fn unary(
        &mut self,
        fun: UnOp,
        arg: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let (value, ty) = self.lower(arg, depth)?;
        lit::unary_operand(fun, &ty, at)?;
        let out = match fun {
            UnOp::Not | UnOp::IsSome => Some(CoreType::Bool),
            UnOp::Neg | UnOp::Abs => core_ty::widen(&ty),
            UnOp::Len => Some(CoreType::Int(IntRange {
                lo: 0,
                hi: i64::from(u32::MAX),
            })),
            UnOp::Trim => matches!(ty, CoreType::Text { .. }).then_some(ty),
        };
        let out = out.ok_or_else(|| ill_typed(at, "a unary operation"))?;
        self.bind(out, Op::Un { fun, arg: value }, at)
    }

    fn binary(
        &mut self,
        fun: BinOp,
        lhs: P<Node>,
        rhs: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let lhs = self.lower(lhs, depth)?;
        let rhs = self.lower(rhs, depth)?;
        self.combine(fun, lhs, rhs, at)
    }

    fn combine(
        &mut self,
        fun: BinOp,
        lhs: Lowered,
        rhs: Lowered,
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        let ((lhs, lhs_ty), (rhs, rhs_ty)) = self.operands(fun, lhs, rhs, at)?;
        let ty = match fun {
            BinOp::Add | BinOp::Sub | BinOp::Mul => core_ty::arith(fun, &lhs_ty, &rhs_ty),
            BinOp::Min | BinOp::Max => core_ty::join(&lhs_ty, &rhs_ty),
            BinOp::TryMul => try_mul_result_type(&lhs_ty, &rhs_ty),
            BinOp::NearestQuotients => nearest_quotients_result_type(&lhs_ty, &rhs_ty),
            BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => Some(CoreType::Bool),
        };
        let ty = ty.ok_or_else(|| ill_typed(at, "a binary operation"))?;
        self.bind(ty, Op::Bin { fun, lhs, rhs }, at)
    }

    fn divide(
        &mut self,
        num: P<Node>,
        den: P<Node>,
        spec: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let record = self
            .scope
            .record(spec, &["scale", "rounding"], &["scale"])?;
        let Some(mode) = record.get("rounding") else {
            return Err(CompileError::new(
                "NORN-V2-ROUNDING",
                "a division states its result: E.div(num, den, { scale, rounding })",
                spec,
            ));
        };
        let rounding = rounding(self.scope, mode)?;
        let scale_node = record.require("scale")?;
        let scale: u8 = self.scope.unsigned(scale_node)?;
        let (num, num_ty) = self.lower(num, depth)?;
        let (den, den_ty) = self.lower(den, depth)?;
        let ty = match (core_ty::numeric(&num_ty), core_ty::numeric(&den_ty)) {
            (Some((_, unit)), Some((_, None))) => core_ty::wide(scale, unit),
            (Some(_), Some(_)) => core_ty::wide(scale, None),
            (None, _) | (_, None) => None,
        };
        let ty = ty.ok_or_else(|| ill_typed(at, "E.div"))?;
        let op = Op::Div {
            num,
            den,
            rounding,
            scale,
        };
        self.bind(ty, op, at)
    }

    fn round(
        &mut self,
        value: P<Node>,
        scale: P<Node>,
        mode: P<Node>,
        at: P<Node>,
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let rounding = rounding(self.scope, mode)?;
        let scale: u8 = self.scope.unsigned(scale)?;
        let (num, num_ty) = self.lower(value, depth)?;
        let one = CoreType::Int(IntRange { lo: 1, hi: 1 });
        let (den, _) = self.bind(one, constant(Literal::Int(1)), at)?;
        let (_, unit) = core_ty::numeric(&num_ty).ok_or_else(|| ill_typed(at, "E.round"))?;
        let ty = core_ty::wide(scale, unit).ok_or_else(|| ill_typed(at, "E.round"))?;
        let op = Op::Div {
            num,
            den,
            rounding,
            scale,
        };
        self.bind(ty, op, at)
    }

    fn declassify(&mut self, call: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let [value, marking, purpose] = call.as_call_expression().arguments().nodes() else {
            return Err(CompileError::new(
                "NORN-V2-DECLASSIFY",
                "Norn.declassify(value, marking, purpose) takes exactly three arguments",
                call,
            ));
        };
        if super::expr::is_constant(self.scope, *value) {
            return Err(CompileError::new(
                "NORN-V2-DECLASSIFY",
                "declassifying a constant releases nothing; declassify a parameter or a read",
                *value,
            ));
        }
        let marking_id = self.scope.string(*marking)?;
        let purpose_id = self.scope.string(*purpose)?;
        if !is_dotted_id(marking_id, 1) || !is_member_id(purpose_id) {
            return Err(CompileError::new(
                "NORN-V2-DECLASSIFY",
                format!(
                    "{marking_id:?} must be a marking id and {purpose_id:?} a snake_case purpose"
                ),
                call,
            ));
        }
        let (value, ty) = self.lower(*value, depth)?;
        if self
            .lets
            .last()
            .is_some_and(|last| last.id == value && matches!(last.op, Op::Const { .. }))
        {
            return Err(CompileError::new(
                "NORN-V2-DECLASSIFY",
                "declassifying a constant releases nothing; declassify an input or a read",
                call,
            ));
        }
        let rule = format!("{marking_id}/{purpose_id}");
        self.bind(ty, Op::Declassify { value, rule }, call)
    }

    fn endorse(&mut self, call: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let [value, boundary, justification] = call.as_call_expression().arguments().nodes() else {
            return Err(CompileError::new(
                "NORN-V2-ENDORSE",
                "Norn.endorse(value, boundary, justification) takes exactly three arguments",
                call,
            ));
        };
        let boundary_id = self.scope.string(*boundary)?;
        let justification_id = self.scope.string(*justification)?;
        if !matches!(boundary_id, "schema" | "signature" | "approval")
            || !is_member_id(justification_id)
        {
            return Err(CompileError::new(
                "NORN-V2-ENDORSE",
                format!(
                    "{boundary_id:?} must be schema, signature or approval and {justification_id:?} a snake_case justification"
                ),
                call,
            ));
        }
        let (value, ty) = self.lower(*value, depth)?;
        let rule = format!("{boundary_id}/{justification_id}");
        self.bind(ty, Op::Endorse { value, rule }, call)
    }

    fn matching(&mut self, call: P<Node>, depth: usize) -> Result<Lowered, CompileError> {
        let (list, arms_node, options) = match call.as_call_expression().arguments().nodes() {
            [list, arms] => (*list, *arms, None),
            [list, arms, options] => (*list, *arms, Some(*options)),
            _ => {
                return Err(match_error(
                    call,
                    "Norn.match(scrutinees, arms, { hitPolicy }?) takes two or three arguments",
                ));
            }
        };
        let hit_policy = hit_policy(self.scope, options)?;
        let mut scrutinees = Vec::new();
        let mut columns = Vec::new();
        for node in self.scope.list(list)? {
            let (value, ty) = self.lower(node, depth)?;
            scrutinees.push(value);
            columns.push(ty);
        }
        if columns.is_empty() {
            return Err(match_error(list, "a match tests at least one scrutinee"));
        }
        let mut arms: IdxVec<ArmId, Arm> = IdxVec::new();
        let mut result: Option<CoreType> = None;
        for arm in self.scope.list(arms_node)? {
            let record = self
                .scope
                .record(arm, &["when", "value"], &["when", "value"])?;
            let when = self.scope.list(record.require("when")?)?;
            if when.len() != columns.len() {
                return Err(match_error(arm, "an arm has one pattern per scrutinee"));
            }
            let mut pats = Vec::new();
            for (node, column) in when.iter().zip(&columns) {
                pats.push(pattern(self.scope, *node, column, 0)?);
            }
            let (body, ty) = self.block(record.require("value")?, depth)?;
            result = Some(match result {
                Some(previous) => core_ty::join(&previous, &ty)
                    .ok_or_else(|| ill_typed(arm, "Norn.match arms"))?,
                None => ty,
            });
            arms.push(Arm {
                pats,
                guard: None,
                body,
            })
            .map_err(|error| unbounded(arm, &error.to_string()))?;
        }
        let Some(out) = result else {
            return Err(match_error(arms_node, "a match needs at least one arm"));
        };
        let ty = if hit_policy == HitPolicyV3::Collect {
            let max_len =
                u32::try_from(arms.len()).map_err(|error| unbounded(call, &error.to_string()))?;
            CoreType::List {
                elem: Box::new(out),
                max_len,
            }
        } else {
            out
        };
        let table = MatchTable {
            hit_policy,
            columns,
            arms,
        };
        let table = self
            .tables
            .push(table)
            .map_err(|error| unbounded(call, &error.to_string()))?;
        self.bind(ty, Op::Match { table, scrutinees }, call)
    }
}

fn hit_policy(scope: &Scope, options: Option<P<Node>>) -> Result<HitPolicyV3, CompileError> {
    let Some(options) = options else {
        return Ok(HitPolicyV3::Unique);
    };
    let record = scope.record(options, &["hitPolicy"], &["hitPolicy"])?;
    let node = record.require("hitPolicy")?;
    match scope.string(node)? {
        "unique" => Ok(HitPolicyV3::Unique),
        "first" => Ok(HitPolicyV3::First),
        "collect" => Ok(HitPolicyV3::Collect),
        other => Err(match_error(
            node,
            &format!("hit policy {other:?} is not unique, first or collect"),
        )),
    }
}

pub(super) fn flatten(node: P<Node>) -> Option<(P<Node>, Vec<&'static str>)> {
    let mut segments = Vec::new();
    let mut current = Scope::unwrap(node);
    while current.kind() == Kind::PropertyAccessExpression {
        let access = current.as_property_access_expression();
        if access.name().kind() != Kind::Identifier {
            return None;
        }
        segments.push(access.name().text());
        current = Scope::unwrap(access.expression());
    }
    if current.kind() != Kind::Identifier || segments.is_empty() {
        return None;
    }
    segments.reverse();
    Some((current, segments))
}

const NATIVE_BINARY: [(Kind, BinOp); 11] = [
    (Kind::PlusToken, BinOp::Add),
    (Kind::MinusToken, BinOp::Sub),
    (Kind::AsteriskToken, BinOp::Mul),
    (Kind::EqualsEqualsEqualsToken, BinOp::Eq),
    (Kind::ExclamationEqualsEqualsToken, BinOp::Ne),
    (Kind::LessThanToken, BinOp::Lt),
    (Kind::LessThanEqualsToken, BinOp::Le),
    (Kind::GreaterThanToken, BinOp::Gt),
    (Kind::GreaterThanEqualsToken, BinOp::Ge),
    (Kind::AmpersandAmpersandToken, BinOp::And),
    (Kind::BarBarToken, BinOp::Or),
];

fn constant(value: Literal) -> Op {
    Op::Const { value }
}

fn ill_typed(at: P<Node>, what: &str) -> CompileError {
    CompileError::new(
        "NORN-V2-TYPE",
        format!("{what} has operands of incompatible types"),
        at,
    )
}

fn match_error(at: P<Node>, message: &str) -> CompileError {
    CompileError::new("NORN-V2-MATCH", message, at)
}

fn unbounded(at: P<Node>, message: &str) -> CompileError {
    CompileError::new("NORN-V2-UNBOUNDED", message, at)
}

fn widest_decimal(scale: u8) -> Option<DecimalTy> {
    (scale <= MAX_DECIMAL_SCALE).then(|| norn_ir::v2::ty::widest_decimal(scale))
}

fn decimal_info(ty: &CoreType) -> Option<(u8, Option<&UnitRef>)> {
    match ty {
        CoreType::Decimal(dec) => Some((dec.scale, None)),
        CoreType::Quantity(qty) => Some((qty.amount.scale, Some(&qty.unit))),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn wide_numeric(scale: u8, unit: Option<&UnitRef>) -> Option<CoreType> {
    let amount = widest_decimal(scale)?;
    Some(match unit {
        Some(unit) => CoreType::Quantity(Box::new(QuantityTy {
            amount,
            unit: unit.clone(),
        })),
        None => CoreType::Decimal(Box::new(amount)),
    })
}

fn try_mul_result_type(lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    let ((ls, lu), (rs, ru)) = (decimal_info(lhs)?, decimal_info(rhs)?);
    let unit = match (lu, ru) {
        (Some(_), Some(_)) => return None,
        (unit, None) | (None, unit) => unit,
    };
    let inner = wide_numeric(ls.checked_add(rs)?, unit)?;
    Some(CoreType::Option {
        inner: Box::new(inner),
    })
}

fn nearest_quotients_result_type(lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    let ((ls, lu), (rs, ru)) = (decimal_info(lhs)?, decimal_info(rhs)?);
    if ls != rs || lu != ru {
        return None;
    }
    Some(CoreType::List {
        elem: Box::new(CoreType::Decimal(Box::new(widest_decimal(ls)?))),
        max_len: 2,
    })
}
