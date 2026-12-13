use super::*;
#[path = "stream.rs"]
mod stream;

fn policy(store: &HostStore) -> stream::Result<(&'static str, u64)> {
    let current = store
        .read()
        .installed_definitions(None)?
        .ok_or("installation")?;
    let docs: Vec<Json> = serde_json::from_str(&current.canonical_set)?;
    let count = docs.iter().filter(|d| d["kind"] == "policy").count();
    Ok((
        match count {
            0 => "Absent",
            1 => "Narrow",
            2 => "Wide",
            _ => return Err("policies".into()),
        },
        current.version,
    ))
}

#[test]
fn trace_migration() -> stream::Result {
    let cm = contact_model("email", &[CONTACT]);
    let mut store = HostStore::open_in_memory(cm.clone())?;
    install(&mut store, &cm, install_input("initial", 1, &cm), 0);
    let (mut widened, mut tightened, mut turns, mut at) = (false, false, 0_u64, 1_u64);
    stream::record(|action, _| {
        at = at.saturating_add(1);
        let (old, version) = policy(&store)?;
        match action {
            "populate" => write(&mut store, at, vec![contact("alice", "private")]),
            "add" | "widen" | "tighten" => {
                let candidate = match (action, old) {
                    ("widen", _) => reveal_input(&cm, &["auditor"], Some("member"), at),
                    ("tighten", "Narrow") => install_input("remove", at, &cm),
                    _ => reveal_input(&cm, &["auditor"], None, at),
                };
                let populated = store
                    .read()
                    .object(MAIN_WORLD, CONTACT_TYPE, "alice")?
                    .is_some();
                if populated && action != "tighten" {
                    assert_install_refusal(&mut store, &cm, candidate, version, "reveal");
                } else {
                    install(&mut store, &cm, candidate, version);
                }
                turns = turns.saturating_add(1);
            }
            "init" | "row" | "link" | "hide" | "reveal" => (),
            _ => return Err(action.to_owned().into()),
        }
        let (current, v) = policy(&store)?;
        widened |= current == "Wide";
        tightened |= action == "tighten" && v > version;
        let populated = store
            .read()
            .object(MAIN_WORLD, CONTACT_TYPE, "alice")?
            .is_some();
        let marked = populated
            && email(&store, "alice", Some(1)) == [CONTACT]
            && email(&store, "alice", None) == [CONTACT];
        Ok(
            json!({"populated":populated,"marked":marked,"policy":current,"widened":widened,"tightened":tightened,"turns":turns}),
        )
    })
}
