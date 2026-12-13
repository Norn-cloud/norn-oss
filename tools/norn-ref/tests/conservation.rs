mod support;

mod finite;
use norn_ref::{Rat, execute};
use serde_json::json;
use support::{bind, constant, dec, int, program};

#[test]
fn seeded_melt_preserves_fine_mass_and_weighted_assay() {
    let mut seed = 0x7f31_2a91_u64;
    let mut draw = |bound: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        i64::try_from((seed >> 24) % bound + 1).unwrap()
    };
    finite::check_property(0..128, |_| {
        let (w1, w2, a1, a2) = (draw(1000), draw(1000), draw(999), draw(999));
        let part = |w: i64, a: i64| {
            Rat::new(w.into(), 1)
                .unwrap()
                .checked_mul(Rat::new(a.into(), 1000).unwrap())
                .unwrap()
        };
        let fine = part(w1, a1).checked_add(part(w2, a2)).unwrap();
        let gross = Rat::new((w1 + w2).into(), 1).unwrap();
        let assay = fine.checked_div(gross).unwrap();
        assert_eq!(assay.checked_mul(gross).unwrap(), fine);

        let p = program(
            &[
                constant(0, &int(), "int", json!(w1)),
                constant(1, &int(), "int", json!(a1)),
                constant(2, &int(), "int", json!(w2)),
                constant(3, &int(), "int", json!(a2)),
                bind(4, &int(), json!({"kind":"bin","fun":"mul","lhs":0,"rhs":1})),
                bind(5, &int(), json!({"kind":"bin","fun":"mul","lhs":2,"rhs":3})),
                bind(6, &int(), json!({"kind":"bin","fun":"add","lhs":4,"rhs":5})),
                constant(7, &int(), "int", json!(1000)),
                bind(
                    8,
                    &dec(3),
                    json!({"kind":"div","num":6,"den":7,"rounding":"refuse","scale":3}),
                ),
            ],
            8,
        );
        let value = execute("eval-program", &p).unwrap();
        let milli = value["value"]
            .as_str()
            .unwrap()
            .replace('.', "")
            .parse()
            .unwrap();
        assert_eq!(Rat::new(milli, 1000).unwrap(), fine);
    });
}

#[test]
fn rounding_an_order_once_kills_the_per_line_rounding_mutant() {
    finite::check_property(2..=64, |lines| {
        // Each line contributes half a cent. The mutant rounds every line to even first.
        let calc = |n: i64| {
            let p = program(
                &[
                    constant(0, &int(), "int", json!(n)),
                    constant(1, &int(), "int", json!(200)),
                    bind(
                        2,
                        &dec(2),
                        json!({"kind":"div","num":0,"den":1,"rounding":"half_even",
                                      "scale":2}),
                    ),
                ],
                2,
            );
            let value = execute("eval-program", &p).unwrap();
            value["value"]
                .as_str()
                .unwrap()
                .replace('.', "")
                .parse::<i64>()
                .unwrap()
        };
        let expected = lines / 2 + i64::from(lines % 4 == 3);
        assert_eq!(calc(lines), expected);
        assert_ne!(calc(1) * lines, expected);
    });
}
