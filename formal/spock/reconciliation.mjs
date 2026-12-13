// Compare native checker admission to Spock transitions for one reviewed import.
// A publish is an admission attempt with the saved pins. No host install or
// durable activation is implied. Refusals end the attempted prefix.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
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
function check(set) {
  const input = JSON.stringify(set);
  const output = execFileSync(native, [], { input, encoding: "utf8", timeout: 30000, maxBuffer: 8 << 20 });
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
    const { admitted, diagnostics } = check(list);
    return { admitted, codes: diagnostics.diagnostics.map(d => d.code).sort() };
  };
  const result = verdict(set);
  assert.deepEqual(verdict([...set].reverse()), result);
  return { ...result, pins: { buyer: pins.buyer, stock: pins.stock },
    releases: { buyer: candidate.buyer, stock: candidate.stock }, local };
}
const original = { release: 1, provider: 1, local: true, compatible: true };
const held = releases(original);
const accepted = attempt(held, held, true);
assert.equal(accepted.admitted, true);
assert.deepEqual(accepted.codes, []);
const initial = { candidate: original, reviewed: null, active: null };
const reviewed = { ...initial, reviewed: original };
const active = { ...reviewed, active: original };
const start = [{ state: initial }, { action: "review", args: [], state: reviewed },
  { action: "publish", args: [], state: active }];
function compare(name, steps, result) {
  const bytes = steps.map(row => JSON.stringify(row)).join("\n") + "\n";
  archive(name + ".ndjson", bytes);
  const run = spawnSync(spock, ["trace", spec, "-", "--model", "reconcile"],
    { input: bytes, encoding: "utf8", timeout: 30000 });
  if (run.error) throw run.error;
  const report = run.stdout + run.stderr;
  assert.equal(run.status, result.admitted ? 0 : 14, name + " " + report);
  if (!result.admitted) assert.ok(report.includes("line " + steps.length + " of"), report);
  evidence.cases[name] = { sha256: hash(bytes), ...result, firstRefusal: result.admitted ? null : steps.length };
}
compare("original", start, accepted);
for (const [name, change] of Object.entries({
  consumer: { release: 2 }, provider: { provider: 2 }, scope: { local: false }, effect: { compatible: false },
})) {
  const b = { ...original, ...change };
  const next = releases(b);
  const drift = name === "consumer" || name === "provider";
  for (const side of ["buyer", "stock"]) {
    const changed = side === "buyer" ? name === "consumer" : name === "provider" || name === "effect";
    assert.equal(next[side].sha256 !== held[side].sha256, changed);
  }
  const proposed = { ...active, candidate: b };
  const prefix = [...start, { action: "propose", args: [b.release, b.provider, b.local, b.compatible], state: proposed }];
  // This prefix only checks the model. A failed parse must not count as a refusal.
  compare(name + ".proposal", prefix, { admitted: true, modelOnly: true });
  const fresh = { ...proposed, reviewed: b };
  const result = attempt(next, drift ? held : next, b.local);
  const code = name === "effect" ? "incompatible_binding" : "unresolved_pin";
  assert.equal(result.admitted, false, name + " admitted an invalid binding");
  assert.deepEqual([...new Set(result.codes)], ["core.composition." + code], name);
  const last = drift ? { action: "publish", args: [], state: { ...proposed, active: b } }
    : { action: "review", args: [], state: fresh };
  compare(name + ".refused", [...prefix, last], result);
  if (drift) {
    const retry = attempt(next, next, true);
    assert.equal(retry.admitted, true);
    assert.deepEqual(retry.codes, []);
    compare(name + ".refreshed", [...prefix, { action: "review", args: [], state: fresh },
      { action: "publish", args: [], state: { ...fresh, active: b } }], retry);
  }
}
archive("json", JSON.stringify(evidence, null, 2) + "\n");
