use norn_ir::cell_id::CellId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CommandId;

pub use super::outbox_ledger as ledger;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Queue {
    Fifo,
    Parked,
    External,
}

impl Queue {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fifo => "fifo",
            Self::Parked => "parked",
            Self::External => "external",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "fifo" => Some(Self::Fifo),
            "parked" => Some(Self::Parked),
            "external" => Some(Self::External),
            _other => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum OutboxState {
    Requested,
    Dispatched { generation: u64 },
    Succeeded,
    Failed,
    OutcomeUnknown { generation: u64 },
    ReconciliationRequired { fenced_at: u64 },
    CompensationPending { attempts: u32 },
    Compensated,
    Withdrawn { commit_seq: u64 },
    Consumed { commit_seq: u64 },
}

impl OutboxState {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        match self {
            Self::Compensated | Self::Withdrawn { .. } | Self::Consumed { .. } => true,
            Self::Requested
            | Self::Dispatched { .. }
            | Self::Succeeded
            | Self::Failed
            | Self::OutcomeUnknown { .. }
            | Self::ReconciliationRequired { .. }
            | Self::CompensationPending { .. } => false,
        }
    }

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
            | Self::Withdrawn { .. }
            | Self::Consumed { .. } => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutboxEvent {
    Reissue { generation: u64, same_payload: bool },
    Claim { generation: u64 },
    Result { generation: u64, ok: bool },
    Resolved { generation: u64, ok: bool },
    CrashSeen,
    Restored { generation_at_restore: u64 },
    Reconciled { generation: u64 },
    Compensation { ok: bool },
    Consume { commit_seq: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, thiserror::Error)]
pub enum OutboxRefusal {
    #[error("the event names a generation other than the outbox row's")]
    StaleGeneration,
    #[error("a reissue at the outbox row's generation carries a different payload")]
    PayloadDiverged,
    #[error("the outbox row is fenced at generation {fenced_at} pending reconciliation")]
    Fenced { fenced_at: u64 },
    #[error("the event does not apply to the outbox row's state")]
    NotPending,
    #[error("the outbox row is terminal")]
    Terminal,
}

#[must_use]
pub const fn enqueued(generation: u64) -> (OutboxState, u64) {
    (OutboxState::Requested, generation)
}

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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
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
        | OutboxState::Withdrawn { .. }
        | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationKey([u8; 32]);

const OPERATION_KEY_DOMAIN: &[u8] = b"norn.operation-key.v1\0";

impl OperationKey {
    pub fn derive(cell: &CellId, command: &CommandId) -> Result<Self, String> {
        let hex = norn_ir::canonical::domain_hash_hex(
            OPERATION_KEY_DOMAIN,
            &(cell.as_str(), command.0.as_str()),
        )
        .map_err(|error| error.to_string())?;
        Self::from_hex(&hex)
            .ok_or_else(|| format!("operation key digest is not 64 hex digits: {hex}"))
    }

    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        norn_ir::runtime::hex::decode(hex).map(Self)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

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
                S::Withdrawn { commit_seq: g },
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
    const fn expected_result_step(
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
                    let next_state = if ok {
                        OutboxState::Succeeded
                    } else {
                        OutboxState::Failed
                    };
                    Ok((next_state, generation))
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
            | OutboxState::Withdrawn { .. }
            | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
        }
    }
    const fn expected_resolved_step(
        state: OutboxState,
        generation: u64,
        of: u64,
        ok: bool,
    ) -> Result<(OutboxState, u64), OutboxRefusal> {
        match state {
            OutboxState::Requested => {
                if of == generation {
                    let next_state = if ok {
                        OutboxState::Succeeded
                    } else {
                        OutboxState::Failed
                    };
                    Ok((next_state, generation))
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
            | OutboxState::Withdrawn { .. }
            | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
        }
    }
    const fn expected_reconciled_step(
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
            | OutboxState::Withdrawn { .. }
            | OutboxState::Consumed { .. } => Err(OutboxRefusal::NotPending),
        }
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
                        let terminal = matches!(
                            state,
                            OutboxState::Compensated
                                | OutboxState::Withdrawn { .. }
                                | OutboxState::Consumed { .. }
                        );
                        assert_eq!(state.is_terminal(), terminal, "{state:?}");
                        assert_eq!(
                            state.has_result(),
                            matches!(state, OutboxState::Succeeded | OutboxState::Failed),
                            "{state:?}"
                        );
                        if terminal {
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
                        if let OutboxEvent::Result { generation: g, ok } = event {
                            let expected = expected_result_step(state, generation, g, ok);
                            assert_eq!(stepped, expected, "{state:?}@{generation} {event:?}");
                        }
                        if let OutboxEvent::Resolved { generation: g, ok } = event {
                            let expected = expected_resolved_step(state, generation, g, ok);
                            assert_eq!(stepped, expected, "{state:?}@{generation} {event:?}");
                        }
                        if let OutboxEvent::Reconciled { generation: g } = event {
                            let expected = expected_reconciled_step(state, generation, g);
                            assert_eq!(stepped, expected, "{state:?}@{generation} {event:?}");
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
            assert_eq!(key.to_string(), key.to_hex());
            assert_eq!(OperationKey::from_hex(&key.to_string()), Some(key));
            for bad in ["", "00", &"g".repeat(64), &"A".repeat(64)] {
                assert_eq!(OperationKey::from_hex(bad), None, "{bad:?}");
            }
        });
    }
}
