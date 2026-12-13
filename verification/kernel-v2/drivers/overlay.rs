use super::*;
#[path = "../../../crates/norn-kernel/src/commit/overlay_core.rs"]
mod selectors;
#[path = "stream.rs"]
mod stream;
type Host = LawSqlite<false, FaultEngine<NativeEngine>>;
type Batch = CellCommit<LawEvent, LawCommand, LawInput>;

fn absent(version: u64) -> i32 {
    if version == 0 { 0 } else { -1 }
}

fn edge_key() -> LinkKey {
    LinkKey::new(law_key(0), "rel", law_key(1))
}

fn snapshot(host: &Host, batch: &Batch) -> stream::Result<JVal> {
    use selectors::{EdgeDelta, EdgeMutation, EdgePresence, RowChange, RowSource};
    let mut rows = json!({});
    for (i, name) in [(0_u8, "a"), (1, "b")] {
        let key = law_key(i);
        let before = host.load(&key)?;
        let version = before.version.0.saturating_add(1);
        let change = batch
            .writes
            .iter()
            .enumerate()
            .find(|(_, w)| w.key == key)
            .map(|(slot, w)| match w.mutation {
                FactMutation::Put { .. } => RowChange::Put { slot, version },
                FactMutation::Delete => RowChange::Delete { version },
            });
        let (values, v) = match selectors::resolve(&batch.writes, change).ok_or("slot")? {
            RowSource::Before => (before.values, before.version.0),
            RowSource::Deleted { tombstone } => (None, tombstone),
            RowSource::Put { row, version } => {
                let FactMutation::Put { values } = &row.mutation else {
                    return Err("row".into());
                };
                (Some(values.clone()), version)
            }
        };
        let value = values.map_or_else(|| json!(absent(v)), |r| json!(r)["v"].clone());
        rows[name] = json!({"value":value,"version":v});
    }
    let link = host.load_link(&edge_key())?;
    let (mut live, mut v) = (link.exists(), link.version.0);
    if let Some(w) = batch.links.first() {
        let op = EdgeMutation::from_add(matches!(w.mutation, LinkMutation::Add { .. }));
        match selectors::edge_delta(EdgePresence::from_live(live), op) {
            EdgeDelta::Insert => live = true,
            EdgeDelta::Remove => live = false,
            EdgeDelta::Keep => (),
        }
        v = v.saturating_add(1);
    }
    rows["edge"] = json!({"version":v,"value":if live {1_i32} else {absent(v)}});
    Ok(rows)
}

fn stage(host: &Host, batch: &mut Batch, i: u8, op: &str) -> stream::Result {
    let stale = u64::from(op == "Stale");
    if i == 2 {
        let key = edge_key();
        let v = host.load_link(&key)?.version.0;
        batch
            .links
            .push(lk(key, v.saturating_add(stale), op != "Delete", json!({})));
    } else {
        let key = law_key(i);
        let expected = FactVersion(host.load(&key)?.version.0.saturating_add(stale));
        batch.writes.push(if op == "Delete" {
            FactWrite {
                key,
                expected,
                mutation: FactMutation::Delete,
            }
        } else {
            fw_put(key, expected, law_values(if op == "Stale" { 2 } else { 1 }))
        });
    }
    Ok(())
}

#[test]
fn trace_overlay() -> stream::Result {
    let mut host = Host::sim_new();
    let mut batch = Batch::empty();
    let mut view = snapshot(&host, &batch)?;
    let mut edits = json!({"left":"Keep","right":"Keep","link":"Keep"});
    stream::record(|action, a| {
        let event = match action {
            "init" => "Idle",
            "begin" => "Began",
            "stage" => {
                let i = u8::try_from(a[0].as_u64().ok_or("index")?)?;
                stage(&host, &mut batch, i, a[1].as_str().ok_or("edit")?)?;
                edits[["left", "right", "link"][usize::from(i)]] = a[1].clone();
                "Staged"
            }
            "read" => {
                view = snapshot(&host, &batch)?;
                "Read"
            }
            "finish" => {
                let abort = a[0] == true;
                if abort {
                    host.sim_arm_fault(FaultPlan {
                        kind: FaultKind::IoError,
                        transaction: 0,
                        at_statement: u8::MAX,
                    });
                }
                let result = host.commit(std::mem::replace(&mut batch, Batch::empty()));
                let fired = host.sim_disarm_fault();
                view = snapshot(&host, &batch)?;
                edits = json!({"left":"Keep","right":"Keep","link":"Keep"});
                match result {
                    Ok(_) => "Commit",
                    Err(CommitError::Host(_)) if fired => "Abort",
                    Err(CommitError::Conflict { .. } | CommitError::LinkConflict { .. }) => {
                        "Conflict"
                    }
                    Err(e) => return Err(format!("{e:?}").into()),
                }
            }
            _ => return Err(action.to_owned().into()),
        };
        let mut state = edits.clone();
        state["base"] = snapshot(&host, &Batch::empty())?;
        state["event"] = json!(event);
        state["view"] = view.clone();
        Ok(state)
    })
}
