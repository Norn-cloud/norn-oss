use norn_authoring::{
    BoundedVfs, EnvelopeOptions, VfsLimits, extract_relative_module_specifiers, format_source, v2,
};

#[test]
fn v2_accepted_fixture_compiles_envelopes_and_renders_client() {
    let source = include_str!("fixtures/v2/accepted.ts");
    let out = v2::compile_source("/app/accepted.ts", source, &v2::Options::default()).unwrap();
    let v2::Outcome::Ok(compiled) = out else {
        panic!("expected accepted.ts to compile cleanly");
    };
    let envelopes = v2::envelopes(&compiled, &EnvelopeOptions::default()).unwrap();
    assert_ne!(envelopes.len(), 0);
}

#[test]
fn format_and_import_extraction_preserve_v2_module_semantics() {
    let source = "import { Norn } from '@norn/authoring/v2'\nimport { x } from './helper'\nexport const a=1;\n";
    let formatted = format_source("/app/mod.ts", source).unwrap();
    assert!(formatted.contains("from '@norn/authoring/v2'"));
    assert_eq!(
        extract_relative_module_specifiers(source, "mod.ts"),
        vec!["./helper".to_owned()]
    );
}

#[test]
fn first_token_controls_punctuation_and_statement_boundaries() {
    for (source, expected) in [
        (
            "export const item={a:1,b:2};",
            "export const item = { a: 1, b: 2 }\n",
        ),
        (
            "const x:number=1;\nif(x) run();",
            "const x: number = 1\nif (x) run()\n",
        ),
        ("const x=1; const y=2;", "const x = 1; const y = 2\n"),
        ("call();\n(next)();", "call();\n(next)()\n"),
        ("call();\n[1].map(f);", "call();\n[1].map(f)\n"),
        ("call();\nnext();", "call()\nnext()\n"),
        ("type Result={id:number};", "type Result = { id:number }\n"),
    ] {
        let formatted = format_source("/app/punctuation.ts", source).unwrap();
        assert_eq!(formatted, expected);
        assert_eq!(
            format_source("/app/punctuation.ts", &formatted).unwrap(),
            formatted
        );
    }
}

#[test]
fn formatter_preserves_boundaries_before_expression_continuations() {
    let path = "/app/boundary.ts";
    for next in [
        "<Foo>bar",
        "*bar",
        ".bar",
        "=bar",
        "?.bar",
        ">bar",
        "+bar",
        "-bar",
        "/x/.test(bar)",
        "`bar`",
        "? x : y",
        ",bar",
        "&& bar",
        "??= bar",
    ] {
        let source = format!("foo();\n{next};");
        let formatted = format_source(path, &source).unwrap();
        assert!(
            formatted.starts_with("foo();\n"),
            "{source:?} became {formatted:?}"
        );
    }
    let comment = "foo();\n/* next statement */ <Foo>bar;";
    assert!(
        format_source(path, comment)
            .unwrap()
            .starts_with("foo();\n")
    );
    assert_eq!(format_source(path, "foo();\nbar;").unwrap(), "foo()\nbar\n");
}

#[test]
fn arrow_spacing_reaches_a_fixed_point_across_line_breaks() {
    for (source, expected) in [
        ("const f = a=>a", "const f = a => a\n"),
        ("const f = a =>/* note */a", "const f = a => /* note */a\n"),
        ("const f = a =>  \t\r\n  a", "const f = a =>\n  a\n"),
        (
            "const rule = (a) =>\n  a.ready ===\n  (a.x === 1 || a.x === 2)",
            "const rule = (a) =>\n  a.ready ===\n  (a.x === 1 || a.x === 2)\n",
        ),
    ] {
        let formatted = format_source("/app/rule.ts", source).unwrap();
        assert_eq!(formatted, expected);
        assert_eq!(
            format_source("/app/rule.ts", &formatted).unwrap(),
            formatted
        );
    }
}

#[test]
fn bounded_vfs_rejects_traversal_and_enforces_limits() {
    let mut vfs = BoundedVfs::new(VfsLimits {
        max_files: 1,
        ..VfsLimits::default()
    });
    assert!(vfs.add_file("/../escape.ts", "").is_err());
    assert!(vfs.add_file("/a.ts", "export const a = 1").is_ok());
    assert!(vfs.add_file("/b.ts", "export const b = 2").is_err());
    assert!(vfs.quota_breached());
}

#[test]
fn review_uses_the_action_contract_and_a_declared_evidence_property() -> Result<(), String> {
    let source = include_str!("fixtures/v2/dx/review.ts");
    let compile = |text: &str| {
        v2::compile_source("/app/review.ts", text, &v2::Options::default())
            .map_err(|e| format!("{e:?}"))
    };
    let v2::Outcome::Ok(output) = compile(source)? else {
        return Err("review fixture rejected".into());
    };
    let artifacts = v2::envelopes(&output, &EnvelopeOptions::default())?;
    let mapping = artifacts
        .iter()
        .find_map(|doc| doc.pointer("/payload/extensions/norn.v2~11.0.0/action/review"))
        .ok_or("missing review mapping")?;
    assert_eq!(mapping["keys"]["payment"]["predicate"], "reference");
    assert_eq!(mapping["subjectType"], "sample.Scan");
    let client = v2::render_client(&artifacts, "review.ts")?;
    assert!(client.contains(r#"RowCount<"sample.Payment">"#));
    assert!(client.contains(r#""rowType":"sample.Payment""#));
    assert!(client.contains(r#""reviewSubject":"sample.Scan""#));
    for invalid in [
        source.replace("graphProperty: \"graph\"", "graphProperty: \"missing\""),
        source.replace("keys: { payment:", "keys: { unknown:"),
        source.replace("inputs: { amount:", "inputs: { other:"),
    ] {
        assert!(matches!(compile(&invalid)?, v2::Outcome::Err { .. }));
    }
    Ok(())
}

#[test]
fn enum_text_comparisons_are_exact_and_do_not_widen_writes() -> Result<(), String> {
    let source = include_str!("fixtures/v2/dx/typing.ts").replace("{ Norn,", "{ E, Norn,");
    let compare = |expr: &str| source.replace(r#"ticket.note === "hold""#, expr);
    let compile = |text: &str| {
        v2::compile_source("/ticket.ts", text, &v2::Options::default())
            .map_err(|e| format!("{e:?}"))
    };
    for expr in [
        "ticket.note === ticket.grade",
        "ticket.grade !== ticket.note",
        "E.eq<string>(ticket.grade, ticket.note)",
        "E.ne<string>(ticket.note, ticket.grade)",
    ] {
        assert!(
            matches!(compile(&compare(expr))?, v2::Outcome::Ok(_)),
            "{expr}"
        );
    }
    for text in [
        compare("ticket.grade < ticket.note"),
        compare(r#"ticket.grade === "typo""#),
        compare(r#"ticket.grade !== E.text("c")"#),
        compare("ticket.grade === ticket.note")
            .replace("maxBytes: 32", "maxBytes: 1")
            .replace(r#""a""#, r#""aa""#)
            .replace(r#""b""#, r#""bb""#),
        source.replace("score: null", "grade: ticket.note"),
        source.replace("score: null", "note: ticket.grade"),
    ] {
        assert!(
            matches!(compile(&text)?, v2::Outcome::Err { diagnostics } if diagnostics.iter().any(|d| d.code == "NORN-V2-TYPE")),
            "{text}"
        );
    }
    Ok(())
}

#[test]
fn inferred_inputs_are_independent_of_write_order() -> Result<(), String> {
    let source = include_str!("fixtures/v2/dx/review.ts");
    for writes in [
        "allocated: ctx.input.amount, available: ctx.input.amount",
        "available: ctx.input.amount, allocated: ctx.input.amount",
    ] {
        let identical = source
            .replace("input: { amount: Payment.properties.allocated },", "")
            .replace("allocated: ctx.input.amount", writes);
        let compile = |text: &str| {
            v2::compile_source("/review.ts", text, &v2::Options::default())
                .map_err(|e| format!("{e:?}"))
        };
        assert!(matches!(compile(&identical)?, v2::Outcome::Ok(_)));
        let different = identical.replace(
            "available: T.int({ lo: 0, hi: 10000000 })",
            "available: T.int({ lo: 0, hi: 50000 })",
        );
        assert!(
            matches!(compile(&different)?, v2::Outcome::Err { diagnostics } if diagnostics.iter().any(|d| d.code == "NORN-V2-INPUT"))
        );
        let explicit = different.replace(
            "pins: { payment: Payment },",
            "pins: { payment: Payment }, input: { amount: Payment.properties.available },",
        );
        assert!(matches!(compile(&explicit)?, v2::Outcome::Ok(_)));
    }
    Ok(())
}

#[test]
fn lexicon_refusal_target_compiles_envelopes_and_rejects_missing_or_invalid_codes()
-> Result<(), String> {
    let source = include_str!("fixtures/v2/dx/lexicon_refusal.ts");
    let compile = |text: &str| {
        v2::compile_source("/app/lexicon_refusal.ts", text, &v2::Options::default())
            .map_err(|e| format!("{e:?}"))
    };
    let v2::Outcome::Ok(output) = compile(source)? else {
        return Err("lexicon_refusal fixture rejected".into());
    };
    let artifacts = v2::envelopes(&output, &EnvelopeOptions::default())?;
    let base = artifacts
        .iter()
        .find(|doc| doc["artifactId"] == "sales.refusal_labels.labels")
        .ok_or("missing base refusal labels envelope")?;
    assert_eq!(base["kind"], "labels");
    assert_eq!(base["payload"]["entries"][0]["target"]["kind"], "refusal");
    assert_eq!(
        base["payload"]["entries"][0]["target"]["code"],
        "sales.over_limit"
    );
    assert_eq!(
        base["payload"]["entries"][0]["label"]["en"],
        "Approval limit exceeded"
    );
    assert_eq!(
        base["payload"]["entries"][0]["description"]["en"],
        "Ask a manager to approve this request."
    );
    let tenant = artifacts
        .iter()
        .find(|doc| doc["artifactId"] == "tenant.refusals.labels")
        .ok_or("missing tenant refusal labels envelope")?;
    assert_eq!(
        tenant["payload"]["extensions"]["norn.v2/1.0.0"]["layer"],
        "tenant"
    );
    assert_eq!(
        tenant["payload"]["entries"][0]["target"]["code"],
        "sales.over_limit"
    );
    let policy = artifacts
        .iter()
        .find(|doc| doc["artifactId"] == "sales.desk.policy")
        .ok_or("missing sales.desk.policy envelope")?;
    assert_eq!(
        policy["payload"]["extensions"]["norn.v2/1.0.0"]["refusals"][0]["code"],
        "sales.over_limit"
    );
    let valid_target = r#"{ kind: "refusal", code: "sales.over_limit" }"#;
    for (bad_target, expected_code) in [
        (r#"{ kind: "refusal" }"#, "NORN-V2-LITERAL"),
        (
            r#"{ kind: "refusal", code: "sales.over_limit", extra: "x" }"#,
            "NORN-V2-LITERAL",
        ),
        (r#"{ kind: "refusal", code: "" }"#, "NORN-V2-NAME"),
        (r#"{ kind: "refusal", code: "over_limit" }"#, "NORN-V2-NAME"),
        (
            r#"{ kind: "refusal", code: "Sales.OverLimit" }"#,
            "NORN-V2-NAME",
        ),
        (
            r#"{ kind: "refusal", code: "sales.over-limit" }"#,
            "NORN-V2-NAME",
        ),
    ] {
        let mutated = source.replacen(valid_target, bad_target, 1);
        assert!(
            matches!(
                compile(&mutated)?,
                v2::Outcome::Err { diagnostics }
                    if diagnostics.iter().any(|d| d.code == expected_code)
            ),
            "{bad_target} should fail with {expected_code}"
        );
    }
    Ok(())
}

#[test]
fn personal_text_is_declared_once_and_never_as_an_input() {
    let compiled = |source: &str| {
        let out = v2::compile_source("/app/personal.ts", source, &v2::Options::default());
        match out {
            Ok(v2::Outcome::Ok(compiled)) => {
                v2::envelopes(&compiled, &EnvelopeOptions::default()).is_ok()
            }
            Ok(_) | Err(_) => false,
        }
    };
    let source = include_str!("../../norn-cell-rivet/tests/fixtures/hosted_person.ts");
    let client = match v2::compile_source("/app/personal.ts", source, &v2::Options::default()) {
        Ok(v2::Outcome::Ok(read)) => v2::envelopes(&read, &EnvelopeOptions::default())
            .ok()
            .and_then(|artifacts| v2::render_client(&artifacts, "personal.ts").ok()),
        Ok(_) | Err(_) => None,
    };
    let shown = client.map_or(0, |client| {
        client.matches("  readonly story: PersonalText\n").count()
    });
    assert_eq!(shown, 2, "the record and the view show personal text");
    let told = |limit: &str| source.replace("maxBytes: 2_000", &format!("maxBytes: {limit}"));
    let input = source.replacen(
        "input: { note: T.text({ maxBytes: 64 }) }",
        "input: { note: T.text({ maxBytes: 64 }), story: T.personal({ maxBytes: 64 }) }",
        1,
    );
    let cases = [
        (source.to_owned(), true),
        (told("1"), true),
        (told("16_382"), true),
        (told("0"), false),
        (told("16_383"), false),
        (input, false),
    ];
    let reached = norn_testkit::finite::check_oracle(cases, |(source, admitted)| {
        (compiled(&source) == admitted).then_some(()).ok_or(source)
    });
    assert_eq!(reached, Ok(()));
}
