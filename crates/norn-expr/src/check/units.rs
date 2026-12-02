//! VAL-UNIT / VAL-RATE: bounded numeric dimensions, without implicit conversion.
use std::collections::{BTreeMap, BTreeSet};

use crate::{RecordType, Type, ZenTypeEnv, env::TypeEnvVersion};
use norn_ir::canonical::{CanonicalJsonError, JsonValue};
use norn_ir::{InterfaceDef, PropertyType, UnitRef, metric::DimensionPath};
use zen_expression::parser::Node;

mod algebra;
pub(super) use algebra::{
    BoundScope, Operation, admit, admit_rounding, admit_sum, destination, join,
};

/// Resolved currency identity for `Money` and `Rate` operands.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum CurrencyId {
    /// Fixed 3-letter ISO-4217 code (singleton `currencySource` or narrowed by
    /// an explicit literal-code guard such as `obs.currency == "EGP"`).
    Code(String),
    /// Dynamic currency-source path proven equal to another path by an
    /// explicit equality guard (`obs.currency == payout.currency`),
    /// canonicalized to the representative path of its equivalence class.
    Symbolic(Vec<String>),
}

pub(super) type Operand = algebra::Operand<UnitRef, CurrencyId>;

pub(super) fn literal(value: &crate::Number) -> Operand {
    if value.as_str() == "0" {
        Operand::LiteralZero
    } else {
        Operand::Literal
    }
}

pub(super) fn bound_operand(
    owner: Option<&str>,
    instance: Option<Vec<String>>,
    group: &str,
) -> Operand {
    Operand::Bound(owner.zip(instance).map(|(owner, instance)| BoundScope {
        owner: owner.to_owned(),
        instance,
        group: group.to_owned(),
    }))
}

pub(super) fn decimal_binding_group(mut ty: &Type) -> Option<&str> {
    while let Type::Optional(inner) = ty {
        ty = inner;
    }
    match ty {
        Type::DecimalBinding { group } => Some(group.as_str()),
        Type::Bool
        | Type::Text { .. }
        | Type::Integer
        | Type::Decimal { .. }
        | Type::Number
        | Type::Timestamp { .. }
        | Type::Date
        | Type::Duration
        | Type::Enum { .. }
        | Type::Json
        | Type::Record(_)
        | Type::List(_)
        | Type::Optional(_) => None,
    }
}

pub(super) fn instance_path(
    node: &Node<'_>,
    resolve_alias: &impl Fn(&str) -> Option<usize>,
    innermost_scope: Option<usize>,
) -> Option<Vec<String>> {
    match node {
        Node::Parenthesized(inner) => instance_path(inner, resolve_alias, innermost_scope),
        Node::Identifier(name) => Some(vec![match resolve_alias(name) {
            Some(id) => format!("$scope:{id}"),
            None => (*name).to_owned(),
        }]),
        Node::Pointer => innermost_scope.map(|id| vec![format!("$scope:{id}")]),
        Node::Member { node, property } => {
            let Node::String(key) = property else {
                return None;
            };
            let mut path = instance_path(node, resolve_alias, innermost_scope)?;
            path.push((*key).to_owned());
            Some(path)
        }
        Node::Null
        | Node::Bool(_)
        | Node::Number(_)
        | Node::String(_)
        | Node::TemplateString(_)
        | Node::Array(_)
        | Node::Object(_)
        | Node::Assignments { .. }
        | Node::Closure { .. }
        | Node::Root
        | Node::Slice { .. }
        | Node::Interval { .. }
        | Node::Conditional { .. }
        | Node::Unary { .. }
        | Node::Binary { .. }
        | Node::FunctionCall { .. }
        | Node::MethodCall { .. }
        | Node::Error { .. } => None,
    }
}

pub(super) fn strip_scope_operand(operand: &mut Operand, scope_id: usize) {
    let tag = format!("$scope:{scope_id}");
    match operand {
        Operand::Bound(Some(bound))
            if bound.instance.first().map(String::as_str) == Some(tag.as_str()) =>
        {
            *operand = Operand::Bound(None);
        }
        Operand::Money(CurrencyId::Symbolic(path))
        | Operand::Rate(CurrencyId::Symbolic(path), _)
            if path.first().map(String::as_str) == Some(tag.as_str()) =>
        {
            *operand = Operand::Unresolved;
        }
        Operand::Literal
        | Operand::LiteralZero
        | Operand::Dimensionless
        | Operand::Legacy
        | Operand::Quantity(_)
        | Operand::Money(_)
        | Operand::Rate(_, _)
        | Operand::Bound(_)
        | Operand::Unresolved => {}
    }
}

pub(crate) fn collect_decimal_binding_owners(
    interfaces: &BTreeMap<&str, &InterfaceDef>,
    intersections: &BTreeMap<String, BTreeSet<String>>,
    records: &BTreeMap<String, RecordType>,
) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for (name, def) in interfaces {
        let Ok(lineage) =
            crate::env::interface_lineage(def, |parent| interfaces.get(parent.as_str()).copied())
        else {
            continue;
        };
        let mut owners: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for definition in lineage {
            for property in &definition.properties {
                let next = matches!(property.property_type, PropertyType::DecimalBinding { .. })
                    .then_some(definition.name.as_str());
                owners
                    .entry(property.id.as_str())
                    .and_modify(|existing| {
                        if *existing != next {
                            *existing = None;
                        }
                    })
                    .or_insert(next);
            }
        }
        for (field, declaring) in owners {
            if let Some(declaring) = declaring {
                out.insert(((*name).to_owned(), field.to_owned()), declaring.to_owned());
            }
        }
    }
    for (inter_name, members) in intersections {
        let mut owners: BTreeMap<&str, Option<String>> = BTreeMap::new();
        for member in members {
            let Some(record) = records.get(member) else {
                continue;
            };
            for field in record.fields.keys() {
                let next = out.get(&(member.clone(), field.clone())).cloned();
                owners
                    .entry(field.as_str())
                    .and_modify(|existing| {
                        if *existing != next {
                            *existing = None;
                        }
                    })
                    .or_insert(next);
            }
        }
        for (field, declaring) in owners {
            if let Some(declaring) = declaring {
                out.insert((inter_name.clone(), field.to_owned()), declaring);
            }
        }
    }
    out
}

pub(crate) fn check_v1_canonical_compatibility(
    records: &BTreeMap<String, RecordType>,
    variables: &BTreeMap<String, Type>,
    owners: &BTreeMap<(String, String), String>,
) -> Result<(), CanonicalJsonError> {
    let is_rate = |mut ty: &Type| {
        while let Type::List(inner) | Type::Optional(inner) = ty {
            ty = inner;
        }
        matches!(
            ty,
            Type::Decimal {
                per_unit: Some(_),
                ..
            }
        )
    };
    let has_rate = variables.values().any(is_rate)
        || records
            .values()
            .flat_map(|record| record.fields.values())
            .any(|field| is_rate(&field.ty));
    if has_rate {
        return Err(CanonicalJsonError::Serialize {
            message: "Rate requires norn.expr.env/2".to_owned(),
        });
    }
    let is_binding = |mut ty: &Type| {
        while let Type::List(inner) | Type::Optional(inner) = ty {
            ty = inner;
        }
        matches!(ty, Type::DecimalBinding { .. })
    };
    let has_binding = !owners.is_empty()
        || variables.values().any(is_binding)
        || records
            .values()
            .flat_map(|record| record.fields.values())
            .any(|field| is_binding(&field.ty));
    if has_binding {
        return Err(CanonicalJsonError::Serialize {
            message: "DecimalBinding requires norn.expr.env/2".to_owned(),
        });
    }
    Ok(())
}

pub(crate) fn with_decimal_binding_owners(
    mut value: JsonValue,
    version: TypeEnvVersion,
    owners: &BTreeMap<(String, String), String>,
) -> JsonValue {
    if version != TypeEnvVersion::V3 || owners.is_empty() {
        return value;
    }
    let mut by_record: BTreeMap<String, BTreeMap<String, JsonValue>> = BTreeMap::new();
    for ((record, field), owner) in owners {
        by_record
            .entry(record.clone())
            .or_default()
            .insert(field.clone(), JsonValue::String(owner.clone()));
    }
    let serialized = JsonValue::Object(
        by_record
            .into_iter()
            .map(|(record, fields)| (record, JsonValue::Object(fields)))
            .collect(),
    );
    if let JsonValue::Object(map) = &mut value {
        map.insert("decimalBindingOwners".to_owned(), serialized);
    }
    value
}

pub(super) fn exact_type(mut ty: &Type) -> bool {
    while let Type::Optional(inner) | Type::List(inner) = ty {
        ty = inner;
    }
    matches!(ty, Type::Decimal { .. } | Type::DecimalBinding { .. })
}

pub(super) fn expected_exact_type<'a>(ty: &'a Type, env: &'a ZenTypeEnv) -> bool {
    let mut pending = vec![ty];
    let mut visited = BTreeSet::new();
    while let Some(ty) = pending.pop() {
        if exact_type(ty) {
            return true;
        }
        let mut names = Vec::new();
        ty.records(&mut names);
        for name in names {
            if visited.insert(name.clone())
                && let Some(record) = env.record(&name)
            {
                pending.extend(record.fields.values().map(|field| &field.ty));
            }
        }
    }
    false
}

pub(crate) fn decimal_destination(mut ty: &Type) -> Option<PropertyType> {
    while let Type::Optional(inner) = ty {
        ty = inner;
    }
    let Type::Decimal {
        scale,
        unit,
        rounding,
        currency_source,
        per_unit,
    } = ty
    else {
        return None;
    };
    Some(PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::Undeclared {},
        scale: norn_ir::WholeNumber(*scale),
        unit: unit.clone(),
        rounding: Some(*rounding),
        currency_source: currency_source.clone(),
        per_unit: per_unit.clone(),
        unit_source: Vec::new(),
    })
}

pub(crate) fn validate_exact_environment(env: &ZenTypeEnv, prefix: &str) -> Result<(), String> {
    for (name, record) in env
        .records()
        .iter()
        .filter(|(name, _)| name.starts_with(prefix))
    {
        for field in record.fields.values() {
            let mut ty = &field.ty;
            while let Type::Optional(inner) | Type::List(inner) = ty {
                ty = inner;
            }
            if let Type::Decimal {
                unit,
                currency_source,
                per_unit,
                ..
            } = ty
                && matches!(
                    declared(
                        env,
                        Some(name),
                        unit.as_ref(),
                        currency_source.as_ref(),
                        per_unit.as_ref()
                    ),
                    Operand::Unresolved
                )
            {
                return Err("exact currency requires a fixed singleton currencySource and compatible Decimal bindings".into());
            }
        }
    }
    Ok(())
}

pub(super) fn declared(
    env: &ZenTypeEnv,
    owner: Option<&str>,
    unit: Option<&UnitRef>,
    source: Option<&DimensionPath>,
    per: Option<&UnitRef>,
) -> Operand {
    match (unit, source, per) {
        (Some(u), None, None) => Operand::Quantity(u.clone()),
        (None, None, None) => Operand::Dimensionless,
        (None, Some(path), per) => currency(env, owner, path).map_or(Operand::Unresolved, |c| {
            let id = CurrencyId::Code(c);
            match per {
                Some(u) => Operand::Rate(id, u.clone()),
                None => Operand::Money(id),
            }
        }),
        _ => Operand::Unresolved,
    }
}

pub(super) fn is_iso_currency_code(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|c| c.is_ascii_uppercase())
}

pub(super) fn singleton_currency(values: &[String]) -> Option<String> {
    let [code] = values else {
        return None;
    };
    is_iso_currency_code(code).then(|| code.clone())
}

pub(super) fn currency_source_parts(mut ty: &Type) -> Option<(&DimensionPath, Option<&UnitRef>)> {
    while let Type::Optional(inner) | Type::List(inner) = ty {
        ty = inner;
    }
    match ty {
        Type::Decimal {
            unit: None,
            currency_source: Some(path),
            per_unit,
            ..
        } => Some((path, per_unit.as_ref())),
        Type::Bool
        | Type::Text { .. }
        | Type::Integer
        | Type::Decimal { .. }
        | Type::DecimalBinding { .. }
        | Type::Number
        | Type::Timestamp { .. }
        | Type::Date
        | Type::Duration
        | Type::Enum { .. }
        | Type::Json
        | Type::Record(_)
        | Type::List(_)
        | Type::Optional(_) => None,
    }
}

/// Resolve a dynamic `currencySource` path under active equality guards.
///
/// Returns `Some(CurrencyId::Code(code))` when the path's guard equivalence
/// class pins one unique 3-letter ISO-4217 code (via a literal guard such as
/// `obs.currency == "EGP"` or a static singleton currency field equated to it).
/// Returns `Some(CurrencyId::Symbolic(rep))` when the path is equated to at
/// least one other path (`obs.currency == payout.currency`) with no concrete
/// code; `rep` is the deterministic canonical representative of the class.
/// Returns `None` (fail closed to `Operand::Unresolved`) when unguarded or
/// when active guards imply contradictory ISO currency codes.
pub(super) fn narrow_currency(
    currency_path: &[String],
    guards: &[super::guards::CurrencyGuard],
    static_singleton: &impl Fn(&[String]) -> Option<String>,
) -> Option<CurrencyId> {
    if guards.is_empty() {
        return None;
    }
    let mut class: BTreeSet<Vec<String>> = BTreeSet::from([currency_path.to_vec()]);
    let mut concrete_codes: BTreeSet<String> = BTreeSet::new();
    let mut touched = false;
    let mut changed = true;
    while changed {
        changed = false;
        for guard in guards {
            match guard {
                super::guards::CurrencyGuard::EqualsCode { path, code } => {
                    if class.contains(path) {
                        touched = true;
                        concrete_codes.insert(code.clone());
                    }
                }
                super::guards::CurrencyGuard::EqualPaths { left, right } => {
                    if class.contains(left) {
                        touched = true;
                        if class.insert(right.clone()) {
                            changed = true;
                        }
                    }
                    if class.contains(right) {
                        touched = true;
                        if class.insert(left.clone()) {
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    if !touched {
        return None;
    }
    for member_path in &class {
        if let Some(code) = static_singleton(member_path) {
            concrete_codes.insert(code);
        }
    }
    match concrete_codes.len() {
        1 => concrete_codes.into_iter().next().map(CurrencyId::Code),
        0 if class.len() >= 2 => class.into_iter().next().map(CurrencyId::Symbolic),
        _ => None,
    }
}

fn currency(env: &ZenTypeEnv, owner: Option<&str>, path: &DimensionPath) -> Option<String> {
    fn record_currency<'a>(
        env: &'a ZenTypeEnv,
        mut record: &'a str,
        path: &DimensionPath,
    ) -> Option<String> {
        for link in &path.links {
            let Type::Record(next) = &env.record(record)?.fields.get(link.as_str())?.ty else {
                return None;
            };
            record = next;
        }
        let Type::Enum { values } = &env.record(record)?.fields.get(path.property.as_str())?.ty
        else {
            return None;
        };
        singleton_currency(values)
    }
    if let Some(owner) = owner {
        return record_currency(env, owner, path);
    }
    let mut candidates = Vec::new();
    if path.links.is_empty()
        && let Some(Type::Enum { values }) = env.variables().get(path.property.as_str())
    {
        let code = singleton_currency(values)?;
        candidates.push(code);
    }
    for name in ["input", "self"] {
        if let Some(Type::Record(record)) = env.variables().get(name)
            && let Some(c) = record_currency(env, record, path)
        {
            candidates.push(c);
        }
    }
    let first = candidates.first()?;
    candidates.iter().all(|c| c == first).then(|| first.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn grams() -> UnitRef {
        UnitRef {
            system: norn_ir::UnitSystem::Ucum,
            code: "g".into(),
        }
    }
    #[test]
    fn val_rate_matches_currency_and_denominator_and_refuses_other_compounds() {
        let quantity = Operand::Quantity(grams());
        let usd = Operand::Money(CurrencyId::Code("USD".into()));
        let rate = Operand::Rate(CurrencyId::Code("USD".into()), grams());
        assert_eq!(admit(Operation::Multiply, &rate, &quantity).unwrap().0, usd);
        assert_eq!(admit(Operation::Divide, &usd, &quantity).unwrap().0, rate);
        assert!(admit(Operation::Multiply, &rate, &rate).is_none());
        assert!(
            admit(
                Operation::Add,
                &rate,
                &Operand::Rate(CurrencyId::Code("EUR".into()), grams())
            )
            .is_none()
        );
        assert!(
            admit(
                Operation::Multiply,
                &rate,
                &Operand::Quantity(UnitRef {
                    code: "mg".into(),
                    ..grams()
                })
            )
            .is_none()
        );
        assert!(admit(Operation::Add, &quantity, &Operand::Dimensionless).is_none());
        assert_eq!(
            admit(Operation::Compare, &quantity, &Operand::Literal)
                .unwrap()
                .1,
            Some(grams())
        );
        assert_eq!(
            admit(Operation::Compare, &quantity, &Operand::LiteralZero)
                .unwrap()
                .1,
            Some(grams())
        );
        assert!(
            admit(
                Operation::Compare,
                &Operand::Unresolved,
                &Operand::LiteralZero
            )
            .is_none()
        );
        assert!(admit_sum(&Operand::Unresolved).is_none());
        assert!(admit_rounding(&Operand::Unresolved).is_none());
        assert_eq!(admit_sum(&quantity), Some(quantity.clone()));
        assert_eq!(admit_sum(&usd), Some(usd.clone()));
        assert_eq!(admit_sum(&rate), Some(rate.clone()));
        assert_eq!(admit_rounding(&quantity), Some(quantity));
        assert_eq!(admit_rounding(&usd), Some(usd));
        assert_eq!(admit_rounding(&rate), Some(rate));
        assert_eq!(
            admit_rounding(&Operand::Dimensionless),
            Some(Operand::Dimensionless)
        );
        assert_eq!(admit_rounding(&Operand::Literal), Some(Operand::Literal));
        assert_eq!(
            admit_rounding(&Operand::LiteralZero),
            Some(Operand::LiteralZero)
        );
        assert_eq!(admit_rounding(&Operand::Legacy), Some(Operand::Legacy));
    }

    #[test]
    fn bound_scope_enforces_owner_instance_group_sum_and_rounding() {
        let quantity = Operand::Quantity(grams());
        let bound_conv_self = Operand::Bound(Some(BoundScope {
            owner: "core.Conversion".into(),
            instance: vec!["self".into()],
            group: "conversion".into(),
        }));
        let bound_conv_other_instance = Operand::Bound(Some(BoundScope {
            owner: "core.Conversion".into(),
            instance: vec!["self".into(), "other".into()],
            group: "conversion".into(),
        }));
        let bound_conv_other_owner = Operand::Bound(Some(BoundScope {
            owner: "other.Conversion".into(),
            instance: vec!["self".into()],
            group: "conversion".into(),
        }));
        let bound_conv_other_group = Operand::Bound(Some(BoundScope {
            owner: "core.Conversion".into(),
            instance: vec!["self".into()],
            group: "volume".into(),
        }));
        let bound_unknown = Operand::Bound(None);

        assert_eq!(
            admit(Operation::Add, &bound_conv_self, &bound_conv_self),
            Some((bound_conv_self.clone(), None))
        );
        assert_eq!(
            admit(Operation::Subtract, &bound_conv_self, &bound_conv_self),
            Some((bound_conv_self.clone(), None))
        );
        assert_eq!(
            admit(Operation::Compare, &bound_conv_self, &bound_conv_self),
            Some((Operand::Dimensionless, None))
        );
        assert_eq!(
            join(&bound_conv_self, &bound_conv_self),
            Some(bound_conv_self.clone())
        );
        assert!(destination(&bound_conv_self, &bound_conv_self));
        assert!(admit(Operation::Multiply, &bound_conv_self, &bound_conv_self).is_none());
        assert!(admit(Operation::Divide, &bound_conv_self, &bound_conv_self).is_none());

        for bound in [&bound_conv_self, &bound_unknown] {
            assert_eq!(
                admit(Operation::Compare, bound, &Operand::LiteralZero),
                Some((Operand::Dimensionless, None))
            );
            assert_eq!(
                admit(Operation::Compare, &Operand::LiteralZero, bound),
                Some((Operand::Dimensionless, None))
            );
            assert!(admit(Operation::Compare, bound, &Operand::Literal).is_none());
            assert!(admit(Operation::Compare, bound, &Operand::Dimensionless).is_none());
            assert!(admit(Operation::Compare, bound, &quantity).is_none());
            assert!(admit(Operation::Add, bound, &Operand::LiteralZero).is_none());
            assert!(admit(Operation::Subtract, bound, &Operand::LiteralZero).is_none());
            assert!(admit(Operation::Multiply, bound, &Operand::LiteralZero).is_none());
            assert!(admit(Operation::Divide, bound, &Operand::Literal).is_none());
            assert!(join(bound, &Operand::LiteralZero).is_none());
            assert!(join(&Operand::LiteralZero, bound).is_none());
            assert!(!destination(&Operand::LiteralZero, bound));
            assert!(!destination(&Operand::Literal, bound));
            assert!(!destination(bound, &Operand::Dimensionless));
            assert!(!destination(bound, &Operand::Legacy));
            assert!(!destination(bound, &quantity));
            assert!(admit_sum(bound).is_none());
            assert!(admit_rounding(bound).is_none());
        }
        for (a, b) in [
            (&bound_conv_self, &bound_conv_other_instance),
            (&bound_conv_self, &bound_conv_other_owner),
            (&bound_conv_self, &bound_conv_other_group),
            (&bound_conv_self, &bound_unknown),
            (&bound_unknown, &bound_unknown),
        ] {
            for op in [
                Operation::Add,
                Operation::Subtract,
                Operation::Multiply,
                Operation::Divide,
                Operation::Compare,
            ] {
                assert!(
                    admit(op, a, b).is_none(),
                    "{op:?} must refuse {a:?} & {b:?}"
                );
            }
            assert!(join(a, b).is_none());
            assert!(!destination(a, b));
        }
    }

    #[test]
    fn variable_currency_fallback_enforces_iso_4217_uppercase_code() {
        let path = DimensionPath {
            links: Vec::new(),
            property: norn_ir::PropertyId("currency".to_owned()),
        };
        let valid = ZenTypeEnv::input_only(BTreeMap::new(), crate::EnvOptions::default())
            .unwrap()
            .bind_operand(
                "currency",
                Type::Enum {
                    values: vec!["USD".to_owned()],
                },
            )
            .unwrap();
        assert_eq!(currency(&valid, None, &path), Some("USD".to_owned()));

        for invalid_code in ["usd", "US", "USDD", "not-a-currency"] {
            let env = ZenTypeEnv::input_only(BTreeMap::new(), crate::EnvOptions::default())
                .unwrap()
                .bind_operand(
                    "currency",
                    Type::Enum {
                        values: vec![invalid_code.to_owned()],
                    },
                )
                .unwrap();
            assert_eq!(currency(&env, None, &path), None, "{invalid_code}");
        }
    }

    #[test]
    fn narrow_currency_resolves_guarded_codes_and_symbolic_classes_and_fails_closed() {
        use super::super::guards::CurrencyGuard;

        let obs = vec!["obs".to_owned(), "currency".to_owned()];
        let payout = vec!["payout".to_owned(), "currency".to_owned()];
        let other = vec!["other".to_owned(), "currency".to_owned()];
        let no_static = |_: &[String]| None;
        let payout_egp = |path: &[String]| (path == payout.as_slice()).then(|| "EGP".to_owned());

        assert_eq!(narrow_currency(&obs, &[], &no_static), None);

        let eq_code = [CurrencyGuard::EqualsCode {
            path: obs.clone(),
            code: "EGP".to_owned(),
        }];
        assert_eq!(
            narrow_currency(&obs, &eq_code, &no_static),
            Some(CurrencyId::Code("EGP".to_owned()))
        );
        assert_eq!(narrow_currency(&other, &eq_code, &no_static), None);

        let eq_paths = [CurrencyGuard::EqualPaths {
            left: obs.clone(),
            right: payout.clone(),
        }];
        assert_eq!(
            narrow_currency(&obs, &eq_paths, &payout_egp),
            Some(CurrencyId::Code("EGP".to_owned()))
        );
        assert_eq!(
            narrow_currency(&obs, &eq_paths, &no_static),
            Some(CurrencyId::Symbolic(obs.clone()))
        );
        assert_eq!(
            narrow_currency(&payout, &eq_paths, &no_static),
            Some(CurrencyId::Symbolic(obs.clone()))
        );
        assert_eq!(narrow_currency(&other, &eq_paths, &no_static), None);

        let conflicting = [
            CurrencyGuard::EqualsCode {
                path: obs.clone(),
                code: "EGP".to_owned(),
            },
            CurrencyGuard::EqualsCode {
                path: obs.clone(),
                code: "USD".to_owned(),
            },
        ];
        assert_eq!(narrow_currency(&obs, &conflicting, &no_static), None);
    }
}
