# norn-cell-rivet

Ring 1. One tenant cell per Rivet actor: the canonical hosted actor runtime
behind the `SqlEngine` + `CellHost` seam. It uses Rivet's native Rust SDK,
RivetKit 3.1.1 with `sqlite-local`. The cell's SQLite runs in this
process on Rivet's VFS. A commit returns once it is fsynced on a majority of the
control plane's instances.

## Storage actor access

The ordinary runner registers only the tenant cell. Installed views and
actions continue to run there. Each extra HTTP service requires a separate
operator choice.

| Enable with | Additional actor | Route prefix |
| --- | --- | --- |
| `NORN_ANALYTICS_ENABLED=true` | Analytics | `/v2/analytics/` |
| `NORN_SEARCH_ENABLED=true` | Search | `/v2/search/`, except `/v2/search/query` |
| `NORN_AGENTS_ENABLED=true` | Agent | `/v2/agents/` |
| `NORN_GIT_HOSTING_ENABLED=true` | Git repository | `/git/` |

Each switch accepts only true or false. An omitted switch is off. A disabled
route returns 404 before scope parsing or actor lookup. Enabling one service
leaves the others off. Only Git hosting installs the Git governance bridge.

**Upgrading an existing runner** requires setting the corresponding switches
for any search or analytics endpoints you want to keep. A lake directory alone
no longer enables either service. With all switches off the runner leaves the
directory unopened. The startup message lists the enabled and disabled
services and warns when a configured directory is unused.

`POST /v2/search/query` is not a storage service. The tenant cell always answers
it from an index it keeps in memory, with the same code and the same access
checks as `norn serve`. The body is `{"text": "...", "limit": 20}`. After a start
or a restore the cell indexes its records again; until it finishes, the answer
says `"complete": false`. It also says so while a stored record cannot be read.

For any enabled service, use an HTTPS Rivet endpoint. Plain HTTP is accepted only
for `localhost`, `127.0.0.1` or `[::1]` with no user name in the URL. If an HTTP
proxy is configured, list that host in `NO_PROXY`. `no_proxy` is read only when
`NO_PROXY` is not set, even if `NO_PROXY` is empty. Set `NORN_LAKE_DIR`
to a persistent, case-sensitive directory with file locking and one exclusive
runner owner. Startup requires a JWT verifier and rejects development
credentials and invalid or already owned directories. Storage actors require
a configured store. The router and the selected actor both check current
authority. Legacy static keys cannot authorize storage requests.

The search index and analytics require explicit `orgId` and `environmentId`. Raw
analytics, indexing, raw manifests and compaction require admin or owner.

Agent requests require explicit `orgId` and `environmentId` and the rooms
model. Members can register personal agents under their own JWT subject.
Only admins and owners can operate workspace agents or read tenant status.
The actor checks the caller's room on registration and reads the current
`rooms.WorkThread` on each task request. Revocation remains available to
the delegator after losing room access.

| Endpoint under `/v2/agents/` | Request and result |
| --- | --- |
| `POST register` | Supply `agent_id`, `room_id` and `mode`. Use `{"kind":"workspace"}` or `{"kind":"delegated","delegator_id":"user:alice","delegation_id":"grant","revision":1}`. Keep the returned revision. |
| `POST revoke` | Submit `agent_id`, `delegation_id` and `revision` to invalidate pending and running work. |
| `POST wakes` | Submit `task`, a unique `delivery_key` of up to 512 bytes and optional `fork_id` and `due_ms`. A task contains `room_id`, `thread_id`, `agent_id` and `revision`. |
| `POST leases/claim` | Submit `task` and `ttl_ms` from 1 through 3600000. Optionally select the wake by its returned `delivery_id`. Set `exclusive` to true to refuse an existing live lease even for the same agent. The response includes the exclusive lease and at most one matching due dispatch. |
| `POST leases/renew` | Submit the current `lease` and `ttl_ms`. Replace the lease with the response. The running dispatch stays valid. |
| `POST leases/handoff` | Submit `lease`, recipient `agent_id` and `ttl_ms`. The caller must control both agents in the same room. The new lease fences all prior dispatches. |
| `POST wakes/fail` | Submit the unchanged `dispatch` and `retry_after_ms`. The actor acknowledges the dispatch and retries after at least one millisecond. |
| `POST proposals` | Return the unchanged `dispatch` and proposed `content`. An identical retry returns the original receipt. |
| `POST leases/release` | Return the lease object to release the thread. |
| `GET status` | Read tenant counts and the next alarm time. |

Rivet alarms expire leases and mark deliveries ready. Workers claim ready
work with their current credentials. No credentials are persisted. Proposals
remain in the actor ledger until separately reviewed. Recording a proposal
never publishes it to a room or merges a fork.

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

## Opening a cell

A hosted cell checks its whole history each time it opens. It takes no
checkpoint key: `NORN_CHECKPOINT_KEY` has no effect, and the start log says so
when it is set.

## Live updates

`NORN_LIVE_UPDATES_ENABLED=true` accepts `GET /v1/subscribe` as a WebSocket
with the `norn.live.v2` protocol. The switch is off by default and takes only
true or false. Any other protocol gets `live.unsupported_protocol`. The opening
request carries the caller's credentials in the same headers as every other
request. A browser cannot set those headers on a WebSocket, so a page needs a
gateway in front of the router that adds them.

A connection has 5 seconds to be signed in. Up to 32 wait for that at a time;
when another arrives, the one that has waited longest is closed. A cell then
holds 256 connections and 16 per signed-in person; a further one is closed
with code 1013. While the switch is off, the cell itself closes a connection
with code 1008. An open connection keeps its cell awake. Every 20 seconds the
router checks both sides and closes the connection when the browser or the
cell has been silent for 90 seconds.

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
