#![doc = " A slot is one independent FIFO. Observe result consumption in the ledger."]
#![doc = " Held denotes a fresh dispatch. Orphaned(0) requires a durable unknown"]
#![doc = " outcome after reopen. No elapsed time or external upload I/O is inferred."]
use super::{Cell, Run, open, rows};
use norn_cell::{ClaimOutcome, HostStore, Model, StoreOptions};
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, Consumed, Effect, FreshnessPolicy, Generation,
    IdempotencyKey,
};
use serde_json::{Value, json};
use std::path::Path;

struct Slot {
    cell: Cell,
    dispatched: Option<Command<String>>,
}

impl Slot {
    fn load(path: &Path) -> Run<Cell> {
        open(HostStore::open(
            path,
            Model::from_definitions(&[], &[])?,
            StoreOptions::default(),
        )?)
    }

    fn new(path: &Path) -> Run<Self> {
        Ok(Self {
            cell: Self::load(path)?,
            dispatched: None,
        })
    }

    fn launch(&mut self, payload: u8) -> Run<()> {
        let cmd = Command {
            id: CommandId("job".into()),
            generation: Generation(1),
            idempotency_key: IdempotencyKey("job/1".into()),
            freshness: FreshnessPolicy::AppendOnly,
            deadline: None,
            payload: payload.to_string(),
        };
        self.cell.commit(CellCommit {
            effects: vec![Effect::Perform(cmd.clone())],
            ..CellCommit::empty()
        })?;
        let ClaimOutcome::Fresh(observed) = self.cell.claim_perform()? else {
            return Err("expected fresh claim".into());
        };
        assert_eq!(observed, cmd);
        self.dispatched = Some(observed);
        Ok(())
    }

    fn deliver(&mut self) -> Run<&'static str> {
        let cmd = self.dispatched.as_ref().ok_or("no dispatch")?;
        let Some(result) = self.cell.complete_perform(cmd, cmd.payload.clone())? else {
            return Ok("Duplicate");
        };
        assert_eq!(result.command, cmd.id);
        assert_eq!(result.generation, cmd.generation);
        self.cell.commit(
            CellCommit {
                events: vec![json!(result.input.parse::<u8>()?)],
                ..CellCommit::empty()
            }
            .consuming(Consumed::Result {
                command: result.command,
                generation: result.generation,
            }),
        )?;
        Ok("Accepted")
    }

    fn observe(&mut self, reopened: bool) -> Run<Value> {
        let applied = rows(&self.cell)?;
        let pending = self.cell.owner().read().pending_command("job")?;
        let generation = self.dispatched.as_ref().map_or(0, |c| c.generation.0);
        let lease = if let Some(row) = pending {
            assert_eq!(row.command.generation, generation);
            assert!(row.result.is_none());
            if reopened {
                let ClaimOutcome::OutcomeUnknown(command) = self.cell.claim_perform()? else {
                    return Err("restart lost a pending dispatch or permitted reissue".into());
                };
                assert_eq!(Some(&command), self.dispatched.as_ref());
                json!({"Orphaned":0})
            } else {
                json!({"Held":0})
            }
        } else {
            if reopened {
                assert_eq!(self.cell.claim_perform()?, ClaimOutcome::Empty);
            }
            json!("Free")
        };
        Ok(
            json!({"generation":generation,"lease":lease,"receipt":applied.first(),"applied":applied.len()}),
        )
    }
}

#[doc = " Retry the first delivery while the other FIFO is pending. Seed two loses"]
#[doc = " its process before that retry. Both seeds reopen after consumption too."]
#[doc = " All launches precede the first restart, so every still-pending dispatch"]
#[doc = " after it must continue to report an unknown outcome until consumption."]
pub(super) fn capture(seed: u8) -> Run<Vec<Value>> {
    let dir = tempfile::tempdir()?;
    let paths = [dir.path().join("a.db"), dir.path().join("b.db")];
    let mut slots = [Slot::new(&paths[0])?, Slot::new(&paths[1])?];
    let mut history = Vec::new();
    let mut network = Vec::new();
    let mut restarts = 0_u8;
    let (first, second, other) = if seed == 1 { (1, 0, 2) } else { (0, 1, 1) };
    let mut schedule = vec![
        ("init", 0),
        ("launch", 0),
        ("launch", 1),
        ("deliver", first),
        ("deliver", first),
        ("deliver", second),
        ("restart", 0),
        ("deliver", first),
        ("deliver", second),
    ];
    if seed == 2 {
        schedule.insert(4, ("restart", 0));
    }
    for (action, index) in schedule {
        let mut delivered = None;
        let mut actor = "cell";
        let slot = slots.get_mut(index).ok_or("invalid slot")?;
        let (args, outcome) = match action {
            "launch" => {
                let payload = if index == 0 { seed } else { other };
                slot.launch(payload)?;
                network.push(json!({"slot":index,"generation":1,"payload":payload}));
                (json!([index, payload]), "Launched")
            }
            "deliver" => {
                actor = "worker";
                let message = network.get(index).ok_or("no message")?;
                delivered = Some(message);
                (json!([index, 1, message.get("payload")]), slot.deliver()?)
            }
            "restart" => {
                let dispatches = slots.map(|slot| slot.dispatched);
                slots = [Slot::new(&paths[0])?, Slot::new(&paths[1])?];
                for (slot, dispatch) in slots.iter_mut().zip(dispatches) {
                    slot.dispatched = dispatch;
                }
                restarts = restarts.checked_add(1).ok_or("restart count overflow")?;
                (json!([]), "Restarted")
            }
            "init" => (json!([]), "Ready"),
            _ => return Err("unexpected worker action".into()),
        };
        let jobs = slots
            .iter_mut()
            .map(|slot| slot.observe(restarts != 0))
            .collect::<Run<Vec<_>>>()?;
        history.push(json!({"actor":actor,"action":action,"args":args,"outcome":outcome,"after":{"jobs":jobs,"network":network,"restarts":restarts,"delivered":delivered}}));
    }
    Ok(history)
}
