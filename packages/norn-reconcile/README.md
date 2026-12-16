# `@norn/reconcile`

[@norn/reconcile reference](API.md)

Effect-native declarative resource reconciler core for Norn.

## Architecture

- **7-State Crash-Safe State Machine (`src/state.ts`)**: `creating`, `created`, `updating` (with pre-update baseline and `adopting` flag), `updated`, `deleting`, `replacing`, and `replaced` (preserving multi-generation `.old` chains until garbage-collected).
- **Read-Only Planner (`src/plan.ts`)**: Resolves same-stack references, FQN migrations (`renamedFrom` shifts, interrupted-migration cleanup, cycle/conflict/type-mismatch rejection, reused-FQN `adoptionBlocked`), static prop-cycle rejection, Tarjan SCC binding cycles, `stables` propagation, cold/interrupted adoption probes, dual-mode (`local` / `live`) provider switching, orphan detection, and pre-apply `RemovalPolicy.protect` enforcement.
- **Concurrent DAG Executor (`src/apply.ts`)**: Phase 0 write-before-delete FQN migrations, Phase 1 dual-deferred (`ready` vs `readyStable`) concurrent execution with failure isolation, Phase 2 iterative reverse-topological GC and deletion (supporting `RemovalPolicy.retain` and replacement `DeleteInProgress`), and Phase 3 fixed-point convergence.
- **Live Drift Engine (`src/drift.ts`)**: Read-only `detectDrift` / `planDrift`, and two-phase `repairDrift` (bare recreate reusing `instanceId` + rebind/reconcile passing observed live attributes, with persisted direct-reference patching and stale computed-reference refusal).
- **Transient Retry Policy (`src/retry.ts`)**: Zero-dependency support for `@distilled.cloud/error/categories`, `@distilled.cloud/error/retryable`, HTTP transport statuses, and `Retry-After` hints using Effect `Clock` and `Random`.
- **Norn Native Bridges (`src/actor.ts`)**: Ring-0 `makeNornCellStateStore`, `@norn/sdk`-compatible `createReconcilePerformer`, and Ring-1 single-writer fenced `createReconcilerActor`.
