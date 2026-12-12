# Does the suggested repair address the diagnostic?

Run from this directory with Node.js. This advisory experiment complements the
registry checks in `crates/norn-skeleton-guard/src/diagnostic_registry.rs`.
It makes no network requests and never sets exit status based on quality.

- `node eval.mjs baseline` compares accepting every repair with accepting any
  repair sharing an English word of at least five letters with the diagnostic.
- `node eval.mjs export` emits JSON Lines in stable hash order. Give a fresh
  reviewer only one exported row at a time, without repository access, paired
  examples or previous answers. The public source contains the answer key.
- `node eval.mjs score < run.json` compares a saved run with both baselines.
  Supply one JSON object with an `answers` array containing exactly one
  `{"id":"…","decision":"good"}` per exported ID. Decisions are `good`, `bad`
  or `abstain`. Include top-level `costMicrousd` for the whole run in integer
  millionths of a US dollar, or `null` if unknown. Zero denotes no inference
  charge. Costs are caller-reported and exclude reviewer time and hardware.

Try a synthetic all-abstaining reviewer without saving any files.

```sh
node eval.mjs export | node -e '
  const lines = require("node:fs").readFileSync(0, "utf8").trim().split("\n");
  const answers = lines.map(line => ({id: JSON.parse(line).id, decision: "abstain"}));
  console.log(JSON.stringify({answers, costMicrousd: null}));
' | node eval.mjs score
```

Expect zero coverage and null decided accuracy. Missing, duplicate, foreign
or invalid decisions fail input validation. A false flag rejects a good fix.
A missed bad fix accepts a misleading one. Abstentions count toward neither
error count and earn no credit in `correctOverTotal`.

These eight synthetic pairs exercise the scorer. They cannot establish
production accuracy. For a rule comparison, freeze the inputs and reviewer
version, record the two instruction variants separately, and keep IDs intact.
Compare errors, coverage and cost on the same independently labeled held-out
diagnostic families before recommending a rule. Keep all findings advisory.
