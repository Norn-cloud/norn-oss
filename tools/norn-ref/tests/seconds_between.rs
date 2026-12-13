mod support;

use norn_ref::execute;
use serde_json::{Value, json};
use support::{bind, constant, dec, int, program};

const WIDE: &str = "79228162514264337593.543950335";
const MAX_MANTISSA: i128 = (1 << 96) - 1;

fn run(req: &Value) -> Result<Value, String> {
    execute("eval-program", req).map_err(|e| e.code().to_owned())
}

fn instant() -> Value {
    json!({"kind":"instant"})
}

fn wide() -> Value {
    json!({"kind":"decimal","scale":9,"lo":format!("-{WIDE}"),"hi":WIDE})
}

fn between(id: u32, ty: &Value, from: u32, to: u32) -> Value {
    bind(
        id,
        ty,
        json!({"kind":"seconds-between","from":from,"to":to}),
    )
}

fn request(out: &Value, from: &str, to: &str, fuel: u64) -> Value {
    let param = |id: u32| bind(id, &instant(), json!({"kind":"param","param":id}));
    let mut body = program(&[param(0), param(1), between(2, out, 0, 1)], 2);
    body["params"] = json!([{"name":"from","ty":instant()},{"name":"to","ty":instant()}]);
    json!({"program":body,"input":{"from":from,"to":to},"fuel":fuel})
}

#[test]
fn signed_exact_nanosecond_difference_at_scale_nine() {
    let (min, max) = (i128::MIN.to_string(), i128::MAX.to_string());
    let (edge, past) = (MAX_MANTISSA.to_string(), (MAX_MANTISSA + 1).to_string());
    let cases: [(&Value, &str, &str, Result<String, &str>); 14] = [
        (
            &dec(9),
            "1970-01-01T00:00:00.000000001Z",
            "1970-01-01T00:00:00Z",
            Ok("-0.000000001".into()),
        ),
        (
            &dec(9),
            "2025-03-09T05:00:00Z",
            "2025-03-09T05:00:01Z",
            Ok("1.000000000".into()),
        ),
        (
            &dec(9),
            "2024-02-29T12:00:00Z",
            "2024-02-29T12:00:00Z",
            Ok("0.000000000".into()),
        ),
        (
            &dec(9),
            "2025-01-01T12:00:01.5Z",
            "2025-01-01T12:00:00.25Z",
            Ok("-1.250000000".into()),
        ),
        (
            &dec(9),
            "0001-01-01T00:00:00Z",
            "9999-12-31T23:59:59.999999999Z",
            Ok("315537897599.999999999".into()),
        ),
        (
            &dec(9),
            "9999-12-31T23:59:59.999999999Z",
            "0001-01-01T00:00:00Z",
            Ok("-315537897599.999999999".into()),
        ),
        (&wide(), &min, "1", Err("overflow")),
        (&wide(), "-1", &max, Err("overflow")),
        (&wide(), &max, &min, Err("overflow")),
        (&wide(), "0", &edge, Ok(WIDE.into())),
        (&wide(), &edge, "0", Ok(format!("-{WIDE}"))),
        (&wide(), "0", &past, Err("overflow")),
        (&wide(), &past, "0", Err("overflow")),
        (&dec(9), "0", &edge, Err("out-of-range")),
    ];
    for (out, from, to, want) in cases {
        let req = request(out, from, to, 3);
        let ok = want.is_ok();
        assert_eq!(
            run(&req),
            want.map(|v| json!({"value":v,"fuelUsed":3}))
                .map_err(str::to_owned),
            "{from} -> {to}"
        );
        if ok {
            assert_eq!(
                run(&request(out, from, to, 2)),
                Err("out-of-fuel".to_owned())
            );
        }
    }
}

#[test]
fn refuses_unbound_and_mistyped_operands_and_outputs_in_live_and_dormant_branches() {
    let date = json!({"kind":"date"});
    let opt_instant = json!({"kind":"option","inner":instant()});
    let opt_dec = json!({"kind":"option","inner":dec(9)});
    let quantity = json!({"kind":"quantity","amount":{"kind":"decimal","scale":9,"lo":"-1","hi":"1"},"unit":{"system":"ucum","code":"s"}});
    let params = [instant(), date, int(), opt_instant];
    let mut lets: Vec<Value> = (0..4)
        .zip(&params)
        .map(|(id, ty)| bind(id, ty, json!({"kind":"param","param":id})))
        .collect();
    lets.push(constant(4, &json!({"kind":"bool"}), "bool", json!(false)));
    let names = ["t", "d", "n", "o"];
    let decls: Vec<Value> = names
        .iter()
        .zip(&params)
        .map(|(name, ty)| json!({"name":name,"ty":ty}))
        .collect();
    let input = json!({"t":"0","d":"2025-01-01","n":1,"o":null});
    let req = |extra: Value, result: u32| {
        let mut all = lets.clone();
        all.push(extra);
        let mut body = program(&all, result);
        body["params"] = json!(decls);
        run(&json!({"program":body,"input":input}))
    };
    for (out, from, to, want) in [
        (dec(9), 0, 0, Ok(json!("0.000000000"))),
        (opt_dec, 0, 0, Ok(json!("0.000000000"))),
        (dec(9), 0, 8, Err("unbound")),
        (dec(9), 8, 0, Err("unbound")),
        (dec(9), 1, 0, Err("type")),
        (dec(9), 0, 2, Err("type")),
        (dec(9), 3, 0, Err("type")),
        (int(), 0, 0, Err("type")),
        (instant(), 0, 0, Err("type")),
        (quantity, 0, 0, Err("type")),
    ] {
        let fuelled = |v: Result<Value, &str>| {
            v.map(|value| json!({"value":value,"fuelUsed":6}))
                .map_err(str::to_owned)
        };
        assert_eq!(req(between(9, &out, from, to), 9), fuelled(want.clone()));
        let dormant = json!({"kind":"if","cond":4,
            "then":{"lets":[between(7, &out, from, to)],"result":7},
            "otherwise":{"lets":[],"result":2}});
        assert_eq!(
            req(bind(9, &int(), dormant), 9),
            fuelled(want.map(|_| json!(1)))
        );
    }
}
