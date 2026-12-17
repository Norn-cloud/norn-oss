import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

export function runStore(spock, driver, archive = () => {}) {
  const spec = fileURLToPath(new URL("cell_store.spock", import.meta.url));
  const run = (bin, args, input) => execFileSync(bin, args, { encoding: "utf8", input, maxBuffer: 32 << 20 });
  const generated = JSON.parse(run(spock, ["trace", "gen", spec, "--strategy", "bfs", "--count", "32", "--json"]));
  assert.equal(generated.covered_actions.length + 1, generated.total_leaf_actions);
  const replays = [
    ...generated.traces.map(({ events }) => ({
      expected: "allowed",
      prefix: events.slice(1, -1).map(({ action, args }) => ({ action, args: args ?? [] })),
      trigger: { action: events.at(-1).action, args: events.at(-1).args ?? [] },
    })),
    { expected: "refused", prefix: [], trigger: { action: "State::claim", args: [0, 0] } },
    { expected: "refused", prefix: [{ action: "State::commit", args: [1] }], trigger: { action: "State::claim", args: [1, 0] } },
    { expected: "refused", prefix: [{ action: "State::commit", args: [1] }], trigger: { action: "State::claim", args: [0, 1] } },
    { expected: "refused", prefix: [{ action: "State::commit", args: [1] }], trigger: { action: "State::commit", args: [1] } },
    { expected: "refused", prefix: [], trigger: { action: "State::complete", args: [0, 0, 1] } },
    { expected: "refused", prefix: [{ action: "State::commit", args: [1] }, { action: "State::claim", args: [0, 0] }], trigger: { action: "State::complete", args: [1, 0, 1] } },
    { expected: "refused", prefix: [{ action: "State::commit", args: [1] }, { action: "State::claim", args: [0, 0] }], trigger: { action: "State::complete", args: [0, 1, 1] } },
  ];
  const covered = new Set();
  const seen = new Set();
  const refused = new Set();
  const request = ({ action, args }) => [action.replace(/^State::/, ""), args];
  for (const replay of replays) {
    if (!replay || seen.has(JSON.stringify(replay))) continue;
    const { prefix, trigger, expected } = replay;
    const [op] = request(trigger);
    const negative = expected === "refused";
    if (negative && !["commit", "claim", "complete"].includes(op)) continue;
    seen.add(JSON.stringify(replay));
    const steps = [...prefix, trigger].flatMap((step) => [request(step), ["reopen", []]]);
    const rows = run(driver, [], JSON.stringify(steps)).trim().split("\n").map((line) => JSON.parse(line));
    const native = rows.splice(0, steps.length + 1);
    assert.deepEqual(rows, native, "Transaction callback and SQLite diverged");
    const events = native.map(({ event }) => event);
    assert.deepEqual(events.slice(1).map((e) => e.args), steps.map(([, args]) => args));
    const actual = events.at(-2).action;
    assert.equal(actual === op, !negative, JSON.stringify(replay));
    if (negative) refused.add(op);
    for (const [i, row] of native.entries()) {
      if (!i) continue;
      if (i !== steps.length - 1) assert.equal(row.event.action, steps[i - 1][0]);
      if (["Applied", "Fresh", "Completed", "Settled"].includes(row.event.state.outcome)) continue;
      for (const field of ["head", "receipts", "pending", "claimed", "consumed"]) {
        assert.deepEqual(row[field], native[i - 1][field], row.event.action + " changed " + field);
      }
    }
    const trace = events.map((e) => JSON.stringify(e)).join("\n") + "\n";
    const report = JSON.parse(run(spock, ["trace", spec, "-", "--require-all-fields", "--require-actions", actual, "--json"], trace));
    assert.equal(report.outcome.kind, "matches");
    assert.equal(report.matched, events.length);
    for (const action of report.coverage.actions) covered.add(action);
    archive("cell_store." + seen.size + ".ndjson", native.map((r) => JSON.stringify(r)).join("\n") + "\n");
  }
  assert.deepEqual(covered, new Set(generated.covered_actions));
  assert.deepEqual(refused, new Set(["commit", "claim", "complete"]));
  return { replays: seen.size, actions: [...covered], refused: [...refused] };
}

if (fileURLToPath(import.meta.url) === process.argv[1]) {
  const [spock, driver] = process.argv.slice(2);
  assert.ok(spock && driver);
  console.log(JSON.stringify(runStore(spock, driver)));
}
