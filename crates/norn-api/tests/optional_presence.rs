use hegel::generators as gs;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

use super::{
    Asked, BTreeMap, BTreeSet, CASE, End, FORM, FactKey, Failure, Held, MARKING, UNCLEARED, Yard,
    base, found, stores, unmarked,
};

const CASE_ENTITY: &str = "yard.Case.entity";
const LOOK: &str = "yard.look.action";
const FALLBACK: i64 = 7;
const MOST: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    Presence,
    Nested,
    Compared,
    Matched,
    Narrower,
    Linked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Written {
    Fixed(Option<i64>),
    Always,
    Kept,
    Unwrapped,
    Multiplied,
    Divided,
}

fn whole(hi: i64) -> Value {
    json!({"kind": "int", "lo": 0, "hi": hi})
}

fn optional(hi: i64) -> Value {
    json!({"kind": "option", "inner": whole(hi)})
}

fn step(id: u8, ty: &Value, op: &Value) -> Value {
    json!({"id": id, "ty": ty, "op": op})
}

fn law(rule: Rule) -> Value {
    let truth = json!({"kind": "bool"});
    let hi = if rule == Rule::Narrower { 500 } else { 1000 };
    let mut path = json!({"alias": "self", "property": "copied"});
    if rule == Rule::Linked {
        path = json!({"alias": "self", "hops": ["bay"], "property": "code"});
    }
    let both =
        |fun: &str, lhs: u8, rhs: u8| json!({"kind": "bin", "fun": fun, "lhs": lhs, "rhs": rhs});
    let mut lets = vec![
        step(0, &optional(hi), &json!({"kind": "read", "path": path})),
        step(
            1,
            &truth,
            &json!({"kind": "un", "fun": "is-some", "arg": 0}),
        ),
        step(2, &truth, &json!({"kind": "un", "fun": "not", "arg": 1})),
        step(
            3,
            &truth,
            &json!({"kind": "read", "path": {"alias": "self", "property": "seen"}}),
        ),
    ];
    let result = match rule {
        Rule::Presence | Rule::Narrower | Rule::Linked => {
            lets.push(step(4, &truth, &both("or", 2, 3)));
            4
        }
        Rule::Nested => {
            let held = json!({"result": 3, "lets": []});
            let empty = json!({"result": 5, "lets": [
                step(5, &truth, &json!({"kind": "const", "value": {"kind": "bool", "value": true}}))
            ]});
            let chosen = json!({"kind": "if", "cond": 1, "then": held, "otherwise": empty});
            lets.push(step(4, &truth, &chosen));
            4
        }
        Rule::Compared => {
            let limit = json!({"kind": "const", "value": {"kind": "int", "value": 1000}});
            let within = json!({"result": 7, "lets": [
                step(5, &whole(1000), &json!({"kind": "unwrap", "value": 0})),
                step(6, &whole(1000), &limit),
                step(7, &truth, &both("le", 5, 6))
            ]});
            let empty = json!({"result": 3, "lets": []});
            let chosen = json!({"kind": "if", "cond": 1, "then": within, "otherwise": empty});
            lets.push(step(4, &truth, &chosen));
            4
        }
        Rule::Matched => {
            let none = json!({"kind": "const", "value": {"kind": "none"}});
            lets.push(step(4, &optional(1000), &none));
            lets.push(step(5, &truth, &both("eq", 0, 4)));
            lets.push(step(6, &truth, &both("or", 5, 3)));
            6
        }
    };
    json!([{
        "ruleId": "yard.case.known", "ruleVersion": "3", "params": {}, "output": truth,
        "slice": [{"key": "triggerObject", "name": "self", "objectType": CASE}],
        "program": {"params": [], "body": {"result": result, "lets": lets}}
    }])
}

fn number(value: i64) -> Value {
    json!({"kind": "const", "value": {"kind": "int", "value": value}})
}

fn known(mut then: Vec<Value>, result: u8) -> Value {
    let truth = json!({"kind": "bool"});
    let read = json!({"kind": "read", "path": {"alias": "case", "property": "copied"}});
    let chosen = json!({
        "kind": "if", "cond": 1,
        "then": {"result": 2, "lets": [
            step(2, &whole(1000), &json!({"kind": "unwrap", "value": 0}))
        ]},
        "otherwise": {"result": 3, "lets": [step(3, &whole(1000), &number(FALLBACK))]}
    });
    let mut lets = vec![
        step(0, &optional(1000), &read),
        step(
            1,
            &truth,
            &json!({"kind": "un", "fun": "is-some", "arg": 0}),
        ),
        step(4, &whole(1000), &chosen),
    ];
    lets.append(&mut then);
    json!({"result": result, "lets": lets})
}

fn multiplied() -> Value {
    let wide = json!({"kind": "int", "lo": -MOST, "hi": MOST});
    let then = vec![
        step(
            5,
            &json!({"kind": "int", "lo": MOST, "hi": MOST}),
            &number(MOST),
        ),
        step(
            6,
            &wide,
            &json!({"kind": "bin", "fun": "mul", "lhs": 4, "rhs": 5}),
        ),
        step(7, &whole(1000), &number(1000)),
        step(
            8,
            &wide,
            &json!({"kind": "bin", "fun": "min", "lhs": 6, "rhs": 7}),
        ),
    ];
    known(then, 8)
}

fn divided() -> Value {
    let truth = json!({"kind": "bool"});
    let exact = |value: &str| {
        let ty = json!({"kind": "decimal", "scale": 2, "lo": value, "hi": value});
        let op = json!({"kind": "const", "value": {"kind": "decimal", "value": value}});
        (ty, op)
    };
    let ((one, whole_one), (half, whole_half)) = (exact("1.00"), exact("0.50"));
    let quotient = json!({
        "kind": "decimal", "scale": 2,
        "lo": "-792281625142643375935439503.35", "hi": "792281625142643375935439503.35"
    });
    let chosen = json!({
        "kind": "if", "cond": 8,
        "then": {"result": 9, "lets": [step(9, &whole(1000), &number(1))]},
        "otherwise": {"result": 10, "lets": [step(10, &whole(1000), &number(2))]}
    });
    let then = vec![
        step(5, &one, &whole_one),
        step(
            6,
            &quotient,
            &json!({"kind": "div", "num": 5, "den": 4, "scale": 2, "rounding": "half_even"}),
        ),
        step(7, &half, &whole_half),
        step(
            8,
            &truth,
            &json!({"kind": "bin", "fun": "gt", "lhs": 6, "rhs": 7}),
        ),
        step(11, &whole(1000), &chosen),
    ];
    known(then, 11)
}

fn calculation(written: Written) -> (Value, Value) {
    let old = json!({"kind": "read", "path": {"alias": "case", "property": "copied"}});
    let old = step(0, &optional(1000), &old);
    match written {
        Written::Fixed(Some(value)) => (
            whole(1000),
            json!({"result": 0, "lets": [step(0, &whole(1000), &number(value))]}),
        ),
        Written::Fixed(None) => {
            let none = json!({"kind": "const", "value": {"kind": "none"}});
            let lets = [step(0, &optional(1000), &none)];
            (optional(1000), json!({"result": 0, "lets": lets}))
        }
        Written::Always => (whole(1000), known(Vec::new(), 4)),
        Written::Kept => (optional(1000), json!({"result": 0, "lets": [old]})),
        Written::Unwrapped => {
            let value = step(2, &whole(1000), &json!({"kind": "unwrap", "value": 0}));
            (whole(1000), json!({"result": 2, "lets": [old, value]}))
        }
        Written::Multiplied => (whole(1000), multiplied()),
        Written::Divided => (whole(1000), divided()),
    }
}

pub(super) fn definitions(
    rule: Option<Rule>,
    written: Written,
    (marked, seen): (bool, bool),
) -> Result<Vec<Value>, Failure> {
    let mut documents = unmarked(base()?)?;
    let action = found(&mut documents, LOOK, FORM)?;
    action["refusals"] = json!([]);
    let action = &mut action["action"];
    action["preconditions"] = json!([]);
    action["refusals"] = json!([]);
    let (output, body) = calculation(written);
    action["writes"][0]["rule"]["program"]["body"] = json!({"result": 0, "lets": [step(
        0,
        &json!({"kind": "bool"}),
        &json!({"kind": "const", "value": {"kind": "bool", "value": seen}}),
    )]});
    action["writes"][1]["rule"]["output"] = output;
    action["writes"][1]["rule"]["program"]["body"] = body;
    if let Some(rule) = rule {
        found(&mut documents, CASE_ENTITY, FORM)?["laws"] = law(rule);
    }
    if marked {
        for (entity, at) in [(CASE_ENTITY, 2), ("yard.Bay.entity", 0)] {
            let place = format!("/payload/objectType/properties/{at}");
            found(&mut documents, entity, &place)?["markings"] = json!([MARKING]);
        }
    }
    Ok(documents)
}

pub(super) fn admitted(documents: &[Value]) -> Result<bool, Failure> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(json!(documents))?;
    Ok(norn_api::kernel_set::admit_kernel_set(&artifacts).is_ok())
}

fn answers(
    yard: &mut Yard,
    documents: &[Value],
    cleared: bool,
    olds: &[Option<i64>],
) -> Result<BTreeSet<Option<String>>, Failure> {
    let asked = Asked::of(documents)?;
    let mut told = BTreeSet::new();
    for old in olds {
        let used = &mut yard.ends[0].1;
        let ids = BTreeMap::from([("case", format!("case0-{used}"))]);
        *used = used.saturating_add(1);
        let case = FactKey::new(CASE, ids["case"].clone());
        let before = definitions(None, Written::Fixed(*old), (false, false))?;
        let prepared = yard.ask(&Asked::of(&before)?, (false, false), (&case, &ids))?;
        assert_eq!(prepared, None, "{old:?}");
        told.insert(yard.ask(&asked, (cleared, false), (&case, &ids))?);
    }
    Ok(told)
}

fn check(olds: &[Option<i64>]) -> Result<(), Failure> {
    let refused = || BTreeSet::from([Some(UNCLEARED.to_owned())]);
    for seen in [true, false] {
        stores(&[End::Filled], Held::Nothing, |yard| {
            for rule in [
                Rule::Presence,
                Rule::Nested,
                Rule::Compared,
                Rule::Matched,
                Rule::Narrower,
                Rule::Linked,
            ] {
                for written in [
                    Written::Always,
                    Written::Kept,
                    Written::Unwrapped,
                    Written::Multiplied,
                    Written::Divided,
                ] {
                    let label = format!("{rule:?} {written:?} {seen}");
                    let told_only_presence =
                        matches!(rule, Rule::Presence | Rule::Nested) && written == Written::Always;
                    let documents = definitions(Some(rule), written, (true, seen))?;
                    assert_eq!(admitted(&documents)?, told_only_presence, "{label}");
                    for cleared in [false, true] {
                        let told = answers(yard, &documents, cleared, olds)?;
                        if !told_only_presence {
                            assert_eq!(told, refused(), "{label} {cleared}");
                        } else if seen {
                            assert_eq!(told, BTreeSet::from([None]), "{label} {cleared}");
                        } else {
                            let broken = BTreeSet::from([Some("yard.case.known".to_owned())]);
                            assert_eq!(told, broken, "{label} {cleared}");
                        }
                    }
                }
            }
            for rule in [
                Rule::Presence,
                Rule::Nested,
                Rule::Compared,
                Rule::Matched,
                Rule::Linked,
            ] {
                let documents = definitions(Some(rule), Written::Always, (false, true))?;
                assert!(admitted(&documents)?, "{rule:?}");
                let told = answers(yard, &documents, false, olds)?;
                assert_eq!(told, BTreeSet::from([None]), "{rule:?}");
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(4))]
fn a_rule_that_asks_only_for_presence_answers_every_value_the_same(tc: hegel::TestCase) {
    let first = tc.draw(crate::ints(1_i64, 499));
    let second = tc.draw(crate::ints(500_i64, 999));
    let kept = tc.draw(gs::booleans());
    let mut olds = vec![None, Some(0), Some(first), Some(second)];
    if kept {
        olds.push(Some(FALLBACK));
    }
    assert_eq!(check(&olds).map_err(|error| error.to_string()), Ok(()));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Second {
    Unwritten,
    Elsewhere,
    Copies,
    Writes(Written),
}

const TWICE: &str = "action.invalid_input";

fn paired(
    own: Written,
    second: Second,
    (marked, seen): (bool, bool),
) -> Result<Vec<Value>, Failure> {
    let mut documents = definitions(Some(Rule::Presence), own, (marked, seen))?;
    let ids = found(&mut documents, LOOK, "/payload/inputSchema/properties/ids")?;
    ids["required"] = json!(["case", "other"]);
    ids["properties"]["other"] = json!({"type": "string"});
    let other = json!({"key": "triggerObject", "name": "other", "objectType": CASE});
    let action = found(&mut documents, LOOK, &format!("{FORM}/action"))?;
    action["contract"]["bindings"]
        .as_array_mut()
        .ok_or("no bindings")?
        .push(json!({"mode": "pin", "name": "other", "objectType": CASE}));
    let taken = match second {
        Second::Unwritten => return Ok(documents),
        Second::Elsewhere => 0..1,
        Second::Copies => 1..2,
        Second::Writes(_) => 0..2,
    };
    action["slice"]
        .as_array_mut()
        .ok_or("no slice")?
        .push(other);
    let slice = action["slice"].clone();
    let writes = action["writes"].as_array_mut().ok_or("no writes")?;
    for write in writes.iter_mut() {
        write["rule"]["slice"] = slice.clone();
    }
    let mut added = writes[taken].to_vec();
    for write in &mut added {
        let name = write["property"].as_str().ok_or("no property")?.to_owned();
        write["binding"] = json!("other");
        write["rule"]["ruleId"] = json!(format!("yard.look.write.other.{name}"));
        if name == "copied" {
            let (output, body) = calculation(match second {
                Second::Writes(written) => written,
                Second::Unwritten | Second::Elsewhere | Second::Copies => Written::Always,
            });
            let body = body.to_string().replace("\"case\"", "\"other\"");
            write["rule"]["output"] = output;
            write["rule"]["program"]["body"] = serde_json::from_str(&body)?;
        }
    }
    writes.append(&mut added);
    Ok(documents)
}

fn pair_answers(
    yard: &mut Yard,
    documents: &[Value],
    (cleared, same): (bool, bool),
    olds: &[Option<i64>],
) -> Result<BTreeSet<Option<String>>, Failure> {
    let asked = Asked::of(documents)?;
    let mut told = BTreeSet::new();
    let seconds = if same { &olds[..1] } else { olds };
    for first in olds {
        for second in seconds {
            let mut ids: BTreeMap<&str, String> = BTreeMap::new();
            for (name, old) in [("case", first), ("other", second)] {
                if same && name == "other" {
                    ids.insert(name, ids["case"].clone());
                    continue;
                }
                let used = &mut yard.ends[0].1;
                let id = format!("case0-{used}");
                *used = used.saturating_add(1);
                let before = definitions(None, Written::Fixed(*old), (false, true))?;
                let one = BTreeMap::from([("case", id.clone())]);
                let about = FactKey::new(CASE, id.clone());
                let prepared = yard.ask(&Asked::of(&before)?, (false, false), (&about, &one))?;
                assert_eq!(prepared, None, "{old:?}");
                ids.insert(name, id);
            }
            let about = FactKey::new(CASE, ids["case"].clone());
            told.insert(yard.ask(&asked, (cleared, false), (&about, &ids))?);
        }
    }
    Ok(told)
}

fn check_pairs(olds: &[Option<i64>]) -> Result<(), Failure> {
    let only = |code: Option<&str>| BTreeSet::from([code.map(str::to_owned)]);
    let seconds = [
        Second::Unwritten,
        Second::Elsewhere,
        Second::Copies,
        Second::Writes(Written::Always),
        Second::Writes(Written::Kept),
        Second::Writes(Written::Fixed(None)),
    ];
    let lasting = [0, 2, 3].map(|at| seconds[at]);
    let emptied = seconds[5];
    let kept = seconds.map(|second| (Written::Kept, second, true));
    let always = seconds.map(|second| (Written::Always, second, true));
    let broken = lasting.map(|second| (Written::Always, second, false));
    stores(&[End::Filled], Held::Nothing, |yard| {
        for (own, second, seen) in kept.into_iter().chain(always).chain(broken) {
            let settled = own == Written::Always && lasting.contains(&second);
            let documents = paired(own, second, (true, seen))?;
            let label = format!("{own:?} {second:?} {seen}");
            assert_eq!(admitted(&documents)?, settled, "{label}");
            let judged = only((!seen).then_some("yard.case.known"));
            for cleared in [false, true] {
                let (apart, same) = match (settled, second) {
                    (false, second) if own == Written::Always && second == emptied => {
                        (judged.clone(), only(Some(UNCLEARED)))
                    }
                    (false, _) => (only(Some(UNCLEARED)), only(Some(UNCLEARED))),
                    (true, Second::Unwritten) => (judged.clone(), judged.clone()),
                    (true, _) => (judged.clone(), only(Some(TWICE))),
                };
                let told = pair_answers(yard, &documents, (cleared, false), olds)?;
                assert_eq!(told, apart, "{label} {cleared} apart");
                let told = pair_answers(yard, &documents, (cleared, true), olds)?;
                assert_eq!(told, same, "{label} {cleared} same");
            }
        }
        let both = Second::Writes(Written::Kept);
        let documents = paired(Written::Kept, both, (false, true))?;
        assert!(admitted(&documents)?);
        let told = pair_answers(yard, &documents, (false, false), olds)?;
        assert_eq!(told, only(None));
        Ok(())
    })
}

#[hegel::test(crate::hegel_cases(4))]
fn two_records_of_a_type_are_answered_the_same_for_every_value(tc: hegel::TestCase) {
    let value = tc.draw(crate::ints(0_i64, 999));
    let olds = [None, Some(value)];
    assert_eq!(
        check_pairs(&olds).map_err(|error| error.to_string()),
        Ok(())
    );
}
