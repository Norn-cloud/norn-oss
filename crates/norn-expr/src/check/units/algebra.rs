//! VAL-UNIT / VAL-RATE: pure bounded cancellation table.

/// Provenance for an interface-local `DecimalBinding` operand.
/// Two `Bound` operands share a concrete `(unit, scale)` only when they come
/// from the same declaring interface (`owner`), canonical runtime instance
/// (`instance`), and binding group (`group`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BoundScope {
    pub(crate) owner: String,
    pub(crate) instance: Vec<String>,
    pub(crate) group: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Operand<U, C> {
    Literal,
    LiteralZero,
    Dimensionless,
    Legacy,
    Quantity(U),
    Money(C),
    Rate(C, U),
    Bound(Option<BoundScope>),
    Unresolved,
}

fn same_bound(left: Option<&BoundScope>, right: Option<&BoundScope>) -> bool {
    matches!((left, right), (Some(a), Some(b)) if a == b)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    Add,
    Subtract,
    Multiply,
    Divide,
    Compare,
}

/// VAL-RATE: only matching currency and denominator identities cancel.
pub(crate) fn admit<U: Clone + Eq, C: Clone + Eq>(
    op: Operation,
    left: &Operand<U, C>,
    right: &Operand<U, C>,
) -> Option<(Operand<U, C>, Option<U>)> {
    use self::Operand::{
        Bound, Dimensionless, Legacy, Literal, LiteralZero, Money, Quantity, Rate, Unresolved,
    };
    if matches!(left, Unresolved) || matches!(right, Unresolved) {
        return None;
    }
    let mut inferred = None;
    let result = match op {
        _ if matches!(
            (left, right),
            (Legacy, Legacy | Literal | LiteralZero | Dimensionless)
                | (Literal | LiteralZero | Dimensionless, Legacy)
        ) =>
        {
            Legacy
        }
        Operation::Add | Operation::Subtract | Operation::Compare => {
            let value = match (left, right) {
                (LiteralZero, LiteralZero) => LiteralZero,
                (Quantity(unit), Literal | LiteralZero)
                | (Literal | LiteralZero, Quantity(unit)) => {
                    inferred = Some(unit.clone());
                    Quantity(unit.clone())
                }
                (Money(currency), LiteralZero) | (LiteralZero, Money(currency)) => {
                    Money(currency.clone())
                }
                (Rate(currency, unit), LiteralZero) | (LiteralZero, Rate(currency, unit)) => {
                    Rate(currency.clone(), unit.clone())
                }
                (Bound(scope), LiteralZero) | (LiteralZero, Bound(scope)) => Bound(scope.clone()),
                (Bound(a), Bound(b)) if same_bound(a.as_ref(), b.as_ref()) => Bound(a.clone()),
                (Bound(_), _) | (_, Bound(_)) => return None,
                (Literal | LiteralZero | Dimensionless, Literal | LiteralZero | Dimensionless) => {
                    Dimensionless
                }
                _ if left == right => left.clone(),
                _ => return None,
            };
            if op == Operation::Compare {
                Dimensionless
            } else {
                value
            }
        }
        Operation::Multiply => match (left, right) {
            (Rate(currency, unit), Quantity(other_unit))
            | (Quantity(other_unit), Rate(currency, unit))
                if unit == other_unit =>
            {
                Money(currency.clone())
            }
            (Quantity(unit), Literal | LiteralZero | Dimensionless)
            | (Literal | LiteralZero | Dimensionless, Quantity(unit)) => Quantity(unit.clone()),
            (Money(currency), Literal | LiteralZero | Dimensionless)
            | (Literal | LiteralZero | Dimensionless, Money(currency)) => Money(currency.clone()),
            (Rate(currency, unit), Literal | LiteralZero | Dimensionless)
            | (Literal | LiteralZero | Dimensionless, Rate(currency, unit)) => {
                Rate(currency.clone(), unit.clone())
            }
            (Literal | LiteralZero | Dimensionless, Literal | LiteralZero | Dimensionless) => {
                Dimensionless
            }
            _ => return None,
        },
        Operation::Divide => match (left, right) {
            (Money(currency), Quantity(unit)) => Rate(currency.clone(), unit.clone()),
            (Quantity(unit), Quantity(other_unit)) if unit == other_unit => Dimensionless,
            (Money(currency), Money(other_currency)) if currency == other_currency => Dimensionless,
            (Rate(currency, unit), Rate(other_currency, other_unit))
                if currency == other_currency && unit == other_unit =>
            {
                Dimensionless
            }
            (Quantity(unit), Literal | LiteralZero | Dimensionless) => Quantity(unit.clone()),
            (Money(currency), Literal | LiteralZero | Dimensionless) => Money(currency.clone()),
            (Rate(currency, unit), Literal | LiteralZero | Dimensionless) => {
                Rate(currency.clone(), unit.clone())
            }
            (Literal | LiteralZero | Dimensionless, Literal | LiteralZero | Dimensionless) => {
                Dimensionless
            }
            _ => return None,
        },
    };
    Some((result, inferred))
}
pub(crate) fn join<U: Clone + Eq, C: Clone + Eq>(
    left: &Operand<U, C>,
    right: &Operand<U, C>,
) -> Option<Operand<U, C>> {
    if matches!(left, Operand::Unresolved) || matches!(right, Operand::Unresolved) {
        return None;
    }
    if let (Operand::Bound(a), Operand::Bound(b)) = (left, right) {
        return same_bound(a.as_ref(), b.as_ref()).then(|| Operand::Bound(a.clone()));
    }
    if let (Operand::Bound(scope), Operand::LiteralZero)
    | (Operand::LiteralZero, Operand::Bound(scope)) = (left, right)
    {
        return Some(Operand::Bound(scope.clone()));
    }
    if matches!(left, Operand::Bound(_)) || matches!(right, Operand::Bound(_)) {
        return None;
    }
    if left == right {
        return Some(left.clone());
    }
    match (left, right) {
        (Operand::Quantity(unit), Operand::LiteralZero)
        | (Operand::LiteralZero, Operand::Quantity(unit)) => {
            return Some(Operand::Quantity(unit.clone()));
        }
        (Operand::Money(currency), Operand::LiteralZero)
        | (Operand::LiteralZero, Operand::Money(currency)) => {
            return Some(Operand::Money(currency.clone()));
        }
        (Operand::Rate(currency, unit), Operand::LiteralZero)
        | (Operand::LiteralZero, Operand::Rate(currency, unit)) => {
            return Some(Operand::Rate(currency.clone(), unit.clone()));
        }
        (Operand::Literal, Operand::LiteralZero) | (Operand::LiteralZero, Operand::Literal) => {
            return Some(Operand::Literal);
        }
        _ => {}
    }
    if matches!(
        (left, right),
        (
            Operand::Legacy,
            Operand::Literal | Operand::LiteralZero | Operand::Dimensionless
        ) | (
            Operand::Literal | Operand::LiteralZero | Operand::Dimensionless,
            Operand::Legacy
        )
    ) {
        return Some(Operand::Legacy);
    }
    matches!(
        (left, right),
        (
            Operand::Literal | Operand::LiteralZero | Operand::Dimensionless,
            Operand::Literal | Operand::LiteralZero | Operand::Dimensionless
        )
    )
    .then_some(Operand::Dimensionless)
}
pub(crate) fn admit_sum<U: Clone + Eq, C: Clone + Eq>(
    operand: &Operand<U, C>,
) -> Option<Operand<U, C>> {
    if matches!(operand, Operand::Bound(_) | Operand::Unresolved) {
        return None;
    }
    admit(Operation::Add, operand, operand).map(|(result, _)| result)
}
pub(crate) fn admit_rounding<U: Clone, C: Clone>(operand: &Operand<U, C>) -> Option<Operand<U, C>> {
    match operand {
        Operand::Bound(_) | Operand::Unresolved => None,
        Operand::Literal
        | Operand::LiteralZero
        | Operand::Dimensionless
        | Operand::Legacy
        | Operand::Quantity(_)
        | Operand::Money(_)
        | Operand::Rate(_, _) => Some(operand.clone()),
    }
}
pub(crate) fn destination<U: Clone + Eq, C: Clone + Eq>(
    found: &Operand<U, C>,
    expected: &Operand<U, C>,
) -> bool {
    if matches!(expected, Operand::Unresolved) || matches!(found, Operand::Unresolved) {
        return false;
    }
    if matches!(expected, Operand::Bound(_)) || matches!(found, Operand::Bound(_)) {
        return join(found, expected).is_some();
    }
    matches!(found, Operand::Literal | Operand::LiteralZero)
        || matches!((found, expected), (Operand::Dimensionless, Operand::Legacy))
        || join(found, expected).is_some()
}

/// VAL-RATE, exhaustive over identity domains derived from types (`EnumIter`).
///
/// `admit` observes unit and currency identities only through `Clone` and
/// `Eq`, so two identities per kind realise every equal/unequal outcome it can
/// branch on; every rate, quantity and rate pair over them is checked.
#[cfg(test)]
mod tests {
    use super::{Operand, Operation, admit};
    use strum::IntoEnumIterator;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumIter)]
    enum Unit {
        Kilogram,
        Litre,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumIter)]
    enum Currency {
        Egp,
        Usd,
    }

    fn identities() -> impl Iterator<Item = (Currency, Unit)> {
        Currency::iter().flat_map(|currency| Unit::iter().map(move |unit| (currency, unit)))
    }

    #[test]
    fn val_rate_only_matching_identities_cancel() {
        crate::check_property(identities(), |(currency, unit)| {
            let rate: Operand<Unit, Currency> = Operand::Rate(currency, unit);
            for other_unit in Unit::iter() {
                let quantity = Operand::Quantity(other_unit);
                let money = (unit == other_unit).then_some((Operand::Money(currency), None));
                assert_eq!(admit(Operation::Multiply, &rate, &quantity), money);
                assert_eq!(admit(Operation::Multiply, &quantity, &rate), money);
            }
            for (other_currency, other_unit) in identities() {
                let other = Operand::Rate(other_currency, other_unit);
                let same = currency == other_currency && unit == other_unit;
                for op in [Operation::Add, Operation::Subtract, Operation::Compare] {
                    assert_eq!(admit(op, &rate, &other).is_some(), same, "{op:?}");
                }
                assert!(admit(Operation::Multiply, &rate, &other).is_none());
            }
            assert!(admit(Operation::Divide, &Operand::Dimensionless, &rate).is_none());
        });
        let zero = Operand::<Unit, Currency>::LiteralZero;
        let qty = Operand::Quantity(Unit::Kilogram);
        let mon = Operand::Money(Currency::Usd);
        let rate = Operand::Rate(Currency::Usd, Unit::Kilogram);
        let bnd = Operand::Bound(Some(super::BoundScope {
            owner: "M".into(),
            instance: vec!["self".into()],
            group: "g".into(),
        }));
        for typed in [&qty, &mon, &rate, &bnd] {
            for op in [Operation::Add, Operation::Subtract, Operation::Compare] {
                let want = if op == Operation::Compare {
                    Operand::Dimensionless
                } else {
                    typed.clone()
                };
                assert_eq!(admit(op, typed, &zero).map(|x| x.0), Some(want.clone()));
                assert_eq!(admit(op, &zero, typed).map(|x| x.0), Some(want));
            }
            assert_eq!(super::join(typed, &zero), Some(typed.clone()));
            assert_eq!(super::join(&zero, typed), Some(typed.clone()));
        }
        assert_eq!(
            admit(Operation::Add, &zero, &zero),
            Some((zero.clone(), None))
        );
        assert_eq!(
            admit(Operation::Subtract, &zero, &zero),
            Some((zero.clone(), None))
        );
        for scalar in [&Operand::Literal, &zero, &Operand::Dimensionless] {
            for typed in [&qty, &mon, &rate] {
                let exp = Some((typed.clone(), None));
                assert_eq!(admit(Operation::Multiply, typed, scalar), exp);
                assert_eq!(admit(Operation::Multiply, scalar, typed), exp);
                assert_eq!(admit(Operation::Divide, typed, scalar), exp);
            }
        }
        let mon2 = Operand::Money(Currency::Egp);
        let rate2 = Operand::Rate(Currency::Egp, Unit::Kilogram);
        for (lhs, rhs, ok) in [
            (&mon, &mon, true),
            (&mon, &mon2, false),
            (&rate, &rate, true),
            (&rate, &rate2, false),
        ] {
            let exp = ok.then_some((Operand::Dimensionless, None));
            assert_eq!(admit(Operation::Divide, lhs, rhs), exp);
        }
    }
}
