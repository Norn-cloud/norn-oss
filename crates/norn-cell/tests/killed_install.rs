use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, PAUSED,
    PAUSED_BEFORE_COMMIT, SqlEngine as _, SqlValue, await_kill,
};
use norn_cell::{HostStore, MAIN_WORLD, StoreOptions};
use norn_ir::RuntimeValue;
use serde_json::{Value, from_value, json};

use crate::builders::{Bundle, put_row, stock_bundle, stock_entities, writes_batch};
use crate::governed::{GovernedCommit as _, commit_owned};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const SCOPE: &str = "example/dev";
const BIN: &str = "stock.Bin";
const STORE: &str = "NORN_KILLED_INSTALL_STORE";
const POINT: &str = "NORN_KILLED_INSTALL_POINT";
const COMMITTED: &str = "committed";
const EARLIER: [&str; 3] = ["a", "b", "c"];
const LATEST: &str = "saved-before-the-change";
const ADDED: [&str; 2] = ["memo", "remark"];
const WAL_HEADER: usize = 32;
const FRAME_HEADER: usize = 24;

fn first_and_next() -> Outcome<(Bundle, Bundle)> {
    let (mut bin, location) = stock_entities()?;
    let first = stock_bundle(&bin, &location, 1)?;
    for added in ADDED {
        bin.pointer_mut("/payload/objectType/properties")
            .and_then(Value::as_array_mut)
            .ok_or("the type has properties")?
            .push(
                json!({"id": added, "type": {"kind": "text"}, "constraints": {"nullable": true}}),
            );
        bin.pointer_mut("/payload/extensions/norn.v2~11.0.0/object/properties")
            .and_then(Value::as_object_mut)
            .ok_or("the type has declared properties")?
            .insert(
                added.to_owned(),
                json!({"type": {"kind": "option", "inner": {"kind": "text", "maxBytes": 32}}}),
            );
    }
    Ok((first, stock_bundle(&bin, &location, 9)?))
}

fn save<S: norn_cell::engine::SqlEngine>(
    store: HostStore<S>,
    id: &str,
    at: u64,
) -> Outcome<HostStore<S>> {
    let row = from_value(json!({"on_hand": 5, "reserved": 1, "blocked": false}))?;
    Ok(commit_owned(store, &writes_batch(SCOPE, at, vec![put_row(BIN, id, row)]))?.0)
}

fn install_until(point: &str, path: &Path) -> Outcome<()> {
    let ((model, _), (next, change)) = first_and_next()?;
    let switch = FaultSwitch::default();
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let mut store = HostStore::from_engine(FaultEngine::new(engine, switch.clone()), model)?;
    store = save(store, LATEST, 8)?;
    if point != COMMITTED {
        switch.arm(EngineFault {
            kind: EngineFaultKind::Pause,
            transaction: 0,
            at_statement: point.parse()?,
        });
    }
    store.install_definitions(next, change, Some(1), SCOPE)?;
    await_kill(COMMITTED)
}

#[allow(
    clippy::disallowed_methods,
    reason = "the test kills a real process in the middle of an install"
)]
fn kill_at(point: &str, path: &Path) -> Outcome<String> {
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", "--nocapture", "--test-threads=1"])
        .arg("killed_install::an_install_killed_at_any_point_is_whole_or_absent")
        .env(STORE, path)
        .env(POINT, point)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let reached = BufReader::new(child.stdout.take().ok_or("the child has an output")?)
        .lines()
        .find_map(|line| Some(line.ok()?.split_once(PAUSED)?.1.to_owned()));
    child.kill()?;
    let ended = child.wait()?;
    let reached = reached.ok_or_else(|| format!("no pause at {point}: {ended}"))?;
    assert_eq!(ended.code(), None, "a kill ends the child: {ended}");
    Ok(reached)
}

fn assert_whole_or_absent(path: &Path) -> Outcome<bool> {
    let ((model, _), (next, change)) = first_and_next()?;
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let version = HostStore::read_active_definitions(&engine)?.map(|set| set.version);
    let installed = version == Some(2);
    assert!(installed || version == Some(1), "{version:?}");
    for added in ADDED {
        let holding = engine.query(
            "SELECT count(*) FROM pragma_table_info('o:stock.Bin') WHERE name LIKE '%' || ?1",
            &[SqlValue::Text(added.to_owned())],
        )?;
        assert_eq!(
            holding,
            [[SqlValue::Integer(i64::from(installed))]],
            "{added}"
        );
    }
    drop(engine);
    let current = if installed { next.clone() } else { model };
    let mut store = HostStore::open(path, current, StoreOptions::default())?;
    store.verified_head()?;
    if !installed {
        store.install_definitions(next, change, Some(1), SCOPE)?;
    }
    let row = from_value(json!({
        "on_hand": 5, "reserved": 1, "blocked": false, "memo": "filled", "remark": "too",
    }))?;
    store.commit(&writes_batch(SCOPE, 10, vec![put_row(BIN, "later", row)]))?;
    let listed = store.read().list_after(MAIN_WORLD, BIN, None, 10)?;
    let ids: Vec<&str> = listed.iter().map(|record| record.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c", "later", LATEST]);
    for record in &listed {
        let filled = (record.id == "later").then(|| RuntimeValue::from_json(json!("filled")));
        assert_eq!(
            record.values.get("memo").filter(|value| !value.is_null()),
            filled.transpose()?.as_ref()
        );
        assert_eq!(
            record.values.get("on_hand"),
            Some(&RuntimeValue::from_json(json!(5))?)
        );
    }
    Ok(installed)
}

fn wal_of(path: &Path) -> std::path::PathBuf {
    path.with_extension("db-wal")
}

fn assert_each_partly_written_commit(before: &Path, after: &Path, dir: &Path) -> Outcome<()> {
    let start = std::fs::read(wal_of(before))?;
    let full = std::fs::read(wal_of(after))?;
    let page = full.get(8..12).ok_or("the log has a header")?;
    let frame = usize::try_from(u32::from_be_bytes(page.try_into()?))?.saturating_add(FRAME_HEADER);
    assert!(start.len().saturating_sub(WAL_HEADER).is_multiple_of(frame));
    assert!(
        full.len() > start.len(),
        "the change was written to the log"
    );
    let mut answers = Vec::new();
    for end in (start.len()..full.len()).step_by(frame) {
        for cut in [end, end.saturating_add(frame / 2)] {
            let path = dir.join(format!("cut-{cut}.db"));
            std::fs::copy(after, &path)?;
            std::fs::write(
                wal_of(&path),
                full.get(..cut).ok_or("the cut is inside the log")?,
            )?;
            answers.push(assert_whole_or_absent(&path)?);
        }
    }
    assert!(answers.iter().all(|installed| !installed), "{answers:?}");
    Ok(())
}

#[test]
fn an_install_killed_at_any_point_is_whole_or_absent() -> Outcome<()> {
    if let (Some(path), Ok(point)) = (std::env::var_os(STORE), std::env::var(POINT)) {
        return install_until(&point, Path::new(&path));
    }
    let dir = tempfile::tempdir()?;
    let seed = dir.path().join("seed.db");
    let ((model, first), _) = first_and_next()?;
    let mut store = HostStore::open(&seed, model.clone(), StoreOptions::default())?;
    store.install_definitions(model, first, Some(0), SCOPE)?;
    for (at, id) in (2..).zip(EARLIER) {
        store = save(store, id, at)?;
    }
    store.checkpoint_wal()?;
    drop(store);
    let killed = |point: &str| -> Outcome<(String, std::path::PathBuf)> {
        let path = dir.path().join(format!("at-{point}.db"));
        std::fs::copy(&seed, &path)?;
        Ok((kill_at(point, &path)?, path))
    };
    let mut statement = 0_u32;
    loop {
        let (reached, path) = killed(&statement.to_string())?;
        if reached == PAUSED_BEFORE_COMMIT {
            let (_, after) = killed(COMMITTED)?;
            assert_each_partly_written_commit(&path, &after, dir.path())?;
            assert!(!assert_whole_or_absent(&path)?);
            assert!(assert_whole_or_absent(&after)?);
            break;
        }
        assert_eq!(reached, statement.to_string());
        assert!(!assert_whole_or_absent(&path)?, "killed at {statement}");
        statement = statement.saturating_add(1);
    }
    assert!(statement > 10, "the install has {statement} statements");
    Ok(())
}
