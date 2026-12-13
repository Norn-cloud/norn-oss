// Compare every retained Quint admission step to the independent Spock model.
// The prior durable state is the "before" witness of the step properties.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const root = dirname(fileURLToPath(import.meta.url));
// Check the full retained corpus once before replaying the admission subset.
const corpus = join(root, "traces");
const { traces } = JSON.parse(readFileSync(join(corpus, "index.json"), "utf8"));
assert.deepEqual(readdirSync(corpus).sort(), ["index.json", ...traces.map(t => t.file)].sort());
for (const { file, traceSha256 } of traces) {
  const digest = createHash("sha256").update(readFileSync(join(corpus, file))).digest("hex");
  assert.equal(digest, traceSha256, file);
}

const spec = join(root, "models/commit-admission.spock");
const binary = process.argv[2] ?? "spock";
const verdicts = new Map(Object.entries({
  init: "Init", commit: "Commit", lost_ack: "LostAck", stale: "Stale",
  replay: "Replay", conflict: "Conflict", rollback: "Rollback",
}));

function run(args, input, status = 0) {
  const result = spawnSync(binary, args, { input, encoding: "utf8", timeout: 30000 });
  if (result.error) throw result.error;
  assert.equal(result.status, status, result.stderr + result.stdout.slice(0, 1000));
  return result.stdout;
}

function prove(file, status = 0) {
  const result = JSON.parse(run(["prove", file, "--model", "admission", "--ignore-expect", "--json"], "", status));
  assert.equal(result.model, "admission");
  assert.deepEqual(result.unchecked, []);
  assert.equal(result.unknown, 0);
  assert.equal(result.obligations, 8);
  assert.equal(result.proved + result.failed, 8);
  return result;
}

const proof = prove(spec);
assert.equal(proof.outcome.kind, "proved");
assert.equal(proof.proved, 8);
assert.equal(proof.passed, true);

// Each fault must break its own obligation, not just fail compilation.
const folder = mkdtempSync(join(tmpdir(), "admission-"));
try {
  const source = readFileSync(spec, "utf8");
  for (const [needle, replacement, property] of [
    ["events: d.events + 1", "events: d.events", "atomicity"],
    ["k0: if key == 0", "k0: if key == 4", "receipts_once"],
    ["} else { d };", "} else { Durable { ..d, a: Row { ..d.a, value: input } } };", "refusal_transparent"],
    ["expected != current.version", "expected < current.version", "cas_safe"],
  ]) {
    assert.equal(source.split(needle).length, 2);
    const file = join(folder, property + ".spock");
    writeFileSync(file, source.replace(needle, replacement));
    const status = ["cas_safe", "refusal_transparent"].includes(property) ? 13 : 12;
    const result = prove(file, status);
    assert.equal(result.outcome.kind, "failed");
    assert.ok(result.failures.some(f => f.target === "State::" + property), property);
    // An induction counterexample alone need not be reachable.
    const finite = JSON.parse(run(["check", file, "--json", "--workers", "1", "--ignore-expect"], "", status));
    assert.equal(finite.outcome.name, "State::" + property);
    assert.ok(finite.trace.length > 1);
  }
} finally {
  rmSync(folder, { recursive: true, force: true });
}

function durable(d) {
  const { commits, events, effects, values, versions, inputs, owners, expected } = d;
  assert.deepEqual([values.length, versions.length, inputs.length, owners.length, expected.length], [2,2,4,4,4]);
  const row = i => ({ version: versions[i], value: values[i] });
  const receipt = i => ({ input: inputs[i], owner: owners[i], expected: expected[i] });
  const data = { commits, events, effects, a: row(0), b: row(1),
    k0: receipt(0), k1: receipt(1), k2: receipt(2), k3: receipt(3) };
  // No wildcard or dropped data in the trace projection.
  assert.deepEqual(d, { commits, events, effects, values, versions, inputs, owners, expected });
  for (const v of [commits, events, effects, ...values, ...versions, ...inputs, ...owners, ...expected]) {
    assert.ok(Number.isSafeInteger(v));
  }
  return data;
}

const seen = new Set();
const replay = (steps, status) => run(["trace", spec, "-", "--require-all-actions", "--require-all-fields"],
  steps.map(step => JSON.stringify(step)).join("\n") + "\n", status);
for (let seed = 1; seed <= 16; seed++) {
  const file = join(root, "traces", "commit-admission-step-" + seed + ".json");
  const trace = JSON.parse(readFileSync(file, "utf8"), (_, v) => {
    if (v && typeof v === "object" && "#bigint" in v) {
      assert.match(v["#bigint"], /^-?[0-9]+$/);
      return Number(v["#bigint"]);
    }
    return v;
  });
  assert.equal(trace["#meta"].seed, seed);
  assert.equal(trace.states.length, 81);
  const steps = trace.states.map((s, i) => {
    assert.deepEqual(s.before, trace.states[Math.max(0, i - 1)].durable);
    const { owner, expected, key, input, seam } = s.request;
    const args = [owner, expected, key, input, seam];
    assert.ok(args.every(Number.isSafeInteger));
    assert.deepEqual(s.request, { owner, expected, key, input, seam });
    const outcome = verdicts.get(s.outcome);
    assert.ok(outcome);
    seen.add(outcome);
    const state = { data: durable(s.durable), request: s.request, outcome };
    return i ? { action: "submit", args, state } : { state };
  });
  replay(steps, 0);
  steps[1].state.data.events++;
  replay(steps.slice(0, 2), 14);
}
assert.deepEqual(seen, new Set(verdicts.values()));
console.log("Admission: 8 obligations, 4 rejected mutants, 1280 replayed transitions, 16 rejected corruptions");
