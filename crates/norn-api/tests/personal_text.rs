#![cfg(not(target_arch = "wasm32"))]
#![allow(missing_docs, reason = "checks over synthetic definitions")]

use std::collections::BTreeMap;

use norn_api::personal::{Fetched, Shown, filled, named_in};
use norn_api::{HttpRequest, LocalActor};
use norn_cell::DataKey;
use norn_cell::subject_keys::{
    PersonalService, SubjectKeyEvent, SubjectKeyMove, SubjectKeyRow, SubjectKeyState,
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::carried_markings::{Failure, opened};
use crate::fork_access::{Cell, WORLD, asked, forked_as, part, through};

const DAY: u64 = 86_400_000;
const PERSON: &str = "/v1/objects/care.Person/a";

struct Keys {
    made: BTreeMap<String, u8>,
    checked: bool,
    shown: usize,
}

impl Keys {
    fn sent(&mut self, cell: &Cell, role: &str, request: &HttpRequest) -> (u16, Value) {
        self.answered(cell, role, request)
            .unwrap_or_else(|failure| (0, json!(failure.to_string())))
    }

    fn answered(
        &mut self,
        cell: &Cell,
        role: &str,
        request: &HttpRequest,
    ) -> Result<(u16, Value), Failure> {
        let roles = role.split('+').map(str::to_owned).collect();
        let person = LocalActor::new(format!("{role}@demo"), roles).attested();
        let mut fetched = Vec::new();
        for _round in 0..4 {
            let turn = cell.in_personal_turn(self.checked(cell), fetched, |cell| {
                cell.dispatch(request, Some(&person))
            });
            let (answer, asks, shown) = turn.map_err(|error| format!("{error:?}"))?;
            if !asks.setup && asks.keys.is_empty() {
                let shown = named_in(&answer.body, shown);
                self.shown = shown.len();
                let body = filled(
                    &answer.body,
                    &self.texts(&shown, self.checked(cell), cell.clock_ms()),
                );
                let body = serde_json::from_str(&body).unwrap_or(Value::Null);
                return Ok((answer.status, body));
            }
            if asks.setup {
                cell.keep_personal_service(&PersonalService::new("home".into(), "canary".into()))
                    .map_err(|error| format!("{error:?}"))?;
            }
            fetched = Vec::new();
            for asked in asks.keys {
                let next = u8::try_from(self.made.len()).unwrap_or(u8::MAX);
                let wrapped = asked.wrapped.unwrap_or_else(|| format!("wrapped-{next}"));
                let byte = *self.made.entry(wrapped.clone()).or_insert(next);
                fetched.push(Fetched {
                    name: asked.name,
                    wrapped,
                    key: DataKey::new(vec![byte; 64]).ok_or("no key")?,
                    opened: asked.opened,
                });
            }
        }
        Err("the key never settled".into())
    }

    fn checked(&self, cell: &Cell) -> bool {
        self.checked && cell.erasures_checked(cell.clock_ms(), cell.clock_ms())
    }

    fn texts(
        &self,
        shown: &[Shown],
        checked: bool,
        now: u64,
    ) -> BTreeMap<String, Zeroizing<String>> {
        shown
            .iter()
            .map(|one| {
                let text = one.opens_with().map_or_else(
                    || one.without_text(checked, now),
                    |(_name, wrapped)| {
                        let byte = self.made.get(wrapped).copied().unwrap_or_default();
                        DataKey::new(vec![byte; 64])
                            .and_then(|key| one.text(&key))
                            .map_or_else(Shown::key_missing, |text| text.as_str().to_owned())
                    },
                );
                (one.token.clone(), Zeroizing::new(text))
            })
            .collect()
    }
}

fn act(action: &str, input: &Value, key: &str) -> HttpRequest {
    let body = json!({"ids": {"person": "a"}, "input": input, "idempotencyKey": key});
    asked("POST", &format!("/v2/actions/care.{action}"), "", &body)
}

fn about(step: &str, more: &Value) -> HttpRequest {
    let mut body = json!({"objectType": "care.Person", "record": "a"});
    if let (Some(body), Some(more)) = (body.as_object_mut(), more.as_object()) {
        body.extend(more.clone());
    }
    asked("POST", &format!("/v1/cell/personal:{step}"), "", &body)
}

fn code(answer: &(u16, Value)) -> (u16, &str) {
    (
        answer.0,
        ["/code", "/refusal/code"]
            .into_iter()
            .find_map(|at| part(&answer.1, at).as_str())
            .unwrap_or_default(),
    )
}

fn story(keys: &mut Keys, cell: &Cell) -> Value {
    let look = asked("GET", PERSON, "", &Value::Null);
    let (_status, told) = keys.sent(cell, "clerk", &look);
    part(&told, "/values/story").clone()
}

fn ends(cell: &Cell, by: impl Fn(u64) -> SubjectKeyMove) -> Result<SubjectKeyRow, Failure> {
    let row = |cell: &Cell| {
        let mut rows = Vec::new();
        for ended in [false, true] {
            let ending = cell
                .ending_personal_text(ended, None)
                .map_err(|error| format!("{error:?}"))?
                .ok_or("no key service")?;
            for (_name, row) in &ending.rows {
                assert_eq!(
                    matches!(row.state, SubjectKeyState::Destroyed { .. }),
                    ended
                );
            }
            rows.extend(ending.rows);
        }
        assert!(rows.len() < 2, "one person is listed twice: {rows:?}");
        Ok::<_, Failure>(rows.pop().ok_or("nothing is ending")?)
    };
    let (name, held) = row(cell)?;
    let now = cell.clock_ms();
    let event = SubjectKeyEvent::new(&name, (&held.object_type, &held.record), by(now));
    cell.move_subject_key(&event, held.state, now)
        .map_err(|error| format!("{error:?}"))?;
    Ok(row(cell)?.1)
}

#[test]
fn a_persons_text_is_sealed_shown_hidden_and_erased() -> Result<(), Failure> {
    norn_testkit::finite::check_oracle([7, 14], erases_after)
}

fn erases_after(days: u64) -> Result<(), Failure> {
    let wait = days.saturating_mul(DAY);
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("main.sqlite");
    let copied = directory.path().join("fork.sqlite");
    let documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/hosted_person.json"))?;
    let cell = opened(&stored, &documents)?;
    let mut keys = Keys {
        made: BTreeMap::new(),
        checked: true,
        shown: 0,
    };
    let text = "first \"text\" {\"personal\":\"x\"} é";
    let enroll = act("enroll", &json!({"note": "n", "story": text}), "k1");
    let clerk = LocalActor::new("clerk@demo".to_owned(), vec!["clerk".to_owned()]);
    let without = cell.dispatch(&enroll, Some(&clerk));
    assert!(
        without.body.contains("personal.not_here"),
        "{}",
        without.body
    );
    assert_eq!(keys.sent(&cell, "visitor", &enroll).0, 403);
    assert!(keys.made.is_empty(), "a refused person made a key");

    let first = keys.sent(&cell, "clerk", &enroll);
    assert_eq!(first.0, 200, "{first:?}");
    assert_eq!(keys.sent(&cell, "clerk", &enroll), first);
    assert_eq!(keys.shown, 0, "a receipt asks for a key");
    assert_eq!(story(&mut keys, &cell), json!(text));
    assert_eq!(keys.shown, 1);
    let long = json!({"story": "x".repeat(2_001)});
    let refusals = [
        (
            act("enroll", &json!({"note": "n", "story": "other"}), "k1"),
            409,
        ),
        (act("enroll", &json!({"note": "n"}), "k1"), 409),
        (act("rewrite", &long, "k2"), 400),
        (act("rewrite", &json!({"story": 7}), "k3"), 400),
    ];
    for (request, status) in refusals {
        let told = keys.sent(&cell, "clerk", &request);
        assert_eq!(told.0, status, "{}: {told:?}", request.body);
    }
    for (input, expected) in [
        (json!({"story": null}), Value::Null),
        (json!({"story": ""}), json!("")),
        (json!({"story": "second"}), json!("second")),
    ] {
        let told = keys.sent(&cell, "clerk", &act("rewrite", &input, &input.to_string()));
        assert_eq!(told.0, 200, "{told:?}");
        assert_eq!(story(&mut keys, &cell), expected);
    }
    assert_eq!(keys.made.len(), 1, "one person, one key");
    let plain = cell.dispatch(&asked("GET", PERSON, "", &Value::Null), Some(&clerk));
    assert!(
        plain.body.contains(r#""personal":"withheld""#),
        "{}",
        plain.body
    );

    forked_as(&stored, &copied, WORLD)?;
    let fork = opened(&copied, &[])?;
    let (status, told) = through(
        &cell,
        &fork,
        "clerk",
        &asked("GET", PERSON, "", &Value::Null),
    );
    assert_eq!(
        (status, part(&told, "/values/story")),
        (200, &json!({"personal": "withheld"}))
    );
    let (status, told) = through(
        &cell,
        &fork,
        "clerk",
        &act("rewrite", &json!({"story": "f"}), "f"),
    );
    assert_eq!(
        (status, part(&told, "/code")),
        (403, &json!("fork.not_permitted")),
        "{told}"
    );

    assert_eq!(
        keys.sent(&cell, "clerk", &about("erase", &json!({}))).0,
        403
    );
    let short = keys.sent(&cell, "admin", &about("erase", &json!({"waitDays": 6})));
    assert_eq!(short.0, 400, "{short:?}");
    let asked_to = keys.sent(&cell, "admin", &about("erase", &json!({})));
    assert_eq!(part(&asked_to.1, "/state"), "suspended", "{asked_to:?}");
    assert_eq!(story(&mut keys, &cell), json!({"personal": "suspended"}));
    let more = act("rewrite", &json!({"story": "more"}), "k4");
    assert_eq!(
        code(&keys.sent(&cell, "clerk", &more)),
        (409, "personal.suspended")
    );
    let kept = keys.sent(&cell, "admin", &about("keep", &json!({})));
    assert_eq!(part(&kept.1, "/state"), "kept", "{kept:?}");
    assert_eq!(story(&mut keys, &cell), json!("second"));

    let again = keys.sent(&cell, "admin", &about("erase", &json!({"waitDays": days})));
    assert_eq!(
        part(&again.1, "/destroysAtMs"),
        cell.clock_ms().saturating_add(wait),
        "{again:?}"
    );
    let begin = |now| SubjectKeyMove::Begin { now };
    assert!(
        ends(&cell, begin).is_err(),
        "deletion began before its time"
    );
    let _at = cell.advance_clock_to(cell.clock_ms().saturating_add(wait));
    let late = keys.sent(&cell, "admin", &about("keep", &json!({})));
    assert_eq!(code(&late), (409, "personal.key_moved"));
    assert!(matches!(
        ends(&cell, begin)?.state,
        SubjectKeyState::Destroying { .. }
    ));
    let stuck = ends(&cell, |_now| SubjectKeyMove::Stuck { why: "lost".into() })?;
    assert_eq!(stuck.stuck.as_deref(), Some("lost"));
    let retried = keys.sent(&cell, "admin", &about("erase", &json!({})));
    assert_eq!(
        (part(&retried.1, "/state"), part(&retried.1, "/stuck")),
        (&json!("destroying"), &Value::Null)
    );
    assert_eq!(story(&mut keys, &cell), json!({"personal": "destroying"}));
    let gone = ends(&cell, |at| SubjectKeyMove::Deleted {
        at,
        backups_kept: DAY,
    })?;
    let until = cell.clock_ms().saturating_add(DAY);
    assert_eq!(
        gone.state,
        SubjectKeyState::Destroyed {
            recoverable_until: until
        }
    );
    assert_eq!(
        story(&mut keys, &cell),
        json!({"personal": "destroyed", "recoverableUntil": until})
    );
    let _at = cell.advance_clock_to(until);
    assert_eq!(story(&mut keys, &cell), json!({"personal": "erased"}));
    for doubt in [1, 2] {
        let recheck = keys.sent(&cell, "admin", &about("recheck", &json!({})));
        assert_eq!(recheck.0, 200, "{recheck:?}");
        assert_eq!(part(&story(&mut keys, &cell), "/personal"), "destroyed");
        let next = cell.next_erasure(cell.clock_ms(), cell.clock_ms());
        assert!(next.is_ok_and(|next| next.is_some_and(|at| at <= cell.clock_ms())));
        let found = cell.ending_personal_text(true, None);
        assert!(found.is_ok_and(|found| found.is_some_and(|ending| ending.doubt == doubt)));
    }
    for (swept, word) in [(1, "destroyed"), (2, "erased")] {
        cell.settle_erase_dates(swept)
            .map_err(|error| format!("{error:?}"))?;
        assert_eq!(
            part(&story(&mut keys, &cell), "/personal"),
            word,
            "after {swept}"
        );
    }
    keys.checked = false;
    assert_eq!(
        part(&story(&mut keys, &cell), "/personal"),
        "destroyed",
        "erased without a check"
    );
    assert_eq!(
        code(&keys.sent(&cell, "clerk", &more)),
        (409, "personal.destroyed")
    );
    let note = keys.sent(
        &cell,
        "clerk",
        &act("annotate", &json!({"note": "still"}), "k5"),
    );
    assert_eq!(
        note.0, 200,
        "an erased person's record cannot be edited: {note:?}"
    );
    Ok(())
}
