// The immutable ITF files also drive the SQLite conformance tests. Project
// the complete history, including rejected reopens, to the four-slot model.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const dir = fileURLToPath(new URL(".", import.meta.url));
const spec = join(dir, "models/projection-trust.spock");
const bin = process.argv[2] ?? "spock";
assert.equal(execFileSync(bin, ["--version"], { encoding: "utf8" }).trim(), "spock 0.17.0");

function run(args, status = 0, input = "") {
  const result = spawnSync(bin, args, { input, encoding: "utf8", timeout: 30000 });
  if (result.error) throw result.error;
  assert.equal(result.status, status, result.stderr + result.stdout.slice(0, 800));
  return result.stdout;
}

function report(mode, file, status = 0) {
  const r = JSON.parse(run([mode, file, "--json", "--workers", "1", "--ignore-expect"], status));
  assert.equal(r.model, "projection");
  assert.deepEqual(r.unchecked, []);
  if (mode === "prove") {
    assert.equal(r.obligations, 18);
    assert.equal(r.proved + r.failed, 18);
    assert.equal(r.unknown, 0);
  }
  return r;
}

const proof = report("prove", spec);
assert.equal(proof.outcome.kind, "proved");
assert.equal(proof.proved, 18);
const finite = report("check", spec);
assert.equal(finite.outcome.kind, "ok");
assert.equal(finite.distinct, 1249);
assert.equal(finite.generated, 3808);

const source = readFileSync(spec, "utf8");
const scratch = mkdtempSync(join(tmpdir(), "projection-"));
try {
  for (const [needle, replacement, property, beyond] of [
    ["self.projected + n,", "self.projected + 1,", "verified_fold"],
    ["opened: valid,", "opened: self.projected == folded(self.log),", "verified_fold"],
    ["else { Refused }", "else { Opened }", "mismatch_refuses"],
    ["opened: valid,", "opened: valid || self.projected > 12,", "verified_fold", true],
  ]) {
    assert.equal(source.split(needle).length, 2);
    const file = join(scratch, "fault.spock");
    writeFileSync(file, source.replace(needle, replacement));
    const induction = report("prove", file, 12);
    const target = "State::" + property;
    assert.equal(induction.outcome.kind, "failed");
    assert.ok(induction.failures.some(f => f.target === target));
    if (beyond) {
      // Tamper thirteen times then reopen. The finite cap hides this bug.
      assert.equal(report("check", file).outcome.kind, "ok");
      const expanded = readFileSync(file, "utf8").replace("self.projected <= 12", "self.projected <= 13");
      writeFileSync(file, expanded);
    }
    const bad = report("check", file, 12);
    assert.equal(bad.outcome.name, target);
    if (beyond) assert.equal(bad.trace.at(-1).state.projected, 13);
  }
} finally {
  rmSync(scratch, { recursive: true, force: true });
}

const actions = new Map(Object.entries({
  init: ["Initial"], append: ["Append", "append"], tamper: ["Tamper", "tamper"],
  corrupt_chain: ["Corrupt", "corrupt"], reopen: ["Reopen", "reopen"],
}));
const outcomes = new Map(Object.entries({
  init: "Ready", commit: "Committed", closed: "Closed", open: "Opened", refuse: "Refused",
}));
function project(row, index) {
  const { transitions, projected, chainIntact, opened, command, amount, outcome, "#meta": meta } = row;
  assert.deepEqual(row, { transitions, projected, chainIntact, opened, command, amount, outcome, "#meta": meta });
  assert.equal(meta.index, index);
  assert.ok(Array.isArray(transitions) && transitions.length <= 4);
  assert.ok(transitions.every(n => n === 1 || n === 2));
  assert.ok(Number.isSafeInteger(projected) && Number.isSafeInteger(amount));
  assert.ok(typeof chainIntact === "boolean" && typeof opened === "boolean");
  assert.ok(actions.has(command) && outcomes.has(outcome));
  assert.equal(command === "init", index === 0);
  const [a = 0, b = 0, c = 0, d = 0] = transitions;
  const [label, action] = actions.get(command);
  const state = { log: { a, b, c, d }, projected, intact: chainIntact, opened,
    command: label, amount, outcome: outcomes.get(outcome) };
  return index ? { action, args: command === "append" ? [amount] : [], state } : { state };
}
function replay(steps, status) {
  run(["trace", spec, "-", "--require-all-fields"], status,
    steps.map(s => JSON.stringify(s)).join("\n") + "\n");
}
const seen = new Set();
for (let i = 0; i <= 16; i++) {
  const step = i ? "step" : "scenario_step";
  const seed = i || 1;
  const path = join(dir, "traces", "projection-trust-" + step + "-" + seed + ".json");
  const history = JSON.parse(readFileSync(path, "utf8"), (_, v) => {
    if (v && typeof v === "object" && "#bigint" in v) {
      assert.match(v["#bigint"], /^-?[0-9]+$/);
      return Number(v["#bigint"]);
    }
    return v;
  });
  assert.equal(history["#meta"].seed, seed);
  assert.equal(history["#meta"].step, step);
  assert.equal(history.states.length, i ? 81 : 7);
  const steps = history.states.map(project);
  if (!i) assert.deepEqual(steps.map(s => s.state.outcome),
    ["Ready", "Opened", "Committed", "Closed", "Refused", "Closed", "Refused"]);
  for (const s of steps) seen.add(s.state.command);
  replay(steps, 0);
  steps[1].state.projected++;
  replay(steps.slice(0, 2), 14);
}
assert.deepEqual(seen, new Set(["Initial", "Append", "Tamper", "Corrupt", "Reopen"]));
console.log("Projection: 18 obligations, 1249 states, 4 detected faults, 1286 replayed steps, 17 rejected corruptions");
