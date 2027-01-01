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
assert.equal(run(spock, ["--version"]), "spock 0.21.0");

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
const saved = (first, second) => [step("begin", first, second), "commit", "publish"];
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
  tallies: {
    pkg: "norn-cell",
    target: "lib",
    test: "suites::kept_counts::tallies_trace::trace_tallies",
    model: "tallies_driven",
    extra: [
      ["fill", "fill", ...saved(1, 1), "read", ...saved(0, 1), "read"],
      ["fill", "fill", ...saved(1, 1), "read", ...saved(1, 0), "read"],
      ["fill", ...saved(1, 1), "fill", "read", ...saved(1, 0), "read"],
      [...saved(1, 1), "fill", ...saved(0, 1), "fill", "read"],
      [...saved(0, 1), "fill", ...saved(1, 0), "fill", "read"],
      ...[0, 1, 2, 3, 4, 5].map(stops => ["fill", "fill", ...saved(1, 1),
        ...Array.from({ length: stops + 1 }, () => [step("begin", 0, 0), "undo"]).flat(), "read", ...saved(1, 0), "read"]),
      ["fill", step("begin", 1, 1), "undo", "fill", "read"],
      [...saved(1, 1), "fill", "fail", "read", "fill", "fill", "read"],
      [...saved(1, 1), "fill", "fail", "fail", "wait", "read", ...saved(0, 1), "fill", "fill", "read"],
      ["fail", "fill", "fail", ...saved(1, 1), "fill", "fill", "read"],
      ...[[false, false], [false, true], [true, false], [true, true]].flatMap(([second, counted]) => [
        ["fill", "fill", step("outside", second, 1, counted), "read", "fill", "fill", "read"],
        ["fill", step("outside", second, 1, counted), "fill", "fill", "read"],
        ["fill", "fill", step("outside", second, 1, counted), ...saved(1, 1), "read", "fill", "fill", "read"],
      ]),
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
  const { extra, model: driven } = LIVE_DRIVERS[model];
  const spec = "verification/kernel-v2/models/" + model + ".spock";
  const args = ["--model", driven ?? model, "--json"];
  const generated = generate(spec, args);
  assert.equal(generated.covered_actions.length, generated.total_leaf_actions);
  const mixed = driven ? JSON.parse(run(spock, ["trace", "gen", spec, ...args, "--strategy", "random", "--count", "24", "--steps", "14", "--seed", "1"])).traces : [];
  const tests = [...generated.traces, ...mixed].map(({ events }) => {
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
    const fields = driven ? [] : ["--require-all-fields"];
    const report = JSON.parse(run(spock, ["trace", spec, "-", ...args, ...fields, "--require-actions", required], lines.join("\n") + "\n"));
    if (model === "tallies") {
      for (const [at, { action }] of steps.entries()) {
        const told = Object.keys(states[at + 1]).sort();
        assert.deepEqual(told, ["begin", "commit"].includes(action) ? [] : action === "read" ? ["at", "kept", "reader", "rows", "stage"] : ["at", "kept", "rows", "stage"]);
        const { kept } = states[at + 1];
        assert.ok(!kept || kept.at || kept.upto === 0 && kept.total === 0);
      }
    }
    if (model === "tallies" && steps.at(-1).action === "read") {
      const { said } = states.at(-1).reader;
      const wrong = { ...steps.at(-1), state: { ...states.at(-1), reader: { ...states.at(-1).reader, said: said + 1 } } };
      const refused = spawnSync(spock, ["trace", spec, "-", ...args],
        { cwd: root, input: [...lines.slice(0, -1), JSON.stringify(wrong)].join("\n") + "\n", encoding: "utf8" });
      assert.equal(refused.status, 14, refused.stderr);
      assert.equal(JSON.parse(refused.stdout).outcome.line, lines.length);
    }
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
