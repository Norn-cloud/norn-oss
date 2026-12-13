# norn-cell-do

Hosted HTTP dispatch and native dev-host binaries over `norn-api` services and `norn-cell` storage. See the [Rust API](src/lib.rs), [local setup](../../QUICK_START.md) and [Rivet actor adapter](../norn-cell-rivet/README.md).

## Hosted scaling sample

Run `cargo run --locked --release -p norn-cell-do --example hosted_cell_scaling` to compare 1, 2 and 4 hosted actors on the balanced and hot workloads from [the native scaling example](../norn-cell/examples/cell_scaling.rs). Each JSON line reports one run of 1,024 spends, including throughput, p95 and p99 latency, recovery time and conservation checks.

Each tenant mounts a separate SQLite store through `Tenant::with_federation`. During a transfer, `HostedActor::dispatch` sends a signed request through the receiving tenant’s `serve` method. The sender checks the signed acknowledgment before retiring the outbox entry. The example restarts with a request pending, drops a settlement response after commit, restarts again and checks that retrying preserves the receipt.

The native test log includes the same six JSON rows on a fresh execution of `hosted_scaling_runs`. Each transfer reports request and acknowledgment sizes for reservation, settlement and retry. The settlement acknowledgment is generated and then dropped. Transfer recovery timing includes reopening the stores and dispatching the retry. Test timings reflect the test profile and concurrent workloads. Use a fresh release run for capacity experiments.

Dispatch measurements include serialization, signatures, tenant routing and SQLite work. Delivery runs inside one process with clean restarts and an injected lost response. Network delay, TLS, independent host scheduling and abrupt process failures are outside the sample.
