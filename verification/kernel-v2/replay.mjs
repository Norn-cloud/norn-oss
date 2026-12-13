import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";

export function replay(spec, model, steps, corrupt = false) {
  const args = ["trace", spec, "-", "--model", model, "--json", "--require-all-fields"];
  if (model !== "projection") args.push("--require-all-actions");
  const input = steps.map(s => JSON.stringify(s)).join("\n") + "\n";
  const result = spawnSync(process.argv[2] ?? "spock", args, { input, encoding: "utf8", timeout: 30000 });
  if (result.error) throw result.error;
  assert.equal(result.status, corrupt ? 14 : 0, result.stderr + result.stdout.slice(0, 1000));
  const report = JSON.parse(result.stdout);
  assert.equal(report.model, model);
  assert.equal(report.outcome.kind, corrupt ? "diverges" : "matches");
  if (corrupt) assert.equal(report.outcome.line, 2);
  else assert.equal(report.matched, steps.length);
}
