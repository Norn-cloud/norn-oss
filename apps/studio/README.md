# Exact Studio

Studio uses Exact contracts for the shell, lists and Ontology. Switch between Object types and Map in Ontology to explore the same selection.
[Forma](exact/app.forma) defines the theme. [Typed screen definitions](exact/screens.ts)
compose registered components and readings. The preview can change these compositions
without rebuilding. New components, bindings and shell code require a new build.

[Compose a review](REVIEW.md) with the shared source map, search, decisions and
composer. Installed apps share these controls in Studio. Renderer maintainers
can stage the same files for a new binding.

In Ontology, Relationships shows links between types. Mappings shows how a source
field can populate a field on that type. Open a record and choose Lineage to
inspect a specific value. On a host with record history, Studio reads the latest
32 revisions and checks that the head matches the selected version. Reopen a
changed record to see the new version. A reported source applies only to the
fields it declares at that change. A later edit with no declaration clears that
attribution. When a change predates the window, its origin is unknown.

**Cross-page links** opens a map of links whose endpoints fall on different
pages. At a one-node limit use Relationships to inspect links to another type.
The map uses only types and links visible in the selected workspace.
The [ERPNext](https://frappe.io/erpnext), [Shopify](https://www.shopify.com/brand-assets)
and [Odoo](https://odoocdn.com/openerp_website/static/src/img/assets/svg/odoo_logo.svg)
marks identify declared source systems. They do not indicate sync status.

## Work and Studio

[Shared pages](WORK.md#give-another-team-a-page-over-the-same-records) use existing records and permissions. [Design files](WORK.md#reuse-an-app) start a new draft without records or assignments.

Maintaining the system is work too. A collector can resolve one payment. A maintainer can set a limit for future allocations. The same person can do both when authorized. Studio provides the tools for inspecting definitions and reviewing changes. A workspace title or a navigation choice never grants a business action. The installed definition and the person’s assignments determine which records and actions are available.

## Open Work

Sign in with an existing Norn account and choose a workspace. **My work** opens assigned tasks. **Studio apps** opens the editor for authorized authors. [Add an app](WORK.md#add-an-app-from-a-pack), [share a company object](WORK.md#decide-what-the-app-should-show) or [configure finance permissions](WORK.md#configure-the-finance-templates-in-studio). Apps use the shared renderer and one company ontology per workspace.

The [operator guide](WORK-HOST.md#hosted-workspace-setup) describes the source packs, account mount and initial authoring access. The [local sample](WORK-HOST.md#start-with-synthetic-data) uses isolated fictional accounts.

Use `bun run verify:work` for a signed journey against a fresh local cell, including a simulated account service, refused changes and restart recovery. Use `bun run check:authoring` for editor and draft checks and `bun run verify:authoring` for native scenarios, publication, access changes and recovery. These checks use the native `norn` on PATH. `check:authoring` also compiles the Work screen, so it needs `EXACT_CHECKOUT` set to a checkout of the pinned Exact revision and that revision’s prebuilt tools, installed with `scripts/tools/install-exact.py` from the repository root.

## Work with installed views

Open **Work → Views** to see views admitted in the current workspace. Select a row to inspect its fields or reopen it from a direct link. A link identifies a selection and confers no permission. The shell checks the account and installed definitions again before returning the row. When its contents change, reopen the updated record.

The [report reconciliation pack](packs/report-reconciliation/README.md) adds an evidence review, independent decisions and linked corrections. It uses the existing signed workspace. The pack's typed definitions are editable without a separate frontend or login.

## Optional workspace tools

Navigation, direct reads and agent discovery use the available workspace
sources. A signed-in workspace needs an admitted catalog for Ontology,
Mappings and Views. Search in Views and the space rail uses that catalog
locally. Opening a result checks the workspace and catalog revision again.
Orders needs both purchasing summaries and a complete set of at most 200
matching orders for detail. Saved dashboards and Automations need their
respective host contracts and catalogs. Connectors needs an HTTPS gateway.
Managing accounts also requires a current connection.

The account service may opt a signed-in workspace into more controls through
the following boolean fields under `studioFeatures` in `/api/me`. Omitting them keeps
those controls off. Changing the selection invalidates the workspace pin.
The cell and gateway still enforce grants for each request.

| Field | Enables |
| --- | --- |
| `recordAssistant` | Ask for a supported record summary |
| `dashboardDrafts` | Propose a dashboard from that summary when the assistant is enabled |
| `browserTools` | Offer tools for currently available pages to the browser agent |

## Try a screen

Run from this directory with Bun and a native Norn CLI that supports v2 actions.
Use an empty preview directory for the first apply.

```sh
bun install --frozen-lockfile --ignore-scripts
export EXACT_PREVIEW_HOME="$(mktemp -d)"
bun run ui check exact/orders.screen.ts
bun run ui apply exact/orders.screen.ts 0
bun run ui inspect
bun run ui source receivables
bun run ui verify
```

The last argument to apply is the expected revision. A first apply creates revision 1.
The CLI parses a restricted TypeScript expression tree. It rejects arbitrary execution.
The local preview stores revisions in SQLite and uses Loro for document edits.
Keep the preview directory private. It can contain local cell data.

Use the [purchase order dashboard](exact/orders.screen.ts) as the starting point for an
agent edit. Studio imports the authoring SDK from `../../tools/norn-ts` at
install time. Keep that directory in source archives used to build the preview.

```ts
import { Norn } from "@norn/authoring/v2"
import { Order } from "./purchasing.norn.ts"
import { UI } from "./screens.ts"

export default Norn.page({
  id: "receivables",
  title: "Receivables",
  source: Order,
  accent: "norn",
  view: [UI.metrics("received", "due"), UI.chart(), UI.orders("open")],
})
```

The composer emits the same syntax. The Studio CLI parses these three imports
as references without loading user modules. The SDK uses Effect Schema to
check the page data. Studio binds `Order` to the admitted purchasing definition,
checks the registered components and passes the plan to the native screen action.
This first adapter supports purchase order dashboards. Use `bun run ui check`
for page files. Reserve `norn compile` for the underlying domain and UI packs.
Existing `screen()` sources and literal OpenUI use the same plan and admission.
Partial output and dynamic properties are refused.

The same commands accept a literal OpenUI file. For example, save this as
`receipts.openui` outside the source tree.

```text
root = Screen("receipts","Receipt review","indigo",[
  Heading("Collections"),
  Columns(Metrics(["received"]),Metrics(["due"])),
  Note("Review flagged orders before contacting buyers."),
  Table("orders","flagged"),
  Review()
])
```

With a live preview, `bun run ui preview /path/to/receipts.openui` proposes a new
dashboard for review. Each accepted draft reserves its ID and one of the 24 slots
in the shared SQLite catalog. Save or discard it in the app. A preview restart or
build change clears pending drafts and releases their slots. After an abrupt exit,
restart the preview to release stale reservations. To skip preview, use
`bun run ui apply /path/to/receipts.openui 0` directly. The saved URL is `/dashboards/receipts`. Use the current revision
on the next apply. A stale apply fails. Merge uses retained Loro history and checks
the combined result before writing. The most recent 32 source revisions are retained.
The stream sends complete admitted screen projections. This is a local authoring loop.
A source-only edit advances the revision. Replaying the same source returns the
current revision. The dashboard catalog works without the optional purchasing cell.
Order-dependent blocks report unavailable until purchasing responds.

If a saved projection or definition pin fails admission, the preview omits only
that screen. `bun run ui inspect` lists its ID and revision as unavailable.
`bun run ui verify` still fails on any incompatible entry. Review a replacement
file with the same screen ID and run `bun run ui recover FILE REV` at the reported
revision. Recovery requires fresh admission and starts a new merge history.
Older bases cannot be merged into the recovered screen.

## Run the preview

Set EXACT_CHECKOUT to a checkout of
[Expo Exact](https://github.com/expo/exact/tree/bd65cc14719c60eec5823098dd8f2d532248ff55)
at that revision. Install its dependencies with `bun install --frozen-lockfile`
in that checkout. To use the installed web tools without Cargo, set
`EXACT_STUDIO_PREBUILT_ONLY=1`. Studio checks all seven products in the same
`bun scripts/tools.mjs keep` set against the pinned SDK sources, the recorded
web metadata and file digests before staging. Install that set from a trusted
build host or see [docs/exact-tools.md](../../docs/exact-tools.md) to install
the pinned Linux web tool set into Exact’s standard tool cache. A missing or
mismatched product stops the command.

This mode covers staging, preview packaging, checks, proofs and the Work
and Studio web packages. The live design server requires Cargo. Use the
packaged preview for local use. Without this option, preview packaging
prefers the same complete cache and falls back to the pinned Rust toolchain
on a build host. Native preparation is separate. Run
`bun scripts/check-studio-tools.ts` to exercise the missing-cache refusals
against the pinned checkout with a disposable home. Pass the directory of a
trusted installed set as its only argument to exercise fresh and repeated
staging alongside a newer set for a different revision. Studio selects a
complete match, isolates the tools for each invocation, and creates the
web project without probing native build prerequisites.

```sh
bun run stage
bun run pack:preview
bun run ui enable-cell
bun run live
```

Stage prints the generated project path. Packing builds the web host and contract reader.
The optional enable-cell step checks local definitions and seeds synthetic orders.
Open [Studio](http://127.0.0.1:8765/studio) or [Work](http://127.0.0.1:8765/).
Use the same preview directory for the server and CLI. Keep this development service on loopback.

Use Exact routes to link to a list, a record or a Studio tool. Examples include
`/operations/Orders`, `/orders/ORD-1045`, `/studio/Mappings` and `/studio/Ontology`.
The shell keeps each space's sidebar outside page content. Once a tab reaches
24 retained entries, the next page selection opens its declared route chain.
Opening an order pushes a detail entry so Back can return to the originating list.

For a web build, run `EXACT_STUDIO_ORIGIN=https://studio.example.org bun run build`
with your own HTTPS origin. The output in `dist/exact` needs a same-origin authenticated
backend. Serve the existing account sign-in page at `/` for signed-out visits. The client hands sign-in to that page and resumes in the original tab. The build excludes the preview's recorded explorer catalog.

## Browser agents

The [agent catalog](../../packs/studio-ui/exact/agents.norn.ts) constrains each
tool’s source, effect, inputs and audience. Studio runs native Norn admission
and projects that decision into Exact declarations, web intents and a scoped
remote catalog. Page discovery follows the installed sources and session.
A new capability needs an admitted binding and a matching handler.

The local preview and opted-in workspaces register tools on
`document.modelContext`. The pinned W3C polyfill
loads from the same origin before the app and leaves a native implementation
intact. Use HTTPS or localhost. A compatible agent or client bridge is still
needed. The tools share the page’s navigation, object catalog and order book.
Discovery follows the current session, applets and dashboard stream. Navigation
accepts only a listed ID. Changing account, opening preferences or signing out
withdraws the tools. The browser supplies the agent.

| Tool | Scope |
| --- | --- |
| `norn_pages` | List current destinations across both spaces |
| `norn_open_page` | Open one of those destinations |
| `norn_order_metrics` | Read connected order totals, receipts, outstanding balances and open count |
| `norn_search_types` | Find matching IDs in Ontology |
| `norn_type_detail` | Read field counts and visible incoming and outgoing links there |
| `norn_dashboard` | Inspect a local dashboard layout in the preview pack |
| `norn_preview_page` | Stage a new or replacement page in the preview pack |

For a local trial, open the packed preview and ask a WebMCP agent to list
pages, preview the example above at the listed revision (0 for a new page) and open the returned
`dashboard-receivables` destination. Look over the draft and choose **Save page**.
To change it, send the complete revised declaration with the same source ID
and the listed revision. **Discard** restores the saved version. **Apply update**
commits the reviewed source and decision together. A stale revision or ticket
fails. Neither save nor business mutations are exposed as browser tools.
The hosted build omits both draft tools. To inspect an ontology, call
`norn_open_page` with destination `Ontology`, discover the tools again, then
call `norn_search_types` with a query and pass one returned ID as `type` to
`norn_type_detail`. Leaving the explorer withdraws both readers.

## Headless agents

`bun run build` emits a separate server module in `dist/studio-mcp.js`.
`bun run build:mcp` produces just that module from the admitted UI. Keep it
outside the static asset directory. In the authenticated MCP gateway, import
its default export as `withStudioTools` and supply `withStudioTools(host)`
as the host binding for the existing OAuth handler. The handler must verify
the grant and current membership and mint a scoped host bearer on every request.
The adapter accepts internally forwarded POST requests for
`https://norn-host/v1/mcp` with one orgId and environmentId. Keep the public
endpoint on the OAuth gateway.

The adapter checks the cell's authorized tools and admitted definitions before
a Studio call and confirms both before returning the result. It adds the session
page directory and two ontology readers to a single native catalog of up to 100
tools. A larger native catalog or name collision preserves native discovery and
refuses Studio calls. Purchasing metrics require matching installed views.
The page directory checks purchasing totals without fetching order rows.
Cursors bind to the workspace, native catalog and installation revision.
The remote interface cannot drive a browser tab, preview drafts, save pages or
grant business permissions.

### Executor sessions

To offer six tools on the same endpoint, construct the emitted adapter once
with `withStudioTools(host, resolveBoard, options)`. Set `options.principal(request)`
to return the authenticated principal's stable ID. Keep the adapter scoped to
one trusted gateway. Forward the `catalogDigest` from `tools/list` in the
parameters of each `tools/call`. Rediscover on a stale digest.

- `skills` lists visible operations by app and reads a named operation.
  `search` returns paths and compact input summaries. Pass selected paths to
  `describe` for schemas and confirmation requirements.
- `call` takes one `{path, input}` or up to 16 in `calls`. Independent reads
  overlap and results stay in input order. A write pauses the batch.
- `execute` interprets a bounded JavaScript subset with local constants, JSON
  literals, property reads, numeric operators, comparisons, awaited tool calls,
  and array methods. Loops, imports, host globals and dynamic code are unavailable.
  Programs have up to 10 seconds, 32 calls and 64 KiB of output.

```js
const found = await tools.search({query: "pages"})
const details = await tools.describe({paths: [found.results[0].path]})
const directory = await tools.studio.pages({})
return {tool: details.tools[0].path, pages: directory.pages.slice(0, 3)}
```

The optional `options.connectors(request, path, init)` binding routes scoped
connection checks to the authenticated Studio gateway. Only connected commands
declared by an admitted, authorized action get connector paths. Calling a
connector path submits the underlying action with its regular IDs and input.
The cell dispatches the declared command through its outbox. Account credentials
stay with the gateway.

For writes, bind `options.inbox.publish(request, proposal)` to present the exact
pending call for human review, `lookup(request, proposalId)` to read its trusted
Studio confirmation block, and `cancel(request, proposalId)` to withdraw it.
Without the inbox binding, writes fail closed. Use `resume` with the pause ID,
decision and human receipt for approval. Declining requires no receipt.
Pauses are single-use and bound to the caller, workspace and catalog. Route
resumes to the same adapter instance. It holds up to 64 continuations for ten
minutes each. Restarting it invalidates pending IDs. Check prior receipts before
starting a replacement program.

### Room bots

A gateway can enable board tools with `withStudioTools(host, resolveBoard)` in
the emitted module. Without this binding the board tools stay off. Resolve the
authenticated request to one installation ID and a `StudioBots` instance.
Never take the installation or principal from tool arguments. Use a
`StudioBoard` backed by one shared SQLite database for the selected organization,
environment and room. Only bind rooms where the actor can read every thread.

Supply a server-side resolver to `new StudioBots(board, resolveAccess)`.
It must read the current installation, room policy, actor authority and native
catalog digest on each invocation. For personal bots it must also look up the
active delegation grant for that person and installation. Workspace bots need
an approved service identity. Advance the installation revision on rebinding.
Background workers receive a projected event and delivery key. They need no
browser credential. Keep the database, resolvers and connector credentials
inside the gateway.

### Rivet watcher workers

Pass `{endpoint, token, reviewer}` as the fourth argument to
`new StudioBoard(db, room, Date.now, options)` to run `StudioBots.run` and
`StudioBots.wake` against the agent actor. Use the HTTPS origin of the Rivet
router. HTTP is allowed on loopback for tests. The host supplies a fresh
scoped JWT through `token(installation)` on every call. Register the agent
with `board.agents.register(id, mode)` and use the returned revision as the
installation revision string. Personal installations use the JWT subject
and the same delegation ID in both systems.

Workers need claim and proposal permissions. A long-running `run` callback
can await its third argument to renew the lease. Keep the delivery key for
`board.agentProposal(key)`. The host must resolve the currently authorized
human reviewer for the room and thread in `reviewer(scope, thread)`, returning
`{kind:"human", subject}` or `undefined`. After confirmation, pass the
authenticated confirming subject to `bots.approveAgent(key, confirmedBy)`.
It must match the current reviewer before and after the receipt replay.
Approval appends one reply to the Studio board. Business actions and fork
merges still require their own reviewed flows.

SQLite stores the watched messages, pending submissions and reviews. The
actor owns leases and dispatch attempts. Each board queues deliveries by
thread. Workers request fresh leases and release them after each delivery.
Failed jobs wait 30 seconds before returning to the local queue. Reopen the
same database to retry a lost submission response. Endpoint errors refuse
work. Omit the fourth argument for standalone SQLite leases and synchronous
board tools.

### Standalone board tools

Use the `catalogDigest` from `tools/list` as `params.catalogDigest` on board
calls. Every tool requires `room` and `thread`. A stale digest requires fresh
discovery. The gateway checks the catalog again before granting a lease or
recording a proposal.

| Tool | Result |
| --- | --- |
| `norn_board_read` | First 100 messages. Author fields require activity access. |
| `norn_board_wait` | First reply after message ID `after`, or null after ten seconds. |
| `norn_board_claim` | Exclusive five-minute lease. Renewals and handoffs replace the lease token. |
| `norn_board_proposal` | Review receipt for `text`, replayable with the same `operation` ID. |

Proposals require a separate human decision through the existing reviewed
action flow. No board tool submits a business action. To expose the same tools
in an opted-in tab, import `registerBoardTools` from the Studio package's
`./board-tools` export. Pass `document.modelContext`, an authenticated transport,
the current browser tools flag and a session abort signal. The transport's
`list(cursor, signal)` returns the discovery result and
`call(name, args, catalogDigest, signal)` forwards a tool call. Abort on
workspace change, sign-out or opt-out to withdraw the registrations.

Register a room or thread watcher with
`board.tail({installation, revision, thread})`. Omit `thread` for the whole room.
Posts and replies enqueue matching jobs in the message transaction. On event
delivery call `bots.wake(message.id, execute)`. Recover undelivered jobs with
`board.pending()` and `bots.run(job, executeJob)`. Failed jobs become eligible
again after 30 seconds. Recovery selects the oldest eligible jobs first.
The worker returns proposed text. Successful completion and the proposal share
one transaction. A crash or expired job lease can repeat computation, so use
the supplied delivery key for external deduplication.

Use `board.sync(target, update)` on authenticated connector input. Targets
identify a channel, ticket or pull request. Increasing revisions replace root
status labels. A stable reply ID deduplicates inbound comments. Only call
`board.forward(id, gateway)` after authorizing an outbound reply. The gateway
must deduplicate sends by target and reply ID and supply its own credentials.

## Exercise a release review

With a current native CLI on the path, run these checks from the Studio directory. They use synthetic inputs and disposable signed cells on loopback.

```sh
bun scripts/check-studio-impact-shell.ts
bun scripts/check-studio-impact-replay.ts
bun scripts/check-studio-impact-replay.ts --reviewed --release
```

The [signed release flow](WORK.md#preview-a-change) covers a new mapping, withheld evidence, stale review, restart and policy changes. The replay compares holiday hours against saved inputs and a signed calendar. `--reviewed` additionally changes a calendar entry after inspection and exercises stale apply in a disposable cell. Only `--release` runs the separate simulated listing update. It requires snapshot support, rechecks the signed source before each attempt and runs before the stale-input test. Its local adapter checks authority, revision, receipt replay after restart and readback of untouched fields. These checks do not require a provider account.

## Checks and boundaries

Run `bun run check:hygiene` to find unused production dependencies and exported values in the static import graph of `exact/app.ts` with no Studio consumers. It counts imports from tests, treats namespace and literal dynamic imports conservatively, and excludes public entry points. Check generated bindings and consumers outside Studio before removing a flagged export.

### Token and native surface gates

`bun run check:ui` checks the sources. Pass a build directory to check a compiled workspace too. The same gates run in `check-exact-ui.ts`, `check-studio-surfaces.ts`, `check-work-package.ts`, every web build in `exact-studio.sh`, each `work.js` command and the pull request checks. They need no option to run, and they refuse by default.

- **Tokens.** `exact/app.forma` is the only source of colours, shadows, radii, fonts and icons. Contracts, overlay styles, drawings and compiled files cannot use a raw colour, an undeclared token or variable, or a raster icon. An overlay names a token as `var(--x-ink-primary)`, the variable Exact exports for `ink.primary`. Declare brand marks and evidence samples in `ui-policy.json`. Numeric pixel values in contracts remain under the separate `ui-budget.json` limit.
- **Native surfaces.** `exact/studio-native-surfaces.ts` lists the components, pages, tools and controls of the ontology graph, mappings, workflows, rules, analytics and security. Each must be mounted from `App`, listed in navigation and present in the compiled plan. The gate does not judge how a mounted surface looks.

An audited exception needs `--allow-unverified-ui-tokens` or `--allow-omitted-studio-surfaces=ontology,rules`. Each accepted finding is printed. A Work package records its exceptions in `release.json`, and `work.js` prints them again on every command.

`ui-runtime.json` holds the colours and variables of the pinned Exact revision. After changing that revision, run `bun scripts/studio-ui-runtime.ts EXACT_CHECKOUT`.

```sh
bun run test
bun run check
CHROME=/path/to/chromium bun run proof
```

The first command builds the Work package outside the project, then runs every test. It accepts `bun test` filters and options.
Without that package, `bun test` fails its packaged Work test.
The next two build the web target and exercise Exact contract scenarios and browser flows.
Run them separately with the preview stopped.

[Presentation limits](exact/cardinality.ts) apply when staging the project.
The corresponding ceilings reject oversized settings.

| Setting | Default | Ceiling |
| --- | ---: | ---: |
| NORN_UI_MAX_PILLS | 4 | 6 |
| NORN_UI_MAX_KPI_CARDS | 4 | 6 |
| NORN_UI_PREVIEW_ROWS | 6 | 24 |
| NORN_UI_GRAPH_NODES | 60 | 200 |

The [Studio UI pack](../../packs/studio-ui) defines the shell, explorer, host
operations, preferences and screen changes. Run
`norn check --source packs/studio-ui --foundation --strict-anchoring --forbid-structural-duplicates`
from the repository root to check them together. Studio also checks the pack
automatically before generating the Exact contract and on preview activation.
The pack enforces 122 structural invariants, including 15 [control rules](../../packs/studio-ui/exact/controls.norn.ts).
Studio checks segment radii, padding and target sizes before accepting a theme.
Browser scenarios supply interaction evidence from the rendered controls. They
check which panel opened, whether the subject was preserved, and whether every
choice was reachable. These scenarios sample the tested viewports. A successful
theme check alone gives no evidence about clicks in a running browser.

The v2 Studio definitions share one domain. Compile the entire `exact/` source
directory in the pack. Each revision implements `canon.Catalog`. The adapter
passes the digest of the submitted facts as both `ids.change` and `input.id`.
The native action derives the catalog code and label. Regenerate packed previews
when the policy pin changes. Migrate any persisted revisions to include the ID,
code and label before changing their definitions.

The shell groups two registered spaces, eight applets and fourteen routes.
The native actions check audience, data source, presentation and summary bindings.
The adapter checks unique route IDs and complete renderer coverage, then lowers
route and settings slots into Exact. The explorer uses the admitted grouping,
palette, selection policy and graph window. Exact owns rendering and interaction.
The host checks each operation's surface, arity and argument types before dispatch.
These checks run locally and do not install anything into a tenant cell.

The [screen authoring checks](scripts/screen-admission.ts) compile the trusted local
definitions and pass their artifacts through the generic Norn checker. They inspect
the compiled object, aggregate, policy and action bindings used by the local examples.
The application also checks actual reads against their aggregates. A local designer
role performs [studio.admit](../../packs/studio-ui/exact/screen-change.norn.ts) in an isolated in-memory
cell. Each request carries the title, accent, ordered components, column placement,
labels, bindings, filters, screen digest, definition pins and revision transition.
The native action writes these typed fields to a ScreenChange object. Studio
reconstructs the plan from its output and requires an exact round trip. Built-in
overview generation, previews, saves, merges and reopening all run this admission
automatically. Exact renders the resulting plan. Local admission only authorizes
the preview change.
SQLite stores the current decision, screen and Loro source in one transaction.
On reopening, the preview checks that the source reproduces the saved screen and
runs the rules again. An older screen without a saved decision gets a fresh check
and is marked unrecorded in the verification report.

`bun run ui verify` checks the built-in layouts, example files and saved revisions.
It also runs these independent checks.

- **Runtime enforcement.** The [23 native screen invariants](../../packs/studio-ui/exact/screen-change.norn.ts)
  require a single revision advance, a current or merged base within the 32 retained
  revisions, a bounded metric width, matching table and collection counts, matching
  tile and metric counts, and a leading drawer when present. They check column
  pairs, labels, filters, component counts and unique metric bindings across rows.
  The adapter compares metric identifiers in order. The [354 native action cases](scripts/check-screen-changes.ts)
  check successes, individual refusal codes, input bounds and access denial.
- **Exhaustive finite exploration.** The [explorer](scripts/explore-screens.ts)
  starts empty and follows 21 events until there are no new states. It tracks three
  named pages, ordered drafts, current and stale ticket classes, and the number of
  other saved pages up to capacity 24. It includes refresh, restart and competing
  saves that respect reserved slots. A separate trace retries a previously issued
  ticket after dismissal and replacement. It compares the [live preview rules](scripts/screen-state.ts) to independent
  expectations and returns a shortest failing trace. Other pages can consume slots
  but have no identity in this model. Restart clears pending drafts by construction.
- **Bounded checks.** Revision decisions cover parents 0–35 and both upper
  boundaries, including missing snapshots and retries. The presentation matrix
  crosses eight views with scalar, collection and fixed sizes 0–200 plus the
  maximum safe integer under all 36 pill and card limit pairs. The layout check
  uses every ordered subset of the four metrics, all contiguous row partitions,
  adjacent two-column groupings and card limits 1–6 in a fixed surrounding page.

These checks do not enumerate arbitrary screen programs, concurrent database
schedules or browser states. A fresh cell issues a new evaluation receipt and
cannot authenticate a previous local database. Saved screens from the preceding three-law and seven-law policies
can be rechecked under the new rules when their domain pins still match. The
report marks this as `policyChanged` and leaves the original decision intact.

The screen adapter checks layout structure and binding names. The kernel checks the
supplied change facts. It does not interpret Exact markup, establish visual quality,
or grant access to data. The host must authorize every read and action.
Studio uses the [generic checker](../../crates/norn-checker/src/envelope/mod.rs)
on ordinary objects, actions and access policies. It does not submit widget
artifacts to a separate UI checker. The surrounding Exact shell and other
handwritten routes remain outside the checked dashboard composition model.
The runtime checks and finite exploration do not constitute a formal proof.
