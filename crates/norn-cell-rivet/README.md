# norn-cell-rivet

Ring 1. One tenant cell per Rivet actor: the canonical hosted actor runtime
behind the `SqlEngine` + `CellHost` seam. It uses Rivet's native Rust SDK,
RivetKit 3.1.1 with `sqlite-local`. The cell's SQLite runs in this
process on Rivet's VFS. A commit returns once it is fsynced on a majority of the
control plane's instances.

## Storage actor access

Configure an HTTPS Rivet endpoint and set `NORN_LAKE_DIR` to a persistent,
case-sensitive directory with file locking and one exclusive runner owner.
Without both settings the storage routes refuse requests. An invalid or
already owned directory fails startup. The router and each storage actor authenticate
the caller and check the tenant and route. Storage requires a JWT verifier and refuses startup with a development token.
Legacy static keys cannot authorize storage requests, even for reads. Search and analytics require explicit
`orgId` and `environmentId`. Raw analytics, indexing, raw manifests and
compaction require admin or owner. Search checks each live document against
the main world's cell projection before scoring. A stale, masked, withheld or
mismatched row contributes no hits.

Git hosting is disabled by default. Set
`NORN_GIT_HOSTING_ENABLED=true` to register the repository actor, admit Git
routes and install the governance bridge. The runner requires an HTTPS
engine endpoint, a persistent lake directory and JWT authorization for this
mode. It accepts only `true` and `false`. When disabled,
`/git/*` returns the same 404 for signed-in and anonymous callers.

When enabled, Git requires a readable, unarchived `code.Repository` and the admitted
`norn-code` pack. Pushes require member, admin or owner. Supply one binding
per updated ref with Git's `http.extraHeader` option, for example

```sh
git -c 'http.extraHeader=x-norn-git-bindings: [{"ref_name":"refs/heads/main","rule":"rule-1","pr":"pr-1"}]' push origin main
```

Omit `pr` only for a direct push. The cell checks the rule against the repo
and ref, and checks a supplied merged PR against the proposed head. The server
computes ancestry. All refs must pass preflight and return matching committed
judgments before any pack is staged. For pushes, place the repository actor
and its owning cell on the same runner. The runner repeats every preflight
under the cell worker lock and holds it through the manifest update. If the
cell has moved or gone to sleep, the push fails closed. Judgment receipts
record policy decisions.
A later refusal or manifest conflict can still prevent the batch from landing.

See the [actor](src/actor.rs), [transaction adapter](src/engine.rs) and
[durable alarm](src/alarm.rs) for writer serialization and wake recovery.

## Building

This crate is its own Cargo workspace, excluded from the root. Rivet's
`sqlite-embedded` links `libsqlite3-sys` 0.30, and `norn-cell`'s native engine
links 0.41. Cargo allows one `links = "sqlite3"` per lockfile, so this crate
uses a separate workspace and builds `norn-cell` without its native feature.
Enabling native SQLite here fails to resolve.
`.cargo/config.toml` sets the SQLite compile options Rivet's VFS requires.

```sh
cd crates/norn-cell-rivet
cargo build --locked --release                         # the runner
cargo build --locked --release --features conformance  # the test build the suite runs
```

## Running

Join the engine at `RIVET_ENDPOINT` (`https://default:<token>@<engine>:6420`; plaintext only to loopback or with `NORN_RIVET_PLAINTEXT_ENGINE=single-host`) and serve on `NORN_LISTEN` / `PORT` (default `127.0.0.1:8787`). Host variables follow the shared hosted cell contract:

- `NORN_HOST_ISSUER`, `NORN_HOST_JWKS_URL`, `NORN_LINEAGE_KEY`, `NORN_SESSION_KEY`
- `NORN_TENANT_ENVIRONMENTS`, `ALLOWED_ORIGINS`, `NORN_SYNC_STEP_MS`
- `NORN_SOURCES`, `NORN_SECRET_*`, `NORN_S3_*` (scoped per `orgId`/`environmentId`, SOURCE-SCOPE-1)
- `NORN_OLAP_URL`, `NORN_OLAP_SIGNING_KEY`
- `NORN_TELEMETRY_POSTHOG_KEY`/`POSTHOG_API_KEY`, `NORN_TELEMETRY_POSTHOG_HOST`, `NORN_TELEMETRY_NORN_URL` (pluggable IFC-safe `TelemetrySink`: `PostHogSink` + `NornEventSink`)

## Universal `SessionActor`

Alongside `CellActor`, this host serves `SessionActor` (`session/{kind}/{orgId}/{envId}/{resourceKey}` for `crdt`, `presence`, `connector`, `stream`) over `norn.session.v1` with signed capabilities, live revocation, Loro-compatible `CrdtDriver`, RAM-only presence, and governed `CellActor` checkpoints/control.

## RivetKit upgrades

RivetKit is pinned at `=3.1.1` (`RIVETKIT_VERSION` in `src/config.rs`). A RivetKit upgrade ships only with a Norn storage version bump; the host admits cells from `ADMISSION_FLOOR` in append-only `RIVETKIT_CHANNEL` (checked by `norn-gate rivetkit-channel --require-lock`) and refuses older or newer stamps. Rollback across RivetKit versions requires backup/PITR restore.

## Not covered yet

- WebSocket hibernation: open sockets keep actors awake (idle `SessionActor` compacts CRDT state and sleeps via `on_sleep`).
- Streaming request bodies.
