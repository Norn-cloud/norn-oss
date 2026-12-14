mod support;

mod finite;
use norn_ref::execute;
use serde_json::json;
use support::{bind, constant, dec, int, program};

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
