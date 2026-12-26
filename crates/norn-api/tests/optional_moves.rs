use std::cell::RefCell;
use std::rc::Rc;

use norn_api::refusal::Refusal;
use norn_cell::CellError;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_ir::RuntimeValue;
use norn_kernel::{FactKey, RefusalCategory};
use serde_json::{Value, json};

use super::effects::{NEVER, OTHER, asked_with, sealed};
use super::{
    Asked, BAY, BTreeMap, End, FORM, Failure, Held, MARKING, ROUNDS, SLOT, Use, base, documents,
    found, saved, stores, unmarked,
};

const LOOK: &str = "yard.look.action";
const TAKEN: &str = "action.id_unavailable";

#[derive(Clone, Copy)]
enum Side {
    From,
    To,
}

struct Move {
    side: Side,
    now: String,
    from: String,
}

impl Move {
    fn apply(&self, engine: &NativeEngine) -> Result<(), CellError> {
        let tables = "SELECT DISTINCT link_table FROM _norn_link_version WHERE link='bay'";
        let values: [SqlValue; 2] = [self.now.clone().into(), self.from.clone().into()];
        for row in engine.query(tables, &[])? {
            let [SqlValue::Text(table)] = row.as_slice() else {
                return Err(CellError::Engine("no link table".to_owned()));
            };
            for (place, source, target, only) in [
                ("_norn_link_version", "source", "target", " AND link='bay'"),
                (table.as_str(), "_source", "_target", ""),
            ] {
                let changed = match self.side {
                    Side::From => source,
                    Side::To => target,
                };
                let sql = format!("UPDATE \"{place}\" SET {changed}=?1 WHERE {source}=?2{only}");
                engine.execute(&sql, &values)?;
            }
        }
        Ok(())
    }
}

#[derive(Default, Clone)]
pub(super) struct Next(Rc<RefCell<Option<Move>>>);

impl Next {
    fn set(&self, next: Move) {
        self.0.replace(Some(next));
    }

    pub(super) fn ready(&self) -> bool {
        self.0.borrow().is_some()
    }
}

pub(super) struct Moving {
    inner: NativeEngine,
    next: Next,
}

impl Moving {
    pub(super) fn new(inner: NativeEngine, next: &Next) -> Self {
        Self {
            inner,
            next: next.clone(),
        }
    }
}

impl SqlEngine for Moving {
    forward_engine_metadata!();
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        if let Some(next) = self.next.0.take() {
            next.apply(&self.inner)?;
        }
        self.inner.transaction(f)
    }
}

pub(super) fn conflicted(refusal: &norn_kernel::Refusal, about: &FactKey) {
    assert_eq!(refusal.code, "commit.link_read_conflict");
    assert_eq!(refusal.category, RefusalCategory::Conflict);
    assert!(refusal.retryable);
    let told = Refusal::from_kernel(refusal.clone(), false);
    assert_eq!(told.status, 409);
    let told = json!(told).to_string();
    assert!(!told.contains(&about.key), "{told}");
}

#[test]
fn a_link_changed_before_the_save_asks_for_another_try() -> Result<(), Failure> {
    let ends = [End::Filled, End::EmptyAt(0), End::EmptyAt(1)];
    stores(&ends, Held::Nothing, |yard| {
        let mut spare = ROUNDS;
        for used in [Use::Written, Use::Guarded, Use::Governed] {
            for hops in [1, 2] {
                let asked = Asked::of(&documents(hops, used, [false; 4], false)?)?;
                for (before, after) in [(0, 1), (1, 0), (0, 2), (2, 0)] {
                    let case = format!("case{before}-{}", yard.ends[before].1);
                    spare = spare.saturating_sub(1);
                    yard.next.set(match (before, after) {
                        (1, filled) => Move {
                            side: Side::From,
                            now: case,
                            from: format!("case{filled}-{spare}"),
                        },
                        (_, 1) => Move {
                            side: Side::From,
                            now: format!("case1-{spare}"),
                            from: case,
                        },
                        (_, other) => Move {
                            side: Side::To,
                            now: format!("bay{other}"),
                            from: case,
                        },
                    });
                    let told = yard.answer(&asked, true, ends[before])?;
                    assert!(!yard.next.ready(), "nothing was saved");
                    let end = if (hops, after) == (1, 2) {
                        End::Filled
                    } else {
                        ends[after]
                    };
                    let label = format!("{used:?} {hops} {before} {after}");
                    assert_eq!(told, saved(used, hops, end), "{label}");
                }
            }
        }
        Ok(())
    })
}

#[test]
fn a_link_changed_before_a_confidential_save_asks_for_another_try() -> Result<(), Failure> {
    let plain = unmarked(base()?)?;
    let ends = [End::Filled, End::EmptyAt(0)];
    let mut spare = ROUNDS;
    for refuses in [false, true] {
        let (documents, asked) = sealed([&[MARKING, OTHER], &[MARKING]], refuses)?;
        asked_with(&ends, (&plain, &documents), |yard| {
            for cleared in [false, true] {
                for (before, after) in [(0, 1), (1, 0)] {
                    spare = spare.saturating_sub(1);
                    let case = format!("case{before}-{}", yard.ends[before].1);
                    let other = format!("case{after}-{spare}");
                    let (now, from) = if before == 0 {
                        (other, case)
                    } else {
                        (case, other)
                    };
                    let side = Side::From;
                    yard.next.set(Move { side, now, from });
                    let told = yard.told(&asked, (cleared, false), ends[before])?;
                    assert!(!yard.next.ready(), "nothing was saved");
                    let copied = (!refuses).then(|| RuntimeValue::from([2_i64, 1][after]));
                    let wanted = if refuses && cleared {
                        NEVER.to_owned()
                    } else {
                        format!("{:?} {copied:?}", Some(RuntimeValue::from(false)))
                    };
                    assert_eq!(told, wanted, "{refuses} {cleared} {before} {after}");
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn adding(refused: bool) -> Result<Asked, Failure> {
    let mut documents = base()?;
    let text = json!({"type": "string"});
    let ids = found(&mut documents, LOOK, "/payload/inputSchema/properties/ids")?;
    ids["required"] = json!(["bay", "slot"]);
    ids["properties"] = json!({"bay": text, "slot": text});
    let writes = found(&mut documents, LOOK, "/payload/writes")?;
    *writes = json!([{"change": "created", "entityKind": SLOT}]);
    let action = found(&mut documents, LOOK, &format!("{FORM}/action"))?;
    let slice = json!([{"key": "triggerObject", "name": "bay", "objectType": BAY}]);
    action["contract"]["bindings"] = json!([
        {"mode": "pin", "name": "bay", "objectType": BAY},
        {"mode": "produce", "name": "slot", "objectType": SLOT}
    ]);
    action["slice"] = slice.clone();
    let truth = json!({"kind": "bool"});
    let path = json!({"alias": "bay", "hops": ["slot"], "property": "code"});
    let mut lets = vec![json!({"id": 0, "ty": truth, "op": {"kind": "exists", "path": path}})];
    if !refused {
        lets.push(json!({"id": 1, "ty": truth, "op": {"kind": "un", "fun": "not", "arg": 0}}));
    }
    let result = lets.len().saturating_sub(1);
    let guard = &mut action["preconditions"][0]["rule"];
    guard["slice"] = slice.clone();
    guard["program"]["body"] = json!({"result": result, "lets": lets});
    let mut write = action["writes"][0].clone();
    let whole = json!({"kind": "int", "lo": 0, "hi": 1000});
    write["binding"] = json!("slot");
    write["objectType"] = json!(SLOT);
    write["property"] = json!("code");
    let rule = &mut write["rule"];
    rule["ruleId"] = json!("yard.look.write.slot.code");
    rule["output"] = whole.clone();
    rule["slice"] = slice;
    rule["program"]["body"] = json!({"result": 0, "lets": [{"id": 0, "ty": whole,
        "op": {"kind": "const", "value": {"kind": "int", "value": 5}}}]});
    action["writes"] = Value::Array(vec![write]);
    Asked::of(&documents)
}

#[test]
fn an_id_in_use_is_answered_alike_for_a_linked_and_an_unlinked_record() -> Result<(), Failure> {
    let ends = [End::Filled, End::EmptyAt(1)];
    for held in [Held::Nothing, Held::Record(SLOT)] {
        stores(&ends, held, |yard| {
            let mut ask = |refused, cleared, slot: &str, bay: &str| {
                let ids = BTreeMap::from([("slot", slot.to_owned()), ("bay", bay.to_owned())]);
                let about = FactKey::new(SLOT, slot);
                let told = yard.ask(&adding(refused)?, (cleared, false), (&about, &ids))?;
                assert!(yard.untouched, "{slot} {bay}: {told:?}");
                Ok::<_, Failure>(told)
            };
            for cleared in [false, true] {
                for (refused, code) in [(true, TAKEN), (false, NEVER)] {
                    for bay in ["bay0", "bay1"] {
                        let told = ask(refused, cleared, "slot0", bay)?;
                        let label = format!("{held:?} {cleared} {refused} {bay}");
                        assert_eq!(told.as_deref(), Some(code), "{label}");
                    }
                }
                let told = ask(false, cleared, "free", "bay1")?;
                assert_eq!(told.as_deref(), Some(NEVER), "{held:?} {cleared}");
            }
            Ok(())
        })?;
    }
    Ok(())
}
