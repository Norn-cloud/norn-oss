import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const spock = process.argv[2] ?? "spock";
const selected = process.argv.slice(3);

function run(bin, args, input, cwd = root, env = process.env) {
  const result = spawnSync(bin, args, { cwd, input, env, encoding: "utf8", maxBuffer: 64 << 20 });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, [bin, ...args, result.stderr, result.stdout.slice(-3000)].join(" "));
  return result.stdout.trim();
}
assert.equal(run(spock, ["--version"]), "spock 0.20.0");

const binaries = new Map();
function driver(pkg, target, test, input) {
  const key = pkg + ":" + target;
  if (!binaries.has(key)) {
    const args = ["test", "--profile", "dev", "--locked", "--no-run", "--message-format=json-render-diagnostics", "-p", pkg,
      ...target === "lib" ? ["--lib"] : ["--test", target]];
    if (pkg === "norn-api") args.push("--features", "native");
    const messages = run("cargo", args).split("\n").map(line => JSON.parse(line));
    const files = messages.filter(m => m.executable && m.profile.test).map(m => m.executable);
    assert.equal(files.length, 1, JSON.stringify(files));
    binaries.set(key, files[0]);
  }
  return (env = process.env) => {
    const text = run(binaries.get(key), [test, "--exact", "--nocapture", "--test-threads=1"], input, join(root, "crates", pkg), env);
    assert.match(text, /test result: ok\. 1 passed; 0 failed; 0 ignored/);
    return text.split("\n").filter(line => line.startsWith("{")).map(line => JSON.parse(line));
  };
}

function generate(spec, args, maxStates = "10000") {
  return JSON.parse(run(spock, ["trace", "gen", spec, ...args, "--strategy", "bfs", "--count", "32", "--max-states", maxStates]));
}

const step = (action, ...args) => ({ action, args });
const apply = (cmd, g = 0, result = 1) => step("apply", cmd, g, result);
const stage = (i, op = "Put") => step("stage", i, op);
const schedule = (right, delay) => step("schedule", right, delay);

const LIVE_DRIVERS = {
  timers: {
    pkg: "norn-cell",
    target: "suites",
    test: "cell_host::timers_trace::trace_timers",
    extra: [
      ...[false, true].flatMap(side => [0, 1].flatMap(delay => [
        [schedule(side, delay), schedule(!side, 1), step("cancel", side), step("clock", 2), "fire"],
        [schedule(side, delay), step("clock", 1), schedule(!side, 0), "fire", "fire"],
      ])),
      [schedule(false, 0), step("cancel", false), schedule(false, 1), step("clock", 1), "fire"],
      [schedule(true, 1), schedule(false, 1), step("clock", 1), step("clock", 0), "fire", "fire"],
      [schedule(false, 1), schedule(false, 2), step("clock", 2), "overflow_probe", "fire"],
    ],
  },
  overlay: {
    pkg: "norn-cell",
    target: "suites",
    test: "cell_host::overlay_trace::trace_overlay",
    extra: [
      ...[0, 1, 2].flatMap(i => [0, 1, 2].filter(j => j !== i).map(j =>
        ["begin", stage(i), "read", stage(j), "read", stage(3 - i - j), "read", step("finish", false)])),
      ["begin", stage(0), "read", step("finish", true)],
      ["begin", stage(1, "Stale"), "read", step("finish", false)],
      ["begin", stage(0), stage(1), stage(2), "read", step("finish", false),
        "begin", stage(0, "Delete"), stage(2, "Delete"), "read", step("finish", false)],
    ],
  },
  outbox: {
    pkg: "norn-kernel",
    target: "suites",
    test: "outbox_ledger::outbox_trace::trace_outbox",
    extra: [
      [apply("Restore"), apply("Dispatch"), apply("Confirm"), apply("Consume")],
      [apply("Dispatch"), apply("Crash"), step("request", 1, 2, false), apply("Authorize"), step("request", 1, 2, false)],
      [apply("Dispatch"), apply("Outcome"), apply("Consume")],
      [apply("Dispatch"), apply("RequireCompensation"), apply("Compensate", 0, 2), apply("Compensate")],
      [step("request", 1, 2, true), apply("Dispatch", 1), step("request", 2, 2, true), apply("Outcome", 1)],
    ],
  },
};

const UNCOMPILED_DRIVERS = new Set([
  "commit-admission",
  "quantity-ledger",
  "projection-trust",
  "approval",
  "visibility",
]);

for (const name of selected) {
  if (UNCOMPILED_DRIVERS.has(name)) {
    throw new Error(`uncompiled conformance driver: ${name}`);
  }
  assert.ok(Object.hasOwn(LIVE_DRIVERS, name), `unknown conformance model: ${name}`);
}

const targets = selected.length ? selected : Object.keys(LIVE_DRIVERS);
assert.ok(targets.length > 0, "conformance requires at least one live driver");

function observe(model, steps) {
  const spec = LIVE_DRIVERS[model];
  const input = [step("init"), ...steps].map(s => JSON.stringify(s)).join("\n") + "\n";
  const observations = driver(spec.pkg, spec.target, spec.test, input)();
  assert.equal(observations.length, steps.length + 1);
  return observations;
}

let executed = 0;
for (const model of targets) {
  const { extra } = LIVE_DRIVERS[model];
  const spec = "verification/kernel-v2/models/" + model + ".spock";
  const args = ["--model", model, "--json"];
  const generated = generate(spec, args);
  assert.equal(generated.covered_actions.length + 1, generated.total_leaf_actions);
  const tests = generated.traces.map(({ events }) => {
    assert.ok(events.length >= 2);
    return events.slice(1).map(s => step(s.action.split("::").at(-1), ...(s.args ?? [])));
  });
  const seen = new Set();
  let elapsed = 0;
  for (const path of [...tests, ...extra]) {
    const steps = path.map(s => typeof s === "string" ? step(s) : s);
    const start = performance.now();
    const states = observe(model, steps);
    for (const [i, { action, args: stepArgs }] of steps.entries()) {
      const after = states[i + 1];
      if (model === "outbox" && action === "apply" && stepArgs[0] === "Dispatch" && states[i].data.fence >= stepArgs[1]) {
        assert.equal(after.applied, false);
        assert.deepEqual(after.data, states[i].data);
      }
      if (model === "overlay" && action === "finish" && stepArgs[0]) {
        assert.equal(after.event, "Abort");
        assert.deepEqual(after.base, states[i].base);
      }
    }
    const lines = states.map((state, i) => JSON.stringify({ ...steps[i - 1], state }));
    if (model === "outbox") {
      const { data } = states.at(-1);
      if (steps.some(s => s.args[0] === "Consume")) assert.equal(data.a.consumed, 50);
      if (steps.some(s => s.args[0] === "Compensate")) assert.equal(data.compensation, "Compensated");
      if (steps.some(s => s.args[0] === "Authorize")) assert.equal(data.head, 1);
      if (steps.some(s => s.args[0] === "Outcome" && s.args[1] === 1)) {
        assert.equal(data.head, 2);
        assert.equal(data.b.result, 1);
        assert.equal(data.c.result, 0);
      }
    }
    const required = [...new Set(steps.map(s => s.action))].join(",");
    const report = JSON.parse(run(spock, ["trace", spec, "-", ...args, "--require-all-fields", "--require-actions", required], lines.join("\n") + "\n"));
    elapsed += performance.now() - start;
    assert.equal(report.outcome.kind, "matches");
    assert.equal(report.matched, lines.length);
    for (const action of report.coverage.actions) seen.add(action);
    assert.deepEqual(new Set(report.coverage.leaf_actions), new Set(generated.covered_actions));
  }
  assert.deepEqual(seen, new Set(generated.covered_actions));
  executed += 1;
  console.log(model, seen.size, "actions", Math.round(elapsed), "ms");
}
assert.equal(executed, targets.length);
if (!selected.length) {
  console.log("uncompiled drivers excluded:", [...UNCOMPILED_DRIVERS].join(", "));
}
