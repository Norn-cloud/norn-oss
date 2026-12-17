import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

export function runWrites(spock, driver, archive = () => {}) {
  const spec = fileURLToPath(new URL("cell_write.spock", import.meta.url));
  const run = (bin, args, input) => execFileSync(bin, args, { encoding: "utf8", input });
  const generated = JSON.parse(run(spock, ["trace", "gen", spec, "--strategy", "bfs", "--count", "32", "--json"]));
  assert.equal(generated.covered_actions.length + 1, generated.total_leaf_actions);
  const replays = [
    ...generated.traces.map(({ events }) => ({
      expected: "allowed",
      prefix: events.slice(1, -1).map(({ action, args }) => ({ action, args: args ?? [] })),
      trigger: { action: events.at(-1).action, args: events.at(-1).args ?? [] },
    })),
    { expected: "refused", prefix: [], trigger: { action: "State::reject", args: [0, 1] } },
    { expected: "refused", prefix: [], trigger: { action: "State::write", args: [1, 1] } },
  ];
  let index = 0;
  const covered = new Set();
  const check = (steps, replay) => {
    const lines = run(driver, [], JSON.stringify(steps)).trimEnd().split("\n");
    const length = steps.length + 1;
    assert.equal(lines.length, 3 * length);
    const memory = lines.slice(0, length);
    assert.deepEqual(lines.slice(length, 2 * length), memory, "SQLite diverged");
    assert.deepEqual(lines.slice(2 * length), memory, "Transaction callback diverged");
    const trace = memory.join("\n") + "\n";
    const events = memory.map((line) => JSON.parse(line));
    assert.equal(events.length, steps.length + 1);
    assert.deepEqual(events.slice(1).map((e) => e.args), steps);
    if (replay) {
      const { prefix, trigger, expected } = replay;
      assert.deepEqual(events.slice(1, -1).map((e) => "State::" + e.action), prefix.map((s) => s.action));
      assert.ok(["allowed", "refused"].includes(expected));
      assert.equal("State::" + events.at(-1).action === trigger.action, expected === "allowed");
    }
    const gate = replay ? ["--require-actions", events.at(-1).action] : ["--require-all-actions"];
    const report = JSON.parse(run(spock, ["trace", spec, "-", "--require-all-fields", ...gate, "--json"], trace));
    assert.equal(report.outcome.kind, "matches");
    assert.equal(report.matched, events.length);
    archive("cell_write." + index++ + ".ndjson", trace);
    for (const action of report.coverage.actions) covered.add(action);
  };

  for (const replay of replays) {
    assert.ok(replay);
    check([...replay.prefix, replay.trigger].map((step) => step.args), replay);
  }
  assert.deepEqual(covered, new Set(generated.covered_actions));
  const word = (x) => BigInt.asUintN(64, x);
  const stride = 0x9e3779b97f4a7c15n;
  for (let index = 0n; index < 16n; index++) {
    let seed = word(index * stride);
    const steps = Array.from({ length: 32 }, () => {
      seed = word(seed + stride);
      let z = word((seed ^ (seed >> 30n)) * 0xbf58476d1ce4e5b9n);
      z = word((z ^ (z >> 27n)) * 0x94d049bb133111ebn);
      z ^= z >> 31n;
      return [Number(z & 3n), 1 + Number((z >> 2n) & 1n)];
    });
    check(steps);
  }
  return { replays: replays.length, seeds: 16, actions: [...covered] };
}

if (fileURLToPath(import.meta.url) === process.argv[1]) {
  const [spock, driver] = process.argv.slice(2);
  assert.ok(spock && driver, "usage: node formal/spock/cell_write.mjs SPOCK CELL_WRITE");
  console.log(JSON.stringify(runWrites(spock, driver)));
}
