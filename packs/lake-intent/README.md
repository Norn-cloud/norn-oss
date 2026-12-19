# From an observation to a review proposal

A message can describe a transaction without identifying it uniquely. Keep the original in its source system. Retain its digest and locator immediately, then reconsider the same observation when more authorized records arrive. Only a reviewer selection creates evidence for a specific target.

[Open the Exact review inbox](INBOX.md) to try message completion, source evidence, transfer proposals, calendar choices and signed requests.

## Run locally

Use Bun and a Norn CLI with native action review. The example was exercised with CLI revision `9b5514b23a6de6baa31c77cc121e6ed83a734a07`. Install the client dependencies once from the repository root.

```sh
(cd tools/norn-ts && bun install --frozen-lockfile --ignore-scripts)
cd packs/lake-intent
norn check --source . --foundation --strict-anchoring --forbid-structural-duplicates --format compact
bun try.ts "I sent Ahmed 5k for site expenses"
bun try.ts "I want time off next weekend"
bun inbox.ts --typing "I want time o"
bun inbox.ts "All customers can't sign in"
bun demo.ts
```

The interactive transfer example prompts for a record. Press Enter to skip. The two dates in the leave example are based on Thursday 17 December 2026 at 22:00 in Cairo with a Friday and Saturday weekend. The selection produces a local draft. The support example predicts an intent, priority and queue independently.

The signed demonstration starts a temporary loopback identity issuer and cell with synthetic data. It writes observations, sample targets and selected evidence. It checks refusal of a different domain role, changed retries and stale definition pins. It compares the target before and after native review. It never submits acceptance or calls the business action. The database and keys are disposable.

## Retrieve authorized candidates and classify through AI Gateway

Run `bun scoped-demo.ts` offline to exercise the signed cell and a disposable SQLite access index. With [Gateway credentials](GATEWAY.md), add `--live` for one synthetic text request or `--live --media` for three generated PNG, WAV and MP4 requests. Each live response must carry a gateway request ID. A null decision means the classifier abstained. For PDFs, classify the authorized extracted text and keep the original page anchors for review.

Use [scopedInbox](adapter/scoped.ts) on the server. Derive the principal, bearer and isolated cell URL from the authenticated session and trusted tenant routing. Clients supply only the observation reference and, for review, the selected ID and revision. Keep cell credentials, the access database and model credentials private. The sample cell authorizes a reviewer role across the cell. Direct access to its API bypasses the adapter’s narrower per-observation grants.

Enable SQLite foreign keys and initialize the exported schema. A trusted indexer writes the observation and its allowed candidate rows in one transaction. Key each grant by organization, environment, tenant, actor and reference. Store only authorized extracted segments and aliases, with a pinned target revision and expiry in Unix seconds. Protect this index like the source material. Delete the observation grant to revoke its candidates. Mark incomplete windows with `complete=0`. More than 32 candidates require a narrower window.

The adapter checks signed reads and audited reveals for the source digest, locator and candidate titles. Set `inference_digest` to null unless external processing is authorized. Use `inferenceDigest` over the approved text and tasks, or the fixed attachment instruction, tasks and data URI shown in [the demo](scoped-demo.ts). Raw attachment bytes must match the retained source digest. Candidate labels and aliases stay local. Changes detected after dispatch suppress the response. Revocation cannot recall a request already sent. Review stages evidence without accepting a business action.

## Upgrade an existing review cell

The v2 definitions use the foundation registry. Serve source with `--base foundation`. When copying only the source into a project on the CLI above, include the installed directory in the project's `sources` and enable `foundation` and `strictAnchoring`.

For an existing cell, migrate the records and producer together before switching definitions. The trusted adapter copies the target or draft key into `input.id` for `register` and `stage`. For `observe`, it copies the stable observation key into `input.observation_id`, the locator's source into `source_system`, and the event and capture instants into `occurred_at` and `observed_at`. Preserve the original locator, digest and evidence. The observable property is content and the payload digest comes from the same original digest. Never substitute migration time for a missing timestamp or resubmit old writes with a changed payload and the old idempotency key.

## Use the adapters

1. Bind a Reader and NornTransport to **the same authenticated principal and isolated cell** on the server. Authorize the observation, fields, candidate set and available choices before retrieval or inference. The sample scopedReader accepts preauthorized maps for a single principal. The example domain scopes access by org, environment and reviewer role. A tenant key in a hash does not isolate a shared database. Use separate cells for separate tenants here. Keep direct staging and registration rights with trusted code.
2. Call retain to persist a restricted observation locator and SHA-256. Source and record must identify an immutable version, including any chunk. Reusing the ID with different content or extraction metadata conflicts. Supply a trusted digest of original bytes. The cell stores a locator, not a byte archive. Reopen the original under current access for replay.
3. Call inspect to rank exact normalized aliases over the authorized window. Amount shorthand such as 5k is a text hint. A suggestion requires two non-overlapping fields and every required signal. Conflicts use known exclusive aliases. This cannot establish currency, negation, co-reference or payment. Ask for clarification on conflicts or insufficient evidence. An incomplete window or more than eight matches requires narrowing. Retrieve at most 1,000 candidates and 32,000 aliases per call. Split large observations before processing. Use a short-lived resolver per bounded batch.
4. Send only the selected ID and plan revision back to trusted code. propose rereads current access and constructs the evidence graph server-side. It pins the source, actor, match reasons, version and quoted UTF-16 spans with their locators. Zero confidence points denotes an uncalibrated claim in this sample. The native review call checks the definitions pin and the adapter checks the returned target revision and digest. Each reviewer, plan revision and target gets an immutable draft linked to the stable observation. A refused native review leaves its draft and receipt available for retry. A corrected selection creates a separate draft. These previews must not be used as independent authorization to apply the same observation multiple times. The adapter returns a preview without the acceptance token.
5. The phrase matcher works offline. Pass only allowed choices. It abstains on multiple matching choices. The optional classify adapter requires an explicit grant covering the task catalog, approved model state, optional media and a revision that changes on any policy or model change. No candidate records are sent by default. Its clef function accepts an injected inference binding. It rejects malformed distributions and abstains on other, weak or close predictions. The sample thresholds are heuristics. The demo supplies synthetic responses. No model is downloaded or called by the decision demo. Predictions never feed the entity matcher or execute actions.

## Optional local media exercise

Use Python 3.11 in a virtual environment, English OCR data and FFmpeg with flite and a video encoder. After setup the demo works offline.

```sh
python -m pip install -r adapter/requirements.txt
export TESSDATA=/path/to/directory/containing/eng.traineddata
./demo-media.sh
python adapter/media.py pdf sample.pdf --tessdata "$TESSDATA" > /path/to/private/extraction.json
bun inbox.ts --media /path/to/private/extraction.json
```

Use trusted samples only. Isolate real decoders with resource limits and no network before processing unknown uploads. The decoder limits input to 16 MiB, 10 PDF pages and 12 megapixels per rendered image. It selects frames at least one second apart using source presentation timestamps in milliseconds and decodes at most the first 30 seconds. Audio timestamps bound the utterance, video timestamps identify samples, and page rectangles are normalized. Supply --with-audio for videos with a soundtrack. Speech and OCR can be wrong or omit evidence. The sample transcripts and fixtures are generated locally. Dependencies, model data and installed codecs have their own licensing terms.
