# Review inbox

This desktop Exact example runs against one temporary, signed local cell. Use synthetic data only. It never needs a production account. Each launch starts a single-user session with two example perspectives. A page reload preserves submissions, stopping the server discards them. Example grants expire after eight hours. Keep the loopback server private.

## Run

Start with the client dependencies and CLI in [the pack guide](README.md). Run these commands from this directory. The exercises use a disposable signed cell and can run offline. The media prerequisites below are required for the journey check.

```sh
norn check --source . --foundation --strict-anchoring --forbid-structural-duplicates --format compact
bun journey-demo.ts
bun requests-demo.ts
bun search-demo.ts
```

On a build machine with Bun and the Exact Rust prerequisites, set `EXACT_CHECKOUT` to an expo/exact checkout at the revision pinned in [the Studio launcher](../../apps/studio/scripts/exact-studio.sh). Install the checkout dependencies and Studio fonts once. The build reuses Studio's Exact SpaceRail, navigation, app marks, tokens and fonts.

```sh
(cd "$EXACT_CHECKOUT" && bun install --frozen-lockfile)
(cd ../../apps/studio && bun install --frozen-lockfile --ignore-scripts)
./build-inbox.sh
bun serve.ts "${XDG_CACHE_HOME:-$HOME/.cache}/norn/lake-inbox/web"
```

Open [the local inbox](http://127.0.0.1:8793/). Use the bottom of the rail to switch spaces. Each remembers its pinned app, current page, selected item and unsent text while you switch.

- **My desk → New request** opens on a single message. Type `tim` and pick **Time off**, or use `@` to browse readable object types and inspect a record before inserting its label. Choose dates explicitly. Typing `time off` never fills in a weekend. The request and date phrases are highlighted as you type. The composer uses the example’s fixed Thursday evening in Cairo. Pick a weekend to put its dates into the message. Select the dates to restore the original words. Only Send request submits. A leave receipt means the request awaits approval. For support, try `I can’t sign in` and choose the impact. Submitted requests appear in History. There is no approval action here.
- **Operations → Reconciliation → New match** accepts a payment message. Try `Sent Ahmed 5k` for two matches, then `Sent Ahmed 5k for east site expenses` for one. Find match retains a draft and shows the available transfers in one column. Propose match stages evidence for review. It cannot accept a link or change a transfer.
- **Operations → Data lake** compares sources and proposed fields. Select a highlighted phrase or field to isolate its connection. From a payment message, Inspect in Data lake opens that same source. Try `Sent Ahmed 5k for the East or West site` to see both locations. A conflict requires a corrected message.

Request highlighting and the calendar run locally. After a short typing pause, the picker queries the signed host for admitted definitions and authorized object pages. Optional index hits are hints that require a fresh read of the same version. A missing index still allows paged reads. A partial response, a denial and an empty result are different states. Picking a label rechecks the session, grants and definition receipt. These reads create no observation and invoke no external model. Editing clears the selection. Save draft keeps an unclear request in the current space without a recipient. Corrections preserve the earlier observation. Identical trimmed drafts within one space reuse their observation.

Set up [the media tools](README.md#optional-local-media-exercise) before starting the server for the four file entries. Set `LAKE_PYTHON` to the environment's Python if it is not first on PATH. The generated images, rendered PDF, sampled video frames and synthesized speech are decoded locally when opened. The first PDF page and image show measured highlights where the exact word or consecutive words can be uniquely located in their OCR line. The fictional transfer PDF and payment screenshot include a currency, masked accounts and a reference. Their fee is separate from the amount sent. The original file is available beside the extracted fields. Audio and video have inline playback with timed excerpts. Run `bun journey-demo.ts --media` to exercise concurrent preview, file and classification reads. These excerpts are fallible. There is no upload route.

For optional live classification, supply `CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_API_TOKEN` and optionally `CF_AIG_GATEWAY_ID` in the server environment and append `--live` to the serve command. Opening an eligible built-in example automatically requests classification once per source revision. The Data lake email is eligible. Details shows whether the result came from the model or local rules. The grant binds the task catalog and exact text or generated attachment. The PDF uses its extracted text. Composed messages and candidate records stay local. Gateway credentials stay on the server. Model labels are advisory. Available actions depend on local rules, scoped candidates and a fresh selection check.

## Reuse the interface

Use [the shared review components](../../apps/studio/REVIEW.md) for other apps.
The inbox supplies its own signed session, visibility, sample generation and
actions. Its detail response groups the original, locations and fields
under `source` and the allowed alternatives under `choices.items`. The presenting
app clears its selection when the source or context changes.

## Submission and review

The requester starts a leave or support process with one stable observation ID. The submitted terms determine the receiving queue. The request contract checks the reference and the terms on every write. It records submission only. A reviewer can propose a match for a separate source but cannot submit or read the request. The requester cannot register a review target.

Use fresh sample cells. Before upgrading a persistent v1 installation, follow the [review data migration](README.md#upgrade-an-existing-review-cell) for observations, targets and evidence. Check existing request IDs for uniqueness and equality to their observation IDs, then validate routing and dates against the v2 request contract before changing writers. The sample never backfills an installed cell.

## Search boundary

The [search adapter](adapter/object-search.ts) takes a server resolver that supplies the authenticated member, tenant, organization, environment, session, effective grants, locale and a scoped transport. The local sample provides a separate identity for each perspective. Never derive an installed session’s authority from the client’s choice of space.

Labels and aliases on admitted, unmarked types, fields and options determine which pages to read first. Only authorized pages supply suggestions. The adapter ranks results again after removing masked or withheld fields. The optional hybrid index can improve ordering only after a same-version read and a local match. It cannot grant access. Each pass considers eight types with at most 50 records each. Sparse matches continue for up to two more passes. The UI shows five results at a time. Follow the continuation to cover the rest. No exhaustive global ranking is implied. A selection expires after five minutes, a session or scope change, a new definition receipt or a change to the selected record.

`bun search-demo.ts` exercises authorized reads, denied access, scope changes, disclosure changes and explicit submission with replay on the disposable signed cell. The optional index and injected failures in this check are simulated.

## Integration boundary

The server-side `journey` export takes the demo cell connection and an optional inference binding. Its local HTTP example accepts same-origin JSON POSTs. Use `/queue` with `["ops"]` or `["mine"]` to list one space, then `/desk` with `[ref]`. For `/change`, pass `[verb, ref, revision, value]`. The compose command uses `ops` or `mine` as ref, an empty revision and a text value. An explicit requester submission uses `["request", "mine", optionId, originalText]`. The server recomputes the allowed choices before retaining the message, then checks the observation and its current revision before submitting. Retrying the same choice returns its recorded receipt. A different choice on that submission is refused. Use `/advice` with `[ref, revision]` for classification. Confirm uses an option ID from the current detail. Refetch the returned ref for the outcome. Media reads require a same-origin request, a session-specific path and a current observation grant. The harness uses a common synthetic reviewer for scoped reads and proposals. Only the separate requester identity can submit leave or support requests. The space picker is a presentation control. A hosted shell must bind reads, queue visibility and writes to authenticated principals and grants on the server.

## Browser checks

Start a fresh local session with the media tools available. With the inbox in its default state, evaluate the expression printed by `bun browser-check.ts` in the browser, or pass the exported `checkInbox` to a browser test runner's `page.evaluate`. The check completes a phrase, selects and revises a date, switches to a support request and checks that drafts stay separate. It also compares a quoted and formatted amount, follows its source edge, opens a receipt, repeats selection, filters when the list is visible, isolates a field and restores highlights. It checks both ends of all three PDF connections within one CSS pixel. It makes no submissions. Run the server without `--live` for offline checks.

For browser timing, capture the composer input event, wait for the corresponding visible hint with nonzero layout height and sample the next animation frame. Alternate `tim` and `loc` in My desk. Use `sen` in Reconciliation. For live classification, start at source selection with Details instrumented and stop one frame after the classification appears. These are paint proxies. Report local highlighting, authorized lookup, provider calls, source decoding and click-to-result separately.
