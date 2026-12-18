# Review inbox

This desktop Exact example runs against one temporary, signed local cell. Use synthetic data only. It never needs a production account. Each launch starts a single-user session with two example perspectives. A page reload preserves submissions, stopping the server discards them. Example grants expire after eight hours. Keep the loopback server private.

## Run

Start with the client dependencies and CLI in [the pack guide](README.md). Run these commands from this directory. The first two exercises use a real cell without an inference service.

```sh
norn check --source src --org org_demo --env dev --format compact
bun journey-demo.ts
bun requests-demo.ts
```

On a build machine with Bun and the Exact Rust prerequisites, set `EXACT_CHECKOUT` to an expo/exact checkout at the revision pinned in [the Studio launcher](../../apps/studio/scripts/exact-studio.sh). Install the checkout dependencies and Studio fonts once. The build reuses Studio's Exact SpaceRail, navigation, app marks, tokens and fonts.

```sh
(cd "$EXACT_CHECKOUT" && bun install --frozen-lockfile)
(cd ../../apps/studio && bun install --frozen-lockfile --ignore-scripts)
./build-inbox.sh
bun serve.ts "${XDG_CACHE_HOME:-$HOME/.cache}/norn/lake-inbox/web"
```

Open [the local inbox](http://127.0.0.1:8793/). Use the bottom of the rail to switch spaces. Each remembers its pinned app, current page, selected item and unsent text while you switch.

- In **Operations**, open the email and select a highlighted phrase or transfer field to isolate its connection. Try `Sent Ahmed 5k` for two matches, then `Sent Ahmed 5k for east site expenses` for one. Selecting a candidate and proposing it stages review evidence. Neither step accepts a link or changes a transfer. Try `Sent Ahmed 5k for the East or West site` to see both mentions highlighted. A conflict requires a corrected message before a proposal is possible.
- In **My desk**, type `tim`, choose the completion and add ` next weekend`. The two calendar options use a fixed Thursday evening in Cairo. Pick the dates and submit. The receipt confirms a request awaiting approval. For a ticket, try `All customers are locked out` and choose the priority. Submitted requests appear in History. There is no approval action here.

Unclear requests stay in the current space without a recipient. Corrections preserve the earlier observation. Identical trimmed drafts within a space reuse their observation.

Set up [the media tools](README.md#optional-local-media-exercise) before starting the server for the four file entries. Set `LAKE_PYTHON` to the environment's Python if it is not first on PATH. The generated images, rendered PDF, sampled video frames and synthesized speech are decoded locally when opened. The first PDF page and image show measured highlights where an OCR word can be uniquely located in its line. The original file is available beside the extracted fields. Audio and video have inline playback with timed excerpts. Run `bun journey-demo.ts --media` to exercise concurrent preview, file and classification reads. These excerpts are fallible. There is no upload route.

For optional live classification, supply `CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_API_TOKEN` and optionally `CF_AIG_GATEWAY_ID` in the server environment and append `--live` to the serve command. Opening an eligible built-in example automatically requests classification once per source revision. The initial email is eligible. Details shows whether the result came from the model or local rules. The grant binds the task catalog and exact text or generated attachment. The PDF uses its extracted text. Composed messages and candidate records stay local. Gateway credentials stay on the server. Model labels are advisory. Available actions depend on local rules, scoped candidates and a fresh selection check.

## Reuse the interface

Use [the shared review components](../../apps/studio/REVIEW.md) for other apps.
The inbox supplies its own signed session, visibility, sample generation and
actions. Its detail response groups the original, locations and fields
under `source` and the allowed alternatives under `choices.items`. The presenting
app clears its selection when the source or context changes.

## Integration boundary

The server-side `journey` export takes the demo cell connection and an optional inference binding. Its local HTTP example accepts same-origin JSON POSTs. Use `/queue` with `["ops"]` or `["mine"]` to list one space, then `/desk` with `[ref]`. For `/change`, pass `[verb, ref, revision, value]`. Compose uses `ops` or `mine` as ref, an empty revision and a text value. Use `/advice` with `[ref, revision]` for classification. Confirm uses an option ID from the current detail. Refetch the returned ref for the outcome. Media reads require a same-origin request, a session-specific path and a current observation grant. The harness uses a common synthetic reviewer for scoped reads and proposals. Only the separate requester identity can submit leave or support requests. The space picker is a presentation control. A hosted shell must bind reads, queue visibility and writes to authenticated principals and grants on the server.

## Browser checks

Start a fresh local session with the media tools available. With the inbox in its default state, evaluate the expression printed by `bun browser-check.ts` in the browser, or pass the exported `checkInbox` to a browser test runner's `page.evaluate`. The check compares a quoted and formatted amount, follows its source edge, opens a receipt, repeats selection, filters when the list is visible, isolates a field, restores highlights and selects a date in My desk before returning. It checks both ends of all three PDF connections within one CSS pixel. It makes no submissions. Run the server without `--live` for offline checks.

For browser timing, capture the composer input event, wait for the corresponding visible hint with nonzero layout height and sample the next animation frame. Alternate `tim`, `sen` and `loc` in a visible tab. For live classification, start at source selection with Details instrumented and stop one frame after the classification appears. These are paint proxies. Report local completion, provider calls, source decoding and click-to-result separately.
