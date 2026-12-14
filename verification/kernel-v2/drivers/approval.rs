use super::*;
#[path = "stream.rs"]
mod spock;

#[test]
fn trace_approval() -> spock::Result {
    let defs = order_types();
    let cat = TypeCatalog::new(&defs);
    let action = approve_cmd("input.so_number");
    let mut req = call(&action, "SO-1", "a1");
    let (mut cell, key) = draft_order("SO-1");
    let mut digest = 0_u64;
    let mut version = cell.load(&key)?.version;
    spock::record(|action, _| {
        let phase = match action {
            "init" => "Parked",
            "grant" | "renew" => {
                let old = req.approved_intent.take();
                grant(&cell, &cat, &mut req, &AllowWithNamingSeries);
                assert_ne!(old, req.approved_intent);
                digest = version.0;
                if action == "grant" {
                    "Granted"
                } else {
                    "Renewed"
                }
            }
            "rewrite" => {
                let row = fact_values(&cell, &key);
                cell.commit(put_commit(key.clone(), version, row))
                    .map_err(|e| format!("{e:?}"))?;
                version = cell.load(&key)?.version;
                "Changed"
            }
            "retry" => match commit_action(&mut cell, &cat, &req, &AllowWithNamingSeries) {
                Ok(AO::Committed { .. }) => "Executed",
                Err(AR::ApprovedIntentChanged) => "Refused",
                other => return Err(format!("retry: {other:?}").into()),
            },
            _ => return Err(action.to_owned().into()),
        };
        Ok(
            json!({"phase":phase,"author":2,"reviewer":3,"version":version.0,"digest":digest,"ledger":cell.ledger().len()}),
        )
    })
}
