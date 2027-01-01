use std::collections::BTreeSet;

use norn_ir::ArtifactEnvelope;
use norn_testkit::assert_hegel;
use norn_testkit::hegel::{TestCase, generators as gs};
use serde_json::{Value, json};

use norn_checker::grades::grade_rules_with_solver;
use norn_checker::law_honesty::LawProofStatus;
use norn_checker::obligations::agreement::Solver;
use norn_checker::obligations::prove::{LinearSolver, ProofReport, prove_admitted_artifact_set};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ENTRY: &str = "books.Entry.entity";
const BALANCED: &str = "books.posted_is_balanced";
const LOCKED: &str = "books.locked_when_posted";
const DATED: &str = "books.due_after_issue";
const LAWS: [&str; 3] = [BALANCED, LOCKED, DATED];

fn money() -> Value {
    json!({"kind":"decimal","scale":2,"lo":"0","hi":"1000000.00"})
}

fn date() -> Value {
    json!({"kind":"date"})
}

fn flag() -> Value {
    json!({"kind":"bool"})
}

fn status() -> Value {
    json!({"kind":"enum","values":["draft","posted","void"]})
}

#[derive(Default)]
struct Code {
    params: Vec<(&'static str, Value)>,
    lets: Vec<Value>,
}

impl Code {
    fn push(&mut self, ty: &Value, op: &Value) -> usize {
        let id = self.lets.len();
        self.lets.push(json!({"id":id,"ty":ty,"op":op}));
        id
    }

    fn read(&mut self, property: &str, ty: &Value) -> usize {
        self.push(
            ty,
            &json!({"kind":"read","path":{"alias":"entry","property":property}}),
        )
    }

    fn input(&mut self, name: &'static str, ty: &Value) -> usize {
        let param = self.params.len();
        self.params.push((name, ty.clone()));
        self.push(ty, &json!({"kind":"param","param":param}))
    }

    fn truth(&mut self, value: bool) -> usize {
        self.push(
            &flag(),
            &json!({"kind":"const","value":{"kind":"bool","value":value}}),
        )
    }

    fn label(&mut self, label: &str) -> usize {
        self.push(
            &json!({"kind":"enum","values":[label]}),
            &json!({"kind":"const","value":{"kind":"enum","value":label}}),
        )
    }

    fn bin(&mut self, fun: &str, lhs: usize, rhs: usize) -> usize {
        self.push(
            &flag(),
            &json!({"kind":"bin","fun":fun,"lhs":lhs,"rhs":rhs}),
        )
    }

    fn not(&mut self, arg: usize) -> usize {
        self.push(&flag(), &json!({"kind":"un","fun":"not","arg":arg}))
    }
}

fn rule(id: &str, output: &Value, build: impl FnOnce(&mut Code) -> usize) -> Value {
    let mut code = Code::default();
    let result = build(&mut code);
    let named: serde_json::Map<String, Value> = code
        .params
        .iter()
        .map(|(name, ty)| ((*name).to_owned(), ty.clone()))
        .collect();
    let listed: Vec<Value> = code
        .params
        .iter()
        .map(|(name, ty)| json!({"name":name,"ty":ty}))
        .collect();
    json!({
        "ruleId": id, "ruleVersion": "3", "params": named, "output": output,
        "slice": [{"name":"entry","objectType":"books.Entry","key":"triggerObject"}],
        "program": {"params": listed, "body": {"lets": code.lets, "result": result}}
    })
}

fn write(property: &str, ty: &Value, build: impl FnOnce(&mut Code) -> usize) -> Value {
    json!({
        "binding":"entry", "objectType":"books.Entry", "property":property,
        "rule": rule(&format!("books.write.{property}"), ty, build)
    })
}

fn guard(name: &str, build: impl FnOnce(&mut Code) -> usize) -> Value {
    json!({"refusal":name, "rule": rule(name, &flag(), build)})
}

fn differ(code: &mut Code) -> usize {
    let debit = code.read("debit", &money());
    let credit = code.read("credit", &money());
    code.bin("ne", debit, credit)
}

fn envelope(kind: &str, name: &str, payload: &Value) -> Value {
    json!({
        "artifactId": format!("books.{name}.{kind}"), "dependencies": [], "irVersion": "0.1",
        "kind": kind, "lifecycle": "draft", "name": name, "namespace": "books",
        "provenance": {"source":"authoring_sdk","sourcePath":"books.ts"},
        "scope": {"environmentId":"dev","orgId":"org_demo"}, "version": "1.0.0",
        "payload": payload
    })
}

fn action(name: &str, mode: &str, preconditions: &[Value], writes: &[Value]) -> Value {
    envelope(
        "action",
        name,
        &json!({"actionId": format!("books.{name}"), "extensions": {"norn.v2/1.0.0": {"action": {
            "contract": {"actionId": format!("books.{name}"), "actionVersion": "2",
                "bindings": [{"name":"entry","objectType":"books.Entry","mode":mode}]},
            "preconditions": preconditions, "writes": writes
        }}}}),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    PostSkipsBalance,
    AdjustSkipsPosted,
    OpensPosted,
    CancelsPosted,
    PostLeavesUnlocked,
    OpenSkipsDates,
}

const FAULTS: [(Fault, &str, &str); 6] = [
    (Fault::PostSkipsBalance, BALANCED, "books.post"),
    (Fault::AdjustSkipsPosted, BALANCED, "books.adjust"),
    (Fault::OpensPosted, BALANCED, "books.open"),
    (Fault::CancelsPosted, LOCKED, "books.cancel"),
    (Fault::PostLeavesUnlocked, LOCKED, "books.post"),
    (Fault::OpenSkipsDates, DATED, "books.open"),
];

fn unless(faults: &[Fault], fault: Fault, guard: Value) -> Vec<Value> {
    if faults.contains(&fault) {
        Vec::new()
    } else {
        vec![guard]
    }
}

fn entity(faults: &[Fault]) -> Value {
    let balanced = rule(BALANCED, &flag(), |code| {
        let posted = code.read("posted", &flag());
        let open = code.not(posted);
        let debit = code.read("debit", &money());
        let credit = code.read("credit", &money());
        let equal = code.bin("eq", debit, credit);
        code.bin("or", open, equal)
    });
    let locked = rule(LOCKED, &flag(), |code| {
        let locked = code.read("locked", &flag());
        let state = code.read("status", &status());
        let posted = code.label("posted");
        let reached = code.bin("eq", state, posted);
        code.bin("eq", locked, reached)
    });
    let dated = rule(DATED, &flag(), |code| {
        let issued = code.read("issued", &date());
        let due = code.read("due", &date());
        code.bin("le", issued, due)
    });
    let void_from = if faults.contains(&Fault::CancelsPosted) {
        json!(["draft", "posted"])
    } else {
        json!(["draft"])
    };
    envelope(
        "entity",
        "Entry",
        &json!({
            "entityVersion": "2.0",
            "objectType": {"name":"books.Entry","properties":[],"lifecycles":[{
                "property":"status","initial":["draft"],"transitions":[
                    {"id":"post","from":["draft"],"to":"posted"},
                    {"id":"cancel","from":void_from,"to":"void"}
                ]}]},
            "extensions": {"norn.v2/1.0.0": {"laws":[balanced, locked, dated]}}
        }),
    )
}

fn model(faults: &[Fault]) -> Vec<Value> {
    let overdue = guard("books.overdue", |code| {
        let due = code.input("due", &date());
        let issued = code.input("issued", &date());
        code.bin("gt", issued, due)
    });
    let unbalanced = guard("books.unbalanced", differ);
    let closed = guard("books.closed", |code| code.read("posted", &flag()));
    let dates = unless(faults, Fault::OpenSkipsDates, overdue);
    let balance = unless(faults, Fault::PostSkipsBalance, unbalanced);
    let unposted = unless(faults, Fault::AdjustSkipsPosted, closed);
    vec![
        entity(faults),
        action(
            "open",
            "produce",
            &dates,
            &[
                write("debit", &money(), |code| code.input("debit", &money())),
                write("credit", &money(), |code| code.input("credit", &money())),
                write("issued", &date(), |code| code.input("issued", &date())),
                write("due", &date(), |code| code.input("due", &date())),
                write("posted", &flag(), |code| {
                    code.truth(faults.contains(&Fault::OpensPosted))
                }),
                write("locked", &flag(), |code| code.truth(false)),
            ],
        ),
        action(
            "post",
            "pin",
            &balance,
            &[
                write("posted", &flag(), |code| code.truth(true)),
                write("locked", &flag(), |code| {
                    code.truth(!faults.contains(&Fault::PostLeavesUnlocked))
                }),
                write("status", &status(), |code| code.label("posted")),
            ],
        ),
        action(
            "adjust",
            "pin",
            &unposted,
            &[write("debit", &money(), |code| {
                code.input("debit", &money())
            })],
        ),
        action(
            "cancel",
            "pin",
            &[],
            &[write("status", &status(), |code| code.label("void"))],
        ),
    ]
}

fn artifacts(model: &[Value]) -> Test<Vec<ArtifactEnvelope>> {
    Ok(serde_json::from_value(json!(model))?)
}

fn prove(model: &[Value], base: &[Value], solver: Option<&mut dyn Solver>) -> Test<ProofReport> {
    Ok(prove_admitted_artifact_set(
        &artifacts(model)?,
        &artifacts(base)?,
        &BTreeSet::new(),
        solver,
    ))
}

#[test]
fn a_law_is_proved_exactly_when_every_action_keeps_it() -> Test {
    let mut sets = vec![Vec::new()];
    for (fault, _, _) in FAULTS {
        let mut wider = sets.clone();
        for set in &mut wider {
            set.push(fault);
        }
        sets.append(&mut wider);
    }
    for faults in sets {
        let report = prove(&model(&faults), &[], None)?;
        for law in LAWS {
            let broken: BTreeSet<&str> = FAULTS
                .iter()
                .filter(|(fault, breaks, _)| *breaks == law && faults.contains(fault))
                .map(|(_, _, action)| *action)
                .collect();
            let bundle = report.certificate(ENTRY, law);
            assert_eq!(bundle.is_some(), broken.is_empty(), "{law} {faults:?}");
            if let Some(bundle) = bundle {
                assert!(bundle.site().covers(bundle.certificates()));
                assert!(!bundle.site().expected_goals.is_empty());
            }
            let found = report.counterexample(ENTRY, law);
            assert_eq!(found.is_some(), !broken.is_empty(), "{law} {faults:?}");
            assert!(found.is_none_or(|found| broken.contains(found.action.as_str())));
        }
    }
    Ok(())
}

#[test]
fn a_counterexample_names_the_values_that_break_the_law() -> Test {
    let report = prove(&model(&[Fault::PostSkipsBalance]), &[], None)?;
    let found = report
        .counterexample(ENTRY, BALANCED)
        .ok_or("missing counterexample")?;
    let value = |name: &str| found.assignment.get(name).map(String::as_str);
    assert_eq!(found.action, "books.post");
    assert_eq!(value("before.posted"), Some("false"));
    assert_eq!(value("after.posted"), Some("true"));
    assert!(value("before.debit").is_some());
    assert_ne!(value("before.debit"), value("before.credit"));
    assert_eq!(value("after.debit"), None);
    assert_eq!(
        report.laws.get(&(ENTRY.into(), BALANCED.into())),
        Some(&(LawProofStatus::Unknown, None))
    );
    Ok(())
}

#[test]
fn a_proof_expires_when_any_action_changes() -> Test {
    let sound = artifacts(&model(&[]))?;
    let changed = artifacts(&model(&[Fault::PostSkipsBalance]))?;
    let report = prove(&model(&[]), &[], Some(&mut LinearSolver))?;
    let status = |set: &[ArtifactEnvelope], law: &str| {
        report
            .law_receipts(set)
            .into_iter()
            .find(|entry| entry.law_id == law)
            .map(|entry| (entry.proof, entry.reason.unwrap_or_default()))
    };
    for law in LAWS {
        let (proof, reason) = status(&sound, law).ok_or("missing receipt")?;
        assert_eq!(proof, LawProofStatus::CheckedProof);
        assert!(reason.contains("Every declared action"));
        let (proof, _) = status(&changed, law).ok_or("missing receipt")?;
        assert_eq!(proof, LawProofStatus::Unknown);
    }
    for (set, expected) in [
        (&sound, LawProofStatus::CheckedProof),
        (&changed, LawProofStatus::Unknown),
    ] {
        let grading =
            grade_rules_with_solver(set, &[], &BTreeSet::new(), &report.evidence, true, None);
        assert_eq!(grading.grades.len(), LAWS.len());
        assert!(
            grading
                .grades
                .iter()
                .all(|grade| grade.evidence_kind == expected)
        );
    }
    Ok(())
}

struct Refuses;

impl Solver for Refuses {
    fn run(&mut self, _script: &str) -> Result<String, String> {
        Ok("sat".into())
    }
}

#[test]
fn a_writer_the_proof_cannot_read_leaves_the_law_unknown() -> Test {
    let sound = model(&[]);
    let mut unopened = sound.clone();
    unopened.remove(1);
    let with = |extra: Value| {
        let mut set = sound.clone();
        set.push(extra);
        set
    };
    let child = with(envelope(
        "entity",
        "Refund",
        &json!({"entityVersion":"2.0","objectType":{
            "name":"books.Refund","extends":"books.Entry","properties":[]}}),
    ));
    let feed = with(envelope(
        "connector",
        "Feed",
        &json!({"mappings":[{"targetObjectKind":"books.Entry"}]}),
    ));
    let unresolved = {
        let mut set = sound.clone();
        implement(&mut set, "core.Missing")?;
        set
    };
    let mut unknown_sibling = sound.clone();
    unknown_sibling
        .get_mut(2)
        .and_then(|post| post.pointer_mut("/payload/extensions/norn.v2~11.0.0"))
        .and_then(Value::as_object_mut)
        .ok_or("missing extension")?
        .insert("laterClause".into(), json!({}));
    let mut unknown_clause = sound.clone();
    unknown_clause
        .get_mut(2)
        .and_then(|post| post.pointer_mut("/payload/extensions/norn.v2~11.0.0/action"))
        .and_then(Value::as_object_mut)
        .ok_or("missing action")?
        .insert("laterClause".into(), json!({}));
    let inherited = action(
        "import",
        "pin",
        &[],
        &[write("posted", &flag(), |code| code.truth(true))],
    );
    for (set, base) in [
        (unopened, Vec::new()),
        (child, Vec::new()),
        (feed, Vec::new()),
        (unknown_clause, Vec::new()),
        (unknown_sibling, Vec::new()),
        (unresolved, Vec::new()),
        (sound.clone(), vec![inherited]),
    ] {
        let report = prove(&set, &base, None)?;
        assert!(
            LAWS.iter()
                .all(|law| report.certificate(ENTRY, law).is_none())
        );
        assert_eq!(report.evidence, []);
    }
    assert_eq!(prove(&sound, &[], Some(&mut Refuses))?.evidence, []);
    Ok(())
}

fn implement(set: &mut [Value], interface: &str) -> Test {
    set.first_mut()
        .and_then(|entry| entry.pointer_mut("/payload/objectType"))
        .and_then(Value::as_object_mut)
        .ok_or("missing object type")?
        .insert("implements".into(), json!([interface]));
    Ok(())
}

#[test]
fn a_timer_or_event_that_moves_a_field_leaves_its_laws_unknown() -> Test {
    let timer = json!({"kind":"timer","millis":"1000"});
    let event = json!({"kind":"event","event":"paid"});
    for trigger in [None, Some(timer), Some(event)] {
        let mut lifecycle = json!({"property":"status","initial":["draft"],
            "transitions":[{"id":"post","from":["draft"],"to":"posted"}]});
        let mut own = model(&[]);
        if let Some(trigger) = &trigger {
            for (value, pointer) in [
                (&mut lifecycle, "/transitions/0"),
                (
                    own.first_mut().ok_or("missing entity")?,
                    "/payload/objectType/lifecycles/0/transitions/0",
                ),
            ] {
                value
                    .pointer_mut(pointer)
                    .and_then(Value::as_object_mut)
                    .ok_or("missing transition")?
                    .insert("trigger".into(), trigger.clone());
            }
        }
        let interface = |name: &str, body: &Value| {
            envelope(
                "entity",
                name,
                &json!({"entityVersion":"2.0","interface":body}),
            )
        };
        let postable = interface(
            "Postable",
            &json!({"name":"core.Postable","lifecycles":[lifecycle]}),
        );
        let document = interface(
            "Document",
            &json!({"name":"core.Document","extends":["core.Postable"]}),
        );
        let mut direct = model(&[]);
        implement(&mut direct, "core.Postable")?;
        direct.push(postable);
        let mut through_parent = direct.clone();
        implement(&mut through_parent, "core.Document")?;
        through_parent.push(document);
        for set in [own, direct, through_parent] {
            let report = prove(&set, &[], None)?;
            assert_eq!(
                report.certificate(ENTRY, LOCKED).is_some(),
                trigger.is_none(),
                "{trigger:?}"
            );
            assert!(report.certificate(ENTRY, BALANCED).is_some());
        }
    }
    Ok(())
}

#[test]
fn a_write_wider_than_the_law_reads_leaves_the_law_unknown() -> Test {
    let amount = |hi: &str| json!({"kind":"decimal","scale":2,"lo":"0","hi":hi});
    let labels = |values: &[&str]| json!({"kind":"enum","values":values});
    let all = ["draft", "held", "posted", "void"];
    for (law, index, name, property, ty, kept) in [
        (BALANCED, 3, "adjust", "debit", amount("999999.99"), true),
        (BALANCED, 3, "adjust", "debit", amount("1000000.01"), false),
        (LOCKED, 4, "cancel", "status", labels(&["void"]), true),
        (LOCKED, 4, "cancel", "status", labels(&all), false),
    ] {
        let closed = guard("books.closed", |code| code.read("posted", &flag()));
        let mut set = model(&[]);
        *set.get_mut(index).ok_or("missing action")? = action(
            name,
            "pin",
            &[closed],
            &[write(property, &ty, |code| {
                if property == "status" {
                    code.label("void")
                } else {
                    code.input(property, &ty)
                }
            })],
        );
        let report = prove(&set, &[], None)?;
        for checked in LAWS {
            assert_eq!(
                report.certificate(ENTRY, checked).is_some(),
                kept || checked != law,
                "{checked} {ty}"
            );
            assert!(report.counterexample(ENTRY, checked).is_none());
        }
    }
    Ok(())
}

#[test]
fn a_state_the_law_does_not_read_must_be_unreachable() -> Test {
    for (initial, source, target, kept) in [
        ("draft", "draft", "void", true),
        ("draft", "held", "void", true),
        ("held", "draft", "void", false),
        ("draft", "draft", "held", false),
    ] {
        let mut set = model(&[]);
        let lifecycle = set
            .first_mut()
            .and_then(|entry| entry.pointer_mut("/payload/objectType/lifecycles/0"))
            .ok_or("missing lifecycle")?;
        *lifecycle = json!({"property":"status","initial":[initial],"transitions":[
            {"id":"post","from":["draft"],"to":"posted"},
            {"id":"cancel","from":[source],"to":target}
        ]});
        let reached = json!({"kind":"enum","values":[target]});
        *set.get_mut(4).ok_or("missing cancel")? = action(
            "cancel",
            "pin",
            &[guard("books.closed", |code| code.read("posted", &flag()))],
            &[write("status", &reached, |code| code.label(target))],
        );
        let report = prove(&set, &[], None)?;
        for law in LAWS {
            assert_eq!(
                report.certificate(ENTRY, law).is_some(),
                kept || law != LOCKED,
                "{law} {initial} {source} {target}"
            );
        }
        assert!(report.counterexample(ENTRY, LOCKED).is_none());
    }
    Ok(())
}

#[test]
fn a_conditional_write_is_proved_on_both_branches() -> Test {
    for (comparison, kept) in [("eq", true), ("ne", false)] {
        let mut set = model(&[]);
        *set.get_mut(2).ok_or("missing post")? = action(
            "post",
            "pin",
            &[],
            &[write("posted", &flag(), |code| {
                let debit = code.read("debit", &money());
                let credit = code.read("credit", &money());
                let cond = code.bin(comparison, debit, credit);
                code.push(
                    &flag(),
                    &json!({"kind":"if","cond":cond,
                        "then":{"lets":[{"id":100,"ty":flag(),
                            "op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":100},
                        "otherwise":{"lets":[{"id":101,"ty":flag(),
                            "op":{"kind":"read","path":{"alias":"entry","property":"posted"}}}],"result":101}
                    }),
                )
            })],
        );
        let report = prove(&set, &[], None)?;
        assert_eq!(report.certificate(ENTRY, BALANCED).is_some(), kept);
        assert_eq!(report.counterexample(ENTRY, BALANCED).is_some(), !kept);
    }
    Ok(())
}

#[test]
fn a_model_over_the_alias_or_step_limit_stays_unknown() -> Test {
    let reopen = |name: &str| {
        action(
            name,
            "pin",
            &[],
            &[write("posted", &flag(), |code| code.truth(false))],
        )
    };
    for (aliases, kept) in [(4, true), (5, false)] {
        let mut wide = reopen("reopen");
        for (pointer, field) in [("/contract/bindings", "name"), ("/writes", "binding")] {
            let items = wide
                .pointer_mut(&format!(
                    "/payload/extensions/norn.v2~11.0.0/action{pointer}"
                ))
                .and_then(Value::as_array_mut)
                .ok_or("missing action items")?;
            let item = items.first().ok_or("missing action item")?.clone();
            *items = (0..aliases)
                .map(|index| {
                    let mut item = item.clone();
                    if let Some(name) = item.get_mut(field) {
                        *name = json!(format!("entry{index}"));
                    }
                    item
                })
                .collect();
        }
        let mut set = model(&[]);
        set.push(wide);
        assert_eq!(
            prove(&set, &[], None)?
                .certificate(ENTRY, BALANCED)
                .is_some(),
            kept,
            "{aliases} aliases"
        );
    }
    for (extra, kept) in [(60, true), (61, false)] {
        let mut set = model(&[]);
        set.extend((0..extra).map(|index| reopen(&format!("reopen{index}"))));
        assert_eq!(
            prove(&set, &[], None)?
                .certificate(ENTRY, BALANCED)
                .is_some(),
            kept,
            "{extra} further actions"
        );
    }
    Ok(())
}

fn instant() -> Value {
    json!({"kind":"instant"})
}

fn kinds() -> Vec<Value> {
    let text = json!({"kind":"text","maxBytes":8});
    let instant = instant();
    let above = json!({"kind":"decimal","scale":1,"lo":"2.0","hi":"7.5"});
    vec![
        flag(),
        json!({"kind":"int","lo":3,"hi":5}),
        above.clone(),
        json!({"kind":"quantity","amount":{"scale":1,"lo":"2.0","hi":"7.5"},
            "unit":{"system":"ucum","code":"min"}}),
        json!({"kind":"currency"}),
        text.clone(),
        status(),
        instant.clone(),
        date(),
        json!({"kind":"duration"}),
        json!({"kind":"option","inner":instant}),
        json!({"kind":"list","elem":instant,"maxLen":3}),
        json!({"kind":"record","members":{"at":instant,"names":{
            "kind":"list","elem":text,"maxLen":2
        },"rate":above}}),
        json!({"kind":"json-ext"}),
    ]
}

fn rules_of(artifact: &mut Value) -> impl Iterator<Item = &mut Value> {
    artifact
        .pointer_mut("/payload/extensions/norn.v2~11.0.0/action")
        .and_then(Value::as_object_mut)
        .into_iter()
        .flatten()
        .filter(|(part, _)| matches!(part.as_str(), "preconditions" | "writes"))
        .filter_map(|(_, held)| held.as_array_mut())
        .flatten()
        .filter_map(|held| held.get_mut("rule"))
}

fn list_input(rule: &mut Value, name: &str, ty: &Value) -> Test {
    rule.pointer_mut("/params")
        .and_then(Value::as_object_mut)
        .ok_or("missing params")?
        .insert(name.to_owned(), ty.clone());
    rule.pointer_mut("/program/params")
        .and_then(Value::as_array_mut)
        .ok_or("missing program params")?
        .push(json!({"name":name,"ty":ty}));
    Ok(())
}

fn status_of(report: &ProofReport, law: &str) -> Option<LawProofStatus> {
    report
        .laws
        .get(&(ENTRY.into(), law.into()))
        .map(|(status, _)| *status)
}

fn listed_inputs_change_nothing(tc: &TestCase) -> Test {
    let (fault, broken, _) = tc.draw(gs::sampled_from(FAULTS.to_vec()));
    let faults: Vec<Fault> = FAULTS
        .iter()
        .map(|(other, _, _)| (*other, tc.draw(gs::booleans())))
        .filter(|(other, drawn)| *drawn || *other == fault)
        .map(|(other, _)| other)
        .collect();
    let plain = model(&faults);
    let mut listed = plain.clone();
    let every = tc.draw(gs::booleans());
    for rule in listed.iter_mut().flat_map(rules_of) {
        if every || tc.draw(gs::booleans()) {
            list_input(rule, "spare", &tc.draw(gs::sampled_from(kinds())))?;
        }
    }
    let before = prove(&plain, &[], None)?;
    let after = prove(&listed, &[], None)?;
    assert!(before.counterexample(ENTRY, broken).is_some());
    for law in LAWS {
        assert_eq!(
            after.counterexample(ENTRY, law),
            before.counterexample(ENTRY, law),
            "{law} {faults:?}"
        );
        assert_eq!(status_of(&after, law), status_of(&before, law), "{law}");
    }
    Ok(())
}

#[test]
fn inputs_a_rule_lists_without_using_them_leave_the_report_as_it_is() {
    assert_hegel(96, |tc| {
        let outcome = listed_inputs_change_nothing(&tc);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

fn the_report_with_a_time(tc: &TestCase) -> Test {
    let (fault, law, broken) = tc.draw(gs::sampled_from(FAULTS.to_vec()));
    let fun = tc.draw(gs::sampled_from(vec!["lt", "gt", "ne"]));
    let used = tc.draw(gs::booleans());
    let mut set = model(&[fault]);
    let mut late = guard("books.late", |code| {
        if used {
            let at = code.input("at", &instant());
            let until = code.input("until", &instant());
            code.bin(fun, at, until)
        } else {
            code.truth(false)
        }
    });
    if !used {
        let rule = late.get_mut("rule").ok_or("missing rule")?;
        list_input(rule, "at", &instant())?;
        list_input(rule, "until", &instant())?;
    }
    set.iter_mut()
        .find(|artifact| {
            artifact
                .pointer("/payload/actionId")
                .and_then(Value::as_str)
                == Some(broken)
        })
        .and_then(|action| {
            action.pointer_mut("/payload/extensions/norn.v2~11.0.0/action/preconditions")
        })
        .and_then(Value::as_array_mut)
        .ok_or("missing preconditions")?
        .push(late);
    let report = prove(&set, &[], None)?;
    assert_eq!(report.counterexample(ENTRY, law).is_none(), used, "{law}");
    assert_eq!(status_of(&report, law), Some(LawProofStatus::Unknown));
    Ok(())
}

#[test]
fn a_rule_keeps_its_report_when_it_uses_a_time() {
    assert_hegel(48, |tc| {
        let outcome = the_report_with_a_time(&tc);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

#[test]
fn safe_timer_transition_constant_mul_minmax_and_houdini_strengthening_prove_unbounded() {
    fn int_ty() -> Value {
        json!({"kind":"int","lo":-1_000_000,"hi":1_000_000})
    }
    fn nonneg_int() -> Value {
        json!({"kind":"int","lo":0,"hi":1_000_000})
    }
    let vault_rule = |id: &str, build: &dyn Fn(&mut Code) -> usize| {
        let mut code = Code::default();
        let result = build(&mut code);
        let named: serde_json::Map<String, Value> = code
            .params
            .iter()
            .map(|(name, ty)| ((*name).to_owned(), ty.clone()))
            .collect();
        let listed: Vec<Value> = code
            .params
            .iter()
            .map(|(name, ty)| json!({"name":name,"ty":ty}))
            .collect();
        json!({
            "ruleId": id, "ruleVersion": "3", "params": named, "output": flag(),
            "slice": [{"name":"entry","objectType":"books.Vault","key":"triggerObject"}],
            "program": {"params": listed, "body": {"lets": code.lets, "result": result}}
        })
    };
    let vault_write = |property: &str, ty: &Value, build: &dyn Fn(&mut Code) -> usize| {
        let mut code = Code::default();
        let result = build(&mut code);
        let named: serde_json::Map<String, Value> = code
            .params
            .iter()
            .map(|(name, ty)| ((*name).to_owned(), ty.clone()))
            .collect();
        let listed: Vec<Value> = code
            .params
            .iter()
            .map(|(name, ty)| json!({"name":name,"ty":ty}))
            .collect();
        json!({
            "binding":"entry", "objectType":"books.Vault", "property":property,
            "rule": {
                "ruleId": format!("books.vault.write.{property}"), "ruleVersion": "3",
                "params": named, "output": ty,
                "slice": [{"name":"entry","objectType":"books.Vault","key":"triggerObject"}],
                "program": {"params": listed, "body": {"lets": code.lets, "result": result}}
            }
        })
    };
    let vault_action = |name: &str, mode: &str, writes: &[Value]| {
        envelope(
            "action",
            name,
            &json!({"actionId": format!("books.{name}"), "extensions": {"norn.v2/1.0.0": {"action": {
                "contract": {
                    "actionId": format!("books.{name}"),
                    "actionVersion": "2",
                    "bindings": [{"name":"entry","objectType":"books.Vault","mode":mode}]
                },
                "preconditions": [],
                "writes": writes
            }}}}),
        )
    };
    norn_testkit::finite::check_property([1_i64, 2, 3, -1], |factor| {
        let mut with_safe_timer = model(&[]);
        let transitions = with_safe_timer
            .first_mut()
            .and_then(|entry| entry.pointer_mut("/payload/objectType/lifecycles/0/transitions"))
            .and_then(Value::as_array_mut);
        assert!(transitions.is_some());
        if let Some(transitions) = transitions {
            transitions.push(json!({
                "id": "expire",
                "from": ["draft"],
                "to": "void",
                "trigger": {"kind": "timer", "millis": "60000"}
            }));
        }
        let timer_report = prove(&with_safe_timer, &[], None);
        assert!(timer_report.is_ok(), "{timer_report:?}");
        if let Ok(timer_report) = timer_report {
            assert!(timer_report.certificate(ENTRY, LOCKED).is_some());
            assert!(timer_report.certificate(ENTRY, BALANCED).is_some());
        }

        let vault_entity = envelope(
            "entity",
            "Vault",
            &json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "books.Vault",
                    "properties": []
                },
                "extensions": {
                    "norn.v2/1.0.0": {
                        "laws": [
                            vault_rule("books.balance_nonneg", &|code| {
                                let bal = code.read("balance", &int_ty());
                                let zero = code.push(&json!({"kind":"int","lo":0,"hi":0}), &json!({"kind":"const","value":{"kind":"int","value":0}}));
                                code.bin("ge", bal, zero)
                            }),
                            vault_rule("books.escrow_nonneg", &|code| {
                                let esc = code.read("escrow", &int_ty());
                                let zero = code.push(&json!({"kind":"int","lo":0,"hi":0}), &json!({"kind":"const","value":{"kind":"int","value":0}}));
                                code.bin("ge", esc, zero)
                            })
                        ]
                    }
                }
            }),
        );
        let create_vault = vault_action(
            "open_vault",
            "produce",
            &[
                vault_write("balance", &int_ty(), &|code| {
                    let init = code.input("init", &json!({"kind":"int","lo":0,"hi":100_000}));
                    let scale = code.push(
                        &json!({"kind":"int","lo":factor,"hi":factor}),
                        &json!({"kind":"const","value":{"kind":"int","value":factor}}),
                    );
                    code.push(
                        &int_ty(),
                        &json!({"kind":"bin","fun":"mul","lhs":init,"rhs":scale}),
                    )
                }),
                vault_write("escrow", &nonneg_int(), &|code| {
                    let raw = code.input("escrow", &int_ty());
                    let zero = code.push(
                        &json!({"kind":"int","lo":0,"hi":0}),
                        &json!({"kind":"const","value":{"kind":"int","value":0}}),
                    );
                    code.push(
                        &nonneg_int(),
                        &json!({"kind":"bin","fun":"max","lhs":raw,"rhs":zero}),
                    )
                }),
            ],
        );
        let refund_vault = vault_action(
            "refund_vault",
            "pin",
            &[
                vault_write("balance", &int_ty(), &|code| {
                    let wide = json!({"kind":"int","lo":-2_000_000,"hi":2_000_000});
                    let lo_clamped = json!({"kind":"int","lo":-1_000_000,"hi":2_000_000});
                    let bal = code.read("balance", &int_ty());
                    let esc = code.read("escrow", &int_ty());
                    let sum = code.push(
                        &wide,
                        &json!({"kind":"bin","fun":"add","lhs":bal,"rhs":esc}),
                    );
                    let floor = code.push(
                        &json!({"kind":"int","lo":-1_000_000,"hi":-1_000_000}),
                        &json!({"kind":"const","value":{"kind":"int","value":-1_000_000}}),
                    );
                    let raised = code.push(
                        &lo_clamped,
                        &json!({"kind":"bin","fun":"max","lhs":sum,"rhs":floor}),
                    );
                    let cap = code.push(
                        &json!({"kind":"int","lo":1_000_000,"hi":1_000_000}),
                        &json!({"kind":"const","value":{"kind":"int","value":1_000_000}}),
                    );
                    code.push(
                        &int_ty(),
                        &json!({"kind":"bin","fun":"min","lhs":raised,"rhs":cap}),
                    )
                }),
                vault_write("escrow", &nonneg_int(), &|code| {
                    code.push(
                        &json!({"kind":"int","lo":0,"hi":0}),
                        &json!({"kind":"const","value":{"kind":"int","value":0}}),
                    )
                }),
            ],
        );
        let vault_set = vec![vault_entity, create_vault, refund_vault];
        let vault_report = prove(&vault_set, &[], None);
        assert!(vault_report.is_ok(), "{vault_report:?}");
        if let Ok(vault_report) = vault_report {
            assert_eq!(
                vault_report
                    .certificate("books.Vault.entity", "books.balance_nonneg")
                    .is_some(),
                factor > 0,
                "factor={factor}"
            );
            assert!(
                vault_report
                    .certificate("books.Vault.entity", "books.escrow_nonneg")
                    .is_some(),
                "escrow >= 0 proves via max(raw, 0)"
            );
        }
    });
}
