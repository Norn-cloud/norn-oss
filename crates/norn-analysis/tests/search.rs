use hegel::generators as gs;

use super::{AtMost, Model};

fn ints(lo: i64, hi: i64) -> hegel::generators::IntegerGenerator<i64> {
    gs::integers().min_value(lo).max_value(hi)
}

fn points(lower: &[i64], upper: &[i64]) -> Vec<Vec<i64>> {
    lower
        .iter()
        .zip(upper)
        .fold(vec![Vec::new()], |points, (&lower, &upper)| {
            points
                .iter()
                .flat_map(|point| {
                    (lower..=upper).map(move |value| {
                        let mut next = point.clone();
                        next.push(value);
                        next
                    })
                })
                .collect()
        })
}

#[hegel::test(cases())]
fn complete_search_matches_every_whole_number_plan(tc: hegel::TestCase) {
    let width = usize::try_from(tc.draw(ints(1, 4))).unwrap();
    let lower: Vec<i64> = (0..width).map(|_| tc.draw(ints(-3, 2))).collect();
    let upper: Vec<i64> = lower.iter().map(|low| low + tc.draw(ints(0, 4))).collect();
    let rows: Vec<AtMost> = (0..tc.draw(ints(0, 4)))
        .map(|_| AtMost {
            terms: (0..width)
                .map(|index| (index, tc.draw(ints(-5, 5))))
                .filter(|(_, factor)| *factor != 0)
                .collect(),
            bound: tc.draw(ints(-12, 12)),
        })
        .collect();
    let cost: Vec<i64> = (0..width).map(|_| tc.draw(ints(-9, 9))).collect();
    let dot = |terms: &[(usize, i64)], point: &[i64]| {
        terms
            .iter()
            .map(|(index, factor)| factor * point[*index])
            .sum::<i64>()
    };
    let expected = points(&lower, &upper)
        .into_iter()
        .filter(|point| rows.iter().all(|row| dot(&row.terms, point) <= row.bound))
        .map(|point| cost.iter().zip(&point).map(|(c, x)| c * x).sum::<i64>())
        .min();
    let model = Model {
        lower,
        upper,
        rows,
        cost,
    };
    let mut remaining = 10_000;
    let outcome = model.search(&mut remaining);
    assert!(outcome.complete);
    let actual = outcome.best.map(|point| {
        assert!(
            model
                .rows
                .iter()
                .all(|row| dot(&row.terms, &point) <= row.bound)
        );
        i64::try_from(model.value(&point).unwrap()).unwrap()
    });
    assert_eq!(actual, expected);
}

fn cases() -> hegel::Settings {
    use hegel::{Database::Disabled, HealthCheck::TooSlow};
    hegel::Settings::new()
        .test_cases(256)
        .database(Disabled)
        .suppress_health_check([TooSlow])
}
