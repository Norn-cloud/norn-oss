import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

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

export function checkProtocols() {
  const checks = [
    ["quantity-ledger", "resolution", "ok", 0],
    ["quantity-ledger", "scenario", "ok", 0],
    ["quantity-ledger", "progress", "ok", 0],
    ["approval", "approval_paths", "ok", 2],
    ["approval", "self_approval", "invariant", 0],
    ["approval", "stale_approval", "invariant", 0],
    ["visibility", "visibility_paths", "ok", 4],
    ["visibility", "leaked_count", "invariant", 0],
    ["visibility", "unmasked_secret", "invariant", 0],
    ["visibility", "lost_marking", "invariant", 0],
    ["timers", "timer_paths", "ok", 5],
    ["timers", "cancelled_fire", "step_property", 0],
    ["overlay", "overlay_paths", "ok", 4],
    ["overlay", "abort_leak", "step_property", 0],
    ["outbox", "outbox_paths", "ok", 4],
    ["outbox", "fence_bypass", "step_property", 0],
    ["external-work", "external_work_paths", "ok", 6],
    ["external-work", "late_report", "step_property", 0],
    ["external-work", "unasked_retry", "step_property", 0],
    ["external-work", "skipped_round", "invariant", 0],
    ["external-work", "repeated_success", "step_property", 0],
    ["external-work", "fenced_claim", "step_property", 0],
    ["external-work", "second_claim", "step_property", 0],
    ["external-work", "forgotten_attempt", "step_property", 0],
    ["external-work", "kept_authorization", "step_property", 0],
    ["external-work", "unchecked_result", "step_property", 0],
    ["external-work", "early_compensation", "step_property", 0],
    ["external-work", "same_claim", "step_property", 0],
    ["external-work", "foreign_token", "step_property", 0],
    ["external-work", "crash_closes", "step_property", 0],
    ["external-work", "old_decision", "step_property", 0],
    ["external-work", "kept_confirmation", "step_property", 0],
    ["external-work", "late_reissue", "step_property", 0],
    ["external-work", "late_result", "step_property", 0],
    ["external-work", "unasked_compensation", "step_property", 0],
    ["external-work", "settled_reissue", "step_property", 0],
    ["search-deletions", "deletion_paths", "ok", 3],
    ["search-deletions", "cleared_marker", "invariant", 0],
    ["search-deletions", "lowered_marker", "invariant", 0],
    ["search-deletions", "raised_marker", "invariant", 0],
    ["tallies", "tally_paths", "ok", 7],
    ["tallies", "tallies_driven", "ok", 0],
    ["tallies", "published_early", "invariant", 0],
    ["tallies", "stamped_late", "invariant", 0],
    ["tallies", "any_commit", "invariant", 0],
    ["tallies", "any_outside", "invariant", 0],
    ["tallies", "partial_answer", "invariant", 0],
    ["tallies", "no_refresh", "invariant", 0],
    ["tallies", "follows_first", "invariant", 0],
    ["tallies", "keeps_failed", "invariant", 0],
    ["tallies", "clears_on_undo", "step_property", 0],
    ["tallies", "restarts", "property", 0],
    ["tallies", "ignores", "property", 0],
    ["tallies", "restarts_part", "property", 0],
    ["tallies", "silent", "property", 0],
    ["tallies", "never_waits", "property", 0],
  ];
  for (const [file, model, outcome, witnesses] of checks) {
    const spec = fileURLToPath(new URL("models/" + file + ".spock", import.meta.url));
    const result = spawnSync(process.argv[2] ?? "spock", ["check", spec, "--model", model, "--json"],
      { encoding: "utf8", timeout: 60000 });
    if (result.error) throw result.error;
    assert.equal(result.status, 0, result.stderr + result.stdout.slice(0, 1000));
    const report = JSON.parse(result.stdout);
    assert.equal(report.model, model);
    assert.equal(report.outcome.kind, outcome);
    assert.equal(report.passed, true);
    assert.deepEqual(report.unchecked, []);
    assert.equal(report.witnesses?.length ?? 0, witnesses);
  }
}
