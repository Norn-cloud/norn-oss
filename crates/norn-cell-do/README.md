# norn-cell-do

Hosted HTTP dispatch and native dev-host binaries over `norn-api` services and `norn-cell` storage. See the [Rust API](src/lib.rs), [local setup](../../QUICK_START.md) and [Rivet actor adapter](../norn-cell-rivet/README.md).

## Hosted scaling sample

Run `cargo run --locked --release -p norn-cell-do --example hosted_cell_scaling` to compare 1, 2 and 4 hosted actors on the balanced and hot workloads from [the native scaling example](../norn-cell/examples/cell_scaling.rs). Each JSON line reports one run of 1,024 spends, including throughput, p95 and p99 latency, recovery time and conservation checks.

Each tenant mounts a separate SQLite store through `Tenant::with_reviewed_federation`. The escrow-only sample uses an empty application graph and one synthetic approval per placement, retained across restarts and restores. It checks refusal of missing, foreign and stale reviews before timing. This does not exercise a live placement change or authenticate a reviewer. During a transfer, `HostedActor::dispatch` sends a signed request through the receiving tenant’s `serve` method. The sender checks the signed acknowledgment before retiring the outbox entry. The example restarts with a request pending, drops a settlement response after commit, restarts again and checks that retrying preserves the receipt.

Each transfer reports request and acknowledgment sizes for reservation, settlement and retry. The settlement acknowledgment is generated and then dropped. Transfer recovery timing includes reopening the stores, dispatching the retry and copying the signed reply. Outside that timer, the benchmark compares the dropped and replayed replies byte for byte and requires the settlement receiver’s verified ledger checkpoint to stay unchanged. These checks are included in total transfer service time. Use a fresh release run for capacity experiments.

After spending, `restart_retry_ns` measures a clean reopen and replay of the last request per actor. With writes stopped, `checkpoint_backup_ns` measures capturing each verified head and copying each SQLite store. The example closes the originals and uses the copies for `restore_retry_ns`, which includes mounting, ledger verification, rebuilding actor indexes and replaying the same requests. After each timer stops, the benchmark replays all earlier spends in reverse order per actor. Both paths require identical receipts for all 1,024 requests, unchanged commit frontiers, correct per-actor spending, conservation and empty outboxes. Checkpoints stay in memory outside the copies. This exercise assumes exclusive ownership and a quiescent workload.

Dispatch measurements include serialization, signatures, tenant routing and SQLite work. Delivery runs inside one process with clean restarts and an injected lost response. Network delay, TLS, independent host scheduling and abrupt process failures are outside the sample.
