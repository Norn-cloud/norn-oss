# norn-cell

Transactional cell storage over a host-provided SQL engine. The default `native` feature selects SQLite and native export and restore. See the [Rust API](src/lib.rs), [engine](src/engine.rs) and [storage and replay suites](tests/suites.rs).

## Read capabilities

Give caller code a `CellStore<'_, E>` from `SqliteCell::store()` or `HostStore::caller_store()`. Call `read(&authority, &reveals)` to get a `GovernedReadView`. Pass the view directly when the consumer needs only the already resolved caller. Object, list, query, action observation, export and mirror operations apply the existing role and scope checks.

Host adapters now open a `HostStore`. The driver owner retains privileged storage access through `SqliteCell::owner()`. Keep this handle and its `HostReader` inside trusted code that resolves grants, implements transactions or checks storage evidence. A caller borrow cannot recover the owner or issue grants. Passing the driver itself gives the recipient host privileges.

## Native cell scaling and recovery

From the repository root, run the following command on a machine with local storage for temporary SQLite files.

```sh
RUSTUP_TOOLCHAIN=1.100.0 cargo run --locked --release -p norn-cell --example cell_scaling
```

Save stdout as JSON Lines alongside the commit, CPU, filesystem and build profile. Expect six rows in balanced then hot order, each for 1, 2 and 4 cells. Repeat on the same idle machine to assess variation. Compare placement digests on replay and review any material placement change before interpreting results. This example only creates temporary stores.

Each trace spends 1,024 units of a shared inventory budget, one per command. Four logical store keys map to cells by key modulo cell count. The balanced schedule repeats `0 1 2 3 0 1 2 3`. The hot schedule repeats `0 1 0 2 0 3 0 0`, assigning 640 spends to key 0. Request keys and logical times follow trace order. One thread per cell submits its subsequence serially. Interleaving across independent cells depends on the scheduler.

- Initial shares are equal. Before spends, each surplus cell transfers its excess to cell 0 in one commitment. Expect zero transfers for balanced and 0, 1, 3 respectively for hot. Each transfer reports native service time for reserve, both outbox reads and deliveries including canonical encoding and decoding, acceptance and both acknowledgements. Byte counts cover the two original envelopes. Audits, duplicate probes and restarts are excluded from service time.
- Spend wall time includes worker startup and joins. Throughput divides completed spends by this time. Nearest-rank p95 and p99 pool individual submissions across cells and exclude time waiting in the input queues. Setup, transfers and recovery are outside this timed phase.
- Recovery times include closing and reopening all stores sequentially. The reserve probe stops at reopen. The reply probe includes redelivery from the pending outbox after settlement. The final probe times each cell's last spend, then replays every earlier spend in reverse order outside the timer. Compare `spend_receipts_sha256` with the hosted run for each trace and placement. It covers the ordered request keys, owners, commit sequences and outgoing messages. Receipt mismatches, missing or excess rights, incorrect usage or undrained outboxes fail the run. Audits count reserved rights in transit until target acceptance, then count them only at the target.

These are sampled native SQLite measurements with simulated in-process delivery and clean restarts. They assume trusted ownership tokens, one writer per cell and eventual delivery. They do not measure hosted transport, process crashes, external effects or production placement.
