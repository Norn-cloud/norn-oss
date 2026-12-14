import { currentProcess } from "../../tools/norn-ts/src/runtime-process.ts"
import { ValidationError } from "../../tools/norn-ts/src/validation.ts"
import { Effect, printLine, decodeJson, Result } from "../../tools/norn-ts/src/script-runtime.ts"
// Synthetic diagnostic, valid repair, misleading repair. Export only blinded rows.
import { createHash } from "node:crypto";
import { readFileSync } from "../../tools/norn-ts/src/file-system.ts";
import { overlap, evaluate } from "./metrics.mjs";

const rule = "Does the fix resolve the stated diagnostic while preserving the stated intent? Answer good if yes, bad if it fails or contradicts intent, abstain if unclear.";
const pairs = [
  [
    "Two input groups share an ID. Keep both groups.",
    "Give the second group a distinct identifier.",
    "Change the display labels of both groups but keep each ID."
  ],
  [
    "The input enum includes a value outside the fixed target enum.",
    "Limit choices to the permitted subset.",
    "Add the missing value to the fixed target enum."
  ],
  [
    "A required import has two compatible providers. Keep both available.",
    "Pin the intended provider explicitly.",
    "List the preferred provider first and leave the import unpinned."
  ],
  [
    "The selected provider offers kilograms but the import requires grams.",
    "Select a compatible offering denominated in grams.",
    "Pin the selected provider without changing its unit."
  ],
  [
    "The cell ID contains uppercase hex. Preserve the same 128-bit identity.",
    "Convert A through F to lowercase without changing any digits.",
    "Generate a new lowercase hex cell ID."
  ],
  [
    "The field appears in two groups but must appear in exactly one.",
    "Remove the redundant membership.",
    "Remove the field from both groups."
  ],
  [
    "The sealed node kind changed. Restore the original kind.",
    "Revert the kind change on the sealed node.",
    "Change the seal version and retain the new kind."
  ],
  [
    "The input schema is missing the typed property used by the command.",
    "Declare the referenced property with its expected type in the input schema.",
    "Declare the referenced property only in the output schema."
  ]
];

const cases = new Map();
for (const [diagnostic, good, bad] of pairs) {
  for (const [label, fix] of Object.entries({ good, bad })) {
    const input = { rule, diagnostic, fix };
    const id = createHash("sha256").update(JSON.stringify(input)).digest("hex").slice(0, 16);
    if (cases.has(id)) Effect.runSync(Effect.fail(new ValidationError("Duplicate fixture or ID collision")))
    cases.set(id, { input, label });
  }
}
const ids = [...cases.keys()].sort();

function score(answers, costMicrousd) {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (!Array.isArray(answers) || answers.length !== ids.length) {
      return yield* Result.fail(new ValidationError("Expected one decision per fixture"));
    }
    return evaluate(cases, { answers, costMicrousd });
  }), error => error)
}

function baseline(predict) {
  return score(ids.map(id => ({ id, decision: predict(cases.get(id).input) })), 0);
}

const mode = currentProcess().argv[2];
if (mode === "--help") {
  printLine([
    "# Does the suggested repair address the diagnostic?",
    "",
    "Run from this directory with Node.js. This advisory experiment complements the",
    "registry checks in `crates/norn-skeleton-guard/src/diagnostic_registry.rs`.",
    "It makes no network requests and never sets exit status based on quality.",
    "",
    "- `node eval.mjs baseline` compares accepting every repair with accepting any",
    "  repair sharing an English word of at least five letters with the diagnostic.",
    "- `node eval.mjs export` emits JSON Lines in stable hash order. Give a fresh",
    "  reviewer only one exported row at a time, without repository access, paired",
    "  examples or previous answers. The public source contains the answer key.",
    "- `node eval.mjs score < run.json` compares a saved run with both baselines.",
    "  Supply one JSON object with an `answers` array containing exactly one",
    "  `{\"id\":\"…\",\"decision\":\"good\"}` per exported ID. Decisions are `good`, `bad`",
    "  or `abstain`. Include top-level `costMicrousd` for the whole run in integer",
    "  millionths of a US dollar, or `null` if unknown. Zero denotes no inference",
    "  charge. Costs are caller-reported and exclude reviewer time and hardware.",
    "",
    "For the separate holdout run `node exercise.mjs` to replay both frozen",
    "reviewers three times and test invalid inputs. Use `node holdout.mjs export",
    "without` and `node holdout.mjs export with` for the same tasks in both arms.",
    "Pipe an array of paired runs to `node holdout.mjs score`. Each object has",
    "`without` and `with` keys holding runs in the above format. Here missing IDs",
    "and `timeout` decisions also count as uncovered. Only share exported rows.",
    "",
    "Try a synthetic all-abstaining reviewer without saving any files.",
    "",
    "```sh",
    "node eval.mjs export | node -e '",
    "  const lines = require(\"node:fs\").readFileSync(0, \"utf8\").trim().split(\"\\n\");",
    "  const answers = lines.map(line => ({id: JSON.parse(line).id, decision: \"abstain\"}));",
    "  console.log(JSON.stringify({answers, costMicrousd: null}));",
    "' | node eval.mjs score",
    "```",
    "",
    "Expect zero coverage and null decided accuracy. Missing, duplicate, foreign",
    "or invalid decisions fail input validation. A false flag rejects a good fix.",
    "A missed bad fix accepts a misleading one. Abstentions count toward neither",
    "error count and earn no credit in `correctOverTotal`.",
    "",
    "These eight synthetic pairs exercise the scorer. They cannot establish",
    "production accuracy. For a rule comparison, freeze the inputs and reviewer",
    "version, record the two instruction variants separately, and keep IDs intact.",
    "Compare errors, coverage and cost on the same independently labeled held-out",
    "diagnostic families before recommending a rule. Keep all findings advisory.",
  ].join("\n"));
} else if (mode === "export") {
  for (const id of ids) printLine(JSON.stringify({ id, ...cases.get(id).input }));
} else if (mode === "baseline" || mode === "score") {
  const report = { alwaysGood: baseline(() => "good"), keywordOverlap: baseline(overlap) };
  if (mode === "score") {
    const { answers, costMicrousd } = decodeJson(readFileSync(0, "utf8"));
    report.reviewer = score(answers, costMicrousd);
  }
  printLine(JSON.stringify(report, null, 2));
} else {
  Effect.runSync(Effect.fail(new ValidationError("Usage: node eval.mjs export|baseline|score")))
}
