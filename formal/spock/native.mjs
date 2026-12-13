import { runStore } from "./cell_store.mjs";
import { runWrites } from "./cell_write.mjs";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual as eq } from "node:util";
import { observation as observationOf, responsesFor, checkTrace, matchSpockTrace, nativeTransfer, spockTrace } from "./validate_traces.mjs";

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
const refusalCodes = {
  cell_fork: { ForkClosed: "fork_closed" },
  definitions_apply: { StaleApply: "definition_version_conflict", StaleAction: "definition_version_conflict" },
};

const artifacts = execFileSync("cargo", [
  "build", "--locked", "--message-format=json", "-p", "norn-testkit", "-p", "norn-cell",
  "-p", "norn-cell-do", "--example", "cell_store", "--example", "cell_write", "--example", "protocol_trace",
], { encoding: "utf8", maxBuffer: 64 << 20 }).trim().split("\n").map((line) => JSON.parse(line));
function example(name) {
  const target = artifacts.find((item) => item.target?.name === name && item.executable);
  assert.ok(target, "missing native recorder " + name);
  return target.executable;
}

const captures = new Map();
function recorded(protocol, seed) {
  if (!captures.has(seed)) {
    const bytes = execFileSync(example("protocol_trace"), [String(seed)], { encoding: "utf8" });
    const histories = JSON.parse(bytes);
    for (const [name, rows] of Object.entries(histories)) {
      const expected = responsesFor(bin, name, rows);
      histories[name] = rows.map(({ action, args }, seq) => ({ action, args, ...expected[seq] }));
    }
    captures.set(seed, histories);
  }
  return captures.get(seed)[protocol];
}

const here = fileURLToPath(new URL(".", import.meta.url));
const sanitizeText = (text) =>
  String(text)
    .replace(/\x1b\[[0-9;]*m/g, "")
    .replaceAll(here, "formal/spock/")
    .replaceAll(dir, "<dir>");

function inspectNativeObservations(protocol, seed, rows) {
  const args = recorded(protocol, seed).map((row) => row.args);
  if (!Array.isArray(rows)) {
    return { ok: false, line: 1, error: protocol + ": wrong native schedule length" };
  }
  const roles = actors[protocol];
  const keys = ["action", "actor", "after", "args", "outcome"];
  const codes = refusalCodes[protocol] ?? {};
  if (refusalCodes[protocol]) keys.push("refusal");
  const expectedRefusals = recorded(protocol, seed).flatMap(({ action, outcome }, seq) =>
    Object.hasOwn(codes, outcome) ? [{ seq, action, outcome, code: codes[outcome] }] : []);
  assert.deepEqual(new Set(expectedRefusals.map((entry) => entry.outcome)), new Set(Object.keys(codes)));
  const expectedBySeq = new Map(expectedRefusals.map((r) => [r.seq, r]));
  const refusals = [];
  const limit = Math.min(rows.length, args.length);
  for (let seq = 0; seq < limit; seq += 1) {
    const row = rows[seq];
    const where = protocol + " step " + seq;
    if (!row || typeof row !== "object" || Array.isArray(row)) {
      return { ok: false, line: seq + 1, error: where + ": wrong native fields" };
    }
    if (!eq(row.args, args[seq])) {
      return { ok: false, line: seq + 1, error: where + ": wrong native arguments" };
    }
    if (!Object.hasOwn(roles, row.action)) {
      return { ok: false, line: seq + 1, error: where + ": unexpected action" };
    }
    if (row.actor !== roles[row.action]) {
      return { ok: false, line: seq + 1, error: where + ": wrong native actor" };
    }
    if (!eq(Object.keys(row).sort(), keys)) {
      return { ok: false, line: seq + 1, error: where + ": wrong native fields" };
    }
    if (row.refusal == null) {
      if (expectedBySeq.has(seq)) {
        return { ok: false, line: seq + 1, error: where + ": wrong native refusals" };
      }
      continue;
    }
    const { action, outcome, refusal: code } = row;
    const entry = { seq, action, outcome, code };
    refusals.push(entry);
    const { action: request, args: parameters, outcome: response, ...post } = recorded(protocol, seed)[seq];
    if (!eq(observationOf(row.after), post)) {
      return { ok: false, line: seq + 1, error: where + ": refusal changed state" };
    }
    if (!eq(entry, expectedBySeq.get(seq))) {
      return { ok: false, line: seq + 1, error: where + ": wrong native refusals" };
    }
  }
  if (rows.length !== args.length) {
    const line = rows.length === 0 ? 1 : rows.length < args.length ? rows.length : args.length + 1;
    return { ok: false, line, error: protocol + ": wrong native schedule length" };
  }
  if (!eq(refusals, expectedRefusals)) {
    const diff = expectedRefusals.findIndex((r, i) => !eq(refusals[i], r));
    const seq = Math.min(refusals[diff]?.seq ?? Infinity, expectedRefusals[diff]?.seq ?? Infinity);
    return {
      ok: false,
      line: Number.isFinite(seq) ? Math.min(seq + 1, rows.length) : rows.length,
      error: protocol + ": wrong native refusals",
    };
  }
  return { ok: true, refusals };
}

function nativeObservations(protocol, seed, rows) {
  const result = inspectNativeObservations(protocol, seed, rows);
  if (!result.ok) throw new Error(result.error);
  return result.refusals;
}

const digest = Object.fromEntries([...models, "commitment", "handoff", "cell_write", "cell_store"].map((id) =>
  [id, hash(readFileSync(new URL(id + ".spock", import.meta.url)))]));
const evidence = { revision, version, models: digest, captures: [] };
const archive = (file, bytes) => {
  const path = join(dir, file);
  if (mode === "capture") writeFileSync(path, bytes, { flag: "wx" });
  else assert.equal(readFileSync(path, "utf8"), bytes, file);
};

function toEvents(protocol, rows) {
  if (!Array.isArray(rows)) return [];
  const events = [];
  for (let seq = 0; seq < rows.length; seq += 1) {
    const row = rows[seq];
    if (!row || typeof row !== "object" || Array.isArray(row)) break;
    const { refusal, ...rest } = row;
    events.push({ ...rest, seq, protocol, before: seq === 0 ? null : rows[seq - 1].after });
  }
  return events;
}

const serializeLines = (rows) => (rows.length ? rows.map((row) => JSON.stringify(row)).join("\n") + "\n" : "");

function runOracle(protocol, text) {
  const oracle = checkTrace(text);
  const first = oracle.findings[0] ?? null;
  if (first) {
    return { accepted: false, protocol: oracle.protocol, line: first.line, rule: first.rule, detail: first.detail };
  }
  if (oracle.protocol !== protocol) {
    return {
      accepted: false,
      protocol: oracle.protocol,
      line: 1,
      rule: "protocol",
      detail: "expected " + protocol + ", got " + oracle.protocol,
    };
  }
  return { accepted: true, protocol: oracle.protocol, line: null, rule: null, detail: null };
}

function runSpockSafe(run, lineCount) {
  if (lineCount === 0) {
    return { accepted: false, status: null, line: null, matched: 0, outcome: null, error: "empty trace" };
  }
  try {
    const model = run();
    return {
      accepted: model.accepted,
      status: model.status,
      line: model.line,
      matched: model.accepted ? lineCount : model.line - 1,
      outcome: model.accepted ? "matches" : "diverges",
      error: null,
    };
  } catch (error) {
    const raw = error?.message ?? String(error);
    const match = raw.match(/^unexpected Spock trace exit (\d+|null):\s*([\s\S]*)$/);
    if (match) {
      const status = match[1] === "null" ? null : Number(match[1]);
      const head = match[2].trim().split(/\r?\n/, 1)[0];
      try {
        const parsed = JSON.parse(head);
        if (parsed && typeof parsed === "object" && parsed.outcome?.kind) {
          return {
            accepted: false,
            status,
            line: null,
            matched: Number.isInteger(parsed.matched) ? parsed.matched : null,
            outcome: parsed.outcome.kind,
            error: "unexpected Spock trace exit " + status + " (" + parsed.outcome.kind + ")",
          };
        }
      } catch {}
      return { accepted: false, status, line: null, matched: null, outcome: null, error: sanitizeText(raw) };
    }
    return { accepted: false, status: null, line: null, matched: null, outcome: null, error: sanitizeText(raw) };
  }
}

const skippedSchedule = () => ({ ok: null, line: null, error: null, reason: "not_executed" });

function prefixReproduced(
  fullOracle,
  fullSpock,
  prefixOracle,
  prefixSpock,
  firstLine,
  prefixLines,
  totalLines,
  { expectReject = false, nativeFailure = false, scheduleFailure = false } = {},
) {
  if (!Number.isInteger(prefixLines) || prefixLines < 1) {
    return { reproduced: null, reason: "empty_prefix" };
  }
  if (!Number.isInteger(firstLine) || firstLine < 1 || firstLine > prefixLines) {
    return { reproduced: null, reason: "first_line_not_in_prefix" };
  }
  if (!fullOracle && !fullSpock) {
    return { reproduced: null, reason: "no_projected_replay" };
  }

  let oracleState = null;
  if (fullOracle) {
    if (!fullOracle.accepted && fullOracle.line === firstLine) {
      const ok = Boolean(prefixOracle) && !prefixOracle.accepted
        && prefixOracle.line === firstLine
        && prefixOracle.rule === fullOracle.rule
        && prefixOracle.protocol === fullOracle.protocol;
      oracleState = ok ? "reproduced" : "mismatch";
    } else if (fullOracle.accepted || (Number.isInteger(fullOracle.line) && fullOracle.line > firstLine)) {
      const ok = Boolean(prefixOracle) && prefixOracle.accepted
        && prefixOracle.protocol === fullOracle.protocol;
      oracleState = ok ? "accepted" : "mismatch";
    } else {
      const ok = Boolean(prefixOracle) && !prefixOracle.accepted
        && prefixOracle.line === fullOracle.line
        && prefixOracle.rule === fullOracle.rule
        && prefixOracle.protocol === fullOracle.protocol
        && prefixOracle.detail === fullOracle.detail;
      oracleState = ok ? "reproduced" : "mismatch";
    }
  }

  let spockState = null;
  if (fullSpock) {
    if (!fullSpock.accepted && fullSpock.status === 14 && fullSpock.line === firstLine) {
      const ok = Boolean(prefixSpock) && !prefixSpock.accepted
        && prefixSpock.status === 14
        && prefixSpock.line === firstLine;
      spockState = ok ? "reproduced" : "mismatch";
    } else if ((fullSpock.accepted && fullSpock.status === 0)
        || (!fullSpock.accepted && fullSpock.status === 14 && Number.isInteger(fullSpock.line) && fullSpock.line > firstLine)) {
      const ok = Boolean(prefixSpock) && prefixSpock.accepted && prefixSpock.status === 0;
      spockState = ok ? "accepted" : "mismatch";
    } else {
      const ok = Boolean(prefixSpock) && !prefixSpock.accepted
        && prefixSpock.status === fullSpock.status
        && prefixSpock.line === fullSpock.line
        && prefixSpock.matched === fullSpock.matched
        && prefixSpock.outcome === fullSpock.outcome
        && prefixSpock.error === fullSpock.error;
      spockState = ok ? "reproduced" : "mismatch";
    }
  }

  if (oracleState === "mismatch" || spockState === "mismatch") {
    return { reproduced: false, reason: "prefix_replay_mismatch" };
  }
  if (oracleState === "reproduced" || spockState === "reproduced") {
    return { reproduced: true, reason: null };
  }
  if (expectReject && prefixLines === totalLines) {
    return { reproduced: true, reason: null };
  }
  if (nativeFailure) {
    return { reproduced: null, reason: "native_only_projected_acceptance" };
  }
  if (scheduleFailure) {
    return { reproduced: null, reason: "schedule_only_projected_acceptance" };
  }
  return { reproduced: null, reason: "projected_prefix_accepted" };
}

function prefixReplayControls() {
  const oracleOk = { accepted: true, protocol: "cell_fork", line: null, rule: null, detail: null };
  const oracleDiv = (line, rule = "monotonic_head") => ({
    accepted: false, protocol: "cell_fork", line, rule, detail: "step property violated",
  });
  const spockOk = (matched) => ({ accepted: true, status: 0, line: null, matched, outcome: "matches", error: null });
  const spockDiv = (line) => ({ accepted: false, status: 14, line, matched: line - 1, outcome: "diverges", error: null });
  const spockErr = (status, outcome, matched) => ({
    accepted: false, status, line: null, matched, outcome,
    error: "unexpected Spock trace exit " + status + " (" + outcome + ")",
  });

  // Unavailable when prefixLines < 1 or firstLine > prefixLines.
  assert.deepEqual(
    prefixReproduced(null, spockErr(null, null, 0), null, null, 1, 0, 0, { nativeFailure: true }),
    { reproduced: null, reason: "empty_prefix" },
  );
  assert.deepEqual(
    prefixReproduced(oracleDiv(1, "empty"), spockErr(null, null, 0), oracleDiv(1, "empty"), null, 1, 0, 0, { nativeFailure: true }),
    { reproduced: null, reason: "empty_prefix" },
  );
  assert.deepEqual(
    prefixReproduced(null, spockOk(1), null, spockOk(1), 2, 1, 1, { nativeFailure: true }),
    { reproduced: null, reason: "first_line_not_in_prefix" },
  );
  assert.deepEqual(
    prefixReproduced(oracleOk, spockOk(1), oracleOk, spockOk(1), 2, 1, 2, { nativeFailure: true }),
    { reproduced: null, reason: "first_line_not_in_prefix" },
  );

  // No credit for unmatched non-verdict errors, even when prefix is shorter.
  assert.deepEqual(
    prefixReproduced(null, spockErr(12, "invariant", 4), null, spockErr(13, "step_property", 2), 3, 3, 6),
    { reproduced: false, reason: "prefix_replay_mismatch" },
  );
  assert.deepEqual(
    prefixReproduced(oracleDiv(3), spockErr(12, "invariant", 4), oracleDiv(3), spockErr(13, "step_property", 2), 3, 3, 6),
    { reproduced: false, reason: "prefix_replay_mismatch" },
  );
  assert.deepEqual(
    prefixReproduced(null, spockErr(12, "invariant", 4), null, spockOk(3), 3, 3, 6),
    { reproduced: false, reason: "prefix_replay_mismatch" },
  );
  assert.deepEqual(
    prefixReproduced(null, spockErr(12, "invariant", 4), null, spockErr(12, "invariant", 2), 3, 3, 6),
    { reproduced: false, reason: "prefix_replay_mismatch" },
  );
  assert.deepEqual(
    prefixReproduced(null, spockErr(12, "invariant", 2), null, spockErr(12, "invariant", 2), 3, 3, 6),
    { reproduced: true, reason: null },
  );

  // Label native-only and schedule-only projected acceptance separately from divergence reproduction.
  assert.deepEqual(
    prefixReproduced(oracleOk, spockOk(9), oracleOk, spockOk(8), 8, 8, 9, { nativeFailure: true }),
    { reproduced: null, reason: "native_only_projected_acceptance" },
  );
  assert.deepEqual(
    prefixReproduced(null, spockOk(17), null, spockOk(3), 3, 3, 17, { nativeFailure: true }),
    { reproduced: null, reason: "native_only_projected_acceptance" },
  );
  assert.deepEqual(
    prefixReproduced(oracleOk, spockOk(9), oracleOk, spockOk(7), 7, 7, 9, { scheduleFailure: true }),
    { reproduced: null, reason: "schedule_only_projected_acceptance" },
  );

  // Genuine projected divergence and reject-expectation controls.
  assert.deepEqual(
    prefixReproduced(oracleDiv(5), spockDiv(5), oracleDiv(5), spockDiv(5), 5, 5, 9),
    { reproduced: true, reason: null },
  );
  assert.deepEqual(
    prefixReproduced(oracleDiv(2, "fork_transition"), spockOk(9), oracleDiv(2, "fork_transition"), spockOk(2), 2, 2, 9, { nativeFailure: true }),
    { reproduced: true, reason: null },
  );
  assert.deepEqual(
    prefixReproduced(oracleDiv(5), spockDiv(5), oracleDiv(5), spockOk(5), 5, 5, 9),
    { reproduced: false, reason: "prefix_replay_mismatch" },
  );
  assert.deepEqual(
    prefixReproduced(oracleOk, spockOk(5), oracleOk, spockOk(5), 5, 5, 5, { expectReject: true }),
    { reproduced: true, reason: null },
  );
}
prefixReplayControls();

function archiveFailure(stem, prefixText, report) {
  const traceFile = stem + ".divergence.ndjson";
  const reportFile = stem + ".divergence.json";
  const reportText = JSON.stringify(report, null, 2) + "\n";
  if (mode === "capture") {
    archive(traceFile, prefixText);
    archive(reportFile, reportText);
    return { traceFile, reportFile, status: "retained " + traceFile + " and " + reportFile };
  }
  const hasTrace = existsSync(join(dir, traceFile));
  const hasReport = existsSync(join(dir, reportFile));
  if (!hasTrace && !hasReport) {
    return { traceFile, reportFile, status: "no archived divergence (" + traceFile + ", " + reportFile + ") in replay directory" };
  }
  archive(traceFile, prefixText);
  archive(reportFile, reportText);
  return { traceFile, reportFile, status: "verified archived " + traceFile + " and " + reportFile };
}

function inspectSchedule(protocol, seed, events) {
  const fail = (seq, detail) => ({ ok: false, line: seq + 1, error: protocol + " step " + seq + ": " + detail });
  const capture = recorded(protocol, seed);
  for (const [seq, event] of events.entries()) {
    const { action, outcome } = capture[seq];
    if (event.action !== action) return fail(seq, "wrong action " + event.action);
    if (event.outcome !== outcome) return fail(seq, "wrong outcome " + event.outcome);
  }
  return { ok: true, line: null, error: null };
}

function compare(file, protocol, events, {
  reject = null,
  seed,
  rawSha256,
  nativeResult = { ok: true, line: null, error: null },
  scheduleResult = nativeResult.ok === false ? skippedSchedule() : { ok: true, line: null, error: null },
  totalLines = events.length,
}) {
  const fullText = serializeLines(events);
  const fullOracle = runOracle(protocol, fullText);
  const fullSpock = runSpockSafe(() => spockTrace(bin, protocol, fullText), events.length);
  const ok = nativeResult.ok === true && scheduleResult.ok === true && (reject
    ? fullOracle.accepted
      && fullSpock.status === 14 && fullSpock.line === events.length
    : fullOracle.accepted && fullSpock.accepted && fullSpock.status === 0);
  if (ok) {
    archive(file, fullText);
    return fullText;
  }
  let firstLine;
  const primary = [];
  if (reject) {
    const early = [fullOracle.line, fullSpock.status === 14 ? fullSpock.line : null]
      .filter((n) => Number.isInteger(n) && n >= 1 && n < events.length);
    firstLine = early.length ? Math.min(...early) : events.length;
    if (firstLine < events.length) {
      if (fullOracle.line === firstLine) primary.push("oracle");
      if (fullSpock.status === 14 && fullSpock.line === firstLine) primary.push("spock");
    } else {
      if (!fullOracle.accepted) {
        primary.push("oracle");
      }
      if (fullSpock.status !== 14 || fullSpock.line !== events.length) primary.push("spock");
    }
  } else {
    const candidates = [
      nativeResult.ok === false && Number.isInteger(nativeResult.line) && nativeResult.line >= 1 ? nativeResult.line : null,
      scheduleResult.ok === false && Number.isInteger(scheduleResult.line) && scheduleResult.line >= 1 ? scheduleResult.line : null,
      !fullOracle.accepted && Number.isInteger(fullOracle.line) && fullOracle.line >= 1 ? fullOracle.line : null,
      fullSpock.status === 14 && Number.isInteger(fullSpock.line) && fullSpock.line >= 1 ? fullSpock.line : null,
    ].filter((n) => n !== null);
    firstLine = candidates.length ? Math.min(...candidates) : events.length;
    if (nativeResult.ok === false && (nativeResult.line === firstLine || (nativeResult.line === 0 && firstLine === 0))) {
      primary.push("native");
    }
    if (scheduleResult.ok === false && scheduleResult.line === firstLine) primary.push("schedule");
    if (!fullOracle.accepted && fullOracle.line === firstLine) primary.push("oracle");
    if (!fullSpock.accepted && (fullSpock.line === firstLine || (fullSpock.line === null && firstLine === events.length))) {
      primary.push("spock");
    }
  }
  const prefixLines = Math.min(firstLine, events.length);
  const prefixText = serializeLines(events.slice(0, prefixLines));
  const prefixOracle = prefixLines > 0 ? runOracle(protocol, prefixText) : null;
  const prefixSpock = prefixLines > 0 ? runSpockSafe(() => spockTrace(bin, protocol, prefixText), prefixLines) : null;
  const replay = prefixReproduced(fullOracle, fullSpock, prefixOracle, prefixSpock, firstLine, prefixLines, totalLines, {
    expectReject: Boolean(reject),
    nativeFailure: nativeResult.ok === false,
    scheduleFailure: scheduleResult.ok === false,
  });
  const stage = primary.includes("native") ? "native_observations"
    : primary.includes("schedule") ? "schedule" : "compare";
  const stem = file.replace(/\.ndjson$/, "");
  const report = {
    revision,
    version,
    protocol,
    model: digest[protocol],
    seed,
    case: file,
    format: "protocol-trace",
    stage,
    expectation: reject ? { kind: "reject", rule: reject, line: events.length } : { kind: "accept" },
    rawSha256,
    prefixFile: stem + ".divergence.ndjson",
    prefixLines,
    totalLines,
    firstDivergenceLine: firstLine > 0 ? firstLine : null,
    prefixSha256: hash(prefixText),
    fullSha256: hash(fullText),
    attribution: {
      primary,
      native: nativeResult,
      schedule: scheduleResult,
      full: { oracle: fullOracle, spock: fullSpock },
      prefixReplay: {
        oracle: prefixOracle,
        spock: prefixSpock,
        reproduced: replay.reproduced,
        ...(replay.reason ? { reason: replay.reason } : {}),
      },
    },
  };
  const retention = archiveFailure(stem, prefixText, report);
  const detail = [
    nativeResult.error,
    scheduleResult.error,
    !fullOracle.accepted
      ? "oracle=" + fullOracle.rule + "@" + fullOracle.line : null,
    fullSpock.error ? "spock=" + fullSpock.error
      : fullSpock.status === 14 && (!reject || fullSpock.line !== events.length)
        ? "spock=diverges@" + fullSpock.line
        : reject && fullSpock.accepted ? "spock=accepted" : null,
    replay.reproduced === false ? "prefix_replay_mismatch"
      : replay.reproduced === null ? replay.reason : null,
  ].filter(Boolean).join("; ");
  throw new Error(file + " unexpected divergence at line " + (firstLine > 0 ? firstLine : 0)
    + " [" + primary.join(",") + "] (" + detail + "); " + retention.status);
}

function check(protocol, seed, rows, rawSha256) {
  const name = protocol + "." + seed;
  const obs = inspectNativeObservations(protocol, seed, rows);
  if (!obs.ok) {
    compare(name + ".ndjson", protocol, toEvents(protocol, rows), {
      seed,
      rawSha256,
      nativeResult: { ok: false, line: obs.line, error: obs.error },
      scheduleResult: skippedSchedule(),
      totalLines: Array.isArray(rows) ? rows.length : 0,
    });
  }
  const { refusals } = obs;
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
  const events = toEvents(protocol, rows);
  const scheduleResult = inspectSchedule(protocol, seed, events);
  compare(name + ".ndjson", protocol, events, { seed, rawSha256, scheduleResult });
  if (protocol === "commit_reactivity") {
    const detached = events[5].after.subs[0];
    const stale = structuredClone(events);
    stale.at(-1).after.subs[0].dirty = detached.dirty;
    compare(name + ".stale-cursor.ndjson", protocol, stale, { reject: "no_lost_invalidations", seed, rawSha256 });
    const adverse = structuredClone(events.slice(0, 5));
    adverse.at(-1).after.subs[0].dirty = 1;
    compare(name + ".adverse.ndjson", protocol, adverse, { reject: "no_lost_invalidations", seed, rawSha256 });
    console.log(mode, name, events.length, "steps, rejected no_lost_invalidations at", adverse.length);
    return null;
  }
  if (protocol === "upload_worker") {
    if (seed === 2) {
      const overdue = structuredClone(events.slice(0, 5));
      overdue.at(-1).after.jobs[1].lease.Orphaned = 3;
      compare(name + ".overdue.ndjson", protocol, overdue, { reject: "no_orphaned_lock", seed, rawSha256 });
    }
    const pending = seed - 1;
    const retryIndex = events.findIndex((e) => e.outcome === "Duplicate");
    // A duplicate must not credit the other FIFO, even with its correct payload.
    const crossed = structuredClone(events.slice(0, retryIndex + 1));
    crossed.at(-1).after.jobs[pending] = { generation: 1, lease: "Free", receipt: 1, applied: 1 };
    compare(name + ".crossed.ndjson", protocol, crossed, { reject: "stale_receipt_rejected", seed, rawSha256 });
    const adverse = structuredClone(events.slice(0, -1));
    const last = adverse.at(-1);
    last.after.jobs[last.args[0]].applied = 2;
    compare(name + ".adverse.ndjson", protocol, adverse, { reject: "single_effect", seed, rawSha256 });
    console.log(mode, name, events.length, "steps, rejected single_effect at", adverse.length);
    return null;
  }
  const fork = protocol === "cell_fork";
  if (!fork) {
    // At version three the keys must still return the distinct original
    // results from versions one and two, even in reverse publication order.
    const expected = [seed, 3 - seed].map((payload, slot) => ({
      payload, version: slot + 1, result: 10 * (slot + 1) + payload,
    }));
    for (const [seq, slot] of [[13, 1], [15, 0]]) {
      const crossed = structuredClone(events.slice(0, seq + 1));
      crossed.at(-1).after.result = expected[1 - slot].result;
      compare(name + ".crossed-" + slot + ".ndjson", protocol, crossed, {
        reject: "no_cross_version_replay", seed, rawSha256,
      });
    }
  }
  const first = refusals[0];
  const bytes = compare(name + ".first-refusal.ndjson", protocol, events.slice(0, first.seq + 1), { seed, rawSha256 });
  // Retain only the prefix through the first injected divergence.
  const adverse = structuredClone(events.slice(0, fork ? 5 : 6));
  const last = adverse.at(-1).after;
  if (fork) last.live.push(seed);
  else last.schema = 1;
  const rule = fork ? "monotonic_head" : "no_torn_reads";
  compare(name + ".adverse.ndjson", protocol, adverse, { reject: rule, seed, rawSha256 });
  console.log(mode, name, events.length, "steps, rejected", rule, "at", adverse.length);
  return { ...first, sha256: hash(bytes) };
}

function retainTransferFailure(error, rawBytes, rawSha256, lastTransfer) {
  const message = sanitizeText(error?.message ?? String(error));
  const transferMatch = message.match(/^native (Accepted|Expired|Released) divergence at line (\d+):/);
  if (transferMatch) {
    const schedule = transferMatch[1];
    const nativeLine = Number(transferMatch[2]);
    const steps = JSON.parse(rawBytes)[schedule];
    const valid = [];
    if (Array.isArray(steps)) {
      for (const step of steps) {
        if (!step || typeof step !== "object" || Array.isArray(step)) break;
        const { refusal, ...rest } = step;
        valid.push(rest);
      }
    }
    const spec = join(here, "commitment.spock");
    const fullText = serializeLines(valid);
    const fullSpock = runSpockSafe(() => matchSpockTrace(bin, spec, "transfer", fullText), valid.length);
    const candidates = [nativeLine, fullSpock.status === 14 ? fullSpock.line : null]
      .filter((n) => Number.isInteger(n) && n >= 1);
    const firstLine = candidates.length ? Math.min(...candidates) : valid.length;
    const prefixLines = Math.min(firstLine, valid.length);
    const prefixText = serializeLines(valid.slice(0, prefixLines));
    const prefixSpock = prefixLines > 0
      ? runSpockSafe(() => matchSpockTrace(bin, spec, "transfer", prefixText), prefixLines)
      : null;
    const totalLines = Array.isArray(steps) ? steps.length : 0;
    const replay = prefixReproduced(null, fullSpock, null, prefixSpock, firstLine, prefixLines, totalLines, {
      expectReject: false,
      nativeFailure: true,
      scheduleFailure: false,
    });
    const primary = [];
    if (nativeLine === firstLine) primary.push("native");
    if (fullSpock.status === 14 && fullSpock.line === firstLine) primary.push("spock");
    const stem = "transfer." + schedule;
    return archiveFailure(stem, prefixText, {
      revision,
      version,
      protocol: "commitment",
      model: digest.commitment,
      seed: null,
      case: stem + ".ndjson",
      format: "spock-jsonl",
      stage: primary.includes("native") ? "native_observations" : "compare",
      expectation: { kind: "accept" },
      rawSha256,
      prefixFile: stem + ".divergence.ndjson",
      prefixLines,
      totalLines,
      firstDivergenceLine: firstLine > 0 ? firstLine : null,
      prefixSha256: hash(prefixText),
      fullSha256: hash(fullText),
      attribution: {
        primary,
        native: { ok: false, line: nativeLine, error: message },
        schedule: skippedSchedule(),
        full: { oracle: null, spock: fullSpock },
        prefixReplay: {
          oracle: null,
          spock: prefixSpock,
          reproduced: replay.reproduced,
          ...(replay.reason ? { reason: replay.reason } : {}),
        },
      },
    });
  }
  const handoffMatch = message.match(/^native handoff divergence at line (\d+)$/);
  if (handoffMatch) {
    const nativeLine = Number(handoffMatch[1]);
    const rows = JSON.parse(rawBytes).Handoff;
    const totalLines = Array.isArray(rows) ? rows.length : 0;
    const prefixRows = Array.isArray(rows) ? rows.slice(0, nativeLine) : [];
    const prefixText = serializeLines(prefixRows);
    const fullText = Array.isArray(rows) ? serializeLines(rows) : "";
    return archiveFailure("handoff", prefixText, {
      revision,
      version,
      protocol: "handoff",
      model: digest.handoff,
      seed: null,
      case: "handoff.parent.ndjson",
      format: "native-handoff",
      stage: "native_observations",
      expectation: { kind: "accept" },
      rawSha256,
      prefixFile: "handoff.divergence.ndjson",
      prefixLines: prefixRows.length,
      totalLines,
      firstDivergenceLine: nativeLine,
      prefixSha256: hash(prefixText),
      fullSha256: hash(fullText),
      attribution: {
        primary: ["native"],
        native: { ok: false, line: nativeLine, error: message },
        schedule: skippedSchedule(),
        full: { oracle: null, spock: null },
        prefixReplay: { oracle: null, spock: null, reproduced: null, reason: "native_handoff_not_projected" },
      },
    });
  }
  if (!lastTransfer) return null;
  const { file, bytes } = lastTransfer;
  const isHandoff = file.startsWith("handoff.");
  const protocol = isHandoff ? "handoff" : "commitment";
  const spec = join(here, protocol + ".spock");
  const modelName = isHandoff ? "handoff" : "transfer";
  const lines = bytes.split("\n").filter((line) => line.trim() !== "");
  const totalLines = lines.length;
  const expectReject = !/^(handoff\.(parent|first-refusal)|transfer\.(Accepted|Expired|Released)(\.first-refusal)?)\.ndjson$/.test(file);
  const fullSpock = runSpockSafe(() => matchSpockTrace(bin, spec, modelName, bytes), totalLines);
  const passed = expectReject
    ? fullSpock.status === 14 && fullSpock.line === totalLines
    : fullSpock.accepted && fullSpock.status === 0;
  if (passed) return null;
  const firstLine = expectReject
    ? (fullSpock.status === 14 && Number.isInteger(fullSpock.line) && fullSpock.line < totalLines ? fullSpock.line : totalLines)
    : (fullSpock.status === 14 && Number.isInteger(fullSpock.line) ? fullSpock.line : totalLines);
  const prefixLines = Math.min(firstLine, totalLines);
  const prefixText = prefixLines ? lines.slice(0, prefixLines).join("\n") + "\n" : "";
  const prefixSpock = prefixLines > 0
    ? runSpockSafe(() => matchSpockTrace(bin, spec, modelName, prefixText), prefixLines)
    : null;
  const replay = prefixReproduced(null, fullSpock, null, prefixSpock, firstLine, prefixLines, totalLines, {
    expectReject,
    nativeFailure: false,
    scheduleFailure: false,
  });
  const stem = file.replace(/\.ndjson$/, "");
  return archiveFailure(stem, prefixText, {
    revision,
    version,
    protocol,
    model: digest[protocol],
    seed: null,
    case: file,
    format: "spock-jsonl",
    stage: "compare",
    expectation: expectReject ? { kind: "reject", line: totalLines } : { kind: "accept" },
    rawSha256,
    prefixFile: stem + ".divergence.ndjson",
    prefixLines,
    totalLines,
    firstDivergenceLine: firstLine > 0 ? firstLine : null,
    prefixSha256: hash(prefixText),
    fullSha256: hash(bytes),
    attribution: {
      primary: ["spock"],
      native: { ok: true, line: null, error: null },
      schedule: { ok: true, line: null, error: null },
      full: { oracle: null, spock: fullSpock },
      prefixReplay: {
        oracle: null,
        spock: prefixSpock,
        reproduced: replay.reproduced,
        ...(replay.reason ? { reason: replay.reason } : {}),
      },
    },
  });
}

evidence.store = runStore(bin, example("cell_store"), archive);
evidence.writes = runWrites(bin, example("cell_write"), archive);
const transfer = join(dir, "transfer.json");
const transferRawBytes = readFileSync(transfer);
const transferSha256 = hash(transferRawBytes);
evidence.transfer = { sha256: transferSha256, histories: {} };
let archiveThrew = false;
let lastTransfer = null;
try {
  nativeTransfer(bin, transfer, (file, bytes) => {
    try {
      archive(file, bytes);
    } catch (error) {
      archiveThrew = true;
      throw error;
    }
    lastTransfer = { file, bytes };
    evidence.transfer.histories[file] = hash(bytes);
  }, (refusals) => {
    evidence.transfer.firstRefusals = refusals;
  });
} catch (error) {
  if (!archiveThrew) {
    const retention = retainTransferFailure(error, transferRawBytes, transferSha256, lastTransfer);
    if (retention) throw new Error(sanitizeText(error?.message ?? String(error)) + "; " + retention.status);
  }
  throw error;
}
for (const seed of [1, 2]) {
  const raw = readFileSync(join(dir, seed + ".json"));
  const rawSha256 = hash(raw);
  const histories = JSON.parse(raw);
  assert.deepEqual(Object.keys(histories).sort(), [...models].sort());
  const refusals = Object.fromEntries(models.map((protocol) =>
    [protocol, check(protocol, seed, histories[protocol], rawSha256)]).filter(([, refusal]) => refusal !== null));
  assert.deepEqual(Object.keys(refusals).sort(), Object.keys(refusalCodes).sort());
  evidence.captures.push({ seed, sha256: rawSha256, firstRefusals: refusals });
}
archive("manifest.json", JSON.stringify(evidence, null, 2) + "\n");
