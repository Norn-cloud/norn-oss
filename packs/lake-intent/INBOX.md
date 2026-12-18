# Review inbox

This desktop Exact example runs against one temporary, signed local cell. Use synthetic data only. It never needs a production account. Each launch starts a new session as the example reviewer. A page reload preserves submissions, stopping the server discards them. Example grants expire after eight hours. Keep the loopback server private.

## Run

Start with the client dependencies and CLI in [the pack guide](README.md). Run these commands from this directory. The first two exercises use a real cell without an inference service.

```sh
norn check --source src --org org_demo --env dev --format compact
bun journey-demo.ts
bun requests-demo.ts
```

On a build machine with Bun and the Exact Rust prerequisites, set `EXACT_CHECKOUT` to an expo/exact checkout at the revision pinned in [the Studio launcher](../../apps/studio/scripts/exact-studio.sh). Install the checkout dependencies and Studio fonts once. The build reuses Studio's theme, fonts and mark.

```sh
(cd "$EXACT_CHECKOUT" && bun install --frozen-lockfile)
(cd ../../apps/studio && bun install --frozen-lockfile --ignore-scripts)
./build-inbox.sh
bun serve.ts "${XDG_CACHE_HOME:-$HOME/.cache}/norn/lake-inbox/web"
```

Open [the local inbox](http://127.0.0.1:8793/). Type `tim`, choose the completion and add ` next weekend`. The two calendar options use a fixed Thursday evening in Cairo. Pick the dates and submit. The receipt confirms a request awaiting approval. Try `Sent Ahmed 5k` for two matches, then `Sent Ahmed 5k for east site expenses` for one. Selecting a candidate and proposing it stages review evidence. Neither step accepts the link or updates a transfer. For a ticket, try `All customers are locked out` and choose the priority. An ambiguous intent or insufficient detail needs another message. Corrections preserve the earlier observation. Identical trimmed drafts reuse their observation.

Set up [the media tools](README.md#optional-local-media-exercise) before starting the server for the four file entries. Set `LAKE_PYTHON` to the environment's Python if it is not first on PATH. The generated images, rendered PDF, sampled video frames and synthesized speech are decoded locally when opened. Evidence includes OCR line positions or audio and frame times. These excerpts are fallible. There is no upload route.

For optional live classification, supply `CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_API_TOKEN` and optionally `CF_AIG_GATEWAY_ID` in the server environment and append `--live` to the serve command. Only **Ask Clef** on the built-in examples enables inference. The grant binds the task catalog and exact text or generated attachment. The PDF uses its extracted text. Composed messages, candidate records and credentials never leave through that control. Model labels are advisory. Available actions depend on local rules, scoped candidates and a fresh selection check.

## Integration boundary

The server-side `journey` export takes the demo cell connection and an optional inference binding. Its local HTTP example accepts same-origin JSON POSTs. Use `/queue` with `[]`, then `/desk` with `[ref]`. For `/change`, pass `[verb, ref, revision, value]`. Compose uses empty ref and revision and a text value. Predict uses an empty value. Confirm uses an option ID from the current detail. Refetch the returned ref for the outcome. The shell should bind a real authenticated principal and grants on the server before adapting this flow. The harness seeds one synthetic principal and is unsuitable for shared hosting.

For browser timing, capture the composer input event, wait for the corresponding visible hint with nonzero layout height and sample the next animation frame. Alternate `tim`, `sen` and `loc` in a visible tab. For live classification, start at the click after opening a source and stop one frame after the Clef result appears. These are paint proxies. Report local completion, provider calls, source decoding and click-to-result separately.
