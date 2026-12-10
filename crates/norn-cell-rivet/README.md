# norn-cell-rivet

Ring 1. One tenant cell per Rivet actor: the canonical hosted actor runtime
behind the `SqlEngine` + `CellHost` seam (alongside the native local dev host
and the legacy Durable Object adapter in `norn-cell-do`). It uses Rivet's native
Rust SDK, RivetKit 3.1.1 with `sqlite-local`. The cell's SQLite runs in this
process on Rivet's VFS. A commit returns once it is fsynced on a majority of the
control plane's instances.

The request layer reuses `norn-cell-do`'s shared `Tenant` and `server` dispatch
unchanged, preserving route and wire compatibility with the legacy Durable
Object host. Its answers are byte-identical to native Rust: the host conformance
suite's differential row checks statuses, bodies and the verified head.

See the [actor](src/actor.rs), [transaction adapter](src/engine.rs) and
[durable alarm](src/alarm.rs) for writer serialization and wake recovery.

## Building

This crate is its own Cargo workspace, excluded from the root. Rivet's
`sqlite-embedded` links `libsqlite3-sys` 0.30, and `norn-cell`'s native engine
links 0.39. Cargo allows one `links = "sqlite3"` per lockfile, so `norn-cell`,
`norn-api` and `norn-cell-do` build here without native SQLite, just as on the
legacy Durable Object host. Enabling native SQLite here fails to resolve.
`.cargo/config.toml` sets the SQLite compile options Rivet's VFS requires.

```sh
cd crates/norn-cell-rivet
cargo build --locked --release                         # the runner
cargo build --locked --release --features conformance  # the test build the suite runs
```

## Running

A runner joins the engine named by `RIVET_ENDPOINT`
(`https://default:<admin token>@<engine>:6420`; it refuses plaintext `http`
to anything but loopback unless `NORN_RIVET_PLAINTEXT_ENGINE=single-host`
says the engine is on the same machine's bridge network) and serves the router on
`NORN_LISTEN`. If it is unset, the runner binds to `0.0.0.0` on the platform's
`PORT` or to `127.0.0.1:8787` when neither variable is set. The other variables
follow the shared hosted cell contract (compatible with the legacy Durable
Object Worker):

- `NORN_HOST_ISSUER`, `NORN_HOST_JWKS_URL`
- `NORN_LINEAGE_KEY`
- `NORN_TENANT_ENVIRONMENTS`
- `NORN_SOURCES`, `NORN_SECRET_*`, `NORN_S3_*` (each connection names its owning
  `orgId`/`environmentId` and the `secretRefs` it may resolve; a cell loads only
  its own, SOURCE-SCOPE-1)
- `NORN_OLAP_URL`, `NORN_OLAP_SIGNING_KEY` (engine exports stream through to the
  caller; any other engine reply is read whole, up to 64 MiB)
- `ALLOWED_ORIGINS`
- `NORN_SYNC_STEP_MS`

See the Rivet runner deployment configuration in the private platform repository for image and rehearsal instructions.

## RivetKit upgrades

RivetKit is pinned at `=3.1.1` (`RIVETKIT_VERSION` in `src/config.rs`). RivetKit may commit its own SQLite schema migrations before `on_start` admits a cell, so:

- a RivetKit version change ships only together with a Norn storage version bump;
- the host refuses cells stamped by a different RivetKit version unless that version is in its allowed-upgrade list (`RIVETKIT_CHANNEL`). It admits cells from `ADMISSION_FLOOR`, the lowest `from_storage` the list retains, so retiring a release refuses its cells (`core.engine.upgrade_unsupported`);
- rollback across a RivetKit version is unsupported: restore from a backup or a point-in-time restore instead.

`scripts/ci/rivetkit_channel.py` (in `core.sh rivet`) compares `Cargo.lock` and the channel with the pull request's base and fails closed without one. Each crate must be one crates.io entry with a checksum. The channel is append-only, and a changed RivetKit (version, source or checksum) needs one new entry at a `STORAGE_VERSION` above the base's. A unit test checks the tree on its own.

## Not covered yet

- WebSocket hibernation: an open socket keeps the actor awake.
- Streaming request bodies, which the router never sends.
- Telemetry export (`OTEL-OFF-1`).
