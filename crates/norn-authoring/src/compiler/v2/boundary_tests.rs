use norn_ir::v2::core::Op;
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::{Options, Outcome, Payload, base_objects_from_envelopes, compile_project, envelopes};
use crate::compiler::types::EnvelopeOptions;
use crate::{AuthoringProgram, BoundedVfs, Profile, ProfileDiagnostic};

const ORDERS_READ_COMPOSITION: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "orders",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "orders.ops",
  timezone: "UTC",
})
export const Order = Norn.object(app, {
  name: "Order",
  implements: ["core.Entity"],
  properties: { qty: T.int({ lo: 0, hi: 100 }) },
  links: { shift: T.link("roster.Shift", "one") },
  invariants: {
    has_start: (row) => E.orElse(row.shift.start, E.date("2026-01-01")) <= E.date("2026-12-31"),
  },
})
export const RushOrder = Norn.object(app, {
  name: "RushOrder",
  extends: Order,
  properties: { priority: T.int({ lo: 1, hi: 5 }) },
  invariants: {
    positive_cap: (row) => row.qty <= row.shift.cap,
  },
})
export const future = Norn.refusal(app, { code: "future" })
export const remind = Norn.action(app, {
  id: "remind",
  pins: { order: Order },
  decide: (ctx) => ({ write: { order: { qty: ctx.order.qty } } }),
})
export const assign = Norn.action(app, {
  id: "assign",
  pins: { shift: "roster.Shift" },
  produces: { order: Order },
  refusal: [future],
  timers: [
    {
      id: "day_end",
      at: { kind: "nextLocalDayStart", binding: "shift", property: "day" },
      action: remind,
    },
  ],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.orElse(ctx.shift.start, ctx.today) > ctx.today, future)],
    write: { order: { qty: ctx.shift.cap, shift: ctx.shift } },
  }),
})
export const summary = Norn.view(app, {
  id: "summary",
  from: Order,
  where: (row) => row.shift.active,
  select: {
    qty: (row) => row.qty,
    cap: (row) => row.shift.cap,
  },
})
export const ops = Norn.access(app, {
  id: "ops",
  grants: { worker: [assign, remind] },
})"#;

const ROSTER_INDEPENDENT: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "roster",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "roster.ops",
  timezone: "UTC",
})
export const Shift = Norn.object(app, {
  name: "Shift",
  implements: ["core.Entity"],
  properties: {
    start: T.option(T.date()),
    day: T.date(),
    cap: T.int({ lo: 0, hi: 100 }),
    active: T.bool(),
  },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;

const VAULT_OWNER: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const vault = Norn.domain({
  namespace: "vault",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "vault.ops",
  timezone: "UTC",
})
export const Line = Norn.object(vault, {
  name: "Line",
  implements: ["core.Entity"],
  properties: {
    row_id: T.text({ maxBytes: 32 }),
    position: T.int({ lo: 1, hi: 5 }),
    note: T.text({ maxBytes: 32 }),
  },
})
export const Box = Norn.object(vault, {
  name: "Box",
  implements: ["core.Entity"],
  consumption: "affine",
  properties: {
    balance: T.int({ lo: 0, hi: 1000 }),
    start: T.date(),
    end: T.date(),
    digest: T.text({ maxBytes: 128 }),
  },
  lifecycle: { states: ["open", "closed"], initial: "open" },
  ownedRows: { lines: { of: Line, max: 5 } },
})
export const drain = Norn.action(vault, {
  id: "drain",
  pins: { box: Box },
  decide: (_ctx) => ({ write: { box: { status: "closed", balance: 0 } } }),
})
export const ops = Norn.access(vault, { id: "ops", grants: { admin: [drain] } })"#;

const OTHER_BASE: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "other",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "other.ops",
  timezone: "UTC",
})
export const Note = Norn.object(app, {
  name: "Note",
  implements: ["core.Entity"],
  properties: {
    x: T.int({ lo: 0, hi: 9 }),
    created_by: T.text({ maxBytes: 32 }),
  },
})
export const ping = Norn.action(app, {
  id: "ping",
  pins: { note: Note },
  decide: (ctx) => ({ write: { note: { x: ctx.note.x } } }),
})
export const ops = Norn.access(app, { id: "ops", roles: ["user"] })"#;

const VAULT_CONNECTED_EXT: &str = r#"import { Norn, T } from "@norn/authoring/v2"
import { Box, Line, drain, vault } from "../vault/vault.ts"
export const SubBox = Norn.object(vault, {
  name: "SubBox",
  extends: Box,
  properties: { tag: T.text({ maxBytes: 16 }) },
})
export const ExtraOwner = Norn.object(vault, {
  name: "ExtraOwner",
  implements: ["core.Entity"],
  properties: { label: T.text({ maxBytes: 32 }) },
  ownedRows: { items: { of: Line, max: 5 } },
})
export const boxLaw = Norn.law(vault, {
  id: "box_non_negative",
  on: Box,
  invariant: (box) => box.balance >= 0,
})
export const boxLedger = Norn.ledger(vault, {
  id: "box_balance",
  on: Box,
  quantity: "balance",
})
export const boxNoOverlap = Norn.noOverlap(vault, {
  id: "box_dates",
  on: Box,
  start: "start",
  end: "end",
})
export const boxView = Norn.view(vault, {
  id: "box_view",
  from: Box,
  select: { balance: (box) => box.balance },
})
export const scheduleDrain = Norn.action(vault, {
  id: "schedule_drain",
  pins: { box: Box },
  timers: [{ id: "auto", after: "PT1H", action: drain }],
  decide: (ctx) => ({ write: { box: { balance: ctx.box.balance } } }),
})"#;

fn compile_files(files: &[(&str, &str)], options: &Options) -> Outcome {
    let mut vfs = BoundedVfs::default();
    let mut paths = Vec::new();
    for (file, text) in files {
        paths.push(vfs.add_file(file, *text).unwrap());
    }
    let roots: Vec<&str> = paths.iter().map(String::as_str).collect();
    let program = AuthoringProgram::new(vfs, &roots, Profile::load().unwrap()).unwrap();
    compile_project(&program, &roots, options).unwrap()
}

fn expect_ok(files: &[(&str, &str)], options: &Options) -> super::Output {
    match compile_files(files, options) {
        Outcome::Ok(output) => *output,
        Outcome::Err { diagnostics } => panic!("expected Ok, got diagnostics: {diagnostics:#?}"),
    }
}

fn expect_err(files: &[(&str, &str)], options: &Options) -> Vec<ProfileDiagnostic> {
    match compile_files(files, options) {
        Outcome::Err { diagnostics } => diagnostics,
        Outcome::Ok(_) => panic!("expected compile failure, got Ok"),
    }
}

fn find_artifact<'a>(docs: &'a [Value], id: &str) -> &'a Value {
    docs.iter()
        .find(|doc| doc["artifactId"] == id)
        .unwrap_or_else(|| panic!("missing artifact {id}"))
}

fn assert_err_at(files: &[(&str, &str)], expected_code: &str, file: &str, case: &str) {
    let diagnostics = expect_err(files, &Options::default());
    assert!(
        diagnostics.iter().any(|diag| {
            diag.code == expected_code && diag.source_file.as_deref() == Some(file)
        }),
        "case {case}: expected {expected_code} in {file}, got {diagnostics:#?}"
    );
}

const LIST_LOCALS: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const lab = Norn.domain({
  namespace:"lab", version:"1.0.0", scope:["org","environment"], access:"lab.ops", timezone:"UTC",
})
const Slot = T.int({ lo:1, hi:10 })
const Values = T.list(Slot, { maxLen:10 })
export const Batch = Norn.object(lab, {
  name:"Batch", implements:["core.Process"],
  properties:{ before:Values, after:Values, slots:T.list(T.record({ pos:Slot, group:Slot }), { maxLen:10 }) },
  invariants:{
    same: row => E.fold(row.slots, true, (ok, item) => {
      const ordinal = item.pos
      const at = ordinal - 1
      return ok && E.eq(E.at(row.before, at), E.at(row.after, at))
    }) && E.agreeBy(row.slots, ["group"], item => {
      const ordinal = item.pos
      return { when: ordinal > 1, value: ordinal }
    }),
  },
})
export const ops = Norn.access(lab, { id:"ops", roles:["clerk"] })"#;

#[test]
fn list_bindings_reuse_one_value_across_queries_and_accept_nested_scopes() {
    use norn_ir::v2::core::ListQuery;
    let compile = |source| expect_ok(&[("/lab/batch.ts", source)], &Options::default());
    let output = compile(LIST_LOCALS);
    let step = output
        .core_programs
        .values()
        .flat_map(|program| &program.body.lets)
        .find_map(|binding| match &binding.op {
            Op::Fold { step, .. } => Some(step),
            _ => None,
        })
        .unwrap();
    let indexes = step
        .lets
        .iter()
        .filter_map(|binding| match &binding.op {
            Op::ListQuery {
                query: ListQuery::At { index },
                ..
            } => Some(*index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(indexes.len(), 2);
    assert_eq!(indexes.first(), indexes.last());
    let nested = LIST_LOCALS.replace("ordinal > 1", "E.fold(row.after, false, (found, entry) => { const matches = entry === ordinal; return found || matches })");
    compile(&nested);
}

#[test]
fn list_bindings_are_lexical_and_reject_non_declarative_steps() {
    let bad = [
        ("const at = ordinal - 1", "let at = ordinal - 1"),
        ("const at = ordinal - 1", "const { at } = item"),
        (
            "const at = ordinal - 1",
            "const at = later; const later = ordinal - 1",
        ),
        ("const at = ordinal - 1", "const at = at + 1"),
        ("const at = ordinal - 1", "const at = Date.now()"),
        ("const at = ordinal - 1", "const at = 0; const at = 1"),
        ("const at = ordinal - 1", "const at = 0; const row = 1"),
        ("const at = ordinal - 1", "const at = 0; const E = 1"),
        ("const at = ordinal - 1", "const at = 0; const Slot = 1"),
        ("const at = ordinal - 1", "const at = 0; const item = 1"),
        ("ordinal > 1", "at > 1"),
        (
            "ordinal > 1",
            "E.fold(row.after, true, (yes, entry) => { const ordinal = entry; return yes })",
        ),
        ("value: ordinal", "value: ok"),
        ("item => {", "({ pos }) => {"),
    ];
    for source in [
        LIST_LOCALS.replace("const Slot =", "const outer = ordinal - 1; const Slot ="),
        LIST_LOCALS
            .replace(
                "row => E.fold",
                "row => { const outer = ordinal - 1; return E.fold",
            )
            .replace("    }),\n  },", "    }) },\n  },"),
    ] {
        let source = source.replace("const at = ordinal - 1", "const at = outer");
        expect_err(&[("/lab/batch.ts", &source)], &Options::default());
    }
    for (from, to) in bad {
        let source = LIST_LOCALS.replace(from, to);
        assert_ne!(source, LIST_LOCALS);
        let diagnostics = expect_err(&[("/lab/batch.ts", &source)], &Options::default());
        assert!(
            diagnostics.iter().any(|d| d.code.starts_with("NORN-V2-")),
            "{to}: {diagnostics:?}"
        );
    }
}

fn list_label_consumer() -> String {
    let (before, tail) = LIST_LOCALS.split_once("same: row => ").unwrap();
    let (_, after) = tail.split_once("    }),").unwrap();
    format!(r#"{before}same: row => E.agreeBy(row.slots, ["group"], threshold => label),{after}"#)
}

#[test]
fn module_labels_keep_their_lexical_binding_when_a_callback_is_renamed() {
    let consumer = list_label_consumer();
    let local = consumer.replace(
        "const Slot =",
        "const threshold = 1; const label = { when: true, value: threshold }; const Slot =",
    );
    let renamed = local.replace("threshold => label", "item => label");
    let path = "/lab/consumer.ts";
    let opts = Options::default();
    let program = |source| expect_ok(&[(path, source)], &opts).core_programs;
    assert_eq!(program(&local), program(&renamed));
    let unbound = renamed.replace("value: threshold", "value: item.pos");
    expect_err(&[(path, &unbound)], &opts);
    for declaration in ["const threshold = 1;", ""] {
        let source = local
            .replace(
                "const Slot =",
                "const inner = (ok, n) => ok && n > threshold; const Slot =",
            )
            .replace(
                "threshold => label",
                "threshold => ({ when: E.fold(row.before, true, inner), value: 1 })",
            )
            .replace("const threshold = 1;", declaration);
        let diagnostics = expect_err(&[(path, &source)], &opts);
        assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-LITERAL"));
    }
}

#[test]
fn imported_group_labels_do_not_borrow_the_callers_constant_or_alias() {
    let path = "/lab/consumer.ts";
    let opts = Options::default();
    let consumer = list_label_consumer();
    let label = (
        "/lab/label.ts",
        r#"import { Norn } from "@norn/authoring/v2"
const threshold = 1
export const label = { when:true, value:threshold }"#,
    );
    let other = (
        "/lab/other.ts",
        r#"import { Norn } from "@norn/authoring/v2"
export const substitute = 2"#,
    );
    for (param, alias) in [
        ("threshold", ""),
        (
            "item",
            r#"import { substitute as threshold } from "./other.ts""#,
        ),
    ] {
        let source = consumer
            .replace("threshold => label", &format!("{param} => label"))
            .replace(
                "const Slot =",
                &format!("import {{ label }} from \"./label.ts\"\n{alias}\nconst Slot ="),
            );
        let target = (path, source.as_str());
        for files in [[label, target, other], [other, target, label]] {
            let rejected = expect_err(&files, &opts);
            assert!(
                rejected.iter().any(|d| d.code == "NORN-V2-IMPORT"),
                "{rejected:?}"
            );
        }
    }
    let sibling = (
        "/lab/label.ts",
        r#"import { Norn } from "@norn/authoring/v2"
import { substitute as threshold } from "./other.ts"
export const label = { when:true, value:threshold }"#,
    );
    let source = consumer
        .replace("threshold => label", "item => label")
        .replace(
            "const Slot =",
            "import { label } from \"./label.ts\"\nconst threshold = 1\nconst Slot =",
        );
    let target = (path, source.as_str());
    for files in [[sibling, target, other], [other, target, sibling]] {
        assert!(
            expect_err(&files, &opts)
                .iter()
                .any(|d| d.code == "NORN-V2-IMPORT")
        );
    }
}

const LEXICAL_DECISION: &str = include_str!("../../../tests/fixtures/v2/dx/lexical.ts");

#[test]
fn module_predicates_and_labels_keep_their_declaration_bindings() {
    let path = "/lab/decision.ts";
    let opts = Options::default();
    let compile = |source| expect_ok(&[(path, source)], &opts).core_programs;
    let renamed = LEXICAL_DECISION
        .replace("const threshold = 2", "const limit = 2")
        .replace("active: threshold === 2", "active: limit === 2");
    assert_ne!(renamed, LEXICAL_DECISION);
    let literal = renamed
        .replace(
            "const eligible = threshold === 1",
            "const eligible = 1 === 1",
        )
        .replace("value: threshold", "value: 1");
    assert_ne!(literal, renamed);
    let expected = compile(&literal);
    assert_eq!(compile(&renamed), expected);
    assert_eq!(compile(LEXICAL_DECISION), expected);
    let destructured = LEXICAL_DECISION
        .replace("ctx =>", "({ input }) =>")
        .replace("ctx.input", "input");
    assert_eq!(compile(&destructured), expected);
}

#[test]
fn free_module_references_cannot_borrow_a_decision_or_a_row() {
    let path = "/lab/decision.ts";
    let opts = Options::default();
    let pinned = LEXICAL_DECISION.replace(
        "produces: { batch: Batch }",
        "pins: { base: Batch }, produces: { batch: Batch }",
    );
    let inline = pinned.replace(
        "_item => label",
        "item => ({ when: ctx.input.include && item.pos > threshold, value: ctx.base.active })",
    );
    let literal = inline.replace("item.pos > threshold", "item.pos > 2");
    assert_ne!(inline, literal);
    assert_eq!(
        expect_ok(&[(path, &inline)], &opts).core_programs,
        expect_ok(&[(path, &literal)], &opts).core_programs
    );
    for value in [
        "ctx.input.include",
        "included",
        "base.active",
        "ctx.base.active",
    ] {
        let source = pinned.replace("value: threshold", &format!("value: {value}"));
        let codes = expect_err(&[(path, &source)], &opts);
        let expected = if value == "included" {
            "NORN-V2-LAMBDA"
        } else {
            "NORN-V2-NAME"
        };
        assert!(
            codes.iter().any(|d| d.code == expected),
            "{value}: {codes:?}"
        );
    }
    let input = pinned
        .replace("ctx =>", "({ input }) =>")
        .replace("ctx.input", "input")
        .replace("value: threshold", "value: input.include");
    assert_err_at(
        &[(path, &input)],
        "NORN-V2-NAME",
        path,
        "destructured input",
    );
    let row = pinned
        .replace(
            "const eligible",
            "const enabled = row.active && true; const eligible",
        )
        .replace("enabled: row => row.active", "enabled: row => enabled");
    assert_err_at(&[(path, &row)], "NORN-V2-NAME", path, "outside row");
}

#[test]
fn a_sibling_predicate_cannot_resolve_a_free_name_in_the_consumer() {
    let other = (
        "/lab/other.ts",
        r#"import { Norn } from "@norn/authoring/v2"
export const eligible = threshold === 1"#,
    );
    let source = LEXICAL_DECISION.replace(
        "const eligible = threshold === 1",
        r#"import { eligible } from "./other.ts""#,
    );
    assert_ne!(source, LEXICAL_DECISION);
    let consumer = ("/lab/decision.ts", source.as_str());
    for files in [[other, consumer], [consumer, other]] {
        let errors = expect_err(&files, &Options::default());
        assert!(
            errors.iter().any(|d| d.code == "NORN-V2-IMPORT"),
            "{errors:?}"
        );
    }
}

#[test]
fn named_settings_resolve_before_actions_in_any_source_order() {
    let source = include_str!("../../../tests/fixtures/v2/dx/numeric.ts");
    let (header, rest) = source.split_once("export const feeRate").unwrap();
    let (rate, body) = rest.split_once("export const floor").unwrap();
    let late = format!("{header}export const floor{body}\nexport const feeRate{rate}");
    let target = "/bank/rate.ts";
    let unrelated = ("/roster/shift.ts", ROSTER_INDEPENDENT);
    let options = Options::default();
    let programs = |output: &super::Output| {
        output
            .core_programs
            .get("bank.charge_fee.write.account.balance")
            .unwrap()
            .clone()
    };
    let expected = programs(&expect_ok(&[(target, source)], &options));
    assert!(expected.body.lets.iter().any(|binding| {
        matches!(&binding.op, Op::Const { value: norn_ir::v2::core::Literal::Decimal(rate) } if rate.0 == "0.0150")
    }));
    for text in [source, &late] {
        let invalid = text.replace("0.015", "1.0001");
        for group in [
            vec![(target, text)],
            vec![(target, text), unrelated],
            vec![unrelated, (target, text)],
        ] {
            assert_eq!(programs(&expect_ok(&group, &options)), expected);
            let bad: Vec<_> = group
                .into_iter()
                .map(|(path, original)| {
                    (
                        path,
                        if path == target {
                            invalid.as_str()
                        } else {
                            original
                        },
                    )
                })
                .collect();
            let errors = expect_err(&bad, &options);
            assert!(
                errors.iter().any(|err| err.code == "NORN-V2-SETTING"
                    && err.message == "the setting value is outside its declared type"
                    && err.source_file.as_deref() == Some(target)),
                "{errors:#?}"
            );
        }
    }
}

#[test]
fn qualified_pins_and_invariant_links_stay_fully_typed_across_independent_components() {
    let opts = Options::default();
    for files in [
        [
            ("/orders/order.ts", ORDERS_READ_COMPOSITION),
            ("/roster/shift.ts", ROSTER_INDEPENDENT),
        ],
        [
            ("/roster/shift.ts", ROSTER_INDEPENDENT),
            ("/orders/order.ts", ORDERS_READ_COMPOSITION),
        ],
    ] {
        let output = expect_ok(&files, &opts);
        for rule_id in ["orders.order.has_start", "orders.rush_order.has_start"] {
            let core = output
                .core_programs
                .get(rule_id)
                .unwrap_or_else(|| panic!("missing {rule_id}"));
            assert!(core.body.lets.iter().any(|entry| {
                matches!(&entry.op, Op::Read { path } if path.property.0 == "start")
                    && matches!(&entry.ty, CoreType::Option { inner } if **inner == CoreType::Date)
            }));
        }
        let rush_cap = output
            .core_programs
            .get("orders.rush_order.positive_cap")
            .expect("missing RushOrder own invariant");
        assert!(rush_cap.body.lets.iter().any(|entry| {
            matches!(&entry.op, Op::Read { path } if path.property.0 == "cap")
                && matches!(entry.ty, CoreType::Int(_))
        }));
        let view = output
            .definitions
            .iter()
            .find_map(|def| {
                if let Payload::View(view) = &def.payload
                    && view.view_id == "orders.summary"
                {
                    Some(view)
                } else {
                    None
                }
            })
            .expect("missing orders.summary view");
        assert!(
            view.joins
                .iter()
                .any(|join| join.target.0 == "roster.Shift")
        );

        let docs = envelopes(&output, &EnvelopeOptions::default()).unwrap();
        let roster_policy = find_artifact(&docs, "roster.ops.policy");
        let rules = roster_policy["payload"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0]["allOf"][0]["role"]["anyOf"], json!(["viewer"]));
        let orders_policy = find_artifact(&docs, "orders.ops.policy");
        let remind_rule = orders_policy["payload"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|rule| rule["ruleId"] == "remind")
            .expect("missing orders.remind rule");
        let remind_roles = remind_rule["allOf"][0]["role"]["anyOf"].as_array().unwrap();
        assert!(remind_roles.iter().any(|role| role == "norn.timer"));
    }
}

#[test]
fn snapshot_alias_preserves_local_and_linked_text_limits() {
    let orders = ORDERS_READ_COMPOSITION
        .replace("qty: T.int", "tag: T.text({ maxBytes: 64 }), qty: T.int")
        .replace(
            "has_start: (row)",
            "tags: (row) => row.tag === row.shift.reference,\n    has_start: (row)",
        )
        .replace("qty: ctx.shift.cap", "tag: \"initial\", qty: ctx.shift.cap");
    let roster = ROSTER_INDEPENDENT.replace(
        "active: T.bool()",
        "active: T.bool(), reference: T.text({ maxBytes: 128 })",
    );
    let files = [
        ("/orders/order.ts", orders.as_str()),
        ("/roster/shift.ts", roster.as_str()),
    ];
    let output = expect_ok(&files, &Options::default());
    let docs = envelopes(&output, &EnvelopeOptions::default()).unwrap();
    let entity = find_artifact(&docs, "orders.Order.entity");
    let rule = entity
        .pointer("/payload/objectType/invariants")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .find(|inv| inv["id"] == "tags")
        .unwrap();
    let reads: Vec<_> = rule
        .pointer("/rule/program/body/lets")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|binding| binding["op"]["kind"] == "read")
        .map(|binding| {
            let path = &binding["op"]["path"];
            assert_eq!(path["alias"], "self");
            json!([path["property"], binding["ty"]["maxBytes"]])
        })
        .collect();
    assert_eq!(reads, [json!(["tag", 64]), json!(["reference", 128])]);
}

#[test]
fn invariant_and_view_links_to_independent_objects_reject_bad_fields_and_types() {
    let cases = [
        (
            "invariant_missing_field",
            ORDERS_READ_COMPOSITION.replace("row.shift.start", "row.shift.missing"),
            "NORN-V2-NAME",
        ),
        (
            "invariant_non_optional_or_else",
            ORDERS_READ_COMPOSITION.replace(
                "row.qty <= row.shift.cap",
                "row.qty <= E.orElse(row.shift.cap, 0)",
            ),
            "NORN-V2-TYPE",
        ),
        (
            "view_missing_link_field",
            ORDERS_READ_COMPOSITION.replace("row.shift.active", "row.shift.missing"),
            "NORN-V2-NAME",
        ),
    ];
    for (name, broken, expected_code) in cases {
        assert_err_at(
            &[
                ("/orders/order.ts", &broken),
                ("/roster/shift.ts", ROSTER_INDEPENDENT),
            ],
            expected_code,
            "/orders/order.ts",
            name,
        );
    }
}

#[test]
fn independent_components_cannot_attach_mutations_to_foreign_objects() {
    let cases = [
        (
            "dx_law",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.law(app, {{ id: \"h\", on: \"vault.Box\", invariant: (box) => box.balance >= 0 }})"
            ),
            "NORN-V2-LAW",
        ),
        (
            "core_law",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.law({{ id: \"other.h\", params: {{}}, slice: {{ box: {{ objectType: \"vault.Box\", key: \"trigger\" }} }}, holds: E.bool(true) }})"
            ),
            "NORN-V2-LAW",
        ),
        (
            "object_owned_rows",
            format!(
                "{OTHER_BASE}\nexport const H = Norn.object(app, {{ name: \"H\", implements: [\"core.Entity\"], properties: {{ title: T.text({{ maxBytes: 32 }}) }}, ownedRows: {{ stolen: {{ of: \"vault.Line\", max: 5 }} }} }})"
            ),
            "NORN-V2-ROWS",
        ),
        (
            "action_owned_rows",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.action(app, {{ id: \"h\", pins: {{ box: \"vault.Box\" }}, ownedRows: {{ box: {{ lines: \"lines\" }} }}, decide: (_ctx) => ({{}}) }})"
            ),
            "NORN-V2-ROWS",
        ),
        (
            "extends",
            format!(
                "{OTHER_BASE}\nexport const H = Norn.object(app, {{ name: \"H\", extends: \"vault.Box\", properties: {{ extra: T.text({{ maxBytes: 16 }}) }} }})"
            ),
            "NORN-V2-EXTENDS",
        ),
        (
            "ledger",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.ledger(app, {{ id: \"h\", on: \"vault.Box\", quantity: \"balance\" }})"
            ),
            "NORN-V2-LEDGER",
        ),
        (
            "no_overlap",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.noOverlap(app, {{ id: \"h\", on: \"vault.Box\", start: \"start\", end: \"end\" }})"
            ),
            "NORN-V2-OVERLAP",
        ),
        (
            "view_from_foreign",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.view(app, {{ id: \"h\", from: \"vault.Box\", select: {{ bal: (box) => box.balance }} }})"
            ),
            "NORN-V2-VIEW",
        ),
        (
            "action_write",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.action(app, {{ id: \"h\", pins: {{ box: \"vault.Box\" }}, decide: (_ctx) => ({{ write: {{ box: {{ status: \"closed\" }} }} }}) }})"
            ),
            "NORN-V2-WRITE",
        ),
        (
            "action_consumes",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.action(app, {{ id: \"h\", consumes: {{ box: \"vault.Box\" }}, decide: (_ctx) => ({{}}) }})"
            ),
            "NORN-V2-CLAIM",
        ),
        (
            "action_produces",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.action(app, {{ id: \"h\", produces: {{ box: \"vault.Box\" }}, decide: (_ctx) => ({{}}) }})"
            ),
            "NORN-V2-CLAIM",
        ),
        (
            "accept_receipt",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.action(app, {{ id: \"h\", pins: {{ box: \"vault.Box\" }}, acceptReceipt: {{ binding: \"box\", referenceField: \"ref\", manifestDigest: \"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\", digestProperty: \"digest\" }}, decide: (_ctx) => ({{}}) }})"
            ),
            "NORN-V2-EFFECT",
        ),
    ];
    for (name, other, expected_code) in cases {
        assert_err_at(
            &[
                ("/vault/vault.ts", VAULT_OWNER),
                ("/other/other.ts", &other),
            ],
            expected_code,
            "/other/other.ts",
            name,
        );
    }
}

#[test]
fn namespace_ownership_uses_the_complete_project_in_both_orders() {
    let owner = ("/vault/vault.ts", VAULT_OWNER);
    for (extra, code) in [
        (
            r#"export const score = Norn.rule({id:"vault.drain.score",params:{},output:T.bool(),body:E.bool(true)})"#,
            "NORN-V2-NAME",
        ),
        (
            r#"export const check = Norn.law({id:"other.check",params:{},slice:{box:{objectType:"vault.Missing",key:"trigger"}},holds:E.bool(true)})"#,
            "NORN-V2-LAW",
        ),
    ] {
        let source = format!("{OTHER_BASE}\n{extra}");
        let other = ("/other/other.ts", source.as_str());
        for files in [[owner, other], [other, owner]] {
            assert_err_at(&files, code, other.0, extra);
        }
    }
    let external = format!(
        r#"{OTHER_BASE}
export const check = Norn.law({{ id:"other.check", params:{{}}, slice:{{box:{{objectType:"external.Missing",key:"trigger"}}}}, holds:E.bool(true) }})"#
    );
    let _ = expect_ok(
        &[owner, ("/other/other.ts", &external)],
        &Options::default(),
    );
}

#[test]
fn two_domains_cannot_overwrite_one_unbound_policy_extension() {
    let first = r#"import { Norn } from "@norn/authoring/v2"
export const left = Norn.domain({ namespace:"left", version:"1.0.0", scope:["org","environment"], access:"shared.ops" })"#;
    let second = r#"export const right = Norn.domain({ namespace:"right", version:"1.0.0", scope:["org","environment"], access:"shared.ops" })"#;
    let right = format!("import {{ Norn }} from \"@norn/authoring/v2\"\n{second}");
    let together = format!("{first}\n{second}");
    let _ = expect_ok(&[("/left.ts", first)], &Options::default());
    let left = ("/left.ts", first);
    let right = ("/right.ts", right.as_str());
    for files in [
        vec![left, right],
        vec![right, left],
        vec![("/together.ts", together.as_str())],
    ] {
        let diagnostics = expect_err(&files, &Options::default());
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "NORN-V2-ACCESS");
        assert!(diagnostics[0].message.contains("shared.ops"));
    }
}

#[test]
fn independent_components_cannot_expand_foreign_policies() {
    let domain_only = r#"import { Norn } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "other",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "vault.ops",
  timezone: "UTC",
})
export const spoof = Norn.refusal(app, { code: "spoof" })"#;
    let cases = [
        (
            "cross_component_timer",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.action(app, {{ id: \"h\", pins: {{ note: Note }}, timers: [{{ id: \"t\", after: \"PT1M\", action: \"vault.drain\" }}], decide: (ctx) => ({{ write: {{ note: {{ x: ctx.note.x }} }} }}) }})"
            ),
            "NORN-V2-EFFECT",
        ),
        (
            "cross_component_sod_approval_action",
            OTHER_BASE.replace(
                r#"roles: ["user"]"#,
                r#"roles: ["user"], separationOfDuties: [{ kind: "priorApproval", action: ping, approvalActions: ["vault.drain"] }]"#,
            ),
            "NORN-V2-ACCESS",
        ),
        (
            "cross_component_domain_policy",
            domain_only.to_owned(),
            "NORN-V2-ACCESS",
        ),
        (
            "cross_component_view_policy",
            format!(
                "{OTHER_BASE}\nexport const h = Norn.view(app, {{ id: \"h\", from: Note, access: \"vault.ops\", select: {{ x: (row) => row.x }} }})"
            ),
            "NORN-V2-ACCESS",
        ),
    ];
    for (name, other, expected_code) in cases {
        assert_err_at(
            &[
                ("/vault/vault.ts", VAULT_OWNER),
                ("/other/other.ts", &other),
            ],
            expected_code,
            "/other/other.ts",
            name,
        );
    }
}

#[test]
fn forward_link_invariants_and_policy_bytes_ignore_unrelated_project_files() {
    let (_, shift) = ROSTER_INDEPENDENT
        .split_once("export const Shift = ")
        .unwrap();
    let shift = shift.split("export const ops").next().unwrap();
    let source = format!(
        "{}\nexport const Shift = {shift}",
        ORDERS_READ_COMPOSITION.replace("roster.Shift", "orders.Shift")
    );
    let opts = Options::default();
    let first = ("/orders/order.ts", source.as_str());
    let other = ("/other/note.ts", OTHER_BASE);
    let alone = expect_ok(&[first], &opts);
    let docs = envelopes(&alone, &EnvelopeOptions::default()).unwrap();
    let standalone = expect_ok(&[other], &opts);
    let other_docs = envelopes(&standalone, &EnvelopeOptions::default()).unwrap();
    let rule = &alone.core_programs["orders.order.has_start"];
    assert!(rule.body.lets.iter().any(
        |entry| matches!(&entry.op, Op::Read { path } if path.property.0 == "start")
            && matches!(&entry.ty, CoreType::Option { inner } if **inner == CoreType::Date)
    ));
    let broken = source.replace("row.shift.start", "row.shift.missing");
    let invalid = (first.0, broken.as_str());
    let expected = expect_err(&[invalid], &opts);
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].code, "NORN-V2-NAME");
    for (files, invalid_files) in [
        ([first, other], [invalid, other]),
        ([other, first], [other, invalid]),
    ] {
        let together = expect_ok(&files, &opts);
        let emitted = envelopes(&together, &EnvelopeOptions::default()).unwrap();
        for (reference, id) in [
            (&docs, "orders.ops.policy"),
            (&other_docs, "other.ops.policy"),
        ] {
            assert_eq!(
                crate::canonical_json(find_artifact(reference, id)).unwrap(),
                crate::canonical_json(find_artifact(&emitted, id)).unwrap()
            );
        }
        assert_eq!(&together.core_programs["orders.order.has_start"], rule);
        assert_eq!(expect_err(&invalid_files, &opts), expected);
    }
}

#[test]
fn graph_entry_points_keep_unimported_timer_targets_separate() {
    let right = OTHER_BASE.replace("export const ops", "export const userAccess");
    let scheduled = format!(
        "{right}\nexport const h = Norn.action(app, {{ id: \"h\", pins: {{ note: Note }}, timers: [{{ id: \"t\", after: \"PT1M\", action: \"vault.drain\" }}], decide: (ctx) => ({{ write: {{ note: {{ x: ctx.note.x }} }} }}) }})"
    );
    let files = [
        ("/vault.ts", VAULT_OWNER),
        ("/other.ts", scheduled.as_str()),
    ];
    let Outcome::Err { diagnostics } =
        super::compile_module_graph(&files, &Options::default()).unwrap()
    else {
        panic!("timer acquired an unrelated project action")
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-V2-EFFECT"),
        "{diagnostics:#?}"
    );
}

#[test]
fn explicit_connected_imports_and_base_objects_keep_working() {
    let output = expect_ok(
        &[
            ("/vault/vault.ts", VAULT_OWNER),
            ("/ext/ext.ts", VAULT_CONNECTED_EXT),
        ],
        &Options::default(),
    );
    let docs = envelopes(&output, &EnvelopeOptions::default()).unwrap();
    let policy = find_artifact(&docs, "vault.ops.policy");
    let drain_rule = policy["payload"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["ruleId"] == "drain")
        .expect("missing drain rule");
    let roles = drain_rule["allOf"][0]["role"]["anyOf"].as_array().unwrap();
    assert!(roles.iter().any(|role| role == "norn.timer"));

    let base_source = r#"import { Norn, T } from "@norn/authoring/v2"
export const org = Norn.domain({
  namespace: "org",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "org.ops",
})
export const OrgUnit = Norn.object(org, {
  name: "OrgUnit",
  implements: ["core.Entity"],
  properties: { code: T.text({ maxBytes: 32 }) },
})
export const ops = Norn.access(org, { id: "ops", roles: ["reader"] })"#;
    let base_out = expect_ok(&[("/org/unit.ts", base_source)], &Options::default());
    let base_docs = envelopes(&base_out, &EnvelopeOptions::default()).unwrap();
    let base_opts = Options {
        base_objects: base_objects_from_envelopes(&base_docs),
        ..Options::default()
    };
    let consumer = r#"import { Norn, T } from "@norn/authoring/v2"
export const ops = Norn.domain({
  namespace: "ops",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "ops.desk",
})
export const Branch = Norn.object(ops, {
  name: "Branch",
  extends: "org.OrgUnit",
  properties: { region: T.text({ maxBytes: 32 }) },
})
export const tag = Norn.action(ops, {
  id: "tag",
  pins: { unit: "org.OrgUnit", branch: Branch },
  decide: (ctx) => ({ write: { branch: { region: ctx.unit.code } } }),
})
export const desk = Norn.access(ops, { id: "desk", roles: ["clerk"] })"#;
    let _ = expect_ok(&[("/ops/branch.ts", consumer)], &base_opts);
    let shadow = r#"
export const org = Norn.domain({ namespace:"org", version:"1.0.0", scope:["org","environment"], access:"org.defaults" })
export const OrgUnit = Norn.object(org, {
  name: "OrgUnit", implements: ["core.Entity"],
  properties: { code: T.text({ maxBytes: 32 }), capacity: T.int({lo:0,hi:50}) },
  invariants: { capacity_check: (item) => item.capacity > 0 },
})"#;
    let base_first = format!("{consumer}{shadow}");
    let from_base = expect_ok(&[("/ops/branch.ts", &base_first)], &base_opts);
    assert!(
        from_base
            .core_programs
            .contains_key("org.org_unit.capacity_check")
    );
    assert!(
        !from_base
            .core_programs
            .contains_key("ops.branch.capacity_check")
    );
    let local_first = consumer.replace(
        "export const Branch =",
        &format!("{shadow}\nexport const Branch ="),
    );
    let from_local = expect_ok(&[("/ops/branch.ts", &local_first)], &base_opts);
    assert!(
        from_local
            .core_programs
            .contains_key("ops.branch.capacity_check")
    );
}

#[test]
fn duplicate_object_ids_across_components_diagnose_once_without_overwrite_or_cascades() {
    let first = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "shared",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "shared.ops_a",
})
export const Item = Norn.object(app, {
  name: "Item",
  implements: ["core.Entity"],
  properties: { a: T.int({ lo: 0, hi: 9 }) },
})
export const useA = Norn.action(app, {
  id: "use_a",
  pins: { item: Item },
  decide: (ctx) => ({ write: { item: { a: ctx.item.a } } }),
})
export const ops = Norn.access(app, { id: "ops_a", grants: { clerk: [useA] } })"#;
    let second = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "shared",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "shared.ops_b",
})
export const Item = Norn.object(app, {
  name: "Item",
  implements: ["core.Entity"],
  properties: { b: T.text({ maxBytes: 16 }) },
})
export const useB = Norn.action(app, {
  id: "use_b",
  pins: { item: Item },
  decide: (ctx) => ({ write: { item: { b: ctx.item.b } } }),
})
export const ops = Norn.access(app, { id: "ops_b", grants: { clerk: [useB] } })"#;
    let opts = Options::default();
    for (winner, loser, files) in [
        (
            "/a/a.ts",
            "/b/b.ts",
            [("/a/a.ts", first), ("/b/b.ts", second)],
        ),
        (
            "/b/b.ts",
            "/a/a.ts",
            [("/b/b.ts", second), ("/a/a.ts", first)],
        ),
    ] {
        let diagnostics = expect_err(&files, &opts);
        assert!(
            diagnostics
                .iter()
                .all(|diag| diag.source_file.as_deref() != Some(winner)),
            "winner {winner} must not be poisoned: {diagnostics:#?}"
        );
        let dup_item_count = diagnostics
            .iter()
            .filter(|diag| {
                diag.source_file.as_deref() == Some(loser)
                    && diag.code == "NORN-V2-NAME"
                    && diag.message.contains("shared.Item")
            })
            .count();
        assert_eq!(dup_item_count, 1, "{diagnostics:#?}");
        assert!(
            diagnostics.iter().all(|diag| diag.code != "NORN-V2-ACCESS"),
            "unexpected secondary NORN-V2-ACCESS cascade: {diagnostics:#?}"
        );
    }
}

#[test]
fn duplicate_object_ids_within_connected_component_diagnose_once_without_cascades() {
    let domain = r#"import { Norn } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "shared",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "shared.ops",
})"#;
    let part_a = r#"import { Norn, T } from "@norn/authoring/v2"
import { app } from "./domain.ts"
export const ItemA = Norn.object(app, {
  name: "Item",
  implements: ["core.Entity"],
  properties: { a: T.int({ lo: 0, hi: 9 }) },
})
export const useA = Norn.action(app, {
  id: "use_a",
  pins: { item: ItemA },
  decide: (ctx) => ({ write: { item: { a: ctx.item.a } } }),
})"#;
    let part_b = r#"import { Norn, T } from "@norn/authoring/v2"
import { app } from "./domain.ts"
import { useA } from "./a.ts"
export const ItemB = Norn.object(app, {
  name: "Item",
  implements: ["core.Entity"],
  properties: { b: T.text({ maxBytes: 16 }) },
})
export const useB = Norn.action(app, {
  id: "use_b",
  pins: { item: ItemB },
  decide: (ctx) => ({ write: { item: { b: ctx.item.b } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [useA, useB] } })"#;
    let diagnostics = expect_err(
        &[
            ("/shared/domain.ts", domain),
            ("/shared/a.ts", part_a),
            ("/shared/b.ts", part_b),
        ],
        &Options::default(),
    );
    assert!(
        diagnostics
            .iter()
            .all(|diag| diag.source_file.as_deref() != Some("/shared/a.ts")),
        "first owner /shared/a.ts must not fail: {diagnostics:#?}"
    );
    let dup_count = diagnostics
        .iter()
        .filter(|diag| diag.code == "NORN-V2-NAME" && diag.message.contains("shared.Item"))
        .count();
    assert_eq!(dup_count, 1, "{diagnostics:#?}");
    assert!(
        diagnostics.iter().all(|diag| diag.code != "NORN-V2-ACCESS"),
        "unexpected secondary NORN-V2-ACCESS cascade: {diagnostics:#?}"
    );
}

fn refusal_source(spec: &str) -> String {
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const app = Norn.domain({{
  namespace: "desk",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "desk.ops",
  timezone: "UTC",
}})
export const Ticket = Norn.object(app, {{
  name: "Ticket",
  implements: ["core.Entity"],
  properties: {{
    status: T.enum(["open", "closed"]),
    qty: T.int({{ lo: 0, hi: 100 }}),
  }},
}})
export const closed = Norn.refusal(app, {spec})
export const close = Norn.action(app, {{
  id: "close",
  pins: {{ ticket: Ticket }},
  refusal: [closed],
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.ticket.status === "closed", closed, {{ qty: ctx.ticket.qty }})],
    write: {{ ticket: {{ status: "closed" }} }},
  }}),
}})
export const ops = Norn.access(app, {{ id: "ops", grants: {{ clerk: [close] }} }})"#
    )
}

#[test]
fn refusal_message_emits_only_when_declared() {
    let source = refusal_source;
    let without_message = expect_ok(
        &[(
            "/desk/app.ts",
            &source(
                r#"{ code: "already_closed", status: "conflict", payload: { qty: T.int({ lo: 0, hi: 100 }) } }"#,
            ),
        )],
        &Options::default(),
    );
    let absent_docs = envelopes(&without_message, &EnvelopeOptions::default()).unwrap();
    let absent_action = find_artifact(&absent_docs, "desk.close.action");
    let absent_policy = find_artifact(&absent_docs, "desk.ops.policy");
    let expected_absent = json!([{
        "code": "desk.already_closed",
        "category": "conflict",
        "payload": { "qty": { "kind": "int", "lo": 0, "hi": 100 } }
    }]);
    assert_eq!(
        absent_action["payload"]["extensions"]["norn.v2/1.0.0"]["refusals"],
        expected_absent
    );
    assert_eq!(
        absent_policy["payload"]["extensions"]["norn.v2/1.0.0"]["refusals"],
        expected_absent
    );

    let with_message = expect_ok(
        &[(
            "/desk/app.ts",
            &source(
                r#"{ code: "already_closed", status: "conflict", message: "This ticket is already closed.", payload: { qty: T.int({ lo: 0, hi: 100 }) } }"#,
            ),
        )],
        &Options::default(),
    );
    let present_docs = envelopes(&with_message, &EnvelopeOptions::default()).unwrap();
    let present_action = find_artifact(&present_docs, "desk.close.action");
    let present_policy = find_artifact(&present_docs, "desk.ops.policy");
    let expected_present = json!([{
        "code": "desk.already_closed",
        "category": "conflict",
        "message": "This ticket is already closed.",
        "payload": { "qty": { "kind": "int", "lo": 0, "hi": 100 } }
    }]);
    assert_eq!(
        present_action["payload"]["extensions"]["norn.v2/1.0.0"]["refusals"],
        expected_present
    );
    assert_eq!(
        present_policy["payload"]["extensions"]["norn.v2/1.0.0"]["refusals"],
        expected_present
    );
}

#[test]
fn refusal_rejects_malformed_copy() {
    let source = refusal_source;
    let too_long = format!(
        "{{ code: \"already_closed\", message: \"{}\" }}",
        "x".repeat(norn_ir::v2::refusal::MAX_REFUSAL_MESSAGE_BYTES.saturating_add(1))
    );
    let invalid_cases = [
        ("empty", r#"{ code: "already_closed", message: "" }"#),
        ("blank", r#"{ code: "already_closed", message: "   " }"#),
        (
            "padded",
            r#"{ code: "already_closed", message: " closed " }"#,
        ),
        (
            "newline",
            r#"{ code: "already_closed", message: "line1\nline2" }"#,
        ),
        (
            "braces",
            r#"{ code: "already_closed", message: "Ticket {id} is closed." }"#,
        ),
        (
            "template",
            r#"{ code: "already_closed", message: `Ticket ${1} is closed.` }"#,
        ),
        ("non_string", r#"{ code: "already_closed", message: 42 }"#),
        ("too_long", too_long.as_str()),
    ];
    for (case, spec) in invalid_cases {
        let src = source(spec);
        assert_err_at(
            &[("/desk/app.ts", &src)],
            "NORN-V2-LITERAL",
            "/desk/app.ts",
            case,
        );
    }
}

const SET_MATCHED_DEPOT: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const depot = Norn.domain({ namespace: "depot", version: "1.0.0", scope: ["org", "environment"], access: "depot.yard" })
export const Crate = Norn.object(depot, {
  name: "Crate",
  implements: ["core.Process"],
  properties: { branch: T.text({ maxBytes: 64 }) },
})
export const yard = Norn.access(depot, {
  id: "yard",
  abac: { rules: [{ roles: ["keeper"], reads: Crate, resource: { branch: { principal: "branch", match: "in" } } }] },
})
"#;

const SCOPED_REFUSALS: &[(&str, &str, &str)] = &[
    (
        "actions: [approve, quote]",
        "actions: [file]",
        "creates its primary record",
    ),
    (
        "id: \"approve\",",
        "id: \"approve\", global: true,",
        "principal-relative rule",
    ),
    (
        "{ principal: \"subject_id\" }",
        "{ principal: \"subject_id\", match: \"in\" }",
        "match is",
    ),
    (
        "branch: { principal: \"branch\" }",
        "approved: { principal: \"branch\" }",
        "not a text or enum property",
    ),
    ("reads: Expense", "reads: Mandate", "reads names"),
    (
        "resource: { holder: { principal: \"subject_id\" } }",
        "resource: {}",
        "at least one resource condition",
    ),
    (
        "company: { principal: \"company\" }",
        "company: { principal: \"roles\" }",
        "reserved principal attribute",
    ),
    (
        "branch: { principal: \"branch\" }",
        "branch: { principal: \"branch\", match: \"in\" }",
        "as a single value and as a set",
    ),
    (
        "id: \"open\",",
        "id: \"open\", timers: [{ id: \"shut\", after: \"PT1H\", action: \"floor.close\" }],",
        "timer cannot fire",
    ),
    (
        "id: \"approve\",",
        "id: \"approve\", timers: [{ id: \"later\", after: \"PT1H\", action: \"floor.quote\" }],",
        "timer cannot fire",
    ),
    (
        "roles: [\"auditor\"] }",
        "roles: [\"auditor\"], grants: { auditor: [approve] } }",
        "a grant in floor.audit has no effect",
    ),
    (
        "id: \"approve\",",
        "id: \"approve\", confidentialOutcome: [\"floor.nope\"],",
        "which no object or property carries",
    ),
    (
        "manager: [close, file]",
        "manager: [close, file, approve]",
        "grants of floor.desk permits it on every record",
    ),
    (
        "roles: [\"owner\"],",
        "roles: [\"owner\", \"manager\"],",
        "roles of floor.desk permits it on every record",
    ),
    (
        "    rules: [",
        "    rules: [{ roles: [\"owner\"], actions: [approve], resource: { company: \"north\" } },",
        "roles of floor.desk permits it on every record",
    ),
    (
        "export const approve =",
        "export const early = Norn.access(floor, { id: \"early\", grants: { contractor: [\"floor.approve\"] } })\nexport const approve =",
        "a grant in floor.early has no effect",
    ),
    (
        "roles: [\"auditor\"] }",
        "roles: [\"auditor\"], abac: { rules: [{ roles: [\"auditor\"], actions: [approve], resource: { company: { principal: \"company\" } } }] } }",
        "an abac rule in floor.audit has no effect",
    ),
    (
        "company: { principal: \"company\" }",
        "company: { principal: \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" }",
        "is not a principal attribute name",
    ),
];

#[test]
fn principal_relative_rules_refuse_unscopable_actions_and_untyped_matches() {
    let source = include_str!("../../../../norn-cli/tests/fixtures/v2/scoped.ts");
    let output = expect_ok(&[("/scoped.ts", source)], &Options::default());
    let docs = envelopes(&output, &EnvelopeOptions::default()).unwrap();
    let close = &find_artifact(&docs, "floor.close.action")["payload"]["extensions"]["norn.v2/1.0.0"]
        ["action"];
    assert_eq!(close["contract"]["global"], true);
    assert_eq!(close.get("global"), None);
    let desk = find_artifact(&docs, "floor.desk.policy").to_string();
    assert!(desk.contains("norn.subject") && !desk.contains("verified_subject"));
    let mut cases = vec![(
        vec![
            ("/scoped.ts", source.to_owned()),
            ("/depot.ts", SET_MATCHED_DEPOT.to_owned()),
        ],
        "as a single value and as a set",
    )];
    for &(old, new, reason) in SCOPED_REFUSALS {
        let mutant = source.replacen(old, new, 1);
        assert_ne!(mutant, source, "{old}");
        cases.push((vec![("/scoped.ts", mutant)], reason));
    }
    let mut missed = Vec::new();
    for (files, reason) in &cases {
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (*path, text.as_str()))
            .collect();
        let found = match compile_files(&files, &Options::default()) {
            Outcome::Ok(_) => Vec::new(),
            Outcome::Err { diagnostics } => diagnostics,
        };
        if !found
            .iter()
            .any(|diag| diag.code == "NORN-V2-ACCESS" && diag.message.contains(reason))
        {
            missed.push((*reason, found));
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

#[test]
fn optional_link_read_types_as_option_and_refuses_many_link_hops() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |case| match case {
        0 => {
            let src = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "opt", version: "1.0.0", scope: ["org", "environment"], access: "opt.ops" })
export const Parent = Norn.object(app, {
  name: "Parent",
  implements: ["core.Entity"],
  properties: { code: T.text({ maxBytes: 16 }) },
})
export const Child = Norn.object(app, {
  name: "Child",
  implements: ["core.Entity"],
  properties: {
    req: T.link(Parent, "one"),
    opt: T.link(Parent, "optional"),
    label: T.text({ maxBytes: 16 }),
    has_opt: T.bool(),
  },
})
export const sync = Norn.action(app, {
  id: "sync",
  pins: { child: Child },
  decide: (ctx) => ({
    write: {
      child: {
        label: E.orElse(ctx.child.opt.code, ctx.child.req.code),
        has_opt: E.isSome(ctx.child.opt.code),
      },
    },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [sync] } })"#;
            let out = expect_ok(&[("/opt.ts", src)], &Options::default());
            let opt_reads: Vec<&CoreType> = out
                .core_programs
                .values()
                .flat_map(|program| &program.body.lets)
                .filter_map(|entry| match &entry.op {
                    Op::Read { path } if path.hops.first().map(|h| h.0.as_str()) == Some("opt") => {
                        Some(&entry.ty)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(opt_reads.len(), 2);
            assert!(
                opt_reads
                    .iter()
                    .all(|ty| matches!(ty, CoreType::Option { .. }))
            );
        }
        1 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "opt", version: "1.0.0", scope: ["org", "environment"], access: "opt.ops" })
export const Parent = Norn.object(app, {
  name: "Parent",
  implements: ["core.Entity"],
  properties: { code: T.text({ maxBytes: 16 }) },
})
export const Child = Norn.object(app, {
  name: "Child",
  implements: ["core.Entity"],
  properties: {
    opt: T.link(Parent, "optional"),
    label: T.text({ maxBytes: 16 }),
  },
})
export const bad = Norn.action(app, {
  id: "bad",
  pins: { child: Child },
  decide: (ctx) => ({ write: { child: { label: ctx.child.opt.code } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [bad] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/opt_bad.ts", src)], &Options::default())
            else {
                panic!("expected writing optional-link read directly to required field to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-TYPE"));
        }
        _ => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "opt", version: "1.0.0", scope: ["org", "environment"], access: "opt.ops" })
export const Item = Norn.object(app, {
  name: "Item",
  implements: ["core.Entity"],
  properties: { code: T.text({ maxBytes: 16 }) },
})
export const Bag = Norn.object(app, {
  name: "Bag",
  implements: ["core.Entity"],
  properties: {
    items: T.link(Item, "many"),
    label: T.text({ maxBytes: 16 }),
  },
})
export const bad = Norn.action(app, {
  id: "bad",
  pins: { bag: Bag },
  decide: (ctx) => ({ write: { bag: { label: ctx.bag.items.code } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [bad] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/many_hop.ts", src)], &Options::default())
            else {
                panic!("expected reading through a many link to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-NAME"));
        }
    });
}

#[test]
fn decimal_scale_and_bounds_narrow_monotonically_on_extends() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |case| match case {
        0 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "dec", version: "1.0.0", scope: ["org", "environment"], access: "dec.ops" })
export const Base = Norn.object(app, {
  name: "Base",
  implements: ["core.Entity"],
  properties: { qty: T.decimal({ scale: 6, lo: "0.000000", hi: "1000.000000" }) },
})
export const Narrow = Norn.object(app, {
  name: "Narrow",
  extends: Base,
  properties: { qty: T.decimal({ scale: 2, lo: "1.00", hi: "500.00" }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let _ = expect_ok(&[("/dec_ok.ts", src)], &Options::default());
        }
        1 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "dec", version: "1.0.0", scope: ["org", "environment"], access: "dec.ops" })
export const Base = Norn.object(app, {
  name: "Base",
  implements: ["core.Entity"],
  properties: { qty: T.decimal({ scale: 2, lo: "0.00", hi: "1000.00" }) },
})
export const WideScale = Norn.object(app, {
  name: "WideScale",
  extends: Base,
  properties: { qty: T.decimal({ scale: 4, lo: "0.0000", hi: "1000.0000" }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/dec_scale.ts", src)], &Options::default())
            else {
                panic!("expected wider decimal scale on subtype to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-EXTENDS"));
        }
        _ => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "dec", version: "1.0.0", scope: ["org", "environment"], access: "dec.ops" })
export const Base = Norn.object(app, {
  name: "Base",
  implements: ["core.Entity"],
  properties: { qty: T.decimal({ scale: 4, lo: "1.0000", hi: "100.0000" }) },
})
export const WideBound = Norn.object(app, {
  name: "WideBound",
  extends: Base,
  properties: { qty: T.decimal({ scale: 2, lo: "0.00", hi: "100.00" }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/dec_bound.ts", src)], &Options::default())
            else {
                panic!("expected wider decimal lower bound on subtype to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-EXTENDS"));
        }
    });
}

#[test]
fn through_and_snapshot_resolve_desugar_synthesize_and_refuse_invalid_writes() {
    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4, 5, 6, 7, 8, 9], |case| match case {
        0 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Holder = Norn.object(app, {
  name: "Holder",
  implements: ["core.Entity"],
  properties: { name: T.text({ maxBytes: 32 }) },
})
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: {
    holder: T.link(Holder, "one"),
    currency: T.currency(),
  },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    amount: T.int({ lo: 1, hi: 1000 }),
    currency: T.snapshot("folder", "currency"),
    holder_name: T.through(["folder", "holder"], "name"),
  },
  invariants: {
    same_ccy: (l) => l.currency === l.folder.currency,
  },
})
export const add_row = Norn.action(app, {
  id: "add_row",
  pins: { folder: Folder },
  produces: { row: Row },
  input: { amount: T.int({ lo: 1, hi: 1000 }) },
  decide: (ctx) => ({
    write: { row: { folder: ctx.folder, amount: ctx.input.amount } },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [add_row] } })"#;
            let out = expect_ok(&[("/snap.ts", src)], &Options::default());
            let docs = envelopes(&out, &EnvelopeOptions::default()).unwrap();
            let row = find_artifact(&docs, "snap.Row.entity");
            let props = row["payload"]["objectType"]["properties"]
                .as_array()
                .unwrap();
            assert!(props.iter().all(|p| p["id"] != "holder_name"));
            let ccy = props.iter().find(|p| p["id"] == "currency").unwrap();
            assert_eq!(ccy["immutableAfterCreate"], true);
            assert!(
                out.core_programs
                    .contains_key("snap.add_row.write.row.currency")
            );
        }
        1 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: { currency: T.currency() },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    currency: T.snapshot("folder", "currency"),
  },
})
export const add_row = Norn.action(app, {
  id: "add_row",
  pins: { folder: Folder },
  produces: { row: Row },
  decide: (ctx) => ({
    write: { row: { folder: ctx.folder, currency: ctx.folder.currency } },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [add_row] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/snap_manual.ts", src)], &Options::default())
            else {
                panic!("expected manual write to T.snapshot property to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-WRITE"));
        }
        2 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: { currency: T.currency() },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    live_ccy: T.through("folder", "currency"),
  },
})
export const bad = Norn.action(app, {
  id: "bad",
  pins: { row: Row, folder: Folder },
  decide: (ctx) => ({ write: { row: { live_ccy: ctx.folder.currency } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [bad] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/through_write.ts", src)], &Options::default())
            else {
                panic!("expected write to T.through property to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-WRITE"));
        }
        3 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: { currency: T.currency() },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    currency: T.snapshot("folder", "currency"),
  },
})
export const missing_link = Norn.action(app, {
  id: "missing_link",
  produces: { row: Row },
  decide: (_ctx) => ({ write: {} }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [missing_link] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/snap_missing.ts", src)], &Options::default())
            else {
                panic!(
                    "expected producing object with required T.snapshot without binding link to fail"
                );
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-WRITE"));
        }
        4 => {
            let src = r#"import { Agg, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: { currency: T.currency() },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    amount: T.int({ lo: 1, hi: 1000 }),
    live_ccy: T.through("folder", "currency"),
  },
})
export const bad_view = Norn.view(app, {
  id: "bad_view",
  from: Row,
  groupBy: ["live_ccy"],
  select: { total: Agg.sum("amount") },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/through_group.ts", src)], &Options::default())
            else {
                panic!("expected groupBy on T.through property to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-VIEW"));
        }
        5 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: { currency: T.currency() },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    currency: T.snapshot("folder", "currency"),
  },
})
export const stale_write = Norn.action(app, {
  id: "stale_write",
  pins: { folder: Folder },
  produces: { row: Row },
  input: { ccy: T.currency() },
  decide: (ctx) => ({
    write: {
      folder: { currency: ctx.input.ccy },
      row: { folder: ctx.folder },
    },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [stale_write] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/snap_stale.ts", src)], &Options::default())
            else {
                panic!("expected snapshot capturing target mutated in same action to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-WRITE"));
        }
        6 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Holder = Norn.object(app, {
  name: "Holder",
  implements: ["core.Entity"],
  properties: { currency: T.currency() },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    row_id: T.text({ maxBytes: 16 }),
    position: T.int({ lo: 1, hi: 20 }),
    holder: T.link(Holder, "one"),
    currency: T.snapshot("holder", "currency"),
  },
})
export const Sheet = Norn.object(app, {
  name: "Sheet",
  implements: ["core.Entity"],
  properties: { title: T.text({ maxBytes: 32 }) },
  ownedRows: { rows: { of: Row, max: 10 } },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/snap_rows.ts", src)], &Options::default())
            else {
                panic!("expected ownedRows child with T.snapshot to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-ROWS"));
        }
        7 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: { code: T.text({ maxBytes: 32 }) },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    code: T.snapshot("folder", "code"),
  },
})
export const bad_receipt = Norn.action(app, {
  id: "bad_receipt",
  pins: { row: Row },
  acceptReceipt: {
    binding: "row",
    referenceField: "ref",
    manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    digestProperty: "code",
  },
  decide: (_ctx) => ({}),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [bad_receipt] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/snap_receipt.ts", src)], &Options::default())
            else {
                panic!("expected acceptReceipt onto T.snapshot to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-EFFECT"));
        }
        8 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Folder = Norn.object(app, {
  name: "Folder",
  implements: ["core.Entity"],
  properties: { balance: T.int({ lo: 0, hi: 1000 }) },
})
export const Row = Norn.object(app, {
  name: "Row",
  implements: ["core.Entity"],
  properties: {
    folder: T.link(Folder, "one"),
    balance: T.snapshot("folder", "balance"),
  },
})
export const bad_ledger = Norn.ledger(app, { id: "bad_ledger", on: Row, quantity: "balance" })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/snap_ledger.ts", src)], &Options::default())
            else {
                panic!("expected ledger on T.snapshot to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-LEDGER"));
        }
        _ => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snap", version: "1.0.0", scope: ["org", "environment"], access: "snap.ops" })
export const Node = Norn.object(app, {
  name: "Node",
  implements: ["core.Entity"],
  properties: {
    parent: T.link("snap.Node", "optional"),
    code: T.text({ maxBytes: 16 }),
    grand_code: T.through("parent", "parent_code"),
    parent_code: T.through("parent", "code"),
  },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let out = expect_ok(&[("/through_order.ts", src)], &Options::default());
            let docs = envelopes(&out, &EnvelopeOptions::default()).unwrap();
            let node = find_artifact(&docs, "snap.Node.entity");
            assert_eq!(
                node["payload"]["extensions"][super::envelope::EXTENSION_KEY]["object"]["through"]
                    ["grand_code"]["path"]["hops"],
                json!(["parent", "parent"])
            );
        }
    });
}

fn verify_non_blank_authoring_case(case: u8, base_opts: &Options, pat: &str) {
    match case {
        0 => {
            let tighter = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "ext", version: "1.0.0", scope: ["org", "environment"], access: "ext.ops" })
export const StrictCard = Norn.object(app, {
  name: "StrictCard",
  extends: "desk.BaseCard",
  properties: {
    code: T.text({ maxBytes: 16, nonBlank: true }),
    plain: T.text({ maxBytes: 16, nonBlank: true }),
  },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let out = expect_ok(&[("/ext.ts", tighter)], base_opts);
            let docs = envelopes(&out, &EnvelopeOptions::default()).unwrap();
            let sub = find_artifact(&docs, "ext.StrictCard.entity");
            let sub_props = sub["payload"]["objectType"]["properties"]
                .as_array()
                .unwrap();
            assert_eq!(
                sub_props.iter().find(|p| p["id"] == "plain").unwrap()["constraints"]["pattern"],
                pat
            );
        }
        1 => {
            let weaker = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "ext", version: "1.0.0", scope: ["org", "environment"], access: "ext.ops" })
export const WeakCard = Norn.object(app, {
  name: "WeakCard",
  extends: "desk.BaseCard",
  properties: { code: T.text({ maxBytes: 32 }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } = compile_files(&[("/weak.ts", weaker)], base_opts)
            else {
                panic!("expected subtype weakening nonBlank to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-EXTENDS"));
        }
        2 => {
            let false_flag = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.ops" })
export const Bad = Norn.object(app, { name: "Bad", implements: ["core.Entity"], properties: { code: T.text({ maxBytes: 16, nonBlank: false }) } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/bad.ts", false_flag)], &Options::default())
            else {
                panic!("expected nonBlank: false to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-LITERAL"));
        }
        3 => {
            let nested_list = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.ops" })
export const Bad = Norn.object(app, { name: "Bad", implements: ["core.Entity"], properties: { tags: T.list(T.text({ maxBytes: 16, nonBlank: true }), { maxLen: 4 }) } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/list.ts", nested_list)], &Options::default())
            else {
                panic!("expected nested list nonBlank to fail");
            };
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.code == "NORN-V2-LITERAL" && d.message.contains("object properties"))
            );
        }
        4 => {
            let action_input = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.ops" })
export const Card = Norn.object(app, { name: "Card", implements: ["core.Entity"], properties: { code: T.text({ maxBytes: 16 }) } })
export const make = Norn.action(app, {
  id: "make",
  produces: { card: Card },
  input: { code: T.text({ maxBytes: 16, nonBlank: true }) },
  decide: (ctx) => ({ write: { card: { code: ctx.input.code } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [make] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/input.ts", action_input)], &Options::default())
            else {
                panic!("expected action input nonBlank to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-LITERAL"));
        }
        _ => {
            let nested_rec = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.ops" })
export const Bad = Norn.object(app, { name: "Bad", implements: ["core.Entity"], properties: { meta: T.record({ label: T.text({ maxBytes: 16, nonBlank: true }) }) } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/rec.ts", nested_rec)], &Options::default())
            else {
                panic!("expected nested record nonBlank to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-LITERAL"));
        }
    }
}

#[test]
fn non_blank_text_emits_pattern_composes_reloads_and_refuses_weakening_or_nesting() {
    let base_src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.ops" })
export const BaseCard = Norn.object(app, {
  name: "BaseCard",
  implements: ["core.Entity"],
  properties: {
    code: T.text({ maxBytes: 32, nonBlank: true }),
    plain: T.text({ maxBytes: 32 }),
    note: T.option(T.text({ maxBytes: 64, nonBlank: true })),
    secret: T.protected("desk.hidden", T.text({ maxBytes: 32, nonBlank: true })),
  },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;

    let base_out = expect_ok(&[("/base.ts", base_src)], &Options::default());
    let base_docs = envelopes(&base_out, &EnvelopeOptions::default()).unwrap();
    let entity = find_artifact(&base_docs, "desk.BaseCard.entity");
    let props = entity["payload"]["objectType"]["properties"]
        .as_array()
        .unwrap();
    let prop = |id: &str| props.iter().find(|p| p["id"] == id).unwrap();
    let pat = super::types::NON_BLANK_TEXT_PATTERN;
    assert_eq!(prop("code")["constraints"]["pattern"], pat);
    assert!(prop("plain").get("constraints").is_none());
    assert_eq!(prop("note")["constraints"]["pattern"], pat);
    assert_eq!(prop("note")["constraints"]["nullable"], true);
    assert_eq!(prop("secret")["constraints"]["pattern"], pat);

    let reloaded = base_objects_from_envelopes(&base_docs);
    let base_opts = Options {
        base_objects: reloaded,
        ..Options::default()
    };

    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4, 5], |case| {
        verify_non_blank_authoring_case(case, &base_opts, pat);
    });
}

#[test]
fn intervals_overlap_lowers_four_instants_and_refuses_non_instants() {
    norn_testkit::finite::check_property([0_u8, 1, 2], |case| match case {
        0 => {
            let src = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "sched", version: "1.0.0", scope: ["org", "environment"], access: "sched.ops" })
export const Slot = Norn.object(app, {
  name: "Slot",
  implements: ["core.Entity"],
  properties: { start_at: T.instant(), end_at: T.instant(), conflicted: T.bool() },
})
export const check = Norn.action(app, {
  id: "check",
  pins: { a: Slot, b: Slot },
  decide: (ctx) => ({
    write: {
      a: {
        conflicted: E.intervalsOverlap(ctx.a.start_at, ctx.a.end_at, ctx.b.start_at, ctx.b.end_at),
      },
    },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [check] } })"#;
            let out = expect_ok(&[("/sched.ts", src)], &Options::default());
            let has_overlap = out
                .core_programs
                .values()
                .flat_map(|program| &program.body.lets)
                .any(|entry| matches!(entry.op, Op::IntervalsOverlap { .. }));
            assert!(has_overlap);
        }
        1 => {
            let src = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "sched", version: "1.0.0", scope: ["org", "environment"], access: "sched.ops" })
export const Slot = Norn.object(app, {
  name: "Slot",
  implements: ["core.Entity"],
  properties: { start_at: T.option(T.instant()), end_at: T.instant(), conflicted: T.bool() },
})
export const check = Norn.action(app, {
  id: "check",
  pins: { a: Slot, b: Slot },
  decide: (ctx) => ({
    write: {
      a: {
        conflicted: E.intervalsOverlap(ctx.a.start_at, ctx.a.end_at, ctx.b.start_at, ctx.b.end_at),
      },
    },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [check] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/opt.ts", src)], &Options::default())
            else {
                panic!("expected optional instant in E.intervalsOverlap to fail");
            };
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.code == "NORN-V2-TYPE" && d.message.contains("E.orElse"))
            );
        }
        _ => {
            let src = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "sched", version: "1.0.0", scope: ["org", "environment"], access: "sched.ops" })
export const Slot = Norn.object(app, {
  name: "Slot",
  implements: ["core.Entity"],
  properties: { start_day: T.date(), end_day: T.date(), conflicted: T.bool() },
})
export const check = Norn.action(app, {
  id: "check",
  pins: { a: Slot, b: Slot },
  decide: (ctx) => ({
    write: {
      a: {
        conflicted: E.intervalsOverlap(ctx.a.start_day, ctx.a.end_day, ctx.b.start_day, ctx.b.end_day),
      },
    },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [check] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/date.ts", src)], &Options::default())
            else {
                panic!("expected date in E.intervalsOverlap to fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-TYPE"));
        }
    });
}

fn builder_members(source: &str, marker: &str) -> Vec<String> {
    let Some(rest) = source.split_once(marker).map(|(_, tail)| tail) else {
        return Vec::new();
    };
    let Some(body) = rest.split_once("} as const").map(|(head, _)| head) else {
        return Vec::new();
    };
    body.lines()
        .filter_map(|line| {
            let trimmed = line.strip_prefix("  ")?;
            if trimmed.starts_with(' ') || trimmed.starts_with('|') {
                return None;
            }
            let ident = trimmed
                .split([':', ','])
                .next()
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })?;
            Some(ident.to_owned())
        })
        .collect()
}

#[test]
fn every_v2_type_and_expr_builder_has_compiler_support() {
    let builders_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/norn-ts/src/v2/builders.ts");
    let builders = std::fs::read_to_string(&builders_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", builders_path.display()));
    let types_src = include_str!("types.rs");
    let dx_src = include_str!("dx.rs");
    let dx_agg_rev_src = include_str!("dx_agg_rev.rs");
    let syntax_src = include_str!("syntax.rs");
    let anf_src = include_str!("anf.rs");
    let expr_src = include_str!("expr.rs");
    let core_ty_src = include_str!("core_ty.rs");

    let t_members = builder_members(&builders, "export const T = {\n");
    let e_members = builder_members(&builders, "export const E = {\n");
    assert!(!t_members.is_empty() && !e_members.is_empty());

    let mut pairs: Vec<(&'static str, String)> = Vec::new();
    for m in t_members {
        pairs.push(("T", m));
    }
    for m in e_members {
        pairs.push(("E", m));
    }

    norn_testkit::finite::check_property(pairs, |(ns, member)| {
        let needle = format!("\"{member}\"");
        if ns == "T" {
            assert!(
                types_src.contains(&needle)
                    || dx_src.contains(&needle)
                    || dx_agg_rev_src.contains(&needle)
                    || syntax_src.contains(&needle),
                "T.{member} has no compiler arm in types.rs, dx.rs, dx_agg_rev.rs or syntax.rs"
            );
        } else {
            assert!(
                anf_src.contains(&needle)
                    || expr_src.contains(&needle)
                    || core_ty_src.contains(&needle),
                "E.{member} has no compiler arm in anf.rs, expr.rs or core_ty.rs"
            );
        }
    });
}

#[test]
fn object_immutability_create_only_and_lifecycle_immutable_states_compile_inherit_and_refuse() {
    let base_src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "imm",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "imm.ops",
})
export const AuditEvent = Norn.object(app, {
  name: "AuditEvent",
  implements: ["core.Entity"],
  immutable: true,
  properties: {
    code: T.text({ maxBytes: 32 }),
    amount: T.int({ lo: 1, hi: 1000 }),
  },
})
export const Voucher = Norn.object(app, {
  name: "Voucher",
  implements: ["core.Entity"],
  createOnly: ["currency", "amount"],
  lifecycle: {
    states: ["draft", "posted", "voided"],
    initial: "draft",
    immutable: ["posted", "voided"],
    endings: { voided: "cancelled" },
  },
  properties: {
    currency: T.currency(),
    amount: T.int({ lo: 1, hi: 10000 }),
    memo: T.text({ maxBytes: 64 }),
  },
})
export const not_draft = Norn.refusal(app, { code: "not_draft", status: "conflict" })
export const not_posted = Norn.refusal(app, { code: "not_posted", status: "conflict" })
export const record = Norn.action(app, {
  id: "record",
  produces: { ev: AuditEvent },
  input: { code: T.text({ maxBytes: 32 }), amount: T.int({ lo: 1, hi: 1000 }) },
  decide: (ctx) => ({
    write: { ev: { code: ctx.input.code, amount: ctx.input.amount } },
  }),
})
export const post_voucher = Norn.action(app, {
  id: "post_voucher",
  pins: { v: Voucher },
  refusal: [not_draft],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.v.status !== "draft", not_draft)],
    write: { v: { status: "posted" } },
  }),
})
export const void_voucher = Norn.action(app, {
  id: "void_voucher",
  pins: { v: Voucher },
  refusal: [not_posted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.v.status !== "posted", not_posted)],
    write: { v: { status: "voided" } },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [record, post_voucher, void_voucher] } })"#;

    let out = expect_ok(&[("/imm.ts", base_src)], &Options::default());
    let docs = envelopes(&out, &EnvelopeOptions::default()).unwrap();
    let audit = find_artifact(&docs, "imm.AuditEvent.entity");
    assert_eq!(audit["payload"]["objectType"]["immutable"], true);
    let voucher = find_artifact(&docs, "imm.Voucher.entity");
    let v_props = voucher["payload"]["objectType"]["properties"]
        .as_array()
        .unwrap();
    for field in ["currency", "amount"] {
        let p = v_props.iter().find(|p| p["id"] == field).unwrap();
        assert_eq!(p["immutableAfterCreate"], true);
    }
    let memo = v_props.iter().find(|p| p["id"] == "memo").unwrap();
    assert!(memo.get("immutableAfterCreate").is_none());
    assert_eq!(
        voucher["payload"]["objectType"]["lifecycles"][0]["immutable"],
        json!(["posted", "voided"])
    );

    let reloaded = base_objects_from_envelopes(&docs);
    let base_opts = Options {
        base_objects: reloaded,
        ..Options::default()
    };

    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4, 5, 6, 7], |case| match case {
        0 => {
            let sub = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "imm_sub", version: "1.0.0", scope: ["org", "environment"], access: "imm_sub.ops" })
export const SubAudit = Norn.object(app, {
  name: "SubAudit",
  extends: "imm.AuditEvent",
  properties: { tag: T.text({ maxBytes: 16 }) },
})
export const edit = Norn.action(app, {
  id: "edit",
  pins: { ev: SubAudit },
  decide: (_ctx) => ({ write: { ev: { tag: "x" } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [edit] } })"#;
            let Outcome::Err { diagnostics } = compile_files(&[("/sub.ts", sub)], &base_opts)
            else {
                panic!("editing subtype of inherited immutable object must fail");
            };
            assert!(
                diagnostics.iter().any(|d| d.code == "NORN-V2-WRITE"),
                "expected NORN-V2-WRITE, got: {diagnostics:?}"
            );
        }
        1 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "imm_sub", version: "1.0.0", scope: ["org", "environment"], access: "imm_sub.ops" })
export const Relaxed = Norn.object(app, {
  name: "Relaxed",
  extends: "imm.AuditEvent",
  immutable: false,
  properties: {},
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } = compile_files(&[("/relax.ts", bad)], &base_opts)
            else {
                panic!("loosening inherited immutable: true to false must fail");
            };
            assert!(
                diagnostics.iter().any(|d| d.code == "NORN-V2-EXTENDS"),
                "expected NORN-V2-EXTENDS, got: {diagnostics:?}"
            );
        }
        2 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "imm_sub", version: "1.0.0", scope: ["org", "environment"], access: "imm_sub.ops" })
export const edit_ccy = Norn.action(app, {
  id: "edit_ccy",
  pins: { v: "imm.Voucher" },
  decide: (_ctx) => ({ write: { v: { amount: 50 } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [edit_ccy] } })"#;
            let Outcome::Err { diagnostics } = compile_files(&[("/co.ts", bad)], &base_opts) else {
                panic!("writing reloaded createOnly field on existing object must fail");
            };
            assert!(
                diagnostics.iter().any(|d| d.code == "NORN-V2-WRITE"),
                "expected NORN-V2-WRITE, got: {diagnostics:?}"
            );
        }
        3 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad", version: "1.0.0", scope: ["org", "environment"], access: "bad.ops" })
export const Doc = Norn.object(app, {
  name: "Doc",
  implements: ["core.Entity"],
  createOnly: ["status"],
  lifecycle: { states: ["draft", "posted"], initial: "draft" },
  properties: { title: T.text({ maxBytes: 16 }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/bad_status.ts", bad)], &Options::default())
            else {
                panic!("createOnly naming lifecycle status must fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-LIFECYCLE"));
        }
        4 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad", version: "1.0.0", scope: ["org", "environment"], access: "bad.ops" })
export const Doc = Norn.object(app, {
  name: "Doc",
  implements: ["core.Entity"],
  createOnly: ["missing"],
  properties: { title: T.text({ maxBytes: 16 }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/bad_missing.ts", bad)], &Options::default())
            else {
                panic!("createOnly naming undeclared property must fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-NAME"));
        }
        5 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad", version: "1.0.0", scope: ["org", "environment"], access: "bad.ops" })
export const Doc = Norn.object(app, {
  name: "Doc",
  implements: ["core.Entity"],
  lifecycle: { states: ["draft", "posted"], initial: "draft", immutable: ["ghost"] },
  properties: { title: T.text({ maxBytes: 16 }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/bad_imm_state.ts", bad)], &Options::default())
            else {
                panic!("lifecycle.immutable naming undeclared state must fail");
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-LIFECYCLE"));
        }
        6 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad", version: "1.0.0", scope: ["org", "environment"], access: "bad.ops" })
export const Target = Norn.object(app, {
  name: "Target",
  implements: ["core.Entity"],
  properties: { label: T.text({ maxBytes: 16 }) },
})
export const Fixed = Norn.object(app, {
  name: "Fixed",
  implements: ["core.Entity"],
  immutable: true,
  properties: { label: T.text({ maxBytes: 16 }) },
  links: { target: T.link(Target, "one") },
})
export const relink = Norn.action(app, {
  id: "relink",
  pins: { f: Fixed, t: Target },
  decide: (ctx) => ({ write: { f: { target: ctx.t } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [relink] } })"#;
            let Outcome::Err { diagnostics } =
                compile_files(&[("/bad_relink.ts", bad)], &Options::default())
            else {
                panic!("relinking an existing immutable object must fail");
            };
            assert!(
                diagnostics.iter().any(|d| d.code == "NORN-V2-WRITE"),
                "expected NORN-V2-WRITE, got: {diagnostics:?}"
            );
        }
        _ => {
            let sub = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "imm_sub", version: "1.0.0", scope: ["org", "environment"], access: "imm_sub.ops" })
export const TightVoucher = Norn.object(app, {
  name: "TightVoucher",
  extends: "imm.Voucher",
  createOnly: ["memo"],
  properties: {},
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let sub_out = expect_ok(&[("/tight.ts", sub)], &base_opts);
            let sub_docs = envelopes(&sub_out, &EnvelopeOptions::default()).unwrap();
            let tight = find_artifact(&sub_docs, "imm_sub.TightVoucher.entity");
            let props = tight["payload"]["objectType"]["properties"]
                .as_array()
                .unwrap();
            let memo = props.iter().find(|p| p["id"] == "memo").unwrap();
            assert_eq!(memo["immutableAfterCreate"], true);
        }
    });
}

#[test]
fn derived_aggregates_and_reversals_compile_reload_and_refuse_invalid_forms() {
    let base_src = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "vault",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "vault.ops",
})
export const Bucket = Norn.object(app, {
  name: "Bucket",
  implements: ["core.Entity"],
  properties: {
    currency: T.enum(["USD", "EUR"]),
    entry_count: T.derivedCount({
      from: "vault.Posting",
      via: "bucket",
      where: (row) => !row.reversed,
      hi: 100000,
    }),
    balance: T.derivedSum({
      from: "vault.Posting",
      via: "bucket",
      field: "amount",
      type: T.decimal({
        scale: 2,
        lo: "-1000000.00",
        hi: "1000000.00",
        currencySource: { links: [], property: "currency" },
        additivity: { kind: "additive" },
      }),
      negateWhen: (row) => row.is_reversal,
    }),
  },
})
export const Posting = Norn.object(app, {
  name: "Posting",
  implements: ["core.Entity"],
  markings: ["vault.audit"],
  reversible: { order: "latest_first", parent: "bucket" },
  properties: {
    amount: T.decimal({
      scale: 2,
      lo: "0.01",
      hi: "100000.00",
      currencySource: { links: ["bucket"], property: "currency" },
      additivity: { kind: "additive" },
    }),
  },
  links: {
    bucket: T.link(Bucket, "one"),
  },
})
export const post = Norn.action(app, {
  id: "post",
  pins: { bucket: Bucket },
  produces: { posting: Posting },
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "100000.00" }) },
  decide: (ctx) => ({
    write: {
      posting: { amount: ctx.input.amount, bucket: ctx.bucket },
    },
  }),
})
export const undo = Norn.action(app, {
  id: "undo",
  pins: { bucket: Bucket, orig: Posting },
  produces: { rev: Posting },
  reverses: { target: "orig", produced: "rev" },
  decide: (ctx) => ({
    write: {
      rev: { amount: ctx.orig.amount, bucket: ctx.bucket },
    },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [post, undo] } })"#;

    let base_out = expect_ok(&[("/vault.ts", base_src)], &Options::default());
    let base_docs = envelopes(&base_out, &EnvelopeOptions::default()).unwrap();
    let bucket = find_artifact(&base_docs, "vault.Bucket.entity");
    let posting = find_artifact(&base_docs, "vault.Posting.entity");
    let undo_doc = find_artifact(&base_docs, "vault.undo.action");
    let aggs = bucket["payload"]["extensions"]["norn.v2/1.0.0"]["derivedAggregates"]
        .as_array()
        .unwrap();
    assert_eq!(aggs.len(), 2);
    let rev = &posting["payload"]["extensions"]["norn.v2/1.0.0"]["reversal"];
    assert_eq!(rev["order"], "latest_first");
    let rev_prop_id = rev["chain"]["revisionProperty"].as_str().unwrap();
    let bucket_props = bucket["payload"]["objectType"]["properties"]
        .as_array()
        .unwrap();
    let rev_prop = bucket_props
        .iter()
        .find(|p| p["id"] == rev_prop_id)
        .unwrap();
    assert_eq!(rev_prop["markings"], json!(["vault.audit"]));
    assert_eq!(
        undo_doc["payload"]["extensions"]["norn.v2/1.0.0"]["action"]["reverses"]["target"],
        "orig"
    );
    assert_eq!(
        undo_doc["payload"]["extensions"]["norn.v2/1.0.0"]["action"]["reverses"]["produced"],
        "rev"
    );

    let reloaded = base_objects_from_envelopes(&base_docs);
    let base_opts = Options {
        base_objects: reloaded,
        ..Options::default()
    };

    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4, 5, 6, 7], |case| match case {
        0 => {
            let ext = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "vault_ext",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "vault_ext.ops",
})
export const SpecialPosting = Norn.object(app, {
  name: "SpecialPosting",
  extends: "vault.Posting",
  properties: { memo: T.text({ maxBytes: 32 }) },
})
export const undo_special = Norn.action(app, {
  id: "undo_special",
  pins: { bucket: "vault.Bucket", orig: SpecialPosting },
  produces: { rev: SpecialPosting },
  reverses: { target: "orig", produced: "rev" },
  decide: (ctx) => ({
    write: {
      rev: { amount: ctx.orig.amount, memo: ctx.orig.memo, bucket: ctx.bucket },
    },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [undo_special] } })"#;
            expect_ok(&[("/ext.ts", ext)], &base_opts);
        }
        1 => {
            let any_src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({
  namespace: "anyrev",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "anyrev.ops",
})
export const Note = Norn.object(app, {
  name: "Note",
  implements: ["core.Entity"],
  reversible: true,
  properties: { qty: T.int({ lo: 1, hi: 100 }) },
})
export const SubNote = Norn.object(app, {
  name: "SubNote",
  extends: Note,
  properties: { tag: T.text({ maxBytes: 16 }) },
})
export const undo = Norn.action(app, {
  id: "undo",
  pins: { orig: SubNote },
  produces: { rev: SubNote },
  reverses: { target: "orig", produced: "rev" },
  decide: (ctx) => ({
    write: { rev: { qty: ctx.orig.qty, tag: ctx.orig.tag } },
  }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [undo] } })"#;
            let out = expect_ok(&[("/any.ts", any_src)], &Options::default());
            let docs = envelopes(&out, &EnvelopeOptions::default()).unwrap();
            let note = find_artifact(&docs, "anyrev.Note.entity");
            let note_rev = &note["payload"]["extensions"]["norn.v2/1.0.0"]["reversal"];
            assert_eq!(note_rev.get("order"), None);
            assert_eq!(note_rev.get("chain"), None);
        }
        2 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad1", version: "1.0.0", scope: ["org", "environment"], access: "bad1.ops" })
export const Parent = Norn.object(app, {
  name: "Parent",
  implements: ["core.Entity"],
  properties: { n: T.derivedCount({ from: "bad1.Child", via: "parent" }) },
})
export const Child = Norn.object(app, {
  name: "Child",
  implements: ["core.Entity"],
  links: { parent: T.link(Parent, "one") },
})
export const tamper = Norn.action(app, {
  id: "tamper",
  pins: { p: Parent },
  decide: () => ({ write: { p: { n: 5 } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [tamper] } })"#;
            assert!(matches!(
                compile_files(&[("/bad1.ts", bad)], &Options::default()),
                Outcome::Err { .. }
            ));
        }
        3 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad2", version: "1.0.0", scope: ["org", "environment"], access: "bad2.ops" })
export const Event = Norn.object(app, {
  name: "Event",
  implements: ["core.Entity"],
  reversible: true,
  properties: { qty: T.int({ lo: 1, hi: 10 }) },
})
export const tamper = Norn.action(app, {
  id: "tamper",
  pins: { ev: Event },
  decide: () => ({ write: { ev: { reversed: true } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [tamper] } })"#;
            assert!(matches!(
                compile_files(&[("/bad2.ts", bad)], &Options::default()),
                Outcome::Err { .. }
            ));
        }
        4 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad3", version: "1.0.0", scope: ["org", "environment"], access: "bad3.ops" })
export const Parent = Norn.object(app, {
  name: "Parent",
  implements: ["core.Entity"],
  properties: {
    total: T.derivedSum({
      from: "bad3.Child",
      via: "parent",
      field: "qty",
      type: T.decimal({ scale: 2, lo: "0.00", hi: "100.00" }),
    }),
  },
})
export const Child = Norn.object(app, {
  name: "Child",
  implements: ["core.Entity"],
  properties: { qty: T.int({ lo: 0, hi: 10 }) },
  links: { parent: T.link(Parent, "one") },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            assert!(matches!(
                compile_files(&[("/bad3.ts", bad)], &Options::default()),
                Outcome::Err { .. }
            ));
        }
        5 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad4", version: "1.0.0", scope: ["org", "environment"], access: "bad4.ops" })
export const Parent = Norn.object(app, {
  name: "Parent",
  implements: ["core.Entity"],
  properties: { n: T.derivedCount({ from: "bad4.Child", via: "parent", hi: 0 }) },
})
export const Child = Norn.object(app, {
  name: "Child",
  implements: ["core.Entity"],
  links: { parent: T.link(Parent, "one") },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            assert!(matches!(
                compile_files(&[("/bad4.ts", bad)], &Options::default()),
                Outcome::Err { .. }
            ));
        }
        6 => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad5", version: "1.0.0", scope: ["org", "environment"], access: "bad5.ops" })
export const Event = Norn.object(app, {
  name: "Event",
  implements: ["core.Entity"],
  reversible: { order: "latest_first", parent: "missing_link" },
  properties: { qty: T.int({ lo: 1, hi: 10 }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            assert!(matches!(
                compile_files(&[("/bad5.ts", bad)], &Options::default()),
                Outcome::Err { .. }
            ));
        }
        _ => {
            let bad = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "bad6", version: "1.0.0", scope: ["org", "environment"], access: "bad6.ops" })
export const Plain = Norn.object(app, {
  name: "Plain",
  implements: ["core.Entity"],
  properties: { qty: T.int({ lo: 1, hi: 10 }) },
})
export const undo = Norn.action(app, {
  id: "undo",
  pins: { orig: Plain },
  produces: { rev: Plain },
  reverses: { target: "orig", produced: "rev" },
  decide: (ctx) => ({ write: { rev: { qty: ctx.orig.qty } } }),
})
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [undo] } })"#;
            assert!(matches!(
                compile_files(&[("/bad6.ts", bad)], &Options::default()),
                Outcome::Err { .. }
            ));
        }
    });
}

fn verify_immutable_ledger_and_rev_case(case: u8, imm_base_opts: &Options) {
    let (file, src, opts, code) = match case {
        0 => (
            "/hl0.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl", version: "1.0.0", scope: ["org", "environment"], access: "hl.ops" })
export const Vault = Norn.object(app, { name: "Vault", implements: ["core.Entity"], immutable: true, properties: { balance: T.int({ lo: 0, hi: 1000 }) } })
export const bal = Norn.ledger(app, { id: "bal", on: Vault, quantity: "balance" })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            Options::default(),
            "NORN-V2-LEDGER",
        ),
        1 => (
            "/hl1.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl_sub", version: "1.0.0", scope: ["org", "environment"], access: "hl_sub.ops" })
export const SubVault = Norn.object(app, { name: "SubVault", extends: "hbase.FixedBase", properties: { extra: T.text({ maxBytes: 16 }) } })
export const bal = Norn.ledger(app, { id: "bal", on: SubVault, quantity: "balance" })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            imm_base_opts.clone(),
            "NORN-V2-LEDGER",
        ),
        2 => (
            "/hl2.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl", version: "1.0.0", scope: ["org", "environment"], access: "hl.ops" })
export const Entry = Norn.object(app, { name: "Entry", implements: ["core.Entity"], immutable: true, reversible: true, properties: { qty: T.int({ lo: 1, hi: 100 }) } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            Options::default(),
            "NORN-V2-REVERSAL",
        ),
        3 => (
            "/hl3.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl_sub", version: "1.0.0", scope: ["org", "environment"], access: "hl_sub.ops" })
export const SubEntry = Norn.object(app, { name: "SubEntry", extends: "hbase.FixedBase", reversible: { order: "any" }, properties: {} })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            imm_base_opts.clone(),
            "NORN-V2-REVERSAL",
        ),
        4 => (
            "/hl4.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl", version: "1.0.0", scope: ["org", "environment"], access: "hl.ops" })
export const Bucket = Norn.object(app, { name: "Bucket", implements: ["core.Entity"], immutable: true, properties: { code: T.text({ maxBytes: 16 }) } })
export const Posting = Norn.object(app, { name: "Posting", implements: ["core.Entity"], reversible: { order: "latest_first", parent: "bucket" }, properties: { qty: T.int({ lo: 1, hi: 100 }) }, links: { bucket: T.link(Bucket, "one") } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            Options::default(),
            "NORN-V2-REVERSAL",
        ),
        _ => (
            "/hl5.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl_sub", version: "1.0.0", scope: ["org", "environment"], access: "hl_sub.ops" })
export const SubBucket = Norn.object(app, { name: "SubBucket", extends: "hbase.FixedBase", properties: {} })
export const Posting = Norn.object(app, { name: "Posting", implements: ["core.Entity"], reversible: { order: "latest_first", parent: "bucket" }, properties: { qty: T.int({ lo: 1, hi: 100 }) }, links: { bucket: T.link(SubBucket, "one") } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            imm_base_opts.clone(),
            "NORN-V2-REVERSAL",
        ),
    };
    let diags = expect_err(&[(file, src)], &opts);
    assert!(
        diags.iter().any(|d| d.code == code),
        "case {case}: expected {code}, got: {diags:?}"
    );
}

fn verify_immutable_agg_and_extends_case(
    case: u8,
    imm_base_opts: &Options,
    chain_base_opts: &Options,
) {
    if case == 8 {
        let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl", version: "1.0.0", scope: ["org", "environment"], access: "hl.ops" })
export const Bucket = Norn.object(app, { name: "Bucket", implements: ["core.Entity"], properties: { count: T.derivedCount({ from: "hl.Posting", via: "bucket" }), total: T.derivedSum({ from: "hl.Posting", via: "bucket", field: "qty", type: T.int({ lo: 0, hi: 10000 }) }) } })
export const Posting = Norn.object(app, { name: "Posting", implements: ["core.Entity"], immutable: true, reversible: false, properties: { qty: T.int({ lo: 1, hi: 100 }) }, links: { bucket: T.link(Bucket, "one") } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
        let _ = expect_ok(&[("/hl8.ts", src)], &Options::default());
        return;
    }
    let (file, src, opts, code) = match case {
        6 => (
            "/hl6.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl", version: "1.0.0", scope: ["org", "environment"], access: "hl.ops" })
export const Bucket = Norn.object(app, { name: "Bucket", implements: ["core.Entity"], immutable: true, properties: { count: T.derivedCount({ from: "hl.Posting", via: "bucket" }) } })
export const Posting = Norn.object(app, { name: "Posting", implements: ["core.Entity"], properties: { qty: T.int({ lo: 1, hi: 100 }) }, links: { bucket: T.link(Bucket, "one") } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            Options::default(),
            "NORN-V2-AGGREGATE",
        ),
        7 => (
            "/hl7.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl_sub", version: "1.0.0", scope: ["org", "environment"], access: "hl_sub.ops" })
export const SubBucket = Norn.object(app, { name: "SubBucket", extends: "hbase.FixedBase", properties: { total: T.derivedSum({ from: "hl_sub.Posting", via: "bucket", field: "qty", type: T.int({ lo: 0, hi: 10000 }) }) } })
export const Posting = Norn.object(app, { name: "Posting", implements: ["core.Entity"], properties: { qty: T.int({ lo: 1, hi: 100 }) }, links: { bucket: T.link(SubBucket, "one") } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            imm_base_opts.clone(),
            "NORN-V2-AGGREGATE",
        ),
        9 => (
            "/hl9.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl_sub", version: "1.0.0", scope: ["org", "environment"], access: "hl_sub.ops" })
export const FrozenBucket = Norn.object(app, { name: "FrozenBucket", extends: "cbase.Bucket", immutable: true, properties: {} })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            chain_base_opts.clone(),
            "NORN-V2-EXTENDS",
        ),
        _ => (
            "/hl10.ts",
            r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hl_sub", version: "1.0.0", scope: ["org", "environment"], access: "hl_sub.ops" })
export const FrozenPosting = Norn.object(app, { name: "FrozenPosting", extends: "cbase.Posting", immutable: true, properties: {} })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#,
            chain_base_opts.clone(),
            "NORN-V2-EXTENDS",
        ),
    };
    let diags = expect_err(&[(file, src)], &opts);
    assert!(
        diags.iter().any(|d| d.code == code),
        "case {case}: expected {code}, got: {diags:?}"
    );
}

fn verify_catalog_and_base_lifecycle_case(case: u8, chain_base_opts: &Options) {
    match case {
        11 => {
            for bad_row in ["count: 0", "total: 0"] {
                let src = format!(
                    r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const app = Norn.domain({{ namespace: "cat", version: "1.0.0", scope: ["org", "environment"], access: "cat.ops" }})
export const Bucket = Norn.object(app, {{ name: "Bucket", implements: ["core.Entity"], properties: {{ code: T.text({{ maxBytes: 16 }}), count: T.derivedCount({{ from: "cat.Posting", via: "bucket" }}), total: T.derivedSum({{ from: "cat.Posting", via: "bucket", field: "qty", type: T.int({{ lo: 0, hi: 1000 }}) }}) }}, unique: [["code"]], catalog: {{ tier: "config", action: "cat.seed", rows: [{{ key: "a", fields: {{ code: "A", {bad_row} }} }}] }} }})
export const Posting = Norn.object(app, {{ name: "Posting", implements: ["core.Entity"], properties: {{ qty: T.int({{ lo: 1, hi: 100 }}) }}, links: {{ bucket: T.link(Bucket, "one") }} }})
export const ops = Norn.access(app, {{ id: "ops", roles: ["viewer"] }})"#
                );
                let diags = expect_err(&[("/cat1.ts", &src)], &Options::default());
                assert!(diags.iter().any(|d| d.code == "NORN-V2-LITERAL"));
            }
        }
        12 => {
            for bad_row in ["reversed: false", "is_reversal: false"] {
                let src = format!(
                    r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const app = Norn.domain({{ namespace: "cat", version: "1.0.0", scope: ["org", "environment"], access: "cat.ops" }})
export const Event = Norn.object(app, {{ name: "Event", implements: ["core.Entity"], reversible: true, properties: {{ code: T.text({{ maxBytes: 16 }}) }}, unique: [["code"]], catalog: {{ tier: "config", action: "cat.seed", rows: [{{ key: "a", fields: {{ code: "A", {bad_row} }} }}] }} }})
export const ops = Norn.access(app, {{ id: "ops", roles: ["viewer"] }})"#
                );
                let diags = expect_err(&[("/cat2.ts", &src)], &Options::default());
                assert!(diags.iter().any(|d| d.code == "NORN-V2-LITERAL"));
            }
        }
        13 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "cat_sub", version: "1.0.0", scope: ["org", "environment"], access: "cat_sub.ops" })
export const SubBucket = Norn.object(app, { name: "SubBucket", extends: "cbase.Bucket", properties: {}, catalog: { tier: "config", action: "cat_sub.seed", rows: [{ key: "a", fields: { code: "A", posting_revision: 0 } }] } })
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
            let diags = expect_err(&[("/cat3.ts", src)], chain_base_opts);
            assert!(diags.iter().any(|d| d.code == "NORN-V2-LITERAL"));
        }
        _ => {
            let merged_envelope = json!({
                "kind": "entity",
                "payload": {
                    "objectType": {
                        "name": "lc.Record",
                        "properties": [{ "id": "status", "type": { "kind": "enum", "values": [{ "value": "draft" }, { "value": "posted" }, { "value": "voided" }] } }],
                        "lifecycles": [{ "property": "status", "initial": ["draft"], "immutable": ["posted"], "transitions": [{ "id": "post", "from": ["draft"], "to": "posted" }] }]
                    },
                    "extensions": { (super::envelope::EXTENSION_KEY): { "object": { "name": "lc.Record", "implements": ["core.Entity"], "properties": { "status": { "type": { "kind": "enum", "values": ["draft", "posted", "voided"] } } }, "lifecycle": { "states": ["draft", "posted", "voided"], "initial": "draft", "immutable": ["voided"] } } } }
                }
            });
            let omitted_envelope = json!({
                "kind": "entity",
                "payload": {
                    "objectType": {
                        "name": "lc.Plain",
                        "properties": [{ "id": "status", "type": { "kind": "enum", "values": [{ "value": "draft" }, { "value": "posted" }] } }],
                        "lifecycles": [{ "property": "status", "initial": ["draft"], "immutable": ["posted"], "transitions": [{ "id": "post", "from": ["draft"], "to": "posted" }] }]
                    },
                    "extensions": { (super::envelope::EXTENSION_KEY): { "object": { "name": "lc.Plain", "implements": ["core.Entity"], "properties": { "status": { "type": { "kind": "enum", "values": ["draft", "posted"] } } }, "lifecycle": { "states": ["draft", "posted"], "initial": "draft" } } } }
                }
            });
            let reloaded = base_objects_from_envelopes(&[merged_envelope, omitted_envelope]);
            let record = reloaded
                .get(&norn_ir::ObjectTypeName("lc.Record".to_owned()))
                .expect("reloaded lc.Record");
            assert_eq!(
                record
                    .lifecycle
                    .as_ref()
                    .expect("merged lifecycle")
                    .immutable,
                vec!["voided".to_owned(), "posted".to_owned()]
            );
            let plain = reloaded
                .get(&norn_ir::ObjectTypeName("lc.Plain".to_owned()))
                .expect("reloaded lc.Plain");
            assert_eq!(
                plain
                    .lifecycle
                    .as_ref()
                    .expect("merged plain lifecycle")
                    .immutable,
                vec!["posted".to_owned()]
            );
        }
    }
}

fn verify_snapshot_required_first_hop_case(case: u8) {
    match case {
        15 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snapreq", version: "1.0.0", scope: ["org", "environment"], access: "snapreq.ops" })
export const Folder = Norn.object(app, { name: "Folder", implements: ["core.Entity"], properties: { note: T.option(T.text({ maxBytes: 32 })) } })
export const Row = Norn.object(app, { name: "Row", implements: ["core.Entity"], properties: { folder: T.link(Folder, "one"), folder_note: T.snapshot("folder", "note") } })
export const bad = Norn.action(app, { id: "bad", produces: { row: Row }, decide: (_ctx) => ({ write: {} }) })
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [bad] } })"#;
            let diags = expect_err(&[("/snapreq1.ts", src)], &Options::default());
            assert!(
                diags.iter().any(|d| d.code == "NORN-V2-WRITE"),
                "expected NORN-V2-WRITE, got: {diags:?}"
            );
        }
        16 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snapreq", version: "1.0.0", scope: ["org", "environment"], access: "snapreq.ops" })
export const Holder = Norn.object(app, { name: "Holder", implements: ["core.Entity"], properties: { name: T.text({ maxBytes: 32 }) } })
export const Folder = Norn.object(app, { name: "Folder", implements: ["core.Entity"], properties: { holder: T.link(Holder, "optional") } })
export const Row = Norn.object(app, { name: "Row", implements: ["core.Entity"], properties: { folder: T.link(Folder, "one"), holder_name: T.snapshot(["folder", "holder"], "name") } })
export const bad = Norn.action(app, { id: "bad", produces: { row: Row }, decide: (_ctx) => ({ write: {} }) })
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [bad] } })"#;
            let diags = expect_err(&[("/snapreq2.ts", src)], &Options::default());
            assert!(
                diags.iter().any(|d| d.code == "NORN-V2-WRITE"),
                "expected NORN-V2-WRITE, got: {diags:?}"
            );
        }
        17 => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snapreq", version: "1.0.0", scope: ["org", "environment"], access: "snapreq.ops" })
export const Folder = Norn.object(app, { name: "Folder", implements: ["core.Entity"], properties: { note: T.option(T.text({ maxBytes: 32 })) } })
export const Row = Norn.object(app, { name: "Row", implements: ["core.Entity"], properties: { folder: T.link(Folder, "one"), folder_note: T.snapshot("folder", "note") } })
export const good = Norn.action(app, { id: "good", pins: { folder: Folder }, produces: { row: Row }, decide: (ctx) => ({ write: { row: { folder: ctx.folder } } }) })
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [good] } })"#;
            let out = expect_ok(&[("/snapreq3.ts", src)], &Options::default());
            let core = out
                .core_programs
                .get("snapreq.good.write.row.folder_note")
                .expect("synthesized snapshot write");
            assert!(core.body.lets.iter().any(|entry| matches!(
                &entry.op,
                Op::Read { path } if path.alias == "folder" && path.property.0 == "note"
            )));
        }
        _ => {
            let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "snapopt", version: "1.0.0", scope: ["org", "environment"], access: "snapopt.ops" })
export const Folder = Norn.object(app, { name: "Folder", implements: ["core.Entity"], properties: { note: T.option(T.text({ maxBytes: 32 })) } })
export const Row = Norn.object(app, { name: "Row", implements: ["core.Entity"], properties: { folder: T.link(Folder, "optional"), folder_note: T.snapshot("folder", "note") } })
export const good = Norn.action(app, { id: "good", produces: { row: Row }, decide: (_ctx) => ({ write: {} }) })
export const ops = Norn.access(app, { id: "ops", grants: { clerk: [good] } })"#;
            let out = expect_ok(&[("/snapopt.ts", src)], &Options::default());
            let core = out
                .core_programs
                .get("snapopt.good.write.row.folder_note")
                .expect("synthesized optional snapshot write");
            assert!(core.body.lets.iter().any(|entry| matches!(
                &entry.op,
                Op::Const {
                    value: norn_ir::v2::core::Literal::None
                }
            )));
        }
    }
}

#[test]
fn immutability_catalog_base_lifecycle_and_snapshot_hardening_laws() {
    let imm_base_src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "hbase", version: "1.0.0", scope: ["org", "environment"], access: "hbase.ops" })
export const FixedBase = Norn.object(app, {
  name: "FixedBase",
  implements: ["core.Entity"],
  immutable: true,
  properties: { balance: T.int({ lo: 0, hi: 1000 }) },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
    let imm_out = expect_ok(&[("/hbase.ts", imm_base_src)], &Options::default());
    let imm_docs = envelopes(&imm_out, &EnvelopeOptions::default()).unwrap();
    let imm_base_opts = Options {
        base_objects: base_objects_from_envelopes(&imm_docs),
        ..Options::default()
    };

    let chain_base_src = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace: "cbase", version: "1.0.0", scope: ["org", "environment"], access: "cbase.ops" })
export const Bucket = Norn.object(app, {
  name: "Bucket",
  implements: ["core.Entity"],
  properties: {
    code: T.text({ maxBytes: 16 }),
    count: T.derivedCount({ from: "cbase.Posting", via: "bucket" }),
  },
  unique: [["code"]],
})
export const Posting = Norn.object(app, {
  name: "Posting",
  implements: ["core.Entity"],
  reversible: { order: "latest_first", parent: "bucket" },
  properties: { qty: T.int({ lo: 1, hi: 100 }) },
  links: { bucket: T.link(Bucket, "one") },
})
export const ops = Norn.access(app, { id: "ops", roles: ["viewer"] })"#;
    let chain_out = expect_ok(&[("/cbase.ts", chain_base_src)], &Options::default());
    let chain_docs = envelopes(&chain_out, &EnvelopeOptions::default()).unwrap();
    let chain_base_opts = Options {
        base_objects: base_objects_from_envelopes(&chain_docs),
        ..Options::default()
    };

    norn_testkit::finite::check_property(0_u8..=18_u8, |case| match case {
        0..=5 => verify_immutable_ledger_and_rev_case(case, &imm_base_opts),
        6..=10 => verify_immutable_agg_and_extends_case(case, &imm_base_opts, &chain_base_opts),
        11..=14 => verify_catalog_and_base_lifecycle_case(case, &chain_base_opts),
        _ => verify_snapshot_required_first_hop_case(case),
    });
}
