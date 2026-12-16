#![doc = " Ring-0 enforcement of a v2 commit's [`ClaimDelta`] over the [`ClaimView`]s"]
#![doc = " its snapshot read."]
#![doc = ""]
#![doc = " Claims add no storage: every admitted key becomes one version fence on the"]
#![doc = " commit's existing `CellCommit` CAS. A consume fences the live version it"]
#![doc = " read and moves the row to a terminal lifecycle state; a pin fences the"]
#![doc = " version it read and writes nothing; a produce fences version 0 (absent), so"]
#![doc = " it can never resurrect a consumed or tombstoned key. The per-key decisions"]
#![doc = " are the Verus-checked core in `v2_claims_core.rs`."]
#![doc = ""]
#![doc = " Inert for v1: no v1 commit path calls this module."]

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::{CanonicalJsonError, domain_hash_hex};
use norn_ir::function::Digest;
use norn_ir::v2::claims::{BindingMode, ClaimDelta, ClaimRef, ClaimRefusal, ClaimState, ClaimView};
use norn_ir::v2::label::LabelExpr;

use super::v2_witness::ReplayChecked;

#[path = "v2_claims_core.rs"]
mod claims_core;

use claims_core::{KeyMode, KeyRefusal, KeyState, alias, decide};

const CLAIM_DELTA_DOMAIN: &[u8] = b"norn.action.claim-delta.v2\0";

#[doc = " Snapshot state of a claim key, including retained tombstones (`Absent` with"]
#[doc = " `version > 0`) that must never be resurrected by `Produce`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimSnapshotState {
    Absent,
    Live,
    Pinned,
    Consumed,
}

impl From<ClaimState> for ClaimSnapshotState {
    fn from(state: ClaimState) -> Self {
        match state {
            ClaimState::Live => Self::Live,
            ClaimState::Pinned => Self::Pinned,
            ClaimState::Consumed => Self::Consumed,
        }
    }
}

#[doc = " One claim as the commit's snapshot read it, at the version its row had."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRead {
    pub claim: ClaimRef,
    pub state: ClaimSnapshotState,
    pub version: u64,
}

impl ClaimRead {
    #[doc = " Construct a read from a live, pinned, or consumed [`ClaimView`]."]
    #[must_use]
    pub fn from_view(view: ClaimView, version: u64) -> Self {
        Self {
            claim: view.claim,
            state: ClaimSnapshotState::from(view.state),
            version,
        }
    }

    #[doc = " Construct a read for a tombstoned/absent key with its retained `version`."]
    #[must_use]
    pub const fn tombstone(claim: ClaimRef, version: u64) -> Self {
        Self {
            claim,
            state: ClaimSnapshotState::Absent,
            version,
        }
    }
}

#[doc = " One admitted key: the expectation the commit adds to its `CellCommit` CAS."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimFence {
    pub claim: ClaimRef,
    pub mode: BindingMode,
    #[doc = " `0` (absent) for a produce; the version read for a consume or pin."]
    pub expected_version: u64,
}

#[doc = " Bind concrete keys into one [`ClaimDelta`]. A key bound twice is refused"]
#[doc = " unless both bindings pin it, so aliased bindings cannot spend one key twice."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The refusal for the first key bound twice."]
pub fn bind_claims<'c>(
    bindings: impl IntoIterator<Item = (BindingMode, &'c ClaimRef)>,
) -> Result<ClaimDelta, ClaimRefusal> {
    let bound = bind(
        bindings
            .into_iter()
            .map(|(mode, claim)| (key_mode(mode), claim)),
    )?;
    let mut delta = ClaimDelta::default();
    for (claim, mode) in bound {
        let set = match mode {
            KeyMode::Consume => &mut delta.consume,
            KeyMode::Produce => &mut delta.produce,
            KeyMode::Pin => &mut delta.pin,
        };
        set.insert(claim.clone());
    }
    Ok(delta)
}

#[doc = " Verify `delta` against the claims the snapshot read and return the fences"]
#[doc = " the commit's CAS must hold, in key order."]
#[doc = ""]
#[doc = " Taking [`ReplayChecked`] for the same snapshot makes replay-before-consume"]
#[doc = " ordering a compile-time fact: a retry of a committed call replays before"]
#[doc = " its claims are ever checked. A key absent from `reads` was read absent at"]
#[doc = " version 0."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The first refused key; [`replay_eligible`] says whether it may be a race"]
#[doc = " lost to this call's own earlier commit."]
pub fn verify_claim_delta(
    _replay: &ReplayChecked<'_>,
    delta: &ClaimDelta,
    reads: &[ClaimRead],
) -> Result<Vec<ClaimFence>, ClaimRefusal> {
    check_delta(delta, reads)
}

fn check_delta(delta: &ClaimDelta, reads: &[ClaimRead]) -> Result<Vec<ClaimFence>, ClaimRefusal> {
    let uses = (delta.consume.iter().map(|claim| (KeyMode::Consume, claim)))
        .chain(delta.produce.iter().map(|claim| (KeyMode::Produce, claim)))
        .chain(delta.pin.iter().map(|claim| (KeyMode::Pin, claim)));
    let bound = bind(uses)?;
    let mut read_at: BTreeMap<&ClaimRef, (ClaimSnapshotState, u64)> = BTreeMap::new();
    for read in reads {
        let seen = (read.state, read.version);
        if *read_at.entry(&read.claim).or_insert(seen) != seen {
            return Err(ClaimRefusal::Missing {
                claim: read.claim.clone(),
            });
        }
    }
    bound
        .into_iter()
        .map(|(claim, mode)| {
            let (state, version) = read_at
                .get(claim)
                .map_or((KeyState::Absent, 0), |&(state, version)| {
                    (key_state(state), version)
                });
            let expected_version =
                decide(mode, state, version).map_err(|refused| refusal(refused, claim))?;
            Ok(ClaimFence {
                claim: claim.clone(),
                mode: binding_mode(mode),
                expected_version,
            })
        })
        .collect()
}

#[doc = " Whether a refusal may be a race lost to this call's own earlier commit, so"]
#[doc = " the caller re-runs the idempotent replay lookup and answers `Replayed`"]
#[doc = " instead of refusing."]
#[must_use]
pub const fn replay_eligible(refusal: &ClaimRefusal) -> bool {
    matches!(
        refusal,
        ClaimRefusal::AlreadyConsumed { .. } | ClaimRefusal::AlreadyProduced { .. }
    )
}

#[doc = " The deterministic digest of `delta` an `ActionCallRecord` binds, so a"]
#[doc = " replay with a different delta is a different call."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " A canonicalization failure."]
pub fn claim_delta_digest(delta: &ClaimDelta) -> Result<Digest, CanonicalJsonError> {
    domain_hash_hex(CLAIM_DELTA_DOMAIN, delta).map(|hex| Digest::from_hex(&hex))
}

#[doc = " The keys whose existence or liveness the commit's outcome reveals: every"]
#[doc = " consumed, produced and pinned key."]
#[must_use]
pub fn claim_liveness_reads(delta: &ClaimDelta) -> BTreeSet<&ClaimRef> {
    delta
        .consume
        .iter()
        .chain(&delta.produce)
        .chain(&delta.pin)
        .collect()
}

#[doc = " `commit_pc` joined with the liveness label of every key in"]
#[doc = " [`claim_liveness_reads`], closing the existence channel a refusal opens."]
#[must_use]
pub fn claim_commit_pc(
    commit_pc: LabelExpr,
    delta: &ClaimDelta,
    liveness: impl Fn(&ClaimRef) -> LabelExpr,
) -> LabelExpr {
    let reads = claim_liveness_reads(delta);
    if reads.is_empty() {
        return commit_pc;
    }
    let mut parts = vec![commit_pc];
    parts.extend(reads.into_iter().map(liveness));
    LabelExpr::Join { parts }
}

fn bind<'c>(
    uses: impl IntoIterator<Item = (KeyMode, &'c ClaimRef)>,
) -> Result<BTreeMap<&'c ClaimRef, KeyMode>, ClaimRefusal> {
    let mut bound = BTreeMap::new();
    for (mode, claim) in uses {
        match bound.entry(claim) {
            Entry::Vacant(slot) => {
                slot.insert(mode);
            }
            Entry::Occupied(slot) => {
                if let Some(refused) = alias(*slot.get(), mode) {
                    return Err(refusal(refused, claim));
                }
            }
        }
    }
    Ok(bound)
}

const fn key_mode(mode: BindingMode) -> KeyMode {
    match mode {
        BindingMode::Consume => KeyMode::Consume,
        BindingMode::Produce => KeyMode::Produce,
        BindingMode::Pin => KeyMode::Pin,
    }
}

const fn binding_mode(mode: KeyMode) -> BindingMode {
    match mode {
        KeyMode::Consume => BindingMode::Consume,
        KeyMode::Produce => BindingMode::Produce,
        KeyMode::Pin => BindingMode::Pin,
    }
}

const fn key_state(state: ClaimSnapshotState) -> KeyState {
    match state {
        ClaimSnapshotState::Absent => KeyState::Absent,
        ClaimSnapshotState::Live => KeyState::Live,
        ClaimSnapshotState::Pinned => KeyState::Pinned,
        ClaimSnapshotState::Consumed => KeyState::Consumed,
    }
}

fn refusal(refused: KeyRefusal, claim: &ClaimRef) -> ClaimRefusal {
    let claim = claim.clone();
    match refused {
        KeyRefusal::AlreadyConsumed => ClaimRefusal::AlreadyConsumed { claim },
        KeyRefusal::Missing => ClaimRefusal::Missing { claim },
        KeyRefusal::AlreadyProduced => ClaimRefusal::AlreadyProduced { claim },
        KeyRefusal::PinnedElsewhere => ClaimRefusal::PinnedElsewhere { claim },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::ObjectTypeName;
    use {BindingMode as M, ClaimRefusal as R, ClaimSnapshotState as S};
    fn k(id: &str) -> ClaimRef {
        ClaimRef {
            object_type: ObjectTypeName("acme.Coupon".to_owned()),
            object_id: id.to_owned(),
        }
    }
    fn run(spec: &str, reads: &[ClaimRead]) -> Result<Vec<u64>, ClaimRefusal> {
        let mode = |m: &str| match m {
            "-" => M::Consume,
            "=" => M::Pin,
            _ => M::Produce,
        };
        let keys: Vec<_> = spec
            .split(' ')
            .map(|tok| tok.split_at(1))
            .map(|(m, id)| (mode(m), k(id)))
            .collect();
        bind_claims(keys.iter().map(|(m, c)| (*m, c)))
            .and_then(|d| check_delta(&d, reads))
            .map(|fs| fs.iter().map(|f| f.expected_version).collect())
    }
    #[test]
    fn claim_delta_table() {
        norn_testkit::finite::check_property(1_u64..=16, |live| {
            let view = |id, state, v| {
                ClaimRead::from_view(
                    ClaimView {
                        claim: k(id),
                        state,
                    },
                    v,
                )
            };
            let reads = [
                view("live", ClaimState::Live, live),
                view("held", ClaimState::Pinned, 2),
                view("spent", ClaimState::Consumed, 4),
                ClaimRead {
                    claim: k("stale"),
                    state: S::Live,
                    version: 0,
                },
                ClaimRead::tombstone(k("tomb"), 5),
            ];
            let (consumed, pinned) = (
                |id: &str| R::AlreadyConsumed { claim: k(id) },
                |id: &str| R::PinnedElsewhere { claim: k(id) },
            );
            let cases: [(&str, Result<&[u64], R>); 13] = [
                ("-live =held +new", Ok(&[2, live, 0])),
                ("=live =live", Ok(&[live])),
                ("-live -live", Err(consumed("live"))),
                ("=live -live", Err(pinned("live"))),
                ("-spent", Err(consumed("spent"))),
                ("+spent", Err(consumed("spent"))),
                ("+live", Err(R::AlreadyProduced { claim: k("live") })),
                ("-held", Err(pinned("held"))),
                ("-stale", Err(R::Missing { claim: k("stale") })),
                ("=gone", Err(R::Missing { claim: k("gone") })),
                ("+tomb", Err(consumed("tomb"))),
                ("-tomb", Err(consumed("tomb"))),
                ("=tomb", Err(consumed("tomb"))),
            ];
            for (spec, want) in cases {
                assert_eq!(run(spec, &reads), want.map(<[u64]>::to_vec), "{spec}");
            }
            let overlap = ClaimDelta {
                consume: [k("live")].into(),
                pin: [k("live")].into(),
                ..ClaimDelta::default()
            };
            assert_eq!(check_delta(&overlap, &reads), Err(pinned("live")));
            assert!(
                replay_eligible(&consumed("tomb"))
                    && !replay_eligible(&R::Missing { claim: k("x") })
            );
            let (d, empty) = (
                claim_delta_digest(&overlap).expect("d"),
                claim_delta_digest(&ClaimDelta::default()).expect("e"),
            );
            assert!(d.is_well_formed() && d != empty && claim_liveness_reads(&overlap).len() == 1);
        });
    }
}
