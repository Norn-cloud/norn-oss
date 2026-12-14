// Compare native checker admission to Spock transitions for one reviewed import.
// A publish is an admission attempt with the saved pins. No host install or
// durable activation is implied. Refusals end the attempted prefix.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { matchSpockTrace } from "./validate_traces.mjs";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [mode, dir, revision, spock, native] = process.argv.slice(2);
assert.ok(mode === "capture" || mode === "replay");
assert.match(revision, /^[0-9a-f]{40}$/);
const spec = "formal/spock/reconciliation.spock";
const version = execFileSync(spock, ["--version"], { encoding: "utf8" }).trim();
assert.equal(version, "spock 0.17.0");
const hash = data => createHash("sha256").update(data).digest("hex");
const read = file => JSON.parse(readFileSync(file, "utf8"));
const { artifacts } = read("fixtures/ir/artifact-set/valid-retail-set.case.json");
const [root, ...members] = artifacts.map(p => read("fixtures/" + p));
const [effect] = read("crates/norn-checker/tests/fixtures/composition-bindings.json");
const evidence = { revision, version, model: hash(readFileSync(spec)), binary: hash(readFileSync(native)), cases: {} };
function archive(name, bytes) {
  const path = join(dir, "reconciliation." + name);
  if (mode === "capture") writeFileSync(path, bytes, { flag: "wx" });
  else assert.equal(readFileSync(path, "utf8"), bytes, name);
}
let current;
function begin(name, steps = [], modelOnly = false) {
  current = { name, steps, modelOnly, stage: "native", native: [], spock: null };
}
function check(set) {
  const input = JSON.stringify(set);
  const observation = { input, inputSha256: hash(input) };
  current.native.push(observation);
  const output = execFileSync(native, [], { input, encoding: "utf8", timeout: 30000, maxBuffer: 8 << 20 });
  observation.output = output;
  const result = JSON.parse(output);
  assert.equal(result.format, "norn-checker-abi/check@1");
  assert.equal(result.receipt.admitted, result.admitted);
  return result;
}
function releases({ release, provider, compatible }) {
  // Same IDs and versions. Change only semantic content so a version-only
  // stale check fails the differential even when the effect still matches.
  function pack(id, variant, requires, offers) {
    const p = structuredClone(root);
    p.artifactId = p.payload.packId = id;
    p.payload.provides = [effect.capability, id + ".variant" + variant];
    p.payload.extensions = { "norn.bindings/1.0.0": { requires, offers } };
    return p;
  }
  const buyer = pack("retail.pack.buyer", release, { reserve: effect }, {});
  const stock = pack("retail.pack.stock", provider, {}, {
    [effect.capability]: compatible ? effect : { ...effect, unit: "case" },
  });
  const set = [...members, buyer, stock];
  const pins = check(set);
  assert.equal(pins.admitted, true, JSON.stringify(pins.diagnostics));
  function pin(id) {
    const matches = pins.receipt.artifactSet.artifacts.filter(a => a.artifactId === id);
    assert.equal(matches.length, 1);
    assert.match(matches[0].sha256, /^[0-9a-f]{64}$/);
    return matches[0];
  }
  return { set, buyer: pin(buyer.artifactId), stock: pin(stock.artifactId) };
}
function attempt(candidate, pins, local) {
  const composition = structuredClone(root);
  const provider = { instanceId: "stock", pack: pins.stock };
  composition.payload.instances = [
    { instanceId: "buyer", pack: pins.buyer, scope: root.scope, imports: { reserve: provider }, instances: [] },
    { ...provider, scope: local ? root.scope : { ...root.scope, tenantId: "foreign" }, imports: {}, instances: [] },
  ];
  const set = [composition, ...candidate.set];
  const verdict = list => {
    const { admitted, diagnostics, receipt, receiptSha256, bindingObligations = [] } = check(list);
    const { artifacts, sha256: setSha256 } = receipt.artifactSet;
    assert.match(setSha256, /^[0-9a-f]{64}$/);
    assert.match(receiptSha256, /^[0-9a-f]{64}$/);
    assert.deepEqual(artifacts.map(a => a.artifactId).sort(), list.map(a => a.artifactId).sort());
    for (const release of [candidate.buyer, candidate.stock]) {
      assert.deepEqual(artifacts.find(a => a.artifactId === release.artifactId), release);
    }
    const findings = diagnostics.diagnostics.map(({ artifactId, code, severity, span }) =>
      ({ artifactId, code, severity, pointer: span.pointer }));
    findings.sort((a, b) => a.pointer.localeCompare(b.pointer));
    return { admitted, findings, bindingObligations, setSha256, receiptSha256 };
  };
  const result = verdict(set);
  assert.deepEqual(verdict([...set].reverse()), result);
  return { ...result, pins: { buyer: pins.buyer, stock: pins.stock },
    releases: { buyer: candidate.buyer, stock: candidate.stock }, local };
}
const original = { release: 1, provider: 1, local: true, compatible: true };
const initial = { candidate: original, reviewed: null, active: null };
const reviewed = { ...initial, reviewed: original };
const active = { ...reviewed, active: original };
const start = [{ state: initial }, { action: "review", args: [], state: reviewed },
  { action: "publish", args: [], state: active }];
function compare(name, steps, result) {
  assert.equal(current.name, name);
  current.stage = "archive";
  const bytes = trace(steps);
  archive(name + ".ndjson", bytes);
  current.stage = "spock";
  const run = matchSpockTrace(spock, spec, "reconcile", bytes);
  current.spock = { status: run.status, line: run.line, expected: result.admitted ? null : steps.length };
  assert.equal(run.status, result.admitted ? 0 : 14, name + " " + run.output);
  if (!result.admitted) assert.equal(run.line, steps.length, run.output);
  evidence.cases[name] = { sha256: hash(bytes), ...result, firstRefusal: result.admitted ? null : steps.length };
}
function trace(steps) {
  return steps.map(row => JSON.stringify(row) + "\n").join("");
}
function reconcile() {
  begin("original.release");
  const held = releases(original);
  begin("original", start);
  const accepted = attempt(held, held, true);
  assert.equal(accepted.admitted, true);
  assert.deepEqual(accepted.findings, []);
  assert.deepEqual(accepted.bindingObligations, []);
  compare("original", start, accepted);
  for (const [name, change] of Object.entries({
    consumer: { release: 2 }, provider: { provider: 2 }, scope: { local: false }, effect: { compatible: false },
  })) {
    const b = { ...original, ...change };
    begin(name + ".release");
    const next = releases(b);
    const drift = name === "consumer" || name === "provider";
    for (const side of ["buyer", "stock"]) {
      const changed = side === "buyer" ? name === "consumer" : name === "provider" || name === "effect";
      assert.equal(next[side].sha256 !== held[side].sha256, changed);
    }
    const proposed = { ...active, candidate: b };
    const prefix = [...start, { action: "propose", args: [b.release, b.provider, b.local, b.compatible], state: proposed }];
    // This prefix only checks the model. A failed parse must not count as a refusal.
    begin(name + ".proposal", prefix, true);
    compare(name + ".proposal", prefix, { admitted: true, modelOnly: true });
    const fresh = { ...proposed, reviewed: b };
    const last = drift ? { action: "publish", args: [], state: { ...proposed, active: b } }
      : { action: "review", args: [], state: fresh };
    begin(name + ".refused", [...prefix, last]);
    const result = attempt(next, drift ? held : next, b.local);
    const code = name === "effect" ? "incompatible_binding" : "unresolved_pin";
    assert.equal(result.admitted, false, name + " admitted an invalid binding");
    // A tenant-local provider can pin the shared release. Only the buyer's
    // import crosses scope. A stale stock digest fails at the provider itself.
    assert.deepEqual(result.findings, [{
      artifactId: root.artifactId, code: "core.composition." + code,
      severity: "error", pointer: "/payload/instances/" + (name === "provider" ? 1 : 0),
    }], name);
    if (name === "effect") {
      assert.deepEqual(result.bindingObligations, [{
        scope: root.scope, consumer: { instanceId: "buyer", pack: next.buyer },
        source: { import: "reserve" }, required: effect,
        selected: { instanceId: "stock", pack: next.stock },
        reason: "incompatible_selection", conflictingFields: ["unit"],
        proposals: [], proposalCount: 0,
      }]);
    }
    compare(current.name, current.steps, result);
    if (drift) {
      begin(name + ".refreshed", [...prefix, { action: "review", args: [], state: fresh },
        { action: "publish", args: [], state: { ...fresh, active: b } }]);
      const retry = attempt(next, next, true);
      assert.equal(retry.admitted, true);
      assert.deepEqual(retry.findings, []);
      assert.deepEqual(retry.bindingObligations, []);
      compare(current.name, current.steps, retry);
    }
  }
  const both = { ...original, release: 2, provider: 2 };
  begin("joint.release");
  const joint = releases(both);
  for (const [first, stale] of [["consumer", 1], ["provider", 0]]) {
    const partial = evidence.cases[first + ".refreshed"];
    const candidate = { ...original, [first === "consumer" ? "release" : "provider"]: 2 };
    const pending = { ...active, candidate };
    const checked = { ...pending, reviewed: candidate };
    const proposal = { ...checked, candidate: both };
    const prefix = [...start,
      { action: "propose", args: [candidate.release, candidate.provider, true, true], state: pending },
      { action: "review", args: [], state: checked },
      { action: "propose", args: [2, 2, true, true], state: proposal }];
    begin(first + "-first.proposal", prefix, true);
    compare(current.name, prefix, { admitted: true, modelOnly: true });
    begin(first + "-first.refused", [...prefix,
      { action: "publish", args: [], state: { ...proposal, active: both } }]);
    const outdated = attempt(joint, partial.pins, true);
    assert.equal(outdated.admitted, false);
    assert.deepEqual(outdated.findings, [{
      artifactId: root.artifactId, code: "core.composition.unresolved_pin",
      severity: "error", pointer: "/payload/instances/" + stale,
    }]);
    compare(current.name, current.steps, outdated);
    const updated = { ...proposal, reviewed: both };
    begin(first + "-first.refreshed", [...prefix,
      { action: "review", args: [], state: updated },
      { action: "publish", args: [], state: { ...updated, active: both } }]);
    const refreshed = attempt(joint, joint, true);
    assert.equal(refreshed.admitted, true);
    assert.deepEqual(refreshed.findings, []);
    assert.deepEqual(refreshed.bindingObligations, []);
    compare(current.name, current.steps, refreshed);
  }
  begin("receipt-uniqueness");
  current.stage = "receipts";
  // Both orders converge to the same reviewed set through different histories.
  const { sha256: buyerTrace, ...buyerFirst } = evidence.cases["consumer-first.refreshed"];
  const { sha256: stockTrace, ...stockFirst } = evidence.cases["provider-first.refreshed"];
  assert.notEqual(buyerTrace, stockTrace);
  assert.deepEqual(buyerFirst, stockFirst);
  const attempts = Object.entries(evidence.cases)
    .filter(([name, c]) => !c.modelOnly && name !== "provider-first.refreshed")
    .map(([, c]) => c);
  assert.equal(attempts.length, 10);
  for (const key of ["setSha256", "receiptSha256"]) {
    assert.equal(new Set(attempts.map(c => c[key])).size, attempts.length, key);
  }
}

try {
  reconcile();
} catch (error) {
  // Archive only the first failed attempt. A replay compares the same bytes
  // without writing, and even a reproduced divergence must exit nonzero.
  const { steps, ...attempt } = current;
  // Native admission can fail before compare(). Ask the model independently
  // so its earliest divergence is retained without masking the native error.
  if (attempt.stage === "native" && steps.length) {
    try {
      const run = matchSpockTrace(spock, spec, "reconcile", trace(steps));
      attempt.spock = { status: run.status, line: run.line,
        expected: attempt.name.endsWith(".refused") ? steps.length : null };
    } catch (modelError) {
      attempt.spock = { error: modelError.code ?? modelError.name };
    }
  }
  const line = attempt.spock?.line ?? steps.length;
  const prefix = trace(steps.slice(0, line));
  const failure = {
    ...evidence, ...attempt, line: line || null, prefixSha256: hash(prefix),
    fullSha256: hash(trace(steps)), error: error.code ?? error.name,
    detail: String(error.message).replaceAll(native, "<native>").replaceAll(spock, "<spock>").replaceAll(dir, "<archive>"),
  };
  archive("failure.ndjson", prefix);
  archive("failure.json", JSON.stringify(failure, null, 2) + "\n");
  throw error;
}
for (const suffix of ["json", "ndjson"]) {
  assert.ok(!existsSync(join(dir, "reconciliation.failure." + suffix)), "archived divergence no longer reproduced");
}
archive("json", JSON.stringify(evidence, null, 2) + "\n");
