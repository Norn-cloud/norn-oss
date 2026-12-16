#![doc = " The outbox command lifecycle as one total, pure transition."]
#![doc = ""]
#![doc = " Names the lifecycle requested → dispatched → succeeded / failed /"]
#![doc = " outcome-unknown → reconciliation-required → compensation-pending →"]
#![doc = " compensated, ending when a commit consumes a recorded result. Every state"]
#![doc = " is one [`OutboxState`] variant and every change one [`OutboxEvent`]; a"]
#![doc = " host applies a change only through [`step`], which either returns the next"]
#![doc = " state and generation or refuses with a typed [`OutboxRefusal`]. A new"]
#![doc = " lifecycle condition is a new variant, so every `match` over the lifecycle"]
#![doc = " breaks until it handles it."]
#![doc = ""]
#![doc = " Laws (exhaustive-finite evidence in this module's tests, over every"]
#![doc = " `(state, event)` pair and a bounded breadth-first exploration):"]
#![doc = ""]
#![doc = " - **Total:** [`step`] returns for every input and never panics."]
#![doc = " - **Terminal absorbs:** [`OutboxState::Compensated`] and"]
#![doc = "   [`OutboxState::Consumed`] refuse every event with"]
#![doc = "   [`OutboxRefusal::Terminal`]."]
#![doc = " - **Monotone generation:** an accepted event never lowers the generation."]
#![doc = " - **Fenced never claimed:** a row in"]
#![doc = "   [`OutboxState::ReconciliationRequired`] refuses every"]
#![doc = "   [`OutboxEvent::Claim`]; only [`OutboxEvent::Reconciled`] at a generation"]
#![doc = "   above the fence returns it to [`OutboxState::Requested`]."]
#![doc = " - **One claim per generation:** [`OutboxEvent::Claim`] succeeds only from"]
#![doc = "   [`OutboxState::Requested`] at the row's generation, and no sequence of"]
#![doc = "   events returns a claimed generation to `Requested`."]
#![doc = " - **No silent divergence:** a reissue at the row's generation with a"]
#![doc = "   different payload is [`OutboxRefusal::PayloadDiverged`], never a no-op."]
#![doc = ""]
#![doc = " [`Queue`] is the queue a command waits in, set once when it is first"]
#![doc = " enqueued and stored with it, never re-derived from its mutable payload."]
#![doc = " [`OperationKey`] is the identity of the business operation: it takes no"]
#![doc = " generation, so a reissue cannot change it."]

use norn_ir::cell_id::CellId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CommandId;

pub use super::outbox_ledger as ledger;

#[doc = " The queue a pending command waits in, fixed at its first enqueue."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Queue {
    #[doc = " Performed in strict enqueue order: the head blocks the commands behind"]
    #[doc = " it until a commit consumes its result."]
    Fifo,
    #[doc = " Waits outside the FIFO until the cell resolves it (PARKED-1); never"]
    #[doc = " claimed or performed against the outside world."]
    Parked,
}

impl Queue {
    #[doc = " The stored column value."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fifo => "fifo",
            Self::Parked => "parked",
        }
    }

    #[doc = " The queue a stored column value names; `None` for any other text, so"]
    #[doc = " an unreadable row fails closed rather than defaulting to a queue."]
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "fifo" => Some(Self::Fifo),
            "parked" => Some(Self::Parked),
            _other => None,
        }
    }
}

#[doc = " One outbox row's lifecycle state."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum OutboxState {
    #[doc = " Enqueued and not yet claimed at its generation."]
    Requested,
    #[doc = " Claimed for external dispatch at `generation`."]
    Dispatched {
        #[doc = " The claimed generation."]
        generation: u64,
    },
    #[doc = " A successful result is recorded and waits for a consuming commit."]
    Succeeded,
    #[doc = " A failed result is recorded and waits for a consuming commit."]
    Failed,
    #[doc = " Claimed at `generation` with no recorded result: the external outcome"]
    #[doc = " is not known to this process."]
    OutcomeUnknown {
        #[doc = " The claimed generation."]
        generation: u64,
    },
    #[doc = " A restore fenced the row at `fenced_at`; nothing is claimed until a"]
    #[doc = " reconciliation authorizes a later generation."]
    ReconciliationRequired {
        #[doc = " The generation the restore fenced."]
        fenced_at: u64,
    },
    #[doc = " Reconciliation chose compensation, which has failed `attempts` times."]
    CompensationPending {
        #[doc = " Failed compensation attempts so far."]
        attempts: u32,
    },
    #[doc = " Compensation completed. Terminal."]
    Compensated,
    #[doc = " Commit `commit_seq` consumed the recorded result. Terminal."]
    Consumed {
        #[doc = " The consuming commit."]
        commit_seq: u64,
    },
}

impl OutboxState {
    #[doc = " Whether the state absorbs every event."]
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        match self {
            Self::Compensated | Self::Consumed { .. } => true,
            Self::Requested
            | Self::Dispatched { .. }
            | Self::Succeeded
            | Self::Failed
            | Self::OutcomeUnknown { .. }
            | Self::ReconciliationRequired { .. }
            | Self::CompensationPending { .. } => false,
        }
    }

    #[doc = " Whether a result is recorded and waits for a consuming commit."]
    #[must_use]
    pub const fn has_result(self) -> bool {
        match self {
            Self::Succeeded | Self::Failed => true,
            Self::Requested
            | Self::Dispatched { .. }
            | Self::OutcomeUnknown { .. }
            | Self::ReconciliationRequired { .. }
            | Self::CompensationPending { .. }
            | Self::Compensated
            | Self::Consumed { .. } => false,
        }
    }
}

#[doc = " One change a host applies to an outbox row."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutboxEvent {
    #[doc = " The command is enqueued again at `generation`; `same_payload` says"]
    #[doc = " whether its canonical payload equals the stored one."]
    Reissue {
        #[doc = " The reissued generation."]
        generation: u64,
        #[doc = " Whether the payload is byte-identical to the stored one."]
        same_payload: bool,
    },
    #[doc = " A durable claim for external dispatch at `generation`."]
    Claim {
        #[doc = " The generation being claimed."]
        generation: u64,
    },
    #[doc = " The dispatched generation's result is recorded."]
    Result {
        #[doc = " The generation the result belongs to."]
        generation: u64,
        #[doc = " Whether the result is a success."]
        ok: bool,
    },
    #[doc = " A result recorded without a dispatch: a parked command the cell"]
    #[doc = " resolved, or a fork's simulated result."]
    Resolved {
        #[doc = " The generation the result belongs to."]
        generation: u64,
        #[doc = " Whether the result is a success."]
        ok: bool,
    },
    #[doc = " The host restarted: a dispatch it did not see complete is unknown."]
    CrashSeen,
    #[doc = " A restore fenced the row at the generation it held then."]
    Restored {
        #[doc = " The row's generation when it was restored."]
        generation_at_restore: u64,
    },
    #[doc = " Ledgered reconciliation authorizes `generation` after a fence."]
    Reconciled {
        #[doc = " The authorized generation."]
        generation: u64,
    },
    #[doc = " A compensation attempt ended."]
    Compensation {
        #[doc = " Whether it completed."]
        ok: bool,
    },
    #[doc = " Commit `commit_seq` consumes the recorded result."]
    Consume {
        #[doc = " The consuming commit."]
        commit_seq: u64,
    },
}

#[doc = " Why [`step`] refused an event. Nothing changes on a refusal."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, thiserror::Error)]
pub enum OutboxRefusal {
    #[doc = " The event names a generation other than the row's (older, or for a"]
    #[doc = " claim or result, not the current one)."]
    #[error("the event names a generation other than the outbox row's")]
    StaleGeneration,
    #[doc = " A reissue at the row's own generation carries a different payload."]
    #[error("a reissue at the outbox row's generation carries a different payload")]
    PayloadDiverged,
    #[doc = " The row is fenced at `fenced_at` pending reconciliation."]
    #[error("the outbox row is fenced at generation {fenced_at} pending reconciliation")]
    Fenced {
        #[doc = " The fenced generation."]
        fenced_at: u64,
    },
    #[doc = " The event does not apply to the row's current state."]
    #[error("the event does not apply to the outbox row's state")]
    NotPending,
    #[doc = " The row is terminal and absorbs every event."]
    #[error("the outbox row is terminal")]
    Terminal,
}

#[doc = " The state and generation of a row a first enqueue creates at"]
#[doc = " `generation`."]
#[must_use]
pub const fn enqueued(generation: u64) -> (OutboxState, u64) {
    (OutboxState::Requested, generation)
}

#[doc = " Apply `event` to a row in `state` at `generation`."]
#[doc = ""]
#[doc = " Total and pure: the result depends only on the arguments, and every input"]
#[doc = " either yields the next `(state, generation)` or a typed refusal. See the"]
#[doc = " module documentation for the laws it keeps."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " An [`OutboxRefusal`] naming why the event does not apply; the row is then"]
#[doc = " unchanged."]
#[must_use = "a refused event leaves the row unchanged; the caller must not write"]
pub const fn step(
    state: OutboxState,
    generation: u64,
    event: OutboxEvent,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    if state.is_terminal() {
        return Err(OutboxRefusal::Terminal);
    }
    match event {
        OutboxEvent::Reissue {
            generation: next,
            same_payload,
        } => reissue(state, generation, next, same_payload),
        OutboxEvent::Claim {
            generation: claimed,
        } => claim(state, generation, claimed),
        OutboxEvent::Result { generation: of, ok } => record(state, generation, of, ok),
        OutboxEvent::Resolved { generation: of, ok } => resolve(state, generation, of, ok),
        OutboxEvent::CrashSeen => Ok((crash_seen(state), generation)),
        OutboxEvent::Restored {
            generation_at_restore,
        } => restored(state, generation, generation_at_restore),
        OutboxEvent::Reconciled {
            generation: authorized,
        } => reconciled(state, generation, authorized),
        OutboxEvent::Compensation { ok } => compensation(state, generation, ok),
        OutboxEvent::Consume { commit_seq } => consume(state, generation, commit_seq),
    }
}

const fn reissue(
    state: OutboxState,
    generation: u64,
    next: u64,
    same_payload: bool,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    if next < generation {
        return Err(OutboxRefusal::StaleGeneration);
    }
    if next == generation {
        return if same_payload {
            Ok((state, generation))
        } else {
            Err(OutboxRefusal::PayloadDiverged)
        };
    }
    match state {
        OutboxState::Requested
        | OutboxState::Dispatched { .. }
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::OutcomeUnknown { .. } => Ok((OutboxState::Requested, next)),
        OutboxState::ReconciliationRequired { fenced_at } => {
            Ok((OutboxState::ReconciliationRequired { fenced_at }, next))
        }
        OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
    }
}

const fn claim(
    state: OutboxState,
    generation: u64,
    claimed: u64,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    match state {
        OutboxState::Requested => {
            if claimed == generation {
                Ok((
                    OutboxState::Dispatched {
                        generation: claimed,
                    },
                    generation,
                ))
            } else {
                Err(OutboxRefusal::StaleGeneration)
            }
        }
        OutboxState::ReconciliationRequired { fenced_at } => {
            Err(OutboxRefusal::Fenced { fenced_at })
        }
        OutboxState::Dispatched { .. }
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::OutcomeUnknown { .. }
        | OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
    }
}

const fn outcome(ok: bool) -> OutboxState {
    if ok {
        OutboxState::Succeeded
    } else {
        OutboxState::Failed
    }
}

const fn record(
    state: OutboxState,
    generation: u64,
    of: u64,
    ok: bool,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    match state {
        OutboxState::Dispatched {
            generation: claimed,
        }
        | OutboxState::OutcomeUnknown {
            generation: claimed,
        } => {
            if of == generation && claimed == generation {
                Ok((outcome(ok), generation))
            } else {
                Err(OutboxRefusal::StaleGeneration)
            }
        }
        OutboxState::ReconciliationRequired { fenced_at } => {
            Err(OutboxRefusal::Fenced { fenced_at })
        }
        OutboxState::Requested
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
    }
}

const fn resolve(
    state: OutboxState,
    generation: u64,
    of: u64,
    ok: bool,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    match state {
        OutboxState::Requested => {
            if of == generation {
                Ok((outcome(ok), generation))
            } else {
                Err(OutboxRefusal::StaleGeneration)
            }
        }
        OutboxState::ReconciliationRequired { fenced_at } => {
            Err(OutboxRefusal::Fenced { fenced_at })
        }
        OutboxState::Dispatched { .. }
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::OutcomeUnknown { .. }
        | OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
    }
}

const fn crash_seen(state: OutboxState) -> OutboxState {
    match state {
        OutboxState::Dispatched { generation } => OutboxState::OutcomeUnknown { generation },
        OutboxState::Requested
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::OutcomeUnknown { .. }
        | OutboxState::ReconciliationRequired { .. }
        | OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => state,
    }
}

const fn restored(
    state: OutboxState,
    generation: u64,
    at_restore: u64,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    if at_restore != generation {
        return Err(OutboxRefusal::StaleGeneration);
    }
    match state {
        OutboxState::Requested
        | OutboxState::Dispatched { .. }
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::OutcomeUnknown { .. }
        | OutboxState::ReconciliationRequired { .. } => Ok((
            OutboxState::ReconciliationRequired {
                fenced_at: generation,
            },
            generation,
        )),
        OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => Ok((state, generation)),
    }
}

const fn reconciled(
    state: OutboxState,
    generation: u64,
    authorized: u64,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    match state {
        OutboxState::ReconciliationRequired { fenced_at } => {
            if authorized != generation {
                Err(OutboxRefusal::StaleGeneration)
            } else if authorized > fenced_at {
                Ok((OutboxState::Requested, generation))
            } else {
                Err(OutboxRefusal::Fenced { fenced_at })
            }
        }
        OutboxState::Requested
        | OutboxState::Dispatched { .. }
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::OutcomeUnknown { .. }
        | OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
    }
}

const fn compensation(
    state: OutboxState,
    generation: u64,
    ok: bool,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    let attempts = match state {
        OutboxState::ReconciliationRequired { .. } => 0,
        OutboxState::CompensationPending { attempts } => attempts,
        OutboxState::Requested
        | OutboxState::Dispatched { .. }
        | OutboxState::Succeeded
        | OutboxState::Failed
        | OutboxState::OutcomeUnknown { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => return Err(OutboxRefusal::NotPending),
    };
    if ok {
        Ok((OutboxState::Compensated, generation))
    } else {
        Ok((
            OutboxState::CompensationPending {
                attempts: attempts.saturating_add(1),
            },
            generation,
        ))
    }
}

const fn consume(
    state: OutboxState,
    generation: u64,
    commit_seq: u64,
) -> Result<(OutboxState, u64), OutboxRefusal> {
    match state {
        OutboxState::Succeeded | OutboxState::Failed => {
            Ok((OutboxState::Consumed { commit_seq }, generation))
        }
        OutboxState::ReconciliationRequired { fenced_at } => {
            Err(OutboxRefusal::Fenced { fenced_at })
        }
        OutboxState::Requested
        | OutboxState::Dispatched { .. }
        | OutboxState::OutcomeUnknown { .. }
        | OutboxState::CompensationPending { .. }
        | OutboxState::Compensated
        | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
    }
}

#[doc = " The identity of one business operation: what a deduplicating provider"]
#[doc = " keys an external effect by. It is derived from the cell and the command"]
#[doc = " alone and takes no generation, so reissuing a command at a newer"]
#[doc = " generation can never change it."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationKey([u8; 32]);

#[doc = " The domain separator of [`OperationKey::derive`]."]
const OPERATION_KEY_DOMAIN: &[u8] = b"norn.operation-key.v1\0";

impl OperationKey {
    #[doc = " The operation key of `command` in `cell`: SHA-256 over a domain"]
    #[doc = " separator and the canonical JSON of `[cell, command]`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A canonical JSON encoding failure, as a message."]
    pub fn derive(cell: &CellId, command: &CommandId) -> Result<Self, String> {
        let hex = norn_ir::canonical::domain_hash_hex(
            OPERATION_KEY_DOMAIN,
            &(cell.as_str(), command.0.as_str()),
        )
        .map_err(|error| error.to_string())?;
        Self::from_hex(&hex)
            .ok_or_else(|| format!("operation key digest is not 64 hex digits: {hex}"))
    }

    #[doc = " The key a 64-digit lowercase hex text names."]
    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        norn_ir::runtime::hex::decode(hex).map(Self)
    }

    #[doc = " The key's 32 bytes."]
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    #[doc = " The key as 64 lowercase hex digits."]
    #[must_use]
    pub fn to_hex(&self) -> String {
        norn_ir::runtime::hex::encode(&self.0)
    }
}

impl std::fmt::Display for OperationKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.to_hex())
    }
}

impl Serialize for OperationKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for OperationKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::from_hex(&text).ok_or_else(|| {
            serde::de::Error::custom("operation key must be 64 lowercase hex digits")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_testkit::hegel::{Hegel, Settings, generators as gs};
    use std::collections::{BTreeSet, VecDeque};
    fn states(gens: &[u64], attempts: u32) -> Vec<OutboxState> {
        use OutboxState as S;
        let mut states = vec![S::Requested, S::Succeeded, S::Failed, S::Compensated];
        for &g in gens {
            states.extend([
                S::Dispatched { generation: g },
                S::OutcomeUnknown { generation: g },
                S::ReconciliationRequired { fenced_at: g },
                S::Consumed { commit_seq: g },
            ]);
        }
        states
            .extend([0, 1, u32::MAX, attempts].map(|attempts| S::CompensationPending { attempts }));
        states
    }
    fn events(gens: &[u64], commit_seq: u64) -> Vec<OutboxEvent> {
        use OutboxEvent as E;
        let mut events = vec![
            E::CrashSeen,
            E::Compensation { ok: false },
            E::Compensation { ok: true },
        ];
        for &g in gens {
            for f in [false, true] {
                events.extend([
                    E::Reissue {
                        generation: g,
                        same_payload: f,
                    },
                    E::Result {
                        generation: g,
                        ok: f,
                    },
                    E::Resolved {
                        generation: g,
                        ok: f,
                    },
                ]);
            }
            events.extend([
                E::Claim { generation: g },
                E::Restored {
                    generation_at_restore: g,
                },
                E::Reconciled { generation: g },
                E::Consume {
                    commit_seq: commit_seq.saturating_add(g),
                },
            ]);
        }
        events
    }
    #[test]
    fn every_state_event_pair_keeps_the_step_laws() {
        Hegel::new(|tc| {
            let mut gens = vec![0, 1, 2, 3, u64::MAX];
            gens.push(tc.draw(gs::integers::<u64>()));
            let attempts = tc.draw(gs::integers::<u32>());
            let commit_seq = tc.draw(gs::integers::<u64>());
            let (states, events) = (states(&gens, attempts), events(&gens, commit_seq));
            let mut checked = 0_usize;
            for &state in &states {
                for &generation in &gens {
                    for &event in &events {
                        let stepped = step(state, generation, event);
                        checked = checked.saturating_add(1);
                        if state.is_terminal() {
                            assert_eq!(
                                stepped,
                                Err(OutboxRefusal::Terminal),
                                "{state:?} {event:?}"
                            );
                            continue;
                        }
                        if let Ok((_, next)) = stepped {
                            assert!(next >= generation, "{state:?}@{generation} {event:?}");
                        }
                        if let OutboxState::ReconciliationRequired { fenced_at } = state
                            && let OutboxEvent::Claim { .. } = event
                        {
                            assert_eq!(stepped, Err(OutboxRefusal::Fenced { fenced_at }));
                        }
                        if let OutboxEvent::Claim {
                            generation: claimed,
                        } = event
                        {
                            assert_eq!(
                                stepped.is_ok(),
                                state == OutboxState::Requested && claimed == generation,
                                "{state:?}@{generation} {event:?}"
                            );
                        }
                        if let OutboxEvent::Reissue {
                            generation: next,
                            same_payload,
                        } = event
                            && next == generation
                        {
                            let expected = if same_payload {
                                Ok((state, generation))
                            } else {
                                Err(OutboxRefusal::PayloadDiverged)
                            };
                            assert_eq!(stepped, expected, "{state:?}@{generation} {event:?}");
                        }
                    }
                }
            }
            assert_eq!(
                Some(checked),
                states
                    .len()
                    .checked_mul(gens.len())
                    .and_then(|pairs| pairs.checked_mul(events.len()))
            );
        })
        .settings(Settings::new().test_cases(8).database(None))
        .run();
    }
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    struct World {
        state: OutboxState,
        generation: u64,
        claimed: BTreeSet<u64>,
        fence: Option<u64>,
    }
    #[test]
    fn reachable_rows_claim_each_generation_at_most_once_and_never_behind_a_fence() {
        Hegel::new(|tc| {
        let base = tc.draw(gs::integers::<u64>().max_value(u64::MAX.saturating_sub(8)));
        let gens: Vec<u64> = (0..=3).map(|g| base.saturating_add(g)).collect();
        let top = base.saturating_add(3);
        let bounded: Vec<OutboxEvent> = events(&gens, 0)
            .into_iter()
            .filter(|event| match *event {
                OutboxEvent::Reissue { generation, .. }
                | OutboxEvent::Claim { generation }
                | OutboxEvent::Result { generation, .. }
                | OutboxEvent::Resolved { generation, .. }
                | OutboxEvent::Reconciled { generation }
                | OutboxEvent::Restored {
                    generation_at_restore: generation,
                } => generation <= top,
                OutboxEvent::Consume { commit_seq } => commit_seq <= base.saturating_add(1),
                OutboxEvent::CrashSeen | OutboxEvent::Compensation { .. } => true,
            })
            .collect();
        let start = World {
            state: enqueued(base).0,
            generation: enqueued(base).1,
            claimed: BTreeSet::new(),
            fence: None,
        };
        let mut seen = BTreeSet::from([start.clone()]);
        let mut queue = VecDeque::from([start]);
        let mut claimed_count = 0_usize;
        while let Some(world) = queue.pop_front() {
            for event in &bounded {
                let Ok((state, generation)) = step(world.state, world.generation, *event) else {
                    continue;
                };
                let mut next = World {
                    state,
                    generation,
                    claimed: world.claimed.clone(),
                    fence: world.fence,
                };
                if let OutboxEvent::Claim { generation: g } = *event {
                    assert!(next.claimed.insert(g), "gen {g} claimed twice");
                    assert!(world.fence.is_none_or(|f| g > f), "claim {g} behind fence");
                    claimed_count = claimed_count.saturating_add(1);
                }
                if let OutboxEvent::Restored {
                    generation_at_restore: g,
                } = *event
                {
                    next.fence = Some(next.fence.map_or(g, |f| f.max(g)));
                }
                assert!(
                    next.state != OutboxState::Requested
                        || !next.claimed.contains(&next.generation)
                );
                let capped = matches!(next.state, OutboxState::CompensationPending { attempts } if attempts > 3);
                if !capped && seen.insert(next.clone()) {
                    queue.push_back(next);
                }
            }
        }
        assert!(claimed_count > 0 && seen.iter().any(|w| w.state == OutboxState::Compensated));
        assert!(
            seen.iter()
                .any(|w| matches!(w.state, OutboxState::Consumed { .. }))
        );
        })
        .settings(Settings::new().test_cases(4).database(None))
        .run();
    }
    #[test]
    fn the_operation_key_ignores_generation_and_separates_cells_and_commands() {
        norn_testkit::finite::check_property(0..=32, |number| {
            let cell = CellId::try_from("0123456789abcdef0123456789abcdef".to_owned()).unwrap();
            let other = CellId::try_from("fedcba9876543210fedcba9876543210".to_owned()).unwrap();
            let cmd = CommandId(format!("charge/{number}"));
            let key = OperationKey::derive(&cell, &cmd).unwrap();
            assert_eq!(key, OperationKey::derive(&cell, &cmd).unwrap());
            assert_ne!(key, OperationKey::derive(&other, &cmd).unwrap());
            assert_ne!(
                key,
                OperationKey::derive(&cell, &CommandId("charge/43".to_owned())).unwrap()
            );
            assert_eq!(
                (OperationKey::from_hex(&key.to_hex()), key.to_hex().len()),
                (Some(key), 64)
            );
            for bad in ["", "00", &"g".repeat(64), &"A".repeat(64)] {
                assert_eq!(OperationKey::from_hex(bad), None, "{bad:?}");
            }
        });
    }
}
