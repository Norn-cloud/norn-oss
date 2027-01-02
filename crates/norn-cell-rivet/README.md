# norn-cell-rivet

Ring 1. One tenant cell per Rivet actor: the canonical hosted actor runtime
behind the `SqlEngine` + `CellHost` seam. It uses Rivet's native Rust SDK,
RivetKit 3.1.6 with `sqlite-local`. The cell's SQLite runs in this
process on Rivet's VFS. A commit returns once it is fsynced on a majority of the
control plane's instances.

## Storage actor access

The ordinary runner registers only the tenant cell. Installed views and
actions continue to run there. Each extra HTTP service requires a separate
operator choice.

| Enable with | Additional actor | Route prefix |
| --- | --- | --- |
| `NORN_ANALYTICS_ENABLED=true` | Analytics | `/v2/analytics/` |
| `NORN_SEARCH_ENABLED=true` | Search | `/v2/search/` |
| `NORN_AGENTS_ENABLED=true` | Agent | `/v2/agents/` |

Each switch accepts only true or false. An omitted switch is off. A disabled
route returns 404 before scope parsing or actor lookup. Enabling one service
leaves the others off.

**Upgrading an existing runner** requires setting the corresponding switches
for any search or analytics endpoints you want to keep. A lake directory alone
no longer enables either service. With all switches off the runner leaves the
directory unopened. The startup message lists the enabled and disabled
services and warns when a configured directory is unused.

The runner no longer hosts Git repositories. If it did, clone each one to
another Git host before you upgrade. The upgrade doesn't delete the stored
files: they stay under `git/{org}/{env}/{repo}/` in `NORN_LAKE_DIR`. Delete them
yourself once every repository is cloned.

For any enabled service, use an HTTPS Rivet endpoint and set `NORN_LAKE_DIR`
to a persistent, case-sensitive directory with file locking and one exclusive
runner owner. Startup requires a JWT verifier and rejects development
credentials and invalid or already owned directories. Storage actors require
a configured store. The router and the selected actor both check current
authority. Legacy static keys cannot authorize storage requests.

Search and analytics require explicit `orgId` and `environmentId`. Raw analytics,
raw manifests and compaction require admin or owner. Search checks
each live document against the main world's cell projection before scoring.
A stale, withheld or mismatched row contributes no hits. A record with a masked
or withheld field is still found by its open text. If the index holds that
field, only a substring search finds the record.

The search index follows its workspace. Each `POST /v2/search/query` first
fetches what was saved since the last one. If that isn't done within two
seconds, the query gets a 503 with `search.catching_up`. Send it again: the
index goes on in the background. If the index can't be updated, for example
because the disk is full, the code is `search.index_unavailable` and the log
names the reason. `search.snapshot_moved` means that records or the index
changed during the search; send it again. A first search, new definitions, a
restored workspace, a new version of the word rules, damaged index files or
many deletions start a full rebuild, and large workspaces answer 503 until it
is done. A query that finds a damaged, cut or lost file can get a 500 or 503,
and the next one starts the rebuild. Parts of a file that the server already
holds in memory stay correct, so their damage shows only after a restart or once
they leave memory. If `manifest.json` itself is damaged,
every query gets `search.index_unavailable` until the folder that holds it is
removed. The next query then builds the index again. A query can take longer
while small parts of the index are being merged or an admin runs
`POST /v2/search/compact`.

Text fields are searched, and choice fields can be used in filters. Marked
fields, and records that only some people may know about, stay out of the
index. A record without text fields is not found, and neither is one that was
deleted and saved again under another type with marked fields. One record adds
at most 256 KB, counting its field names; fields beyond that are not found.
Filters match values up to 256 bytes. Text that is changed, deleted or marked
later is no longer found, but its old copy can stay in `NORN_LAKE_DIR` until
the index is rebuilt or compacted. Words match in any letter case and with or
without Latin accents and Arabic vowel marks.

An admin can run `POST /v2/search/index` without a body to bring the index up
to date before anyone searches. It takes no documents, because nothing but the
workspace itself writes to the index.
`GET /v2/search/manifest` no longer names records.

Compaction still checks `build_config`, but segments now choose their own block
sizes, so its values have no effect.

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

Rivet alarms expire leases and mark future deliveries ready; a wake that is
already due is ready at once. Workers claim ready
work with their current credentials. No credentials are persisted. Proposals
remain in the actor ledger until separately reviewed. Recording a proposal
never publishes it to a room or merges a fork.

## Opening a cell

A hosted cell checks its whole history when a server process first opens it.
When the cell goes to sleep, the process remembers in its own memory the last
save it checked. If the cell wakes in the same process and that is still its
last save, the cell checks this save and its active definitions, and not the
saves before them. In every other case it checks its whole history again: in a
new process, after a save by another server, when what it checks on waking
differs from what it remembers, or when the process has 4,096 more recently
used cells to remember.

Nothing of this is stored with the cell. After restoring or editing the storage
of a cell under a running server, restart the server.

A hosted cell takes no checkpoint key: `NORN_CHECKPOINT_KEY` has no effect, and
the start log says so when it is set.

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

Answers that several connections share are kept in memory. Above 256 MiB for
the whole runner, the answers used least are dropped and read again when
needed. `NORN_LIVE_CACHE_MIB` sets another limit, from 1 to 65536. Answers that
open connections are following are always kept, so memory can go above the
limit.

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

The same archive holds `norn-homes`, the operator program for certificates and
forks. Extract it on the operator machine only.

The runner ships without function names. To see them in crash reports and
profiles, download `norn-cell-rivet.symbols.gz` from the same release, check it
with `sha256sum --check norn-cell-rivet.symbols.gz.sha256`, unpack it next to the
binary as `norn-cell-rivet.symbols` and then start the runner. A crash report
printed without the file can't be completed later, but a debugger can still use
the file with a core dump from the same build.

For a source build, run `cargo build --locked --release --bins`
inside `crates/norn-cell-rivet`. That workspace selects Rivet's SQLite library
and loads the VFS flags from its own `.cargo/config.toml`. On x86-64 Linux the
programs need glibc 2.36 or newer to start.

## Run a signed cell

Point `RIVET_ENDPOINT` at an existing engine pool. Use HTTPS outside isolated
local tests. The runner listens on `127.0.0.1:8787` by default. Set
`NORN_LISTEN` to choose another address. Setting just `PORT` listens on all
IPv4 interfaces.

Keep the engine on a private network that only its own instances, the runners and
operators can reach. Its token gives full access to every cell, so never hand it
to a browser or another client. Clients reach cells only through the runner, which
checks every request.

Set `NORN_JWT_ISSUER` and `NORN_JWKS_URL` together or configure
`NORN_OIDC_ISSUER` for discovery. The default `NORN_JWT_AUDIENCE` is
`norn-cell`. A signed request carries matching `norn.org` and `norn.env`
claims for the explicit `orgId` and `environmentId` query parameters.
`NORN_TENANT_ENVIRONMENTS` optionally restricts the runner to a comma-separated
list of exact environment IDs before actor lookup. `NORN_ALLOWED_ORIGINS`
lists the browser origins allowed by CORS.

`NORN_PSEUDONYM_SECRET_FILE` names a file with one line of 32 to 4096 printable
ASCII characters without spaces. With it, fields masked with a pseudonym show a
stable code; without it they stay hidden. Each organization and environment
gets its own codes. The file must be a regular file that only its owner can
access (such as mode 0600), owned by the user that runs the process, or the
runner doesn't start. A path that is itself a symbolic link is refused, and so
are mounted secrets that appear as links or belong to another user: copy such a
secret to a file of the runner's own user first. A different secret gives
different codes, so keep a copy. `norn serve --pseudonym-secret-file` takes the
same file.

New cells load the CLI foundation. Existing cells reopen their installed
definitions. Read the catalog at `GET /v1/definitions`. Plan tenant artifacts
at `POST /v1/cell/definitions:plan` and apply against the returned base version
at `POST /v1/cell/definitions:apply`. Submit `ids`, `input` and `idempotencyKey`
to `POST /v2/actions/{actionId}`. Use `/preflight` on that route to preview.
Object and view reads remain under `/v1`.

## Home certificates and forks

A copy of a cell's database holds the same timers and queued work as the cell.
To keep a copy from acting, a cell runs timers and sends work only while it
holds a certificate that names its own actor, organization, environment and
engine. Keys are kept outside the runner. Run `norn-homes` on an operator
machine, never beside the runner.

| Runner setting | Meaning |
| --- | --- |
| `NORN_HOME_DEPLOYMENT` | A name for this engine. Choose a new one after you restore or clone the whole engine, and never use a name twice. |
| `NORN_HOME_KEYS` | The base64 public key from `norn-homes SETTINGS key`, and during a key change the previous one after a comma. The first key is the current one. |
| `NORN_HOME_ENFORCED` | `true`: refuse to act without a certificate. The runner does not start without a name and a key. `false` or unset: a cell that has none acts as before, and no forks can be made. |

`SETTINGS` is a JSON file with `endpoint`, `deployment`, `signingKey` (32 random
bytes in base64) and optionally `namespace`, `token` and `askAgainMs`.

Introduce certificates in this order:

1. Set the name and the key on every runner and restart them.
2. Run `norn-homes SETTINGS watch` and leave it running. It certifies every
   cell and agent, and each new one within seconds.
3. When `norn-homes SETTINGS sweep` prints nothing, set `NORN_HOME_ENFORCED=true`.

With enforcement on, a new cell answers 503 until `watch` has certified it. A
runner that does not enforce certificates refuses to fork.

| Command | Result |
| --- | --- |
| `norn-homes SETTINGS fork ORG/ENV WORLD CREATOR [KEEP_UNTIL_MS]` | Makes a fork. `WORLD` is 32 random hex digits. Running it again returns the same fork. |
| `norn-homes SETTINGS list ORG/ENV` | Lists the cell's forks and their stage. |
| `norn-homes SETTINGS rehome OLD_DEPLOYMENT [ORG/ENV] [--apply]` | Gives cells from another deployment name a certificate for this one. Lists them first; `--apply` does it. |
| `norn-homes SETTINGS fence-work OPERATOR [ORG/ENV] [--apply]` | Takes every open connector command out of the hands of services until a person decides on it. Lists the cells first; `--apply` does it. |
| `norn-homes SETTINGS discard ORG/ENV WORLD` | Deletes a fork for good. Its `WORLD` cannot be used again. |

To change the signing key:

1. Update `norn-homes` first, then every runner.
2. Stop `watch`. Set `NORN_HOME_KEYS=NEW,OLD` on every runner and restart them.
3. Put the new key in `SETTINGS` and start `watch`. It signs every cell, agent and fork again.
4. Run `norn-homes SETTINGS sweep` until it reports nothing certified, finished or failed. Then set `NORN_HOME_KEYS=NEW`.

After you restore the whole engine from a backup:

1. Stop the original engine and its runners for good. A restored cell is the same as its original, so nothing else can tell them apart. Two that both hold certificates both run timers and send work.
2. Choose a new deployment name. Set it on every runner, together with `NORN_HOME_ENFORCED=true`, and in `SETTINGS` before any runner connects to the restored engine. Without enforcement, a cell without a certificate serves at once and can hand out work that was already done. Cells with an older certificate now refuse to act.
3. Run `norn-homes SETTINGS rehome OLD_DEPLOYMENT`, check the list, then run it again with `--apply`. A list with another old name needs one more run with that name.
4. Run `norn-homes SETTINGS fence-work OPERATOR --apply`. The backup is older than what services did since, so a connector command that looks open may be done already. `rehome --apply` fences the open commands of a cell before it gets its new certificate; this run also covers cells that never had one. Go on only when it reports no failed cell.
5. Start `watch`. It certifies cells that never had a certificate, and they begin to serve.
6. Settle the fenced commands. None is handed out until someone with the settle permission has checked it.

`rehome` with the current deployment name also brings back cells whose signing key was dropped too early. `sweep` and `watch` never replace a certificate from another deployment or an unknown key. A certificate that names another actor or namespace, or that can't be read, stays refused, so one cell's store can't be moved into another actor.

`watch` also finishes forks that were cut off half way and deletes those past
their keeping time. It asks an unchanged cell again every ten minutes
(`askAgainMs`), so a request whose client died early is finished within that time. It reports
copies nobody asked for, and forks whose source cell was deleted, and leaves them
in place. Keeping times are stored in the source, so a fork whose source is gone
stays until you discard it.
### Work in a fork

Send any request with the header `x-norn-world: WORLD` and your usual sign-in.
The fork asks main about you on every request. You see and do only what both
main's current rules and the fork's own rules allow, and nothing when main does
not answer. Live updates are not available in a fork.

To change definitions in a fork you need the right to change them in main, and
full read access to every record type main has saved records of. A refusal can
therefore show that a type you cannot read has had records. A type that
exists only in the fork can be read by people with that same full access.

An action that posts to a quantity ledger needs the same full read access in a
fork, and so does reading what it writes.

### Move a fork's time

A fork has its own clock. It starts at the time the fork was first opened and
moves only when someone asks, never with the real clock.

Send `POST /v1/cell/clock:advance` with `{"toMs"}` to the fork. Timers that come
due on the way run one at a time, in order, each at its own time. A timer's
write may set the next one. Repeat the same request until the answer says
`"done": true`. Without `toMs` the request only reads the clock.

- Nothing leaves the fork: no message is sent and no alarm is set.
- A timer that posts to a quantity ledger, or that is refused, is counted under
  `notRun` and tried once for each target time. Asking for the same time again
  does not try it again.
- Time never goes back. To stop early, send the fork's present time. The furthest
  time is ten years after the start. To go back, make a new fork.
- You need the right to change definitions in main and full read access, as for
  changing definitions in a fork. Only people with that same access can read what
  a timer wrote.

### Move tested definitions to a newer fork

A fork never takes in main's later records. To test against main as it is now,
make a new fork and send it `POST /v1/cell/definitions:rebase` with
`{"from": OLD_WORLD}`. The new fork installs the old fork's definitions in one
step. It copies no records.

- The new fork must start at the same point of main or a later one, and its
  definitions must not have been changed yet. Each fork can do this once.
- Asking again returns the same answer, even after the old fork is discarded.
  While the new fork is proposed to main, it is refused until main has decided.
- You need the right to change definitions and full read access in main. The old
  fork and the new one each check this again with your own sign-in.
- If the new definitions loosen a law, the answer names it. Send it again with
  `approvedLawChanges`, as for `definitions:apply`.
- Everyone who changed the definitions in the old fork still counts as their
  author and cannot approve their promotion.

### Promote a fork's definitions

Promotion copies definitions to main. Records stay in the fork.

| Request | What it does |
|---|---|
| `POST /v1/cell/definitions:propose` with `{"operation", "world"}` | Holds the fork still, plans its changes against main and returns the `terms`. Send it again after main changes to get new terms. |
| `POST /v1/cell/definitions:approve` with `{"operation", "terms"}` | Approves exactly those terms. |
| `POST /v1/cell/definitions:apply` with `{"operation"}` | Installs the approved change. Asking again returns the same answer. |
| `POST /v1/cell/definitions:abort` with `{"operation"}` | Withdraws the proposal. The fork can be changed again. |
| `POST /v1/cell/definitions:change` with `{"operation"}` | Shows the proposal. It has no `terms` when it needs a new review. |

`propose` also takes `artifacts` in place of `world`, for a change without a fork.

Once a cell has seen two people who may change definitions, every change needs
the approval of a second one. The approver cannot be the person who proposed it
or anyone who changed the definitions in the fork, and must have been known to
the cell before the proposal. This also applies to a direct `definitions:apply`.
To let one person work alone, propose `{"operation", "onePersonIsEnough": true}`.
That change always needs a second person's approval, so propose it once the cell
has seen that person.

If one of only two such people leaves, let another person who may change
definitions send one signed-in request. Then abort the open proposal, if there is
one, and propose the change under a new `operation`. That person can approve it.

A change proposed with a service key that names no responsible person has no known
author, so nobody can approve it.

If main's definitions, the records the change depends on, the people it would
shut out or the approval rule have changed since the review, `apply` writes nothing and answers
`defs.needs_fresh_review`.

## Erase a person's text

Text declared with `T.personal` is encrypted with one key per record. The key
lives in OpenBao's Transit engine, outside the cell. Deleting it makes every
copy of that text unreadable, in the cell, its forks, its exports and its
backups.

### Connect OpenBao

| Setting | Meaning |
|---|---|
| `NORN_OPENBAO_ADDR` | Address of OpenBao. It must use `https`, except on the same machine. |
| `NORN_OPENBAO_TOKEN_FILE` | File with the token. It is read for every call, so a renewed token is picked up. |
| `NORN_OPENBAO_BACKUPS_KEPT_DAYS` | How many days OpenBao's own backups are kept. |
| `NORN_OPENBAO_TRANSIT` | Path of the Transit engine. The default is `transit`. |
| `NORN_OPENBAO_CA` | Certificate of a private authority, in PEM form. |

Without `NORN_OPENBAO_ADDR`, the cell works as before and refuses personal text
with `personal.not_here`.

Give the token these rights and no others. Leave out `transit/encrypt`: nothing
uses it, and it can create a key by accident.

```hcl
path "transit/keys/*" { capabilities = ["create", "update", "read", "delete"] }
path "transit/datakey/plaintext/*" { capabilities = ["update"] }
path "transit/decrypt/*" { capabilities = ["update"] }
```

If OpenBao does not answer, requests with personal text get
`personal.keys_unavailable` and can be sent again. Everything else keeps working.

### Ask for an erasure

These requests need the right to manage storage and go to the live cell.

| Request | What it does |
|---|---|
| `POST /v1/cell/personal:erase` with `{"objectType", "record", "waitDays"}` | Hides the text at once and deletes its key after the wait, 7 to 14 days. |
| `POST /v1/cell/personal:keep` with `{"objectType", "record"}` | Stops the erasure during the wait and shows the text again. |
| `POST /v1/cell/personal:state` with `{"objectType", "record"}` | Tells how far it has come. |
| `POST /v1/cell/personal:recheck` | Looks for every ended key again, deletes it and dates it again. Nothing is called `erased` until that is done. Use it after the cell or OpenBao was restored. |

Once the cell has seen two people who may manage it, the person who asked for an
erasure cannot stop it alone. One person may have at most 100 erasures waiting;
someone else asks for more. A record that never held personal text has nothing to
hide, so its erasure starts at once and cannot be stopped.

| State | Meaning |
|---|---|
| `suspended` | The text is hidden. The key is deleted at `destroysAtMs`. |
| `destroying` | The wait is over and the key is being deleted. This can no longer be stopped. If `stuck` is filled, OpenBao gave no clear answer: look at OpenBao, then send `erase` again. |
| `destroyed` | The key is gone from OpenBao. A backup of OpenBao could still bring it back until `recoverableUntilMs`. |
| `erased` | That date has passed too, and the key was seen missing in the last day. No recheck is waiting. |

A record whose text was erased can still be used and edited. It can never hold
personal text again.

`erased` is only as true as `NORN_OPENBAO_BACKUPS_KEPT_DAYS`. If OpenBao's
backups are kept longer than stated, the key can come back after that date.

### After a restore

- **The cell was restored.** Stop the cell before restoring it and wait 10
  seconds before starting it. Send `personal:recheck`. Ask again for every erasure requested after that
  backup. Keys already deleted stay deleted; their text
  reads `missing` until the erasure is asked for again.
- **OpenBao was restored.** Stop the runners first. Start them after the restore,
  send `personal:recheck` to each cell and wait until no erasure is `destroying`
  before OpenBao's next backup. Keys made after that backup are lost, and so is
  the text they protect.
- **Both were restored to before an erasure.** Nothing in either of them can
  notice this. Keep the written requests outside both, and repeat them before
  people use the cell.
- **A copy of the cell for a drill** uses the same keys. Give it a token without
  `delete` and without `update` on `transit/keys/*`.

## RivetKit upgrades

RivetKit is pinned at `=3.1.6` (`RIVETKIT_VERSION` and `RIVETKIT_FORMAT` in `src/config.rs`). Every change to `rivetkit`, `rivetkit-core` or `sqlite-embedded` in `Cargo.lock` raises both numbers and appends one matching entry to `RIVETKIT_CHANNEL`; earlier entries never change (checked by `norn-gate rivetkit-channel --require-lock`). `RIVETKIT_FORMAT` is checked only in the source. It isn't written to a store, and Norn's `STORAGE_VERSION` stays separate. Stores opened with this version can't be opened by earlier RivetKit versions. Back up the store first. For hosted stores, restoring a complete copy of the stopped store folder from before the upgrade into an empty folder is the only way back.

## Not covered yet

- WebSocket hibernation.
- Streaming request bodies.
