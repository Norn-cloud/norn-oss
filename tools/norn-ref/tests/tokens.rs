mod support;

use norn_ref::execute;
use serde_json::{Value, json};
use support::{bind, constant, int, program};

fn run(req: &Value) -> Result<Value, String> {
    execute("eval-program", req).map_err(|e| e.code().to_owned())
}

fn text(max: usize) -> Value {
    json!({"kind":"text","maxBytes":max})
}

fn list(elem: &Value, max: usize) -> Value {
    json!({"kind":"list","maxLen":max,"elem":elem})
}

fn tokens(id: u32, ty: &Value, text: u32, (count, bytes): (u32, u32)) -> Value {
    bind(
        id,
        ty,
        json!({"kind":"tokens","text":text,"maxCount":count,"maxBytes":bytes}),
    )
}

fn request(tail: &[Value], result: u32, input: Value, fuel: u64) -> Value {
    let mut lets = vec![bind(0, &text(64), json!({"kind":"param","param":0}))];
    lets.extend_from_slice(tail);
    let mut body = program(&lets, result);
    body["params"] = json!([{"name":"s","ty":text(64)}]);
    json!({"program":body,"input":{"s":input},"fuel":fuel})
}

#[test]
fn maximal_ascii_alphanumeric_runs_in_order_truncated_once_and_fuelled() {
    let wide = list(&text(256), 256);
    let cases: [(&str, (u32, u32), &Value, Result<Value, &str>); 14] = [
        (
            "héllo wörld_42-x9",
            (8, 8),
            &wide,
            Ok(json!(["h", "llo", "w", "rld", "42", "x9"])),
        ),
        (
            "abc\u{a0}def\u{2014}12\u{663}4\u{1f600}Z",
            (8, 8),
            &wide,
            Ok(json!(["abc", "def", "12", "4", "Z"])),
        ),
        ("abcdef gh", (8, 3), &wide, Ok(json!(["abc", "gh"]))),
        ("a b c d", (2, 8), &wide, Ok(json!(["a", "b"]))),
        ("a1-B2", (256, 256), &wide, Ok(json!(["a1", "B2"]))),
        ("  --  ", (8, 8), &wide, Ok(json!([]))),
        ("", (8, 8), &wide, Ok(json!([]))),
        ("abc", (0, 8), &wide, Ok(json!([]))),
        ("abc", (8, 0), &wide, Ok(json!([]))),
        ("abc", (0, 0), &wide, Ok(json!([]))),
        ("abc", (8, 8), &list(&text(2), 8), Err("text-too-long")),
        ("abc def", (8, 8), &list(&text(2), 1), Err("list-too-long")),
        ("abc def", (8, 2), &list(&text(2), 1), Err("list-too-long")),
        ("ab cd", (1, 2), &list(&text(2), 1), Ok(json!(["ab"]))),
    ];
    for (input, caps, out, want) in cases {
        let req = |fuel| request(&[tokens(1, out, 0, caps)], 1, json!(input), fuel);
        let ok = want.is_ok();
        assert_eq!(
            run(&req(4)),
            want.map(|v| json!({"value":v,"fuelUsed":4}))
                .map_err(str::to_owned),
            "{input:?} {caps:?}"
        );
        if ok {
            assert_eq!(run(&req(3)), Err("out-of-fuel".to_owned()), "{input:?}");
        }
    }
    for (input, want) in [
        (json!(5), "string"),
        (json!("x".repeat(65)), "text-too-long"),
    ] {
        let req = request(&[tokens(1, &wide, 0, (8, 8))], 1, input, 4);
        assert_eq!(run(&req), Err(want.to_owned()));
    }
}

#[test]
fn inferred_list_type_is_bounded_by_caps_and_source_text() {
    let huge = list(&text(1 << 20), 10_000);
    let concat = bind(2, &huge, json!({"kind":"list-concat","lhs":1,"rhs":1}));
    let req = |fuel| {
        let tail = [tokens(1, &huge, 0, (2, 3)), concat.clone()];
        request(&tail, 2, json!("abcd ef gh"), fuel)
    };
    let value = json!(["abc", "ef", "abc", "ef"]);
    assert_eq!(run(&req(11)), Ok(json!({"value":value,"fuelUsed":11})));
    assert_eq!(run(&req(10)), Err("out-of-fuel".to_owned()));
}

#[test]
fn refuses_caps_operands_outputs_and_wire_shapes_in_live_and_dormant_branches() {
    let out = list(&text(8), 8);
    let opt = json!({"kind":"option","inner":out});
    let base = |extra: Value, result: u32| {
        let mut body = program(
            &[
                bind(0, &text(64), json!({"kind":"param","param":0})),
                bind(1, &int(), json!({"kind":"param","param":1})),
                constant(2, &json!({"kind":"bool"}), "bool", json!(false)),
                extra,
            ],
            result,
        );
        body["params"] = json!([{"name":"s","ty":text(64)},{"name":"n","ty":int()}]);
        run(&json!({"program":body,"input":{"s":"ab cd","n":1}}))
    };
    let cases: [(&Value, u32, (u32, u32), Result<Value, &str>); 9] = [
        (&out, 0, (256, 256), Ok(json!(["ab", "cd"]))),
        (&out, 0, (257, 0), Err("type")),
        (&out, 0, (0, 257), Err("type")),
        (&out, 0, (257, 257), Err("type")),
        (&out, 6, (1, 1), Err("unbound")),
        (&out, 1, (1, 1), Err("type")),
        (&list(&int(), 8), 0, (1, 1), Err("type")),
        (&text(8), 0, (1, 1), Err("type")),
        (&opt, 0, (1, 1), Err("type")),
    ];
    for (ty, src, caps, want) in cases {
        let fuelled = |v: Result<Value, &str>, used: u64| {
            v.map(|value| json!({"value":value,"fuelUsed":used}))
                .map_err(str::to_owned)
        };
        assert_eq!(base(tokens(9, ty, src, caps), 9), fuelled(want.clone(), 6));
        let dormant = json!({"kind":"if","cond":2,
            "then":{"lets":[tokens(7, ty, src, caps)],"result":7},
            "otherwise":{"lets":[],"result":1}});
        assert_eq!(
            base(bind(9, &int(), dormant), 9),
            fuelled(want.map(|_| json!(1)), 4)
        );
    }
    for op in [
        json!({"kind":"tokens","text":0,"mode":"alnum","maxCount":1,"maxBytes":1}),
        json!({"kind":"tokens","text":0,"maxCount":1}),
        json!({"kind":"tokens","text":0,"maxCount":-1,"maxBytes":1}),
        json!({"kind":"tokens","text":0,"maxCount":1,"maxBytes":"1"}),
        json!({"kind":"tokens","text":0,"max_count":1,"maxBytes":1}),
    ] {
        assert_eq!(base(bind(9, &out, op), 9), Err("invalid-ir".to_owned()));
    }
}
