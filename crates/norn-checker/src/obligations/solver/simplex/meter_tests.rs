use norn_core::TurnFuel;

use crate::residual_slicer::{Certificate, LinearInequality};

use super::{SimplexVerdict, fm_farkas, simplex_farkas};

fn row(coefficients: &[i64], constant: i64) -> LinearInequality {
    LinearInequality {
        coefficients: coefficients.to_vec(),
        constant,
    }
}

fn infeasible_system() -> Vec<LinearInequality> {
    vec![row(&[1, 0], -3), row(&[-1, 1], -1), row(&[0, -1], 2)]
}

fn feasible_system() -> Vec<LinearInequality> {
    vec![row(&[1, 0], -1), row(&[-1, 1], 0), row(&[0, -1], 5)]
}

fn unit_cert(len: usize) -> Certificate {
    Certificate::FarkasLra {
        multipliers: vec!["1".to_owned(); len],
    }
}

#[test]
fn simplex_farkas_meters_infeasible_and_aborts_on_short_budget() -> Result<(), &'static str> {
    let rows = infeasible_system();
    let expected = unit_cert(rows.len());

    let mut generous = TurnFuel::new(10_000);
    match simplex_farkas(2, &rows, &mut generous) {
        SimplexVerdict::Infeasible(cert) => assert_eq!(cert, expected),
        SimplexVerdict::Feasible | SimplexVerdict::Aborted => {
            return Err("expected infeasible simplex verdict");
        }
    }
    assert!(generous.charge(0).is_ok());
    let spent = generous.spent();
    assert!(spent > 1);

    let mut zero = TurnFuel::new(0);
    assert!(matches!(
        simplex_farkas(2, &rows, &mut zero),
        SimplexVerdict::Aborted
    ));
    assert!(zero.charge(0).is_err());

    let mut short = TurnFuel::new(spent.saturating_sub(1));
    assert!(matches!(
        simplex_farkas(2, &rows, &mut short),
        SimplexVerdict::Aborted
    ));
    assert!(short.charge(0).is_err());

    let mut exact = TurnFuel::new(spent);
    match simplex_farkas(2, &rows, &mut exact) {
        SimplexVerdict::Infeasible(cert) => assert_eq!(cert, expected),
        SimplexVerdict::Feasible | SimplexVerdict::Aborted => {
            return Err("expected infeasible simplex verdict at exact budget");
        }
    }
    assert!(exact.charge(0).is_ok());
    assert_eq!(exact.remaining(), 0);
    Ok(())
}

#[test]
fn simplex_farkas_meters_feasible_and_empty_inputs() {
    let rows = feasible_system();

    let mut generous = TurnFuel::new(10_000);
    assert!(matches!(
        simplex_farkas(2, &rows, &mut generous),
        SimplexVerdict::Feasible
    ));
    assert!(generous.charge(0).is_ok());
    let spent = generous.spent();
    assert!(spent > 1);

    let mut zero = TurnFuel::new(0);
    assert!(matches!(
        simplex_farkas(2, &rows, &mut zero),
        SimplexVerdict::Aborted
    ));
    assert!(zero.charge(0).is_err());

    let mut short = TurnFuel::new(spent.saturating_sub(1));
    assert!(matches!(
        simplex_farkas(2, &rows, &mut short),
        SimplexVerdict::Aborted
    ));
    assert!(short.charge(0).is_err());

    let mut empty_zero = TurnFuel::new(0);
    assert!(matches!(
        simplex_farkas(2, &[], &mut empty_zero),
        SimplexVerdict::Aborted
    ));
    assert!(empty_zero.charge(0).is_err());

    let mut empty_ok = TurnFuel::new(1);
    assert!(matches!(
        simplex_farkas(2, &[], &mut empty_ok),
        SimplexVerdict::Feasible
    ));
    assert!(empty_ok.charge(0).is_ok());
}

#[test]
fn fm_farkas_meters_infeasible_and_aborts_on_short_budget() {
    let rows = infeasible_system();
    let expected = unit_cert(rows.len());

    let mut generous = TurnFuel::new(10_000);
    assert_eq!(fm_farkas(2, &rows, &mut generous), Some(expected.clone()));
    assert!(generous.charge(0).is_ok());
    let spent = generous.spent();
    assert!(spent > 1);

    let mut zero = TurnFuel::new(0);
    assert!(fm_farkas(2, &rows, &mut zero).is_none());
    assert!(zero.charge(0).is_err());

    let mut short = TurnFuel::new(spent.saturating_sub(1));
    assert!(fm_farkas(2, &rows, &mut short).is_none());
    assert!(short.charge(0).is_err());

    let mut exact = TurnFuel::new(spent);
    assert_eq!(fm_farkas(2, &rows, &mut exact), Some(expected));
    assert!(exact.charge(0).is_ok());
    assert_eq!(exact.remaining(), 0);
}

#[test]
fn fm_farkas_distinguishes_feasible_from_exhausted() {
    let rows = feasible_system();

    let mut generous = TurnFuel::new(10_000);
    assert!(fm_farkas(2, &rows, &mut generous).is_none());
    assert!(generous.charge(0).is_ok());
    let spent = generous.spent();
    assert!(spent > 1);

    let mut zero = TurnFuel::new(0);
    assert!(fm_farkas(2, &rows, &mut zero).is_none());
    assert!(zero.charge(0).is_err());

    let mut short = TurnFuel::new(spent.saturating_sub(1));
    assert!(fm_farkas(2, &rows, &mut short).is_none());
    assert!(short.charge(0).is_err());
}
