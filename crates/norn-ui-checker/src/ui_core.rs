//! Typed [`CoreProgram`] admission, structural path inspection, literal
//! extraction, and `ActionIR` [`Schema`] conformance for Ring-1 UI checks.

use std::collections::BTreeMap;

use norn_core::{Abs, AdmittedCore, CoreEnv, Totality, admit_core};
use norn_expr::schema::Schema;
use norn_expr::{Type, ZenTypeEnv, check_core_reads, core_type_matches};
use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, ReadSource};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

/// Static fuel budget for admitting one UI expression program.
#[must_use]
pub(crate) fn ui_core_budget() -> u64 {
    norn_ir::ResourceLimitProfile::norn_limits_v1()
        .decide
        .fuel_units
}

/// Admit `program` structurally under the `input` root alias and the UI fuel budget
/// without checking read types against a [`ZenTypeEnv`].
pub(crate) fn admit_ui_structure(program: &CoreProgram) -> Result<AdmittedCore, Vec<String>> {
    if !program.params.is_empty() {
        return Err(vec!["UI Core program cannot declare parameters".to_owned()]);
    }
    let core_env = CoreEnv {
        aliases: BTreeMap::from([("input".to_owned(), ReadSource::Input)]),
        budget: ui_core_budget(),
    };
    let core = admit_core(program.clone(), &core_env).map_err(|error| vec![error.to_string()])?;
    if let Totality::Fallible { kinds, over_budget } = core.totality() {
        return Err(vec![format!(
            "UI Core program must be total within its fuel budget (worst-case fuel {}, budget {}, over_budget {over_budget}, possible traps {kinds:?})",
            core.report().cost_bound,
            core.budget()
        )]);
    }
    Ok(core)
}

/// Admit `program` against `env` under the `input` root alias and the UI fuel budget.
pub(crate) fn admit_ui_program(
    program: &CoreProgram,
    env: &ZenTypeEnv,
) -> Result<AdmittedCore, Vec<String>> {
    let core = admit_ui_structure(program)?;
    check_core_reads(&core, env, false).map_err(|error| vec![error])?;
    Ok(core)
}

/// Admit `program` against `env` and verify its result type matches `expected`.
pub(crate) fn check_ui_program(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    expected: &Type,
) -> Result<AdmittedCore, Vec<String>> {
    let core = admit_ui_program(program, env)?;
    if *expected == Type::Bool {
        if core.range() != &Abs::Bool {
            return Err(vec!["Core program must produce a Boolean".to_owned()]);
        }
        return Ok(core);
    }
    if *expected != Type::Json {
        let Some(actual) = result_core_type(program) else {
            return Err(vec!["Core program result binding is missing".to_owned()]);
        };
        if !ui_type_matches(actual, expected, env) {
            return Err(vec![format!(
                "Core program produces {actual:?}, incompatible with expected type `{expected}`"
            )]);
        }
    }
    Ok(core)
}

fn ui_type_matches(actual: &CoreType, expected: &Type, env: &ZenTypeEnv) -> bool {
    if core_type_matches(actual, expected, env, false) {
        return true;
    }
    if let Type::Optional(inner) = expected {
        return ui_type_matches(actual, inner, env);
    }
    false
}

/// Declared [`CoreType`] of `program`'s body result binding.
#[must_use]
pub(crate) fn result_core_type(program: &CoreProgram) -> Option<&CoreType> {
    program
        .body
        .lets
        .iter()
        .find(|binding| binding.id == program.body.result)
        .map(|binding| &binding.ty)
}

/// Constant literal if `program` is a pure single-constant program with no params or tables.
#[must_use]
pub(crate) fn const_literal(program: &CoreProgram) -> Option<&Literal> {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return None;
    }
    let [only] = program.body.lets.as_slice() else {
        return None;
    };
    if only.id != program.body.result {
        return None;
    }
    if let Op::Const { value } = &only.op {
        Some(value)
    } else {
        None
    }
}

/// Whether `program` constructs the empty list `[]`.
#[must_use]
pub(crate) fn is_empty_list(program: &CoreProgram) -> bool {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return false;
    }
    let [only] = program.body.lets.as_slice() else {
        return false;
    };
    only.id == program.body.result && matches!(&only.op, Op::List { items } if items.is_empty())
}

/// Extract a direct `input.<segment>...` field chain from `program`.
///
/// Recognizes `norn_ir::direct_input_column`, single `Read { alias: "input" }`
/// with hops, and linear `Read` followed by `Op::Field` projections with no
/// other operations.
#[must_use]
pub(crate) fn direct_input_path(program: &CoreProgram) -> Option<Vec<&str>> {
    if let Some(column) = norn_ir::direct_input_column(program) {
        return Some(vec![column]);
    }
    if !program.params.is_empty() || !program.tables.is_empty() || program.body.lets.is_empty() {
        return None;
    }
    let mut path = Vec::new();
    let mut prev: Option<ValueId> = None;
    for binding in &program.body.lets {
        if prev.is_none()
            && let Op::Read { path: read } = &binding.op
            && read.alias == "input"
        {
            for hop in &read.hops {
                path.push(hop.as_str());
            }
            path.push(read.property.as_str());
            prev = Some(binding.id);
        } else if let Some(parent) = prev
            && let Op::Field { record, field } = &binding.op
            && *record == parent
        {
            path.push(field.as_str());
            prev = Some(binding.id);
        } else {
            return None;
        }
    }
    (prev == Some(program.body.result)).then_some(path)
}

/// If `program` directly reads `input.draft.<name>`, return `name`.
#[must_use]
pub(crate) fn direct_draft_member(program: &CoreProgram) -> Option<&str> {
    let path = direct_input_path(program)?;
    match path.as_slice() {
        ["draft", name] => Some(*name),
        _ => None,
    }
}

/// Visit every [`Let`] binding in `program`, including nested `If`, `Fold`, and match arms.
pub(crate) fn each_binding(program: &CoreProgram, visitor: &mut impl FnMut(&Let)) {
    fn visit_block(block: &Block, visitor: &mut impl FnMut(&Let)) {
        for binding in &block.lets {
            visitor(binding);
            if let Op::If {
                then, otherwise, ..
            } = &binding.op
            {
                visit_block(then, visitor);
                visit_block(otherwise, visitor);
            } else if let Op::Fold { step, .. } = &binding.op {
                visit_block(step, visitor);
            }
        }
    }

    visit_block(&program.body, visitor);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit_block(guard, visitor);
            }
            visit_block(&arm.body, visitor);
        }
    }
}

/// Check that a typed Core program result conforms to an `ActionIR` closed JSON [`Schema`],
/// resolving nested `Op::Const`, `Op::Record`, and `Op::List` bindings in `program.body`.
pub(crate) fn program_matches_schema(
    program: &CoreProgram,
    actual: &CoreType,
    schema: &Schema,
    path: &str,
) -> Result<(), String> {
    let bindings: BTreeMap<ValueId, &Let> = program
        .body
        .lets
        .iter()
        .map(|binding| (binding.id, binding))
        .collect();
    match_schema_node(
        actual,
        Some((&bindings, program.body.result)),
        None,
        schema,
        path,
    )
}

/// Check that a typed Core result conforms to an `ActionIR` closed JSON [`Schema`].
#[cfg(test)]
pub(crate) fn core_type_matches_schema(
    actual: &CoreType,
    literal: Option<&Literal>,
    schema: &Schema,
    path: &str,
) -> Result<(), String> {
    match_schema_node(actual, None, literal, schema, path)
}

fn match_schema_node(
    actual: &CoreType,
    node: Option<(&BTreeMap<ValueId, &Let>, ValueId)>,
    explicit_literal: Option<&Literal>,
    schema: &Schema,
    path: &str,
) -> Result<(), String> {
    if matches!(schema, Schema::Json) {
        return Ok(());
    }
    let binding = node.and_then(|(bindings, id)| bindings.get(&id).copied());
    let literal = explicit_literal.or_else(|| {
        if let Some(Op::Const { value }) = binding.map(|item| &item.op) {
            Some(value)
        } else {
            None
        }
    });
    if matches!(literal, Some(Literal::None)) {
        return match schema {
            Schema::Null | Schema::Nullable(_) => Ok(()),
            Schema::Object { .. }
            | Schema::Array(_)
            | Schema::String(_)
            | Schema::Integer
            | Schema::Number
            | Schema::Decimal(_)
            | Schema::Boolean
            | Schema::Json => Err(format!(
                "{path} produces null, incompatible with ActionIR schema {schema:?}"
            )),
        };
    }
    if let CoreType::Option { inner } = actual {
        return match schema {
            Schema::Nullable(expected) => match_schema_node(inner, None, None, expected, path),
            Schema::Object { .. }
            | Schema::Array(_)
            | Schema::String(_)
            | Schema::Integer
            | Schema::Number
            | Schema::Decimal(_)
            | Schema::Boolean
            | Schema::Null
            | Schema::Json => Err(format!(
                "{path} may be null but the ActionIR schema is non-nullable"
            )),
        };
    }
    if let Schema::Nullable(expected) = schema {
        return match_schema_node(actual, node, literal, expected, path);
    }
    match (actual, schema) {
        (
            CoreType::Record { members },
            Schema::Object {
                properties,
                required,
            },
        ) => {
            if let Some(extra) = members.keys().find(|name| !properties.contains_key(*name)) {
                return Err(format!(
                    "{path} constructs undeclared ActionIR object member {extra:?}"
                ));
            }
            if let Some(missing) = required.iter().find(|name| !members.contains_key(*name)) {
                return Err(format!(
                    "{path} omits required ActionIR object member {missing:?}"
                ));
            }
            let record_fields = if let Some(Op::Record { fields }) = binding.map(|item| &item.op) {
                Some(fields)
            } else {
                None
            };
            for (name, member_ty) in members {
                if let Some(expected) = properties.get(name) {
                    let field_node = node.and_then(|(bindings, _)| {
                        record_fields
                            .and_then(|fields| fields.get(name).copied())
                            .map(|id| (bindings, id))
                    });
                    match_schema_node(
                        member_ty,
                        field_node,
                        None,
                        expected,
                        &format!("{path}/{name}"),
                    )?;
                }
            }
            Ok(())
        }
        (CoreType::List { elem, .. }, Schema::Array(expected)) => {
            if let (Some((bindings, _)), Some(Op::List { items })) = (node, binding.map(|b| &b.op))
            {
                for item_id in items {
                    let item_ty = bindings
                        .get(item_id)
                        .map_or_else(|| elem.as_ref(), |item| &item.ty);
                    match_schema_node(
                        item_ty,
                        Some((bindings, *item_id)),
                        None,
                        expected,
                        &format!("{path}/*"),
                    )?;
                }
                return Ok(());
            }
            match_schema_node(elem, None, None, expected, &format!("{path}/*"))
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
            if let Some(Literal::Text(value) | Literal::Enum(value)) = literal {
                if allowed.contains(value) {
                    Ok(())
                } else {
                    Err(format!(
                        "{path} produces undeclared string value {value:?}; allowed values are {allowed:?}"
                    ))
                }
            } else {
                Err(format!(
                    "{path} is unconstrained text but ActionIR requires one of the declared string values"
                ))
            }
        }
        (CoreType::Enum { values }, Schema::String(Some(allowed))) => {
            if values.iter().all(|value| allowed.contains(value)) {
                Ok(())
            } else {
                Err(format!(
                    "{path} produces string values {values:?} outside ActionIR values {allowed:?}"
                ))
            }
        }
        (CoreType::Text { .. }, decimal @ Schema::Decimal(_)) => {
            if let Some(Literal::Text(text) | Literal::Enum(text)) = literal {
                decimal
                    .decode_action_input(norn_ir::RuntimeValue::String(text.clone()), path)
                    .map(|_value| ())
                    .map_err(|error| error.reason)
            } else {
                Ok(())
            }
        }
        (CoreType::Enum { values }, decimal @ Schema::Decimal(_)) => {
            for text in values {
                decimal
                    .decode_action_input(norn_ir::RuntimeValue::String(text.clone()), path)
                    .map_err(|error| error.reason)?;
            }
            Ok(())
        }
        (CoreType::Decimal(_) | CoreType::Quantity(_), Schema::Integer) => Err(format!(
            "{path} has no proof of an integer value; use a direct Integer input or exact integer literal"
        )),
        (actual_ty, expected) => Err(format!(
            "{path} produces {actual_ty:?}, incompatible with ActionIR schema {expected:?}"
        )),
    }
}
