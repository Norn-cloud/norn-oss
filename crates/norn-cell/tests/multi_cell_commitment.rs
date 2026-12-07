//! Receipt-backed quota transfers between independent SQLite stores.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    path::Path,
};

use norn_checker::partition_analysis::{
    EscrowWitness, LawClass, PartitionConstraints, PartitionGraph, evaluate, natural_cuts,
    pareto_frontier,
};
use norn_ir::{ArtifactEnvelope, ObjectTypeDef, ObjectTypeName};
use norn_kernel::cell_commitment::{CommitmentEnvelope, CommitmentState};
use norn_kernel::escrow::{EscrowBudget, EscrowError, EscrowId};
use serde_json::{Value, json};

use crate::cell_identity::{CellId, CellOwnership, OwnershipGeneration};
use crate::federation::{
    AuthorityBoundary, AuthorityKind, CellCommand, CellSplitHandoff, FederationError, NornCell,
    PartitionPlacement, PartitionTopology,
};
use crate::{CellStore, Model, StoreOptions};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn owner(digit: char, generation: u64) -> TestResult<CellOwnership> {
    Ok(CellOwnership {
        cell: CellId::try_from(std::iter::repeat_n(digit, 32).collect::<String>())?,
        generation: OwnershipGeneration(generation),
    })
}

fn topology() -> TestResult<(AuthorityBoundary, AuthorityBoundary, PartitionTopology)> {
    let store = AuthorityBoundary {
        kind: AuthorityKind::Store,
        scope: "retail/east".to_owned(),
    };
    let warehouse = AuthorityBoundary {
        kind: AuthorityKind::Warehouse,
        scope: "stock/north".to_owned(),
    };
    let placement = |cell| PartitionPlacement {
        cell,
        offline_pinned: None,
        local_only: false,
    };
    let topology = PartitionTopology::new(BTreeMap::from([
        (store.clone(), placement(owner('a', 0)?.cell)),
        (warehouse.clone(), placement(owner('b', 0)?.cell)),
    ]))
    .map_err(|boundary| format!("invalid authority {boundary:?}"))?;
    Ok((store, warehouse, topology))
}

fn open(
    path: &Path,
    owner: CellOwnership,
    topology: &PartitionTopology,
) -> Result<NornCell, FederationError> {
    let model = Model::from_definitions(&[], &[])?;
    let store = CellStore::open_bound(path, model, StoreOptions::default(), &owner.cell)?;
    NornCell::open(store, "org/network".to_owned(), owner, topology.clone())
}

fn transfer(
    store: &mut NornCell,
    warehouse: &mut NornCell,
    quota: &EscrowId,
    time: u64,
    terminal: CommitmentState,
) -> TestResult<(CommitmentEnvelope, crate::federation::ActorReceipt)> {
    let deadline = time.saturating_add(5);
    let reserved = store.submit(
        time,
        time,
        CellCommand::Reserve {
            target: &warehouse.ownership().cell,
            budget: quota,
            amount: 10,
            expires_at: deadline,
        },
    )?;
    let message = reserved.outgoing.ok_or("no reserve in receipt")?;
    let id = &message.commitment.id;
    assert_eq!(
        CommitmentEnvelope::from_canonical_json(&message.canonical_json()?)?,
        message
    );
    assert!(matches!(
        warehouse.submit(
            time,
            time,
            CellCommand::Resolve {
                id,
                state: terminal
            }
        ),
        Err(FederationError::UnknownCommitment)
    ));
    assert_eq!(store.outbox(0, 10)?.value, vec![message.clone()]);
    assert!(matches!(
        warehouse.receive(time, &owner('a', 1)?, &message),
        Err(FederationError::StaleSender)
    ));
    let delivered = warehouse.receive(time, store.ownership(), &message)?;
    assert_eq!(
        warehouse.receive(time, store.ownership(), &message)?,
        delivered
    );
    let decided_at = if terminal == CommitmentState::Expired {
        deadline
    } else {
        time.saturating_add(1)
    };
    let outcome = warehouse
        .submit(
            time,
            decided_at,
            CellCommand::Resolve {
                id,
                state: terminal,
            },
        )?
        .outgoing
        .ok_or("no terminal message")?;
    assert_eq!(
        warehouse.receive(decided_at, store.ownership(), &message)?,
        delivered
    );
    assert!(matches!(
        store.submit(time.saturating_add(1), decided_at, CellCommand::Rotate),
        Err(FederationError::InFlight)
    ));
    let settlement = store.receive(decided_at, warehouse.ownership(), &outcome)?;
    assert_eq!(
        store.receive(decided_at, warehouse.ownership(), &outcome)?,
        settlement
    );
    assert_eq!(store.commitment(id)?.value, Some(terminal));
    store.submit(
        time.saturating_add(2),
        decided_at,
        CellCommand::Acknowledge {
            commit_seq: reserved.commit_seq,
        },
    )?;
    warehouse.submit(
        time.saturating_add(2),
        decided_at,
        CellCommand::Acknowledge {
            commit_seq: outcome.sender_commit_seq,
        },
    )?;
    Ok((message, delivered))
}

fn settle_transfers(
    store: &mut NornCell,
    warehouse: &mut NornCell,
    quota: &EscrowId,
    topology: &PartitionTopology,
    backup: &Path,
) -> TestResult<norn_kernel::escrow::EscrowAllocation> {
    transfer(store, warehouse, quota, 10, CommitmentState::Accepted)?;
    transfer(store, warehouse, quota, 20, CommitmentState::Expired)?;
    let (release, received) = transfer(store, warehouse, quota, 30, CommitmentState::Released)?;
    warehouse.backup_to_file(backup)?;
    let mut warehouse = open(backup, owner('b', 0)?, topology)?;
    assert_eq!(
        warehouse.receive(35, store.ownership(), &release)?,
        received
    );

    let east = store.allocation(quota)?;
    let north = warehouse.allocation(quota)?;
    assert_eq!((east.value.allocated(), east.value.used()), (50, 25));
    assert_eq!((north.value.allocated(), north.value.used()), (50, 30));
    assert_eq!(
        east.frontier
            .merge(&north.frontier)
            .map_err(|cell| format!("conflicting frontier {cell:?}"))?
            .sequences()
            .len(),
        2
    );
    Ok(east.value)
}

async fn restore_portable(source: &Path, target: &Path, owner: &CellOwnership) -> TestResult {
    let model = Model::from_definitions(&[], &[])?;
    let store = CellStore::open_bound(source, model.clone(), StoreOptions::default(), &owner.cell)?;
    let mut exporter = crate::export::Exporter::local(&target.with_extension("export"))?;
    let mut seq = 1_u64;
    while let Some(record) = store.export_record(seq)? {
        exporter.append(&record).await?;
        seq = seq.checked_add(1).ok_or("commit sequence overflow")?;
    }
    let bindings = BTreeMap::from([
        ("scope".to_owned(), "org/network".to_owned()),
        ("cell_id".to_owned(), owner.cell.as_str().to_owned()),
        (
            "cell_identity_format".to_owned(),
            crate::cell_identity::FORMAT.to_owned(),
        ),
    ]);
    CellStore::restore_from(
        &mut exporter,
        target,
        model,
        "org/network",
        &bindings,
        StoreOptions::default(),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn quota_transfer_dedupes_reordered_messages_and_survives_restore() -> TestResult {
    let (_, _, topology) = topology()?;
    let dir = tempfile::tempdir()?;
    let store_path = dir.path().join("store.sqlite");
    let mut store = open(&store_path, owner('a', 0)?, &topology)?;
    let mut warehouse = open(
        &dir.path().join("warehouse.sqlite"),
        owner('b', 0)?,
        &topology,
    )?;
    let budget = EscrowBudget::new(
        "stock-limit".to_owned(),
        100,
        BTreeMap::from([
            (store.ownership().cell.clone(), 60),
            (warehouse.ownership().cell.clone(), 40),
        ]),
    )?;
    let quota = budget.id()?;
    store.submit(1, 1, CellCommand::Install(&budget))?;
    warehouse.submit(1, 1, CellCommand::Install(&budget))?;
    let debit = CellCommand::Spend {
        budget: &quota,
        amount: 25,
    };
    let spent = store.submit(2, 2, debit.clone())?;
    assert_eq!(store.submit(2, 3, debit.clone())?, spent);
    warehouse.submit(
        2,
        2,
        CellCommand::Spend {
            budget: &quota,
            amount: 30,
        },
    )?;
    assert!(matches!(
        store.submit(
            3,
            3,
            CellCommand::Spend {
                budget: &quota,
                amount: 36
            }
        ),
        Err(FederationError::Escrow(EscrowError::InsufficientSlack))
    ));
    assert_eq!(
        store
            .allocation(&quota)?
            .frontier
            .sequences()
            .get(&store.ownership().cell),
        Some(&spent.commit_seq)
    );

    let east = settle_transfers(
        &mut store,
        &mut warehouse,
        &quota,
        &topology,
        &dir.path().join("warehouse-restored.sqlite"),
    )?;

    let mut stale = open(&store_path, owner('a', 0)?, &topology)?;
    store.submit(40, 40, CellCommand::Rotate)?;
    assert!(matches!(
        stale.submit(41, 41, debit.clone()),
        Err(FederationError::StaleOwnership)
    ));
    let backup = dir.path().join("store-restored.sqlite");
    restore_portable(&store_path, &backup, &owner('a', 1)?).await?;
    assert!(matches!(
        open(&backup, owner('a', 0)?, &topology),
        Err(FederationError::StaleOwnership)
    ));
    let mut restored = open(&backup, owner('a', 1)?, &topology)?;
    assert_eq!(restored.submit(2, 41, debit)?, spent);
    assert_eq!(restored.allocation(&quota)?.value, east);
    Ok(())
}

#[test]
fn fenced_source_publishes_redirect_only_after_copy() -> TestResult {
    let (_, _, topology) = topology()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("source.sqlite");
    let mut source = open(&path, owner('a', 0)?, &topology)?;
    assert!(matches!(
        source.submit(1, 1, CellCommand::HandOff),
        Err(FederationError::InvalidHandoff)
    ));
    let target = owner('b', 0)?.cell;
    source.submit(
        1,
        1,
        CellCommand::Fence {
            destination: &target,
        },
    )?;
    let mut source = open(&path, owner('a', 1)?, &topology)?;
    assert_eq!(source.handoff()?, CellSplitHandoff::Fenced(target.clone()));
    assert!(matches!(source.outbox(0, 1), Err(FederationError::Fenced)));
    source.backup_to_file(&dir.path().join("snapshot.sqlite"))?;
    source.submit(2, 2, CellCommand::SnapshotCopied)?;
    source.submit(3, 3, CellCommand::HandOff)?;
    assert!(matches!(source.outbox(0, 1), Err(FederationError::Redirect(cell)) if cell == target));
    Ok(())
}

fn artifact(kind: &str, id: &str, payload: &Value) -> TestResult<ArtifactEnvelope> {
    Ok(serde_json::from_value(json!({
        "irVersion":"0.1", "artifactId":id, "kind":kind, "namespace":"demo", "name":id,
        "lifecycle":"active", "version":"0.1.0", "scope":{}, "dependencies":[],
        "provenance":{"source":"system"}, "payload":payload
    }))?)
}

fn action(id: &str, subject: &str) -> TestResult<ArtifactEnvelope> {
    artifact(
        "action",
        id,
        &json!({
            "actionId": id, "scopeRequired": [], "idempotent": true, "ledgered": true,
            "inputSchema":{"type":"object","additionalProperties":false},
            "outputSchema":{"type":"object","additionalProperties":false},
            "writes":[{"entityKind":subject,"change":"modified"}]
        }),
    )
}

fn law(id: &str, expression: &str) -> TestResult<ArtifactEnvelope> {
    artifact(
        "law",
        id,
        &json!({
            "id":id, "lawVersion":"0.1", "owner":"demo", "severity":"error", "rationale":"quota is bounded",
            "scope":{"root":{"kind":"company","id":"demo"},"objectTypes":["demo.Store"]},
            "modality":{"kind":"always"}, "subject":"demo.Store",
            "response":{"kind":"predicate","expression":expression},
            "provenance":{"source":"authoring_sdk"}
        }),
    )
}

#[test]
fn weighted_cuts_preserve_laws_only_with_bound_escrow() -> TestResult {
    let (store, warehouse, split) = topology()?;
    let types = [
        json!({"name":"demo.Store","properties":[{"id":"used","type":{"kind":"integer"}}],
               "links":[{"id":"peer","target":"demo.Warehouse","cardinality":{"from":"one","to":"one"}}]}),
        json!({"name":"demo.Warehouse","properties":[{"id":"used","type":{"kind":"integer"}}]}),
    ].into_iter().map(serde_json::from_value::<ObjectTypeDef>).collect::<Result<Vec<_>, _>>()?;
    let graph = PartitionGraph::from_artifacts(
        types,
        &[
            action("demo.store.spend", "demo.Store")?,
            action("demo.warehouse.spend", "demo.Warehouse")?,
            law("demo.local", "self.used >= 0")?,
            law("demo.cap", "self.used + self.peer.used <= 100")?,
        ],
    )?;
    let mut constraints = PartitionConstraints {
        subjects: BTreeMap::from([
            (
                ObjectTypeName("demo.Store".to_owned()),
                BTreeSet::from([store.clone()]),
            ),
            (
                ObjectTypeName("demo.Warehouse".to_owned()),
                BTreeSet::from([warehouse.clone()]),
            ),
        ]),
        ..PartitionConstraints::default()
    };
    let refused = evaluate(&graph, &split, &constraints);
    assert_eq!(
        refused.laws.get("demo.cap"),
        Some(&LawClass::RequiresCoordinatorOrCommitment)
    );
    assert_eq!(refused.violations.len(), 1);
    let cap = graph.laws().get("demo.cap").ok_or("missing cap law")?;
    constraints.escrow.insert(
        cap.law.id.clone(),
        EscrowWitness {
            law_digest: cap.digest.clone(),
            metered_actions: cap.writers.clone(),
            cap: 100,
            allocations: BTreeMap::from([(store, 60), (warehouse, 40)]),
        },
    );
    let frontier = pareto_frontier(
        &graph,
        &constraints,
        natural_cuts(&graph, &constraints, split),
    );
    assert_eq!(frontier.len(), 2);
    assert!(
        frontier
            .iter()
            .all(|plan| plan.violations.is_empty() && plan.local_write_ratio.weight == 2)
    );
    let cut = frontier
        .iter()
        .find(|plan| plan.cell_count == 2)
        .ok_or("missing split")?;
    assert_eq!(cut.laws.get("demo.local"), Some(&LawClass::SingleCellLocal));
    assert_eq!(cut.laws.get("demo.cap"), Some(&LawClass::Escrowable));
    assert_eq!((cut.max_cell_load, cut.escrowed_law_count), (1, 1));
    Ok(())
}
