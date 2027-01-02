#![cfg(not(target_arch = "wasm32"))]
#![allow(missing_docs, reason = "property checks over synthetic definitions")]

use hegel::generators as gs;
use norn_api::live::{LiveReads, LiveSession, Outgoing, SNAPSHOTS_PROTOCOL};
use norn_api::policy::LocalActor;
use norn_api::runtime::DEFAULT_LOCAL_CLOCK_MS;
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{FactWriteRow, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, kept, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};
use crate::later_markings::documents;
use crate::query_support::governed::{Governed, commit_on};

fn card(cost: i64) -> FactWriteRow {
    put_row(
        "sample.Card",
        "c1",
        [("label", "one".into()), ("cost", cost.into())],
    )
}

fn answers(heard: Vec<Outgoing>) -> Result<Vec<Value>, Failure> {
    let mut answers = Vec::new();
    for sent in heard {
        let Outgoing::Message(text) = sent else {
            return Err(format!("{sent:?}").into());
        };
        let message: Value = serde_json::from_str(&text.to_string())?;
        if message.get("digest").is_some() {
            let part = |path: &str| message.pointer(path).cloned().unwrap_or_default();
            answers.push(json!([part("/id"), part("/status"), part("/body/version")]));
        }
    }
    Ok(answers)
}

fn check(saves: u64, rows: u64, touched: u64, lost: Option<u64>) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let time = |save: u64| DEFAULT_LOCAL_CLOCK_MS.saturating_add(save);
    let first = writes(demo_scope().key(), time(1), vec![card(1)]);
    filled(&stored, &documents(None)?, &first)?;
    let runtime = opened(&stored, &[])?;
    let reads = LiveReads::default();
    let roles = vec!["clerk".to_owned(), "member".to_owned()];
    let actor = LocalActor::new("clerk@demo".to_owned(), roles);
    let mut session = LiveSession::admitted(Some(SNAPSHOTS_PROTOCOL), Some(actor), &runtime)
        .map_err(|refusal| refusal.message)?;
    for (id, place, version) in [
        ("card", "sample.Card/c1", json!(1)),
        ("scans", "sample.Scan", Value::Null),
    ] {
        let path = format!("/v1/objects/{place}?orgId=org_demo&environmentId=dev");
        let ask = json!({"type": "subscribe", "id": id, "path": path}).to_string();
        let first = answers(session.receive(&reads, &runtime, &ask))?;
        assert_eq!(first, [json!([id, 200, version])]);
    }
    reads.committed(&runtime, None);
    let quiet = answers(session.refresh_likely(&reads, &runtime))?;
    assert_eq!(quiet, Vec::<Value>::new());
    let before = runtime.head_commit_seq().ok_or("no head")?;
    let mut writer = Governed::new(kept(&stored)?, demo_scope().key(), |command| {
        command.payload.clone()
    })?;
    for save in 1..=saves {
        let written = if save == touched {
            vec![card(2)]
        } else {
            let payment = |row| {
                let id = format!("p{row}");
                put_row("sample.Payment", &id, [("allocated", 0_i64.into())])
            };
            (0..rows).map(payment).collect()
        };
        let batch = writes(demo_scope().key(), time(save.saturating_add(1)), written);
        commit_on(&mut writer, &batch)?;
    }
    drop(writer);
    if let Some(lost) = lost {
        let gone = i64::try_from(before.saturating_add(lost))?;
        NativeEngine::open_unsynced(&stored, StoreOptions::default())?.execute(
            r#"DELETE FROM "_norn_commit_log" WHERE "commit_seq" = ?1"#,
            &[gone.into()],
        )?;
    }
    reads.committed(&runtime, None);
    let heard = answers(session.refresh_likely(&reads, &runtime))?;
    assert_eq!(heard, [json!(["card", 200, 2])]);
    let listed = saves.saturating_sub(1).saturating_mul(rows) < 512;
    assert_eq!(session.overdue(&reads), lost.is_none() && listed);
    let quiet = answers(session.refresh(&reads, &runtime))?;
    assert_eq!(quiet, Vec::<Value>::new());
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn a_page_hears_of_its_save_wherever_it_is_in_a_batch(tc: hegel::TestCase) {
    let long = check(128, 1, 128, None).map_err(|error| error.to_string());
    assert_eq!(long, Ok(()));
    let saves = tc.draw(crate::ints(2_u64, 150));
    let rows = tc.draw(crate::ints(1_u64, 6));
    let last = tc.draw(gs::booleans());
    let touched = if last {
        saves
    } else {
        tc.draw(crate::ints(1, saves))
    };
    let lost = tc.draw(gs::booleans());
    let lost = lost
        .then(|| tc.draw(crate::ints(1, saves.saturating_sub(1))))
        .filter(|lost| ![*lost, lost.saturating_add(1)].contains(&touched));
    assert_eq!(
        check(saves, rows, touched, lost).map_err(|error| error.to_string()),
        Ok(()),
        "{saves} {rows} {touched} {lost:?}"
    );
}
