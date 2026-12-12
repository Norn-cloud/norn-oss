# norn-cell-do

Hosted HTTP dispatch and native dev-host binaries over `norn-api` services and `norn-cell` storage. See the [Rust API](src/lib.rs), [local setup](../../QUICK_START.md) and [Rivet actor adapter](../norn-cell-rivet/README.md).

## Hosted scaling sample

`cargo run -p norn-cell-do --example hosted_cell_scaling` emits one JSON line for each combination of 1, 2, or 4 file-backed hosted actors and the balanced or hot 1,024-spend trace. It mirrors `norn-cell`'s [`cell_scaling.rs`](../norn-cell/examples/cell_scaling.rs): balanced and hot routing, escrow share transfers, per-spend latency percentiles, restart/retry checks, and conservation audits.

Each actor is a `Tenant` with a separate SQLite store mounted through `Tenant::with_federation`. Transfers use `HostedActor::dispatch`: the signed JSON request is sent to the destination's `Tenant::serve`, and the signed durable-inbox response is verified before the sender retires its outbox row. The transfer trace restarts with a request pending, drops a settlement response after the destination commits it, restarts again, and replays the request to exercise the destination's durable duplicate receipt. Output reports signed request and response body sizes and process-local elapsed times.

The transport is an explicit simulation. Calls run in-process through `Tenant::serve`; there are no sockets, TLS handshakes, network latency, packet loss, independent host scheduling, or asynchronous dispatch. The lost settlement response is injected by the example. Timings include local serialization, signing and verification, tenant dispatch, and SQLite work, but do not estimate network delivery time or production host throughput. Use these measurements to compare the hosted code path under this simulated transport, not as a deployment capacity estimate.
