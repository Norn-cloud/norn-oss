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

## Install the runner

Download `norn-cell-rivet-linux-x86_64.tar.gz`, `norn-linux-x86_64.tar.gz`,
`norn-registry.tar.gz` and `SHA256SUMS` from the same CLI release. Check the
archives before installing them. Both binaries include their source revision
in `commit.txt`.

```sh
sha256sum --check SHA256SUMS
tar -xzf norn-cell-rivet-linux-x86_64.tar.gz norn-cell-rivet
```

For a source build, run `cargo build --locked --release --bin norn-cell-rivet`
inside `crates/norn-cell-rivet`. That workspace selects Rivet's SQLite library
and loads the VFS flags from its own `.cargo/config.toml`.

## Run a signed cell

Point `RIVET_ENDPOINT` at an existing engine pool. Use HTTPS outside isolated
local tests. The runner listens on `127.0.0.1:8787` by default. Set
`NORN_LISTEN` to choose another address. Setting just `PORT` listens on all
IPv4 interfaces.

Set `NORN_JWT_ISSUER` and `NORN_JWKS_URL` together or configure
`NORN_OIDC_ISSUER` for discovery. The default `NORN_JWT_AUDIENCE` is
`norn-cell`. A signed request carries matching `norn.org` and `norn.env`
claims for the explicit `orgId` and `environmentId` query parameters.
`NORN_TENANT_ENVIRONMENTS` optionally restricts the runner to a comma-separated
list of exact environment IDs before actor lookup. `NORN_ALLOWED_ORIGINS`
lists the browser origins allowed by CORS.

New cells load the CLI foundation. Existing cells reopen their installed
definitions. Read the catalog at `GET /v1/definitions`. Plan tenant artifacts
at `POST /v1/cell/definitions:plan` and apply against the returned base version
at `POST /v1/cell/definitions:apply`. Submit `ids`, `input` and `idempotencyKey`
to `POST /v2/actions/{actionId}`. Use `/preflight` on that route to preview.
Object and view reads remain under `/v1`.

## RivetKit upgrades

RivetKit is pinned at `=3.1.1` (`RIVETKIT_VERSION` in `src/config.rs`). A RivetKit upgrade ships only with a Norn storage version bump; the host admits cells from `ADMISSION_FLOOR` in append-only `RIVETKIT_CHANNEL` (checked by `norn-gate rivetkit-channel --require-lock`) and refuses older or newer stamps. Rollback across RivetKit versions requires backup/PITR restore.

## Not covered yet

- WebSocket hibernation.
- Streaming request bodies.
