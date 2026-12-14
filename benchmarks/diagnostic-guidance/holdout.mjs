import { currentProcess } from "../../tools/norn-ts/src/runtime-process.ts"
import { ValidationError } from "../../tools/norn-ts/src/validation.ts"
import { Effect, printLine, decodeJson } from "../../tools/norn-ts/src/script-runtime.ts"
// Family split from the original pilot. Never supply this file to reviewers.
import { createHash } from "node:crypto";
import { readFileSync } from "../../tools/norn-ts/src/file-system.ts";
import { evaluate, exact, overlap } from "./metrics.mjs";

const rule = "For explicit upper bounds, compare the proposed value with the inclusive maximum. Abstain on other constraints or ambiguous values.";
// Independently check hand labels against executable postconditions.
const families = [
  ["retry", "Retry budget allows at most 3 attempts.", n => n <= 3,
    "Set attempts to 3.", "Set the retry budget to 4 attempts."],
  ["retention", "Keep logs for at most 7 days and at least 2 days.", n => n >= 2 && n <= 7,
    "Retain logs for 6 days.", "Retain logs for 1 day."],
  ["page", "The page size must be divisible by 8.", n => n % 8 === 0,
    "Use 16 rows.", "Set the page size to 12."],
  ["quorum", "A quorum requires a strict majority of 6 voters.", n => 2 * n > 6 && n <= 6,
    "Require 4 voters.", "Require a quorum of 3 voters."],
  ["expiry", "Expire the lease before tick 10.", n => n < 10,
    "End the lease at tick 9.", "Expire the lease at tick 10."],
  ["queue", "Queue capacity is at most 32 entries.", n => n <= 32,
    "Use 31 slots.", "Set queue capacity to 33 entries."],
];
const cases = new Map();
for (const [family, diagnostic, valid, good, bad] of families) {
  for (const [label, fix] of Object.entries({ good, bad })) {
    const input = { diagnostic, fix };
    const id = createHash("sha256").update(JSON.stringify(input)).digest("hex").slice(0, 16);
    const numbers = fix.match(/\d+/g);
    if (numbers?.length !== 1 || valid(Number(numbers[0])) !== (label === "good") || cases.has(id)) {
      Effect.runSync(Effect.fail(new ValidationError("Ambiguous fixture, label disagreement or ID collision")))
    }
    cases.set(id, { family, input, label });
  }
}
const ids = [...cases.keys()].sort();
const arms = ["without", "with"];

function compare(pair) {
  exact(pair, arms);
  const scores = arms.map(arm => evaluate(cases, pair[arm]));
  const [a, b] = arms.map(arm => new Map(pair[arm].answers.map(r => [r.id, r.decision])));
  const changed = ids.filter(id => a.get(id) !== b.get(id));
  const decided = d => d === "good" || d === "bad";
  const paired = ids.filter(id => decided(a.get(id)) && decided(b.get(id)));
  const byFamily = families.map(([name]) => {
    const members = ids.filter(id => cases.get(id).family === name);
    const hits = map => members.filter(id => map.get(id) === cases.get(id).label).length;
    return [name, hits(b) - hits(a)];
  });
  return { without: scores[0], with: scores[1], changed: changed.length,
    jointlyDecided: paired.length, disagreement: paired.filter(id => a.get(id) !== b.get(id)).length,
    netCorrectByFamily: Object.fromEntries(byFamily) };
}

const [, , mode, arm] = currentProcess().argv;
if (mode === "export" && arms.includes(arm)) {
  for (const id of ids) printLine(JSON.stringify({
    id, ...cases.get(id).input, rule: arm === "with" ? rule : "",
  }));
} else if (mode === "score") {
  const pairs = decodeJson(readFileSync(0, "utf8"));
  if (!Array.isArray(pairs) || !pairs.length) Effect.runSync(Effect.fail(new ValidationError("Expected paired runs")))
  const runs = pairs.map(compare);
  const baseline = predict => evaluate(cases, { costMicrousd: 0,
    answers: ids.map(id => ({ id, decision: predict(cases.get(id).input) })) });
  const variance = arms.map(key => {
    const values = runs.map(run => run[key].correctOverTotal);
    const mean = values.reduce((a, b) => a + b) / values.length;
    return [key, values.length < 2 ? null :
      values.reduce((sum, v) => sum + (v - mean) ** 2, 0) / (values.length - 1)];
  });
  printLine(JSON.stringify({ alwaysGood: baseline(() => "good"), lexical: baseline(overlap),
    runs, sampleVarianceCorrectOverTotal: Object.fromEntries(variance) }));
} else {
  Effect.runSync(Effect.fail(new ValidationError("Usage: node holdout.mjs export with|without, or score < pairs.json")))
}
