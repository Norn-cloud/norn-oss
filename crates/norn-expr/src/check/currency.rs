use zen_expression::parser::Node;

use crate::{Type, ZenTypeEnv};

use super::guards::{CurrencyGuard, currency_guards};
use super::units::{self, Operand};
use super::{Checker, Rec, SUBJECT_VARIABLE, T};

impl Checker<'_> {
    fn resolve_alias(&self, alias: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find(|scope| scope.alias.as_deref() == Some(alias))
            .map(|scope| scope.id)
    }

    pub(super) fn currency_guards_of(&self, node: &Node<'_>, holds: bool) -> Vec<CurrencyGuard> {
        currency_guards(
            node,
            holds,
            &|alias| self.resolve_alias(alias),
            self.scopes.last().map(|scope| scope.id),
        )
    }

    fn static_singleton_currency(&self, path: &[String]) -> Option<String> {
        let (root, rest) = path.split_first()?;
        if let Some(scope_str) = root.strip_prefix("$scope:") {
            let scope_id: usize = scope_str.parse().ok()?;
            let scope = self.scopes.iter().find(|scope| scope.id == scope_id)?;
            return resolve_t_singleton_currency(self.env, &scope.element, rest);
        }
        let declared = if root == SUBJECT_VARIABLE {
            self.subject
                .or_else(|| self.env.variables().get(root.as_str()))
        } else {
            self.env.variables().get(root.as_str())
        }?;
        resolve_type_singleton_currency(self.env, declared, rest)
    }

    pub(super) fn narrow_currency_operand(
        &self,
        field_ty: &Type,
        target: Option<&Node<'_>>,
        ty: &mut T,
    ) {
        if !self.mode.is_exact() || self.currency_guards.is_empty() {
            return;
        }
        let Some((dim_path, per_unit)) = units::currency_source_parts(field_ty) else {
            return;
        };
        let mut currency_path = match target {
            Some(target) => {
                let Some(path) = units::instance_path(
                    target,
                    &|alias| self.resolve_alias(alias),
                    self.scopes.last().map(|scope| scope.id),
                ) else {
                    return;
                };
                path
            }
            None => Vec::new(),
        };
        currency_path.extend(dim_path.links.iter().map(|link| link.as_str().to_owned()));
        currency_path.push(dim_path.property.as_str().to_owned());
        let Some(currency_id) =
            units::narrow_currency(&currency_path, &self.currency_guards, &|path| {
                self.static_singleton_currency(path)
            })
        else {
            return;
        };
        let narrowed = match per_unit {
            Some(unit) => Operand::Rate(currency_id, unit.clone()),
            None => Operand::Money(currency_id),
        };
        replace_unresolved_operand(ty, &narrowed);
    }
}

fn resolve_type_singleton_currency<'a>(
    env: &'a ZenTypeEnv,
    mut ty: &'a Type,
    members: &[String],
) -> Option<String> {
    for member in members {
        while let Type::Optional(inner) = ty {
            ty = inner;
        }
        let Type::Record(record_name) = ty else {
            return None;
        };
        ty = &env.record(record_name)?.fields.get(member.as_str())?.ty;
    }
    while let Type::Optional(inner) = ty {
        ty = inner;
    }
    let Type::Enum { values } = ty else {
        return None;
    };
    units::singleton_currency(values)
}

fn resolve_t_singleton_currency(
    env: &ZenTypeEnv,
    mut ty: &T,
    members: &[String],
) -> Option<String> {
    let mut remaining = members;
    while let Some((head, tail)) = remaining.split_first() {
        while let T::Optional(inner) = ty {
            ty = inner;
        }
        match ty {
            T::Record(Rec::Env { name, .. }) => {
                let field_ty = &env.record(name)?.fields.get(head.as_str())?.ty;
                return resolve_type_singleton_currency(env, field_ty, tail);
            }
            T::Record(Rec::Literal(fields)) => {
                ty = fields.get(head.as_str())?;
                remaining = tail;
            }
            T::Null
            | T::Bool
            | T::Number(_)
            | T::Str(_)
            | T::Date
            | T::Timestamp
            | T::ParsedDate
            | T::ParsedTimestamp
            | T::List(_)
            | T::Optional(_) => return None,
        }
    }
    while let T::Optional(inner) = ty {
        ty = inner;
    }
    let T::Str(Some(values)) = ty else {
        return None;
    };
    if values.len() != 1 {
        return None;
    }
    let code = values.iter().next()?;
    units::is_iso_currency_code(code).then(|| code.clone())
}

fn replace_unresolved_operand(ty: &mut T, replacement: &Operand) {
    match ty {
        T::Number(slot) if matches!(slot, Operand::Unresolved) => {
            *slot = replacement.clone();
        }
        T::Optional(inner) | T::List(inner) => replace_unresolved_operand(inner, replacement),
        T::Null
        | T::Bool
        | T::Number(_)
        | T::Str(_)
        | T::Date
        | T::Timestamp
        | T::ParsedDate
        | T::ParsedTimestamp
        | T::Record(_) => {}
    }
}
