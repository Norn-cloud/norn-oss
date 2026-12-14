import { currentProcess, execFileSync } from "../../tools/norn-ts/src/runtime-process.ts"
import { printLine } from "../../tools/norn-ts/src/script-runtime.ts"
// Run from this directory. Keep evaluator inputs out of the reviewer process.
import assert from "node:assert/strict";
import { evaluate } from "./metrics.mjs";

const invoke = (args, input = "") => execFileSync(currentProcess().execPath, args, { input, encoding: "utf8" });
const arms = ["without", "with"];
const data = arms.map(arm => invoke(["holdout.mjs", "export", arm]));
const rows = data.map(text => text.trim().split("\n").map(line => {
  const { rule, ...task } = JSON.parse(line);
  assert.deepEqual(Object.keys(task), ["id", "diagnostic", "fix"]);
  assert.match(task.id, /^[a-f0-9]{16}$/);
  return task;
}));
assert.deepEqual(...rows);
const pairs = Array.from({ length: 3 }, () => Object.fromEntries(arms.map((arm, i) =>
  [arm, JSON.parse(invoke(["reviewer.mjs"], data[i]))])));
const { runs, ...summary } = JSON.parse(invoke(["holdout.mjs", "score"], JSON.stringify(pairs)));
printLine(JSON.stringify({ ...summary, first: runs[0], repeats: runs.length }));

const batch = new Map(rows[0].map(({ id }) => [id, { label: "good" }]));
const check = (answers, costMicrousd = null) => evaluate(batch, { answers, costMicrousd });
const [a, b] = pairs[0].with.answers;
const incomplete = check([{ ...a, decision: "timeout" }, { ...b, decision: "abstain" }]);
assert.deepEqual([incomplete.coverage, incomplete.timeout, incomplete.abstained,
  incomplete.missing, incomplete.accuracyDecided, incomplete.costMicrousd], [0, 1, 1, 10, null, null]);
for (const invalid of [[a, a], [{ ...a, id: "unknown" }], [null], [{ ...a, extra: 1 }],
  [{ ...a, decision: "maybe" }], {}, ""]) assert.throws(() => check(invalid));
for (const cost of [-1, 0.1, "0"]) assert.throws(() => check([], cost));
