#!/usr/bin/env node
import assert from "node:assert/strict";
import { readFileSync, readdirSync, existsSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { basename, delimiter, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual as eq } from "node:util";

const HERE = dirname(fileURLToPath(import.meta.url));
const SCHEMA = JSON.parse(readFileSync(join(HERE, "trace.schema.json"), "utf8"));
const PROTOCOLS = Object.fromEntries(
  SCHEMA.oneOf.map((branch) => [
    branch.properties.protocol.const,
    {
      ...branch["x-spock"],
      actions: branch.properties.action.enum,
      actors: branch.properties.actor.enum,
      outcomes: branch.properties.outcome.enum,
    },
  ]),
);

const parse = (text) =>
  text
    .split("\n")
    .map((raw, index) => ({ raw, line: index + 1 }))
    .filter(({ raw }) => raw.trim() !== "");

const stateOf = (event) => ({ ...event.after, outcome: event.outcome });

function role(protocol, action) {
  if (action === "init") return "cell";
  switch (protocol) {
    case "cell_fork":
      if (action === "cleanup") return "cell";
      return ["commit", "compact"].includes(action) ? "live" : "fork";
    case "definitions_apply":
      return action === "apply" ? "admin" : "principal";
    case "upload_worker":
      return action === "tick" ? "clock" : action === "deliver" ? "worker" : "cell";
    case "commit_reactivity":
      if (action === "commit") return "writer";
      return ["begin", "send"].includes(action) ? "pusher" : "subscriber";
  }
}

function validVectors(protocol, s) {
  const pair = (xs) => Array.isArray(xs) && xs.length === 2;
  switch (protocol) {
    case "upload_worker":
      return pair(s.jobs) && s.jobs.every((job) => job != null);
    case "commit_reactivity":
      return pair(s.subs) && Array.isArray(s.journal) && s.subs.every((sub) => Array.isArray(sub?.footprint));
    case "cell_fork":
      return [s.rows, s.live, s.prefix, s.fork_writes].every(Array.isArray);
    case "definitions_apply":
      return pair(s.receipts) && pair(s.calls) && [0, 1].includes(s.slot);
    default:
      return false;
  }
}

export function checkTrace(text) {
  const findings = [];
  const fail = (line, rule, detail) => findings.push({ line, rule, detail });
  let protocol = null;
  let prev = null;
  for (const [index, { raw, line }] of parse(text).entries()) {
    let event;
    try {
      event = JSON.parse(raw);
    } catch (error) {
      fail(line, "json", error.message);
      break;
    }
    const keys = event && typeof event === "object" && !Array.isArray(event) ? Object.keys(event).sort() : [];
    if (!eq(keys, [...SCHEMA.required].sort())) {
      fail(line, "shape", `keys must be exactly ${SCHEMA.required.join(", ")}`);
      break;
    }
    protocol ??= event.protocol;
    const spec = PROTOCOLS[protocol];
    if (!Object.hasOwn(PROTOCOLS, protocol) || event.protocol !== protocol) {
      fail(line, "protocol", `${event.protocol} is unknown or differs from ${protocol}`);
      break;
    }
    const shapeErrors = [
      [event.seq === index, `seq ${event.seq} must be ${index}`],
      [spec.actions.includes(event.action), `action ${event.action} is not in ${protocol}`],
      [spec.actors.includes(event.actor), `actor ${event.actor} is not in ${protocol}`],
      [spec.outcomes.includes(event.outcome), `outcome ${event.outcome} is not in ${protocol}`],
      [Array.isArray(event.args), "args must be an array"],
      [event.after !== null && typeof event.after === "object" && !Array.isArray(event.after), "after must be an object"],
      [index === 0 ? event.action === "init" && event.before === null : event.action !== "init", "only line 1 is init, with before null"],
      [index === 0 || eq(event.before, prev.after), "before must equal the previous line's after"],
    ].filter(([ok]) => !ok);
    for (const [, detail] of shapeErrors) fail(line, "shape", detail);
    if (shapeErrors.length > 0) break;
    if (!validVectors(protocol, event.after)) {
      fail(line, "shape", "missing or malformed protocol vectors");
      break;
    }
    if (event.actor !== role(protocol, event.action) || (index === 0 && event.args.length)) {
      fail(line, "metadata", "unexpected actor or initialization arguments");
      break;
    }
    prev = event;
  }
  if (prev === null && findings.length === 0) {
    fail(1, "empty", "trace has no events");
  }
  return { protocol, findings };
}

export const toSpockJsonl = (text) =>
  parse(text)
    .map(({ raw }) => JSON.parse(raw))
    .map((event) => JSON.stringify(event.seq === 0 ? { state: stateOf(event) } : { action: event.action, args: event.args, state: stateOf(event) }))
    .join("\n") + "\n";

const findSpock = (explicit) => {
  if (explicit) return explicit;
  if (process.env.SPOCK_BIN) return process.env.SPOCK_BIN;
  return (process.env.PATH ?? "")
    .split(delimiter)
    .map((dir) => join(dir, "spock"))
    .find((candidate) => existsSync(candidate)) ?? null;
};

const runSpock = (bin, args, input) => {
  const run = spawnSync(bin, args, { input, timeout: args[0] === "trace" ? 30000 : undefined, encoding: "utf8", maxBuffer: 64 << 20 });
  if (run.error) throw run.error;
  return { status: run.status, stdout: run.stdout, output: `${run.stdout}${run.stderr}` };
};

// Only divergence rejects an observation. Exits 12/13 mean the model
// *matched* the trace and violated its own invariant or property instead.
function traceVerdict({ status, stdout, output }, spec, model, states) {
  if (status !== 0 && status !== 14) throw new Error("unexpected Spock trace exit " + status + ": " + output);
  const report = JSON.parse(stdout);
  assert.equal(report.version, 1);
  assert.equal(report.spec, spec);
  assert.equal(report.model, model);
  assert.equal(report.trace, "<stdin>");
  assert.ok(states > 0);
  assert.equal(report.states, states);
  const accepted = status === 0;
  assert.equal(report.outcome.kind, accepted ? "matches" : "diverges");
  const line = accepted ? null : report.outcome.line;
  if (!accepted) assert.ok(Number.isInteger(line) && line >= 1 && line <= states);
  assert.equal(report.matched, accepted ? states : line - 1);
  return { accepted, status, line, output };
}

export function matchSpockTrace(bin, spec, model, input) {
  const run = runSpock(bin, ["trace", spec, "-", "--model", model, "--json"], input);
  return traceVerdict(run, spec, model, parse(input).length);
}

function observation(value, field) {
  if (value === "None") return null;
  if (Array.isArray(value)) {
    const values = value.map((item) => observation(item));
    return ["network", "footprint"].includes(field)
      ? values.sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b))) : values;
  }
  if (!value || typeof value !== "object") return value;
  if (Object.hasOwn(value, "Some") && Object.keys(value).length === 1) return observation(value.Some);
  return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, observation(item, key)]));
}

export const spockTrace = (bin, protocol, text) => {
  const { spec, model } = PROTOCOLS[protocol];
  const input = toSpockJsonl(text);
  const path = join(HERE, spec);
  const run = runSpock(bin, ["trace", path, "-", "--model", model, "--json", "--require-all-fields"], input);
  const rows = parse(input);
  const result = traceVerdict(run, path, model, rows.length);
  const report = JSON.parse(run.stdout);
  if (result.accepted) {
    assert.equal(report.behavior.length, rows.length);
    for (const [index, step] of report.behavior.entries()) {
      const row = JSON.parse(rows[index].raw);
      assert.deepEqual(observation(step.state), observation(row.state), "incomplete state at " + (index + 1));
      assert.deepEqual(step.args, row.args ?? []);
    }
  }
  return result;
};

function reportControls() {
  const report = { version: 1, spec: "s", model: "m", trace: "<stdin>", states: 3, matched: 1,
    outcome: { kind: "diverges", line: 2 } };
  const check = (status, edit = {}) => traceVerdict({
    status, stdout: JSON.stringify({ ...report, ...edit }), output: "matches line 2 of <stdin>",
  }, "s", "m", 3);
  assert.equal(check(14).line, 2);
  assert.ok(check(0, { matched: 3, outcome: { kind: "matches" } }).accepted);
  for (const edit of [{ version: 2 }, { spec: "other" }, { model: "other" }, { trace: "file" },
    { states: 2 }, { matched: 2 }, { outcome: { kind: "matches" } },
    { outcome: { kind: "diverges", line: 4 }, matched: 3 }]) {
    assert.throws(() => check(14, edit), assert.AssertionError);
  }
  assert.throws(() => check(0, { outcome: { kind: "matches" } }), assert.AssertionError);
  for (const [status, kind] of [[12, "invariant"], [13, "step_property"]]) {
    assert.throws(() => check(status, { outcome: { kind, line: 2 } }), /unexpected Spock trace exit/);
  }
}

const verdict = (oracle, spock) => {
  const parts = [`oracle=${oracle.findings.length === 0 ? "accept" : `reject@${oracle.findings[0].line}:${oracle.findings[0].rule}`}`];
  if (spock) parts.push(`spock=${spock.accepted ? "accept" : `reject@${spock.line}(exit ${spock.status})`}`);
  return parts.join(" ");
};

// Full history length, then the first rejected event (or the final valid event).
// Counting files alone lets a duplicate race stand in for a missing scenario.
const histories = {
  "cell_fork.valid": [20, "commit", "Applied"],
  "cell_fork.race-fork-mutation-leak": [6, "fork_write", "Applied", 5, "monotonic_head"],
  "cell_fork.race-refused-write-mutates": [16, "fork_write", "ForkClosed", 16, "tombstone_rejects_writes"],
  "cell_fork.race-tombstone-write": [8, "finish", "Returned", 7, "closed_serves_nothing"],
  "commit_reactivity.valid": [18, "send", "Sent"],
  "commit_reactivity.race-lost-invalidation": [5, "commit", "Committed", 4, "no_lost_invalidations"],
  "commit_reactivity.race-reconnect-skips-catchup": [8, "subscribe", "Subscribed", 7, "no_lost_invalidations"],
  "definitions_apply.valid": [15, "finish", "Replayed"],
  "definitions_apply.race-conflicting-payload": [11, "finish", "Replayed", 11, "no_cross_version_replay"],
  "definitions_apply.race-cross-version-replay": [6, "finish", "Replayed", 6, "no_cross_version_replay"],
  "definitions_apply.race-torn-cutover": [4, "apply", "Installed", 3, "no_torn_reads"],
  "upload_worker.valid": [13, "deliver", "Duplicate"],
  "upload_worker.race-orphaned-lock": [6, "tick", "Ticked", 6, "no_orphaned_lock"],
  "upload_worker.race-stale-receipt": [7, "deliver", "Accepted", 6, "stale_receipt_rejected"],
};

// Replay and diff both finish against their begin ticket. Keep the trace
// through the first wrong result so later before/after checks cannot mask it.
function deliveryControls(bin, protocol, rows) {
  const worker = protocol === "upload_worker";
  const rule = worker ? "upload_transition" : "reactivity_transition";
  const events = rows.map(({ raw }) => JSON.parse(raw));
  const controls = worker ? [
    [3, (e) => { e.after.network.pop(); }],
    [4, (e) => { e.after.restarts++; }],
    [8, (e) => { e.outcome = "Duplicate"; }],
    [11, (e) => { e.outcome = "Accepted"; }],
  ] : [
    [4, (e) => { e.after.subs[0].inflight.through++; }],
    [6, (e) => { e.outcome = "Dropped"; }],
    [11, (e) => { e.outcome = "Sent"; }],
    [13, (e) => { e.after.subs[1].epoch++; }],
  ];
  for (const [line, edit] of controls) {
    const prefix = structuredClone(events.slice(0, line));
    edit(prefix.at(-1));
    const text = prefix.map((row) => JSON.stringify(row)).join("\n") + "\n";
    const first = checkTrace(text).findings[0];
    const model = bin && spockTrace(bin, protocol, text);
    if (first || model.status !== 14 || model.line !== line) {
      throw new Error(rule + " wrong verdict at " + line + ": " + JSON.stringify({ first, model }));
    }
  }
}

function definitionsControls(bin, rows) {
  const events = rows.map(({ raw }) => JSON.parse(raw));
  // Actor and init args are omitted from Spock's projection.
  for (const [line, edit, projected] of [
    [1, (e) => e.args.push(1), false],
    [2, (e) => { e.actor = "admin"; }, false],
    [3, (e) => { e.args[1] = 1; }, true],
    [4, (e) => { e.after.result = e.after.receipts[0].result = 12; }, true],
    [5, (e) => { e.args[0] = 1; }, true],
    [7, (e) => { e.outcome = "KeyConflict"; }, true],
    [11, (e) => { e.outcome = "StaleAction"; }, true],
  ]) {
    const prefix = structuredClone(events.slice(0, line));
    edit(prefix.at(-1));
    const text = prefix.map((row) => JSON.stringify(row)).join("\n") + "\n";
    const first = checkTrace(text).findings[0];
    const model = projected && bin && spockTrace(bin, "definitions_apply", text);
    if (projected ? first || model.status !== 14 || model.line !== line
        : first?.line !== line || first.rule !== "metadata") {
      throw new Error("wrong definitions verdict at " + line + ": " + JSON.stringify({ first, model }));
    }
  }
}

function forkControls(bin, rows) {
  const events = rows.map(({ raw }) => JSON.parse(raw));
  // Actor and init arguments disappear in toSpockJsonl. Check them before
  // comparing observable state changes with the model.
  for (const [index, edit] of [[0, { args: [1] }], [1, { actor: "fork" }]]) {
    const prefix = events.slice(0, index + 1);
    prefix[index] = { ...prefix[index], ...edit };
    const text = prefix.map((row) => JSON.stringify(row)).join("\n");
    const first = checkTrace(text).findings[0];
    if (first?.line !== index + 1 || first.rule !== "metadata") {
      throw new Error("unbound fork metadata at step " + index);
    }
  }
  const controls = [
    [11, "ReplayRows", (s) => s.rows.push(s.fork_writes.at(-1))],
    [11, "ReplayRows", (s) => s.rows.pop()],
    [14, "DiffRows", (s) => s.rows.pop()],
  ];
  for (const [line, served, mutate] of controls) {
    const prefix = structuredClone(events.slice(0, line));
    const last = prefix.at(-1);
    if (last.action !== "finish" || last.after.served !== served) throw new Error("missing " + served);
    mutate(last.after);
    const text = prefix.map((row) => JSON.stringify(row)).join("\n") + "\n";
    const first = checkTrace(text).findings[0];
    const model = bin && spockTrace(bin, "cell_fork", text);
    if (first || model.status !== 14 || model.line !== line) {
      throw new Error("wrong ticket verdict at " + line + ": " + JSON.stringify({ first, model }));
    }
  }
}

function selfTest(bin, requireSpock) {
  reportControls();
  if (!bin) throw new Error("spock not found: pass --spock PATH or set SPOCK_BIN");
  // Refusals are omitted from Spock's JSONL. Losing a native refusal
  // must still fail at that event, even with entirely correct state.
  for (const result of transferSchedules) {
    const expected = expectedTransfer(result);
    const owner = expected.findIndex((step) => step.action === "old_owner");
    if (owner < 0 || expected[owner].refusal !== "stale_ownership") {
      throw new Error(`missing ${result} stale owner control`);
    }
    const missing = structuredClone(expected);
    delete missing[owner].refusal;
    if (firstDifference(expected, missing) !== owner
        || firstDifference(expected, expected.slice(0, -1)) !== expected.length - 1) {
      throw new Error(`incomplete ${result} transfer history accepted`);
    }
  }
  const dir = join(HERE, "fixtures");
  const fixtures = readdirSync(dir).filter((f) => f.endsWith(".ndjson")).sort();
  const requiredFiles = Object.keys(histories).map((name) => name + ".ndjson");
  const missingFiles = requiredFiles.filter((file) => !fixtures.includes(file));
  const unknownFiles = fixtures.filter((file) => !requiredFiles.includes(file));
  if (missingFiles.length || unknownFiles.length) {
    throw new Error(`missing fixtures [${missingFiles}], fixtures without expectations [${unknownFiles}]`);
  }
  let failures = 0;
  const seen = new Map(Object.keys(PROTOCOLS).map((p) => [p, { valid: 0, race: 0 }]));
  if (bin) {
    const suite = runSpock(bin, ["check", HERE], "");
    // Include expected counterexamples. A missing model must not silently pass.
    const models = suite.output.match(/(\d+) models: (\d+) passed, 0 failed/);
    const required = {
      cell_write: ["conditional_write (ok)"],
      backup: ["backup (ok)", "partial_backup (invariant(State::consistent))",
        "stale_reader (invariant(State::readable))", "replace_installed (step_property(State::monotone))"],
      cell_fork: ["fork (ok)", "fork_write_leak (step_property(State::monotonic_head))"],
      handoff: ["handoff (ok)", "stale_request (step_property(State::no_split))",
        "lost_receipt (invariant(State::coherent))", "duplicate_write (invariant(State::once))",
        "repeated_position (invariant(State::ordered))"],
      commit_reactivity: ["live (ok)", "lost_invalidation (invariant(State::no_lost_invalidations))"],
      commitment: ["transfer (ok)", "replay_credit (invariant(State::conservation))",
        "undrained_fence (step_property(State::drained))"],
      definitions_apply: ["apply (ok)", "torn_cutover (invariant(State::no_torn_reads))",
        "replay_conflict (step_property(State::no_cross_version_replay))",
        "replay_recomputed (step_property(State::no_cross_version_replay))"],
      upload_worker: ["worker (ok)", "stale_receipt_accepted (step_property(State::stale_receipt_rejected))",
        "orphan_release (ok)", "orphan_unfair (property(State::orphan_released))"],
      reconciliation: ["reconcile (ok)", "stale_consumer (step_property(State::reviewed_change))",
        "stale_provider (step_property(State::reviewed_change))", "foreign_scope (invariant(State::admissible))",
        "wrong_effect (invariant(State::admissible))"],
    };
    const passed = new Set(suite.output.split(/\r?\n/).filter((line) => /^ok\s+/.test(line))
      .map((line) => line.replace(/^ok\s+.*[\\/]/, "")));
    const missing = Object.entries(required).flatMap(([file, checks]) =>
      checks.map((check) => file + ".spock " + check).filter((key) => !passed.has(key)));
    if (missing.length) console.error("Missing Spock results", missing);
    const ok = suite.status === 0 && models && Number(models[1]) === passed.size &&
      models[1] === models[2] && missing.length === 0;
    if (!ok) console.error(suite.output);
    failures += ok ? 0 : 1;
    console.log(`${ok ? "PASS" : "FAIL"}  spock check: ${suite.output.trim().split("\n").at(-1)}`);
  }
  for (const file of fixtures) {
    const name = basename(file, ".ndjson");
    const [protocol, label] = name.split(".");
    const [length, action, outcome, line, rule] = histories[name];
    const expectValid = label === "valid";
    const text = readFileSync(join(dir, file), "utf8");
    const rows = parse(text);
    if (expectValid && ["upload_worker", "commit_reactivity"].includes(protocol)) deliveryControls(bin, protocol, rows);
    if (name === "cell_fork.valid") forkControls(bin, rows);
    if (name === "definitions_apply.valid") definitionsControls(bin, rows);
    const event = JSON.parse(rows[(line ?? length) - 1]?.raw ?? "null");
    const oracle = checkTrace(text);
    const spock = bin ? spockTrace(bin, protocol, text) : null;
    const first = oracle.findings[0];
    const oracleOk = oracle.protocol === protocol && rows.length === length &&
      rows.every((row, i) => row.line === i + 1) && event?.action === action && event?.outcome === outcome &&
      !first;
    const spockOk = !spock || (expectValid ? spock.accepted : spock.status === 14 && spock.line === line);
    const ok = oracleOk && spockOk;
    failures += ok ? 0 : 1;
    seen.get(protocol)[expectValid ? "valid" : "race"] += 1;
    console.log(`${ok ? "PASS" : "FAIL"}  ${file.padEnd(52)} expect=${length} events, ${action}/${outcome} ${expectValid ? "accept" : "reject@" + line + ":" + rule} ${verdict(oracle, spock)}`);
  }
  for (const [protocol, count] of seen) {
    if (count.valid === 0 || count.race < 2) {
      failures += 1;
      console.log(`FAIL  ${protocol}: needs at least one valid and two race fixtures`);
    }
  }
  console.log(`${failures === 0 ? "ok" : "FAILED"}: ${fixtures.length} fixtures, ${Object.keys(PROTOCOLS).length} protocols, spock ${bin ? "checked" : "not found (oracle only)"}`);
  return failures === 0 ? 0 : 1;
}

// Independent observation contract for the three bounded native schedules.
// The model sees states and arguments. Only the native capture also carries
// the exact refusal codes, so check those before stripping them for Spock.
const transferSchedules = ["Accepted", "Expired", "Released"];
function expectedTransfer(result) {
  let state = {
    source: "Empty", target: "Empty", left: 2, right: 1, pending: false,
    phase: "Active", epoch: 0, outcome: "Ready",
  };
  const rows = [{ state, refusal: null }];
  const step = (action, outcome, changes = {}, refusal = null) => {
    state = { ...state, ...changes, outcome };
    rows.push({ state, action, args: action === "resolve" ? [result] : [], refusal });
  };
  const deny = (action, outcome, refusal) => step(action, outcome, {}, refusal);
  step("reserve", "Applied", { source: "Reserved", left: 1, pending: true });
  deny("premature", "TooEarly", "unknown_commitment");
  deny("stale_sender", "Stale", "stale_sender");
  step("deliver", "Applied", { target: "Reserved" });
  step("resolve", "Applied", { target: result, right: result === "Accepted" ? 2 : 1 });
  step("deliver", "Duplicate");
  if (result === "Released") step("ack", "Applied", { pending: false });
  deny("fence", "Pending", "in_flight");
  step("settle", "Applied", { source: result, left: result === "Accepted" ? 1 : 2 });
  step("settle", "Duplicate");
  if (result !== "Released") {
    deny("fence", "Pending", "in_flight");
    step("ack", "Applied", { pending: false });
  }
  step("fence", "Applied", { phase: "Fenced", epoch: 1, source: "Hidden", left: -1 });
  deny("old_owner", "Stale", "stale_ownership");
  deny("spend", "Closed", "fenced");
  step("copy_snapshot", "Applied", { phase: "Copied" });
  step("publish", "Applied", { phase: "Retired" });
  deny("spend", "Redirected", "redirect");
  return rows;
}

function firstDifference(expected, observed) {
  if (!Array.isArray(observed)) return 0;
  const i = expected.findIndex((step, index) => !eq(step, observed[index]));
  return i === -1 && observed.length !== expected.length ? expected.length : i;
}

// This is the parent prefix only. Map the genesis-relative receipt sequence
// to log order and one real close/reopen to two model availability toggles.
// Native fencing rotates the lease immediately. The model defers generation
// change until publication, so only the denial is shared at the boundary.
function handoffPrefix(rows, bin, retain) {
  const keys = ["a","b","c","d"];
  const empty = { size: 0 };
  for (const k of keys) empty[k] = { order: 0, payload: 0 };
  let state = { phase: "Active", generation: 1, left: true, right: true,
    parent: empty, child: empty, ack: empty, result: "Quiet", node: 0, request: 1 };
  const events = [{ state }];
  const expected = [];
  const submit = (op, k, v, change, generation = 1) => {
    state = { ...state, request: generation, result: "Quiet", ...change };
    events.push({ action: "submit", args: [op, 0, generation, k, v], state });
  };
  const writes = [[4,2],[2,1],[5,1],[3,2]];
  let used = 0;
  for (const [key,amount] of writes) {
    used += amount;
    const k = key - 2;
    const order = state.parent.size + 1;
    expected.push({key,amount,seq:order+1,used});
    const log = { ...state.parent, size:order, [keys[k]]:{order,payload:amount} };
    submit("Write", k, amount, {parent:log,ack:log,result:"Commit"});
  }
  expected.push({restart:5});
  submit("Restart",0,1,{left:false});
  submit("Restart",0,1,{left:true});
  for (const [key,amount] of writes.reverse()) {
    const k = key - 2;
    expected.push({key,amount,seq:state.parent[keys[k]].order+1,used});
    submit("Write",k,amount,{result:"Replay"});
    expected.push({key,amount:3-amount,error:"conflicting_retry",used});
    submit("Write",k,3-amount,{result:"Conflict"});
  }
  expected.push({phase:"Fenced"});
  submit("Fence",0,1,{phase:"Fenced"});
  for (const [error,g] of [["stale_ownership",1],["fenced",2]]) {
    expected.push({key:4,amount:2,error});
    submit("Write",2,2,{result:"Redirect"},g);
  }
  const i = firstDifference(expected, rows);
  if (i !== -1) throw new Error("native handoff divergence at line " + (i + 1));
  const trace = (suffix, prefix, reject = false) => {
    const text = prefix.map((row) => JSON.stringify(row)).join("\n") + "\n";
    retain?.("handoff." + suffix + ".ndjson", text);
    const result = matchSpockTrace(bin, join(HERE, "handoff.spock"), "handoff", text);
    if (reject ? result.status !== 14 || result.line !== prefix.length : result.status !== 0) {
      throw new Error("unexpected handoff trace verdict " + suffix + ": " + result.output);
    }
  };
  trace("parent", events);
  const conflict = events.findIndex(({state:s}) => s.result === "Conflict");
  trace("first-refusal", events.slice(0, conflict + 1));
  for (const [suffix,index,result] of [
    ["reordered",2,null], ["charged-retry",conflict-1,"Commit"],
    ["changed-payload",conflict,"Replay"], ["old-owner",events.length-2,"Replay"],
    ["fenced-retry",events.length-1,"Replay"],
  ]) {
    const prefix = structuredClone(events.slice(0,index+1));
    const last = prefix.at(-1).state;
    if (result) last.result = result;
    else last.parent = { ...last.parent, a:{order:1,payload:1} };
    trace(suffix,prefix,true);
  }
  return { seq:conflict, action:"submit", outcome:"Conflict", code:"conflicting_retry" };
}

// Native SQLite histories are already in Spock JSONL step shape.
// Reject truncated scenarios and wildcard observations before matching.
export function nativeTransfer(bin, file, retain, report) {
  if (!bin || !file) throw new Error("native transfer needs Spock and a history file");
  const histories = JSON.parse(readFileSync(file, "utf8"));
  const spec = join(HERE, "commitment.spock");
  const replay = (name, steps) => {
    const text = steps.map(({ refusal, ...step }) => JSON.stringify(step)).join("\n") + "\n";
    retain?.(name + ".ndjson", text);
    return matchSpockTrace(bin, spec, "transfer", text);
  };
  const schedules = transferSchedules;
  if (!eq(Object.keys(histories).sort(), [...schedules,"Handoff"].sort())) throw new Error("unexpected transfer schedules");
  const refusalEvidence = { Handoff: handoffPrefix(histories.Handoff, bin, retain) };
  for (const result of schedules) {
    const steps = histories[result];
    const expected = expectedTransfer(result);
    const mismatch = firstDifference(expected, steps);
    if (mismatch !== -1) {
      throw new Error(`native ${result} divergence at line ${mismatch + 1}: `
        + `expected ${JSON.stringify(expected[mismatch])}, got ${JSON.stringify(steps?.[mismatch])}`);
    }
    const refusalIndex = expected.findIndex((step) => step.refusal !== null);
    const firstRefusal = steps[refusalIndex];
    const first = replay(`transfer.${result}.first-refusal`, steps.slice(0, refusalIndex + 1));
    if (first.status !== 0) throw new Error(`first native refusal disagrees for ${result}: ${first.output}`);
    refusalEvidence[result] = {
      seq: refusalIndex, action: firstRefusal.action, outcome: firstRefusal.state.outcome,
      code: firstRefusal.refusal,
    };
    const original = replay("transfer." + result, steps);
    if (original.status !== 0) throw new Error(original.output);
    const adverse = (suffix, index, change) => {
      if (index < 0) throw new Error(`missing ${result} control ${suffix}`);
      const prefix = structuredClone(steps.slice(0, index + 1));
      change(prefix[index].state);
      if (firstDifference(expected.slice(0, prefix.length), prefix) !== index) {
        throw new Error(`unexpected first divergence for ${result} ${suffix}`);
      }
      const mutant = replay(`transfer.${result}.${suffix}`, prefix);
      if (mutant.status !== 14 || mutant.line !== index + 1) {
        throw new Error(`expected ${suffix} rejection on line ${index + 1}: ${mutant.output}`);
      }
    };
    const position = (action, outcome) =>
      steps.findIndex((s) => s.action === action && s.state.outcome === outcome);
    adverse("adverse", position("settle", "Duplicate"), (state) => { state.left += 1; });
    adverse("redelivery", position("deliver", "Duplicate"), (state) => { state.right += 1; });
    // Isolate both blockers. Released has an outstanding reservation after ack,
    // the other schedules have a pending outbox after settlement.
    const blocked = steps.findLastIndex((s) => s.action === "fence" && s.state.outcome === "Pending");
    const fenced = steps[position("fence", "Applied")].state;
    adverse("early-fence", blocked, (state) => Object.assign(state, fenced));
    adverse("old-owner", position("old_owner", "Stale"), (state) => { state.outcome = "Applied"; });
    adverse("lost-redirect", position("spend", "Redirected"), (state) => { state.outcome = "Closed"; });
    console.log(`PASS  native transfer ${result}, first refusal at ${refusalIndex + 1}, ${steps.length} observations, rejected five adverse prefixes`);
  }
  report?.(refusalEvidence);
  return 0;
}

function main(argv) {
  const flags = { spock: null, requireSpock: false, selfTest: false, jsonl: false, files: [] };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--spock") flags.spock = argv[(i += 1)];
    else if (arg === "--native-transfer") flags.nativeTransfer = true;
    else if (arg === "--require-spock") flags.requireSpock = true;
    else if (arg === "--self-test") flags.selfTest = true;
    else if (arg === "--spock-jsonl") flags.jsonl = true;
    else if (arg.startsWith("--")) throw new Error(`unknown flag ${arg}`);
    else flags.files.push(arg);
  }
  const bin = findSpock(flags.spock);
  if (flags.nativeTransfer) return nativeTransfer(bin, flags.files[0]);
  if (flags.selfTest) return selfTest(bin, flags.requireSpock);
  if (flags.files.length === 0) {
    console.error("usage: validate_traces.mjs [--spock PATH] [--require-spock] (--self-test | --native-transfer FILE | [--spock-jsonl] TRACE.ndjson...)");
    return 2;
  }
  if (flags.jsonl) {
    for (const file of flags.files) process.stdout.write(toSpockJsonl(readFileSync(file, "utf8")));
    return 0;
  }
  if (!bin) throw new Error("spock not found: pass --spock PATH or set SPOCK_BIN");
  let rejected = 0;
  for (const file of flags.files) {
    const text = readFileSync(file, "utf8");
    const oracle = checkTrace(text);
    const spock = bin && oracle.protocol in PROTOCOLS ? spockTrace(bin, oracle.protocol, text) : null;
    const ok = oracle.findings.length === 0 && (!spock || spock.accepted);
    rejected += ok ? 0 : 1;
    console.log(`${ok ? "ok  " : "FAIL"}  ${file} ${verdict(oracle, spock)}`);
    for (const f of oracle.findings) console.log(`  ${file}:${f.line}: [${f.rule}] ${f.detail}`);
    if (spock && !spock.accepted) console.log(spock.output.trim().replace(/^/gm, "  "));
  }
  return rejected === 0 ? 0 : 1;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(`error: ${error.message}`);
    process.exitCode = 2;
  }
}
