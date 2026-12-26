use super::Q_DEV;
use super::keyed_view::{Test, serve};
use serde_json::{Value, json};

const SOURCE: &str = include_str!("../../../tests/fixtures/v2/prose_text.ts");
const NOTE: &str = "/v1/objects/desk.Ticket/t/text/note";
const SECRET: &str = "/v1/objects/desk.Case/c/text/secret";

type Ask<'a> = &'a dyn Fn(&str, &str, &str, u16) -> Test<Value>;

fn run(check: impl FnOnce(Ask<'_>) -> Test) -> Test {
    serve(SOURCE, &json!({}), |call| {
        for (action, ids) in [
            ("open", json!({"ticket": "t"})),
            ("file", json!({"record": "c"})),
        ] {
            let body = json!({"ids": ids, "input": {"code": "a"}, "idempotencyKey": action});
            let path = format!("/v2/actions/desk.{action}");
            call("clerk", &path, Q_DEV, &body.to_string(), 200)?;
        }
        check(&|role, path, body, status| call(role, path, Q_DEV, body, status))
    })
}

fn change(base: u64, key: &str, ops: &Value) -> String {
    json!({"baseVersion": base, "ops": ops, "idempotencyKey": key}).to_string()
}

fn insert(base: u64, key: &str, pos: u64, text: &str) -> String {
    change(base, key, &json!([{"pos": pos, "insert": text}]))
}

fn number(answer: &Value, name: &str) -> Test<u64> {
    Ok(answer
        .get(name)
        .and_then(Value::as_u64)
        .ok_or("no number")?)
}

fn code(answer: &Value) -> Option<&str> {
    answer.get("code").and_then(Value::as_str)
}

#[test]
fn text_is_read_with_the_version_to_edit_it_against() -> Test {
    run(|call| {
        for (role, can_edit) in [("clerk", true), ("lead", true), ("reader", false)] {
            let expected = json!({
                "text": "", "version": 1, "maxBytes": 64, "prose": true, "canEdit": can_edit,
            });
            assert_eq!(call(role, NOTE, "", 200)?, expected, "{role}");
            let memo = NOTE.replace("note", "memo");
            assert_eq!(call(role, &memo, "", 200)?, expected, "{role}");
        }
        Ok(())
    })
}

#[test]
fn a_field_that_cannot_be_shown_is_answered_like_one_that_does_not_exist() -> Test {
    run(|call| {
        let absent = call("clerk", "/v1/objects/desk.Ticket/none/text/note", "", 404)?;
        assert_eq!(code(&absent), Some("object.not_found"));
        for (role, path) in [
            ("clerk", "/v1/objects/desk.Ticket/t/text/code"),
            ("clerk", "/v1/objects/desk.Ticket/t/text/unknown"),
            ("clerk", "/v1/objects/desk.Case/none/text/secret"),
            ("clerk", SECRET),
            ("lead", SECRET),
        ] {
            assert_eq!(call(role, path, "", 404)?, absent, "{role} {path}");
            let edited = call(role, path, &insert(1, "k", 0, "x"), 404)?;
            assert_eq!(edited, absent, "{role} {path}");
        }
        assert_eq!(number(&call("clerk", NOTE, "", 200)?, "version")?, 1);
        Ok(())
    })
}

#[test]
fn a_stale_edit_is_moved_over_what_was_committed_since() -> Test {
    run(|call| {
        let first = call("clerk", NOTE, &insert(1, "first", 0, "مرحبا 😀"), 200)?;
        assert_eq!(first.get("rebased"), Some(&json!(false)));
        assert_eq!(
            first.pointer("/receipt/actionId"),
            Some(&json!("desk.ticket.note.edit"))
        );
        let base = number(&first, "version")?;
        call("lead", NOTE, &insert(base, "lead", 0, "> "), 200)?;
        let ops = json!([{"pos": 5, "delete": 1, "insert": ", "}, {"pos": 7, "insert": "!"}]);
        let body = change(base, "late", &ops);
        let late = call("clerk", NOTE, &body, 200)?;
        assert_eq!(late.get("text"), Some(&json!("> مرحبا, 😀!")));
        assert_eq!(late.get("rebased"), Some(&json!(true)));
        call("lead", NOTE, &insert(base, "more", 7, "?"), 200)?;
        let read = call("clerk", NOTE, "", 200)?;
        assert_eq!(read.get("text"), Some(&json!("> مرحبا, 😀!?")));

        let again = call("clerk", NOTE, &body, 200)?;
        assert_eq!(again.get("text"), late.get("text"));
        assert_eq!(again.get("version"), late.get("version"));
        assert_eq!(again.pointer("/receipt/outcome"), Some(&json!("replayed")));
        call("clerk", NOTE, &insert(base, "late", 0, "other"), 409)?;
        assert_eq!(call("clerk", NOTE, "", 200)?, read);
        Ok(())
    })
}

#[test]
fn an_edit_that_cannot_be_placed_or_kept_changes_nothing() -> Test {
    run(|call| {
        let saved = call("clerk", NOTE, &insert(1, "saved", 0, "ab"), 200)?;
        let version = number(&saved, "version")?;
        let before = call("clerk", NOTE, "", 200)?;
        for base in [0, version.saturating_add(1)] {
            let stale = call("clerk", NOTE, &insert(base, "k", 0, "x"), 409)?;
            assert_eq!(code(&stale), Some("prose.base_stale"));
            assert_eq!(stale.get("retryable"), Some(&json!(true)));
            assert_eq!(number(&stale, "currentVersion")?, version);
        }
        let long = insert(version, "k", 0, &"م".repeat(32));
        let long = call("clerk", NOTE, &long, 413)?;
        assert_eq!(code(&long), Some("prose.too_long"));
        let same = json!([{"pos": 0, "delete": 1, "insert": "a"}]);
        let same = call("clerk", NOTE, &change(version, "k", &same), 422)?;
        assert_eq!(code(&same), Some("desk.prose_unchanged"));
        let reasoned = json!({
            "baseVersion": version, "ops": [{"pos": 0, "insert": "x"}],
            "idempotencyKey": "k", "reason": "typo",
        });
        for body in [
            insert(version, "k", 3, "x"),
            insert(version, " ", 0, "x"),
            change(version, "k", &json!([])),
            change(version, "k", &json!([{"pos": 1}, {"pos": 0}])),
            reasoned.to_string(),
        ] {
            call("clerk", NOTE, &body, 400)?;
        }
        call("reader", NOTE, &insert(version, "k", 0, "x"), 403)?;
        assert_eq!(call("clerk", NOTE, "", 200)?, before);
        Ok(())
    })
}

#[test]
fn a_reader_who_may_not_edit_learns_nothing_from_a_refused_edit() -> Test {
    run(|call| {
        let saved = call("clerk", NOTE, &insert(1, "saved", 0, "ab"), 200)?;
        let version = number(&saved, "version")?;
        let refused = call("reader", NOTE, &insert(version, "k", 0, "x"), 403)?;
        for body in [
            insert(1, "k", 0, "x"),
            insert(0, "k", 0, "x"),
            insert(version.saturating_add(1), "k", 0, "x"),
            insert(version, "k", 3, "x"),
            insert(1, "k", 3, "x"),
            insert(version, "k", 0, &"x".repeat(65)),
        ] {
            assert_eq!(call("reader", NOTE, &body, 403)?, refused, "{body}");
        }
        let kept = call("clerk", NOTE, "", 200)?;
        assert_eq!(kept.get("text"), Some(&json!("ab")));
        Ok(())
    })
}

#[test]
fn an_edit_with_no_certain_place_asks_the_writer_to_read_again() -> Test {
    run(|call| {
        let first = insert(1, "first", 0, "one. two. three.");
        let base = number(&call("clerk", NOTE, &first, 200)?, "version")?;
        let ends = json!([{"pos": 0, "insert": ">> "}, {"pos": 16, "insert": " <<"}]);
        call("lead", NOTE, &change(base, "ends", &ends), 200)?;
        let before = call("clerk", NOTE, "", 200)?;
        assert_eq!(before.get("text"), Some(&json!(">> one. two. three. <<")));
        for ops in [
            json!([{"pos": 8, "insert": "!!"}]),
            json!([{"pos": 5, "delete": 5}]),
        ] {
            let stale = call("clerk", NOTE, &change(base, "middle", &ops), 409)?;
            assert_eq!(code(&stale), Some("prose.base_stale"));
            assert_eq!(stale.get("retryable"), Some(&json!(true)));
            assert_eq!(stale.get("currentVersion"), before.get("version"));
            assert_eq!(call("clerk", NOTE, "", 200)?, before);
        }
        let version = number(&before, "version")?;
        let again = call("clerk", NOTE, &insert(version, "middle", 11, "!!"), 200)?;
        assert_eq!(again.get("text"), Some(&json!(">> one. two!!. three. <<")));
        Ok(())
    })
}

#[test]
fn activity_groups_the_edits_of_one_writer_that_the_reader_may_see() -> Test {
    serve(SOURCE, &json!({}), |call| {
        let act = |role: &str, action: &str, ids: Value, input: Value, key: &str| {
            let body = json!({"ids": ids, "input": input, "idempotencyKey": key});
            let path = format!("/v2/actions/desk.{action}");
            call(role, &path, Q_DEV, &body.to_string(), 200)
        };
        for (action, binding, id) in [("open", "ticket", "t"), ("file", "record", "c")] {
            let input = json!({"code": "a"});
            act("clerk", action, json!({binding: id}), input, id)?;
        }
        for (place, role) in ["clerk", "clerk", "lead", "clerk"].into_iter().enumerate() {
            let text = json!({"text": format!("draft {place}")});
            let key = place.to_string();
            act(role, "ticket.note.edit", json!({"record": "t"}), text, &key)?;
        }
        let (own, hidden) = (json!({"record": "c"}), json!({"text": "hidden"}));
        act("lead", "case.secret.edit", own, hidden, "s")?;

        let plain = call("clerk", "/v1/activity", Q_DEV, "", 200)?;
        assert!(plain.get("writingSessions").is_none());
        let query = format!("{Q_DEV}&groupProseSessions=true");
        let grouped = |role: &str| -> Test<Vec<(Value, Value, Value)>> {
            let page = call(role, "/v1/activity", &query, "", 200)?;
            let sessions = page.get("writingSessions").and_then(Value::as_array);
            let part = |session: &Value, name: &str| session.get(name).cloned();
            Ok(sessions
                .ok_or("no sessions")?
                .iter()
                .filter_map(|session| {
                    Some((
                        part(session, "actor")?,
                        part(session, "field")?,
                        part(session, "editCount")?,
                    ))
                })
                .collect())
        };
        let session = |role: &str, field: &str, count: u64| {
            (json!(format!("user:{role}")), json!(field), json!(count))
        };
        let notes = vec![
            session("clerk", "note", 1),
            session("lead", "note", 1),
            session("clerk", "note", 2),
        ];
        assert_eq!(grouped("clerk")?, notes);
        let mut every = vec![session("lead", "secret", 1)];
        every.extend(notes);
        assert_eq!(grouped("lead")?, every);
        let query = format!("{Q_DEV}&groupProseSessions=yes");
        call("clerk", "/v1/activity", &query, "", 400)?;
        Ok(())
    })
}
