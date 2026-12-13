// Capture and replay a fixed, bounded schedule for each SQLite protocol.
// Run against the checkout recorded in the archive. Replay never rewrites it.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { checkTrace, nativeTransfer, spockTrace } from "./validate_traces.mjs";

const [mode, dir, revision, bin] = process.argv.slice(2);
assert.ok(mode === "capture" || mode === "replay");
assert.match(revision, /^[0-9a-f]{40}$/);
const version = execFileSync(bin, ["--version"], { encoding: "utf8" }).trim();
assert.equal(version, "spock 0.17.0");
const hash = (bytes) => createHash("sha256").update(bytes).digest("hex");
const models = ["cell_fork", "definitions_apply", "upload_worker", "commit_reactivity"];
// Actor and refusal are native observations. Spock projects neither field,
// so check every row before constructing a model event or persisting evidence.
const actors = {
  cell_fork: { init: "cell", commit: "live", create: "fork", fork_write: "fork", read: "fork", discard: "fork", expire: "fork" },
  definitions_apply: { init: "cell", begin: "principal", finish: "principal", apply: "admin" },
  upload_worker: { init: "cell", launch: "cell", deliver: "worker", restart: "cell" },
  commit_reactivity: { init: "cell", subscribe: "subscriber", unsubscribe: "subscriber", commit: "writer" },
};
const refusalsByStep = {
  cell_fork: [
    { seq: 7, action: "fork_write", outcome: "ForkClosed", code: "fork_closed" },
    { seq: 8, action: "read", outcome: "ForkClosed", code: "fork_closed" },
  ],
  definitions_apply: [
    { seq: 4, action: "apply", outcome: "StaleApply", code: "definition_version_conflict" },
    { seq: 6, action: "finish", outcome: "StaleAction", code: "definition_version_conflict" },
  ],
};

// A trace may satisfy a model and still belong to a different schedule.
// Check the seed on every step, including init (projected as state only).
function scheduleArgs(protocol, seed) {
  assert.ok(seed === 1 || seed === 2);
  const other = 3 - seed;
  const watched = seed - 1;
  switch (protocol) {
    case "cell_fork":
      return [[], [seed], [], [other], [seed], [], [], [other], []];
    case "definitions_apply":
      return [[], [0, seed], [0], [1, seed], [0], [1], [1], [0, seed], [0],
        [1, other], [1], [2], [1, other], [1], [0, seed], [0]];
    case "commit_reactivity": {
      const subscription = [0, [watched]];
      return [[], subscription, [watched], [1 - watched], [watched], [0], [watched], subscription];
    }
    case "upload_worker": {
      const first = [2 - seed, 1, 2];
      const second = [seed - 1, 1, 1];
      const args = [[], [0, seed], [1, other], first, first, second, [], first, second];
      if (seed === 2) args.splice(4, 0, []);
      return args;
    }
    default:
      assert.fail("unknown native protocol");
  }
}

function nativeObservations(protocol, seed, rows) {
  const args = scheduleArgs(protocol, seed);
  assert.equal(rows.length, args.length, protocol + ": wrong native schedule length");
  const refusals = [];
  for (const [seq, row] of rows.entries()) {
    const where = protocol + " step " + seq;
    assert.deepEqual(row.args, args[seq], where + ": wrong native arguments");
    const roles = actors[protocol];
    assert.ok(Object.hasOwn(roles, row.action), where + ": unexpected action");
    assert.equal(row.actor, roles[row.action], where + ": wrong native actor");
    const keys = ["action", "actor", "after", "args", "outcome"];
    if (refusalsByStep[protocol]) keys.push("refusal");
    assert.deepEqual(Object.keys(row).sort(), keys, where + ": wrong native fields");
    if (row.refusal == null) continue;
    const { action, outcome, refusal: code } = row;
    refusals.push({ seq, action, outcome, code });
    const before = rows[seq - 1]?.after;
    assert.ok(before, where + ": refused initialization");
    // Finishing a stale call clears the prior apply request's expected version.
    // The projected catalog, calls, receipts and effect count must stay intact.
    const expected = outcome === "StaleAction" ? { ...before, expected: 0 } : before;
    assert.deepEqual(row.after, expected, where + ": refusal changed state");
  }
  assert.deepEqual(refusals, refusalsByStep[protocol] ?? [], protocol + ": wrong native refusals");
  return refusals;
}

const digest = Object.fromEntries([...models, "commitment", "handoff"].map((id) =>
  [id, hash(readFileSync(new URL(id + ".spock", import.meta.url)))]));
const evidence = { revision, version, models: digest, captures: [] };
const archive = (file, bytes) => {
  const path = join(dir, file);
  if (mode === "capture") writeFileSync(path, bytes, { flag: "wx" });
  else assert.equal(readFileSync(path, "utf8"), bytes, file);
};

function compare(protocol, events, reject) {
  const text = events.map((row) => JSON.stringify(row)).join("\n") + "\n";
  const oracle = checkTrace(text);
  assert.equal(oracle.protocol, protocol);
  const model = spockTrace(bin, protocol, text);
  if (reject) {
    assert.equal(oracle.findings[0]?.rule, reject);
    assert.equal(oracle.findings[0]?.line, events.length);
    assert.equal(model.status, 14, model.output);
    assert.equal(model.line, events.length, model.output);
  } else {
    assert.deepEqual(oracle.findings, []);
    assert.ok(model.accepted, model.output);
  }
  return text;
}

function check(protocol, seed, rows) {
  const refusals = nativeObservations(protocol, seed, rows);
  for (const [seq, row] of rows.entries()) {
    const wrongArgs = rows.slice();
    wrongArgs[seq] = { ...row, args: [...row.args, seed] };
    assert.throws(() => nativeObservations(protocol, seed, wrongArgs), /wrong native arguments/);
  }
  const wrongRole = rows.slice();
  wrongRole[0] = { ...rows[0], actor: rows.find((row) => row.actor !== "cell").actor };
  assert.throws(() => nativeObservations(protocol, seed, wrongRole), /wrong native actor/);
  for (const { seq } of refusals) {
    const missing = rows.slice();
    missing[seq] = { ...rows[seq], refusal: null };
    assert.throws(() => nativeObservations(protocol, seed, missing), /wrong native refusals/);
    const changed = structuredClone(rows);
    if (protocol === "cell_fork") changed[seq].after.fork_writes.push(seed);
    else changed[seq].after.effects += 1;
    assert.throws(() => nativeObservations(protocol, seed, changed), /refusal changed state/);
  }
  const events = rows.map(({ refusal, ...row }, seq) => ({
    ...row, seq, protocol, before: seq === 0 ? null : rows[seq - 1].after,
  }));
  if (protocol === "commit_reactivity") {
    const name = protocol + "." + seed;
    assert.deepEqual(events.map((e) => e.action),
      ["init", "subscribe", "commit", "commit", "commit", "unsubscribe", "commit", "subscribe"]);
    assert.deepEqual(events.map((e) => e.outcome),
      ["Ready", "Subscribed", "Committed", "Committed", "Committed", "Unsubscribed", "Committed", "Subscribed"]);
    const detached = events[5].after.subs[0];
    assert.equal(detached.active, false);
    assert.deepEqual(events[6].after.subs[0], detached);
    const resumed = events[7].after.subs[0];
    assert.deepEqual([resumed.active, resumed.epoch, resumed.since, resumed.dirty], [true, 2, 4, 4]);
    const stale = structuredClone(events);
    stale.at(-1).after.subs[0].dirty = detached.dirty;
    archive(name + ".stale-cursor.ndjson", compare(protocol, stale, "no_lost_invalidations"));
    archive(name + ".ndjson", compare(protocol, events));
    const adverse = structuredClone(events.slice(0, 5));
    adverse.at(-1).after.subs[0].dirty = 1;
    archive(name + ".adverse.ndjson", compare(protocol, adverse, "no_lost_invalidations"));
    console.log(mode, name, events.length, "steps, rejected no_lost_invalidations at", adverse.length);
    return null;
  }
  if (protocol === "upload_worker") {
    const name = protocol + "." + seed;
    const actions = ["init", "launch", "launch", "deliver", "deliver", "deliver", "restart", "deliver", "deliver"];
    const outcomes = ["Ready", "Launched", "Launched", "Accepted", "Duplicate", "Accepted", "Restarted", "Duplicate", "Duplicate"];
    if (seed === 2) {
      actions.splice(4, 0, "restart");
      outcomes.splice(4, 0, "Restarted");
      const restart = events[4];
      assert.deepEqual(restart.before.jobs[1].lease, { Held: 0 });
      assert.deepEqual(restart.after.jobs, [
        restart.before.jobs[0], { ...restart.before.jobs[1], lease: { Orphaned: 0 } },
      ]);
      assert.deepEqual(restart.after.network, restart.before.network);
      assert.equal(restart.after.restarts, 1);
      assert.deepEqual(events[6].args, [1, 1, 1]);
      assert.deepEqual(events[6].after.jobs[1], { generation: 1, lease: "Free", receipt: 1, applied: 1 });
      const overdue = structuredClone(events.slice(0, 5));
      overdue.at(-1).after.jobs[1].lease.Orphaned = 3;
      archive(name + ".overdue.ndjson", compare(protocol, overdue, "no_orphaned_lock"));
    }
    assert.deepEqual(events.map((e) => e.action), actions);
    assert.deepEqual(events.map((e) => e.outcome), outcomes);
    assert.equal(events.at(-1).after.restarts, seed);
    const pending = seed - 1;
    const retryIndex = outcomes.indexOf("Duplicate");
    const retry = events[retryIndex];
    assert.equal(events[3].args[0], 1 - pending);
    assert.deepEqual(retry.args, events[3].args);
    assert.deepEqual(retry.after, { ...retry.before, delivered: events[3].after.delivered });
    assert.deepEqual(retry.after.jobs[pending], {
      generation: 1, lease: seed === 1 ? { Held: 0 } : { Orphaned: 0 }, receipt: null, applied: 0,
    });
    assert.deepEqual(events[retryIndex + 1].args, [pending, 1, 1]);
    // A duplicate must not credit the other FIFO, even with its correct payload.
    const crossed = structuredClone(events.slice(0, retryIndex + 1));
    crossed.at(-1).after.jobs[pending] = { generation: 1, lease: "Free", receipt: 1, applied: 1 };
    archive(name + ".crossed.ndjson", compare(protocol, crossed, "stale_receipt_rejected"));
    archive(name + ".ndjson", compare(protocol, events));
    const adverse = structuredClone(events.slice(0, -1));
    const last = adverse.at(-1);
    last.after.jobs[last.args[0]].applied = 2;
    archive(name + ".adverse.ndjson", compare(protocol, adverse, "single_effect"));
    console.log(mode, name, events.length, "steps, rejected single_effect at", adverse.length);
    return null;
  }
  const fork = protocol === "cell_fork";
  const close = seed === 1 ? "discard" : "expire";
  const required = fork
    ? ["init", "commit", "create", "commit", "fork_write", "read", close, "fork_write", "read"]
    : ["init", "begin", "finish", "begin", "apply", "apply", "finish", "begin", "finish",
      "begin", "finish", "apply", "begin", "finish", "begin", "finish"];
  assert.deepEqual(events.map((e) => e.action), required);
  assert.deepEqual(events.map((e) => e.outcome), fork
    ? ["Ready", "Applied", "Applied", "Applied", "Applied", "Returned", "Applied", "ForkClosed", "ForkClosed"]
    : ["Ready", "Began", "Committed", "Began", "StaleApply", "Installed", "StaleAction", "Began", "Replayed",
      "Began", "Committed", "Installed", "Began", "Replayed", "Began", "Replayed"]);
  const name = protocol + "." + seed;
  if (!fork) {
    // At version three the keys must still return the distinct original
    // results from versions one and two, even in reverse publication order.
    const expected = [seed, 3 - seed].map((payload, slot) => ({
      payload, version: slot + 1, result: 10 * (slot + 1) + payload,
    }));
    for (const [seq, slot] of [[13, 1], [15, 0]]) {
      const row = events[seq].after;
      assert.deepEqual([row.version, row.slot, row.effects, row.receipts, row.result],
        [3, slot, 2, expected, expected[slot].result]);
      const crossed = structuredClone(events.slice(0, seq + 1));
      crossed.at(-1).after.result = expected[1 - slot].result;
      archive(name + ".crossed-" + slot + ".ndjson", compare(protocol, crossed, "no_cross_version_replay"));
    }
  }
  const first = refusals[0];
  const bytes = compare(protocol, events.slice(0, first.seq + 1));
  archive(name + ".first-refusal.ndjson", bytes);
  archive(name + ".ndjson", compare(protocol, events));
  // Retain only the prefix through the first injected divergence.
  const adverse = structuredClone(events.slice(0, fork ? 5 : 6));
  const last = adverse.at(-1).after;
  if (fork) last.live.push(seed);
  else last.schema = 1;
  const rule = fork ? "monotonic_head" : "no_torn_reads";
  archive(name + ".adverse.ndjson", compare(protocol, adverse, rule));
  console.log(mode, name, events.length, "steps, rejected", rule, "at", adverse.length);
  return { ...first, sha256: hash(bytes) };
}

const transfer = join(dir, "transfer.json");
evidence.transfer = { sha256: hash(readFileSync(transfer)), histories: {} };
nativeTransfer(bin, transfer, (file, bytes) => {
  archive(file, bytes);
  evidence.transfer.histories[file] = hash(bytes);
}, (refusals) => {
  evidence.transfer.firstRefusals = refusals;
});
for (const seed of [1, 2]) {
  const raw = readFileSync(join(dir, seed + ".json"));
  const histories = JSON.parse(raw);
  assert.deepEqual(Object.keys(histories).sort(), [...models].sort());
  const refusals = Object.fromEntries(models.map((protocol) =>
    [protocol, check(protocol, seed, histories[protocol])]).filter(([, refusal]) => refusal !== null));
  assert.deepEqual(Object.keys(refusals).sort(), Object.keys(refusalsByStep).sort());
  evidence.captures.push({ seed, sha256: hash(raw), firstRefusals: refusals });
}
archive("manifest.json", JSON.stringify(evidence, null, 2) + "\n");
