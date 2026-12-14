//! Shared inputs for the native and signed hosted scaling examples.
//! Keep transport and clocks in their respective drivers.

use norn_cell::cell_identity::{CellId, CellOwnership, OwnershipGeneration};
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary, AuthorityKind, CellFrontier, PartitionPlacement,
    PartitionTopology,
};
use norn_kernel::escrow::EscrowBudget;

/// Each request spends one right from the same genesis budget.
pub(super) const SPENDS: u32 = 1024;
/// Keys below this boundary belong to installation and quota transfers.
pub(super) const FIRST_SPEND: u64 = 100;
/// Keep the initial native baseline's budget and placement identities.
const BUDGET: &str = "inventory";
/// Four logical lanes remain fixed even when they share physical actors.
pub(super) const TRACES: [(&str, [usize; 8]); 2] = [
    ("balanced", [0, 1, 2, 3, 0, 1, 2, 3]),
    ("hot", [0, 1, 0, 2, 0, 3, 0, 0]),
];

pub(super) struct Workload {
    pub(super) topology: PartitionTopology,
    pub(super) genesis: EscrowBudget,
    pub(super) share: u64,
    pub(super) queues: Vec<Vec<u64>>,
}

/// Bind request keys and durable results in cell order, independent of thread scheduling.
pub(super) fn receipt_digest(
    before: &[CellFrontier],
    queues: &[Vec<u64>],
    receipts: &[Vec<(u64, ActorReceipt)>],
) -> super::Run<String> {
    assert_eq!(queues.len(), receipts.len());
    assert_eq!(before.len(), queues.len());
    for (index, ((head, keys), turns)) in before.iter().zip(queues).zip(receipts).enumerate() {
        let expected = CellOwnership {
            cell: CellId::try_from(format!("{index:032x}"))?,
            generation: OwnershipGeneration(0),
        };
        let mut seq = *head
            .sequences()
            .get(&expected.cell)
            .ok_or("missing opening sequence")?;
        assert_eq!(keys.len(), turns.len());
        for (key, (recorded, receipt)) in keys.iter().zip(turns) {
            seq = seq.checked_add(1).ok_or("spend sequence overflow")?;
            assert_eq!(key, recorded);
            assert_eq!(receipt.owner, expected);
            assert_eq!(receipt.commit_seq, seq);
            assert!(receipt.outgoing.is_none());
        }
    }
    Ok(norn_ir::canonical::domain_hash_hex(
        b"norn.cell-scaling.spend-receipts/v1\0",
        receipts,
    )?)
}

/// One admitted placement, genesis and logical request order for both drivers.
pub(super) fn prepare(count: usize, pattern: &[usize; 8]) -> super::Run<Workload> {
    if !matches!(count, 1 | 2 | 4) {
        return Err("unsupported cell count".into());
    }
    let placements_count = 4;
    let route = |lane: usize| lane.checked_rem(count).ok_or("zero actors");
    let mut queues = vec![Vec::new(); count];
    for (key, &lane) in (FIRST_SPEND..)
        .zip(pattern.iter().cycle())
        .take(usize::try_from(SPENDS)?)
    {
        if lane >= placements_count {
            return Err("unknown workload lane".into());
        }
        queues
            .get_mut(route(lane)?)
            .ok_or("missing queue")?
            .push(key);
    }
    let mut placements = std::collections::BTreeMap::new();
    for lane in 0..placements_count {
        let boundary = AuthorityBoundary {
            kind: AuthorityKind::Store,
            scope: format!("bench/native/{lane}"),
        };
        let cell = CellId::try_from(format!("{:032x}", route(lane)?))?;
        placements.insert(
            boundary,
            PartitionPlacement {
                cell,
                offline_pinned: None,
                local_only: false,
            },
        );
    }
    let topology = PartitionTopology::new(placements).map_err(|b| format!("{b:?}"))?;
    let cap = u64::from(SPENDS);
    let share = cap
        .checked_div(u64::try_from(count)?)
        .ok_or("zero actors")?;
    let shares = topology
        .cells()
        .into_iter()
        .map(|id| (id.clone(), share))
        .collect();
    let genesis = EscrowBudget::new(BUDGET.into(), cap, shares)?;
    Ok(Workload {
        topology,
        genesis,
        share,
        queues,
    })
}
