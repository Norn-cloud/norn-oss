// Run after building the migrate_rule example. Optionally compare its
// serialized program with native or wasm32 conformance output.
import { strict as assert } from "node:assert";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";

const [binary, conformance] = process.argv.slice(2);
assert.ok(binary, "usage: node migrate_rule.mjs <migrate_rule> [conformance.json]");
const bytes = readFileSync(new URL("../../../fixtures/v2_conformance/pure-source-v3.json", import.meta.url));
// A Core refinement can span all i64. JS number round trips would turn
// the upper bound into 9223372036854776000 and invalidate the payload.
const exact = text => JSON.parse(text, (_, value, context) =>
  typeof value === "number" && !Number.isSafeInteger(value) ? BigInt(context.source) : value);
const encode = data => JSON.stringify(data, (_, value) =>
  typeof value === "bigint" ? JSON.rawJSON(value.toString()) : value);
const original = exact(bytes);
function run(input, refusal) {
  const { status, stdout, stderr, error } = spawnSync(binary, [], { input, encoding: "utf8", timeout: 15000 });
  if (error) throw error;
  if (refusal) {
    assert.equal(status, 1, stderr);
    assert.equal(stdout, "");
    assert.match(stderr, refusal);
    return;
  }
  assert.equal(status, 0, stderr);
  return exact(stdout);
}

const report = run(bytes);
assert.equal(report.version, "norn.pure-rule-migration/1");
assert.equal(report.cases, 12);
assert.equal(report.sourceSha256, createHash("sha256").update(bytes).digest("hex"));
assert.deepEqual(report, run(bytes));
const { program, ...metadata } = report.rule;
const { body, ...declaration } = original;
assert.deepEqual(metadata, declaration);
assert.deepEqual(program.params.map(p => p.name), ["active", "base", "delta"]);
assert.equal(report.ruleDigest, "7fa4fed993acf635c839c878579af2e28bd46744c4034cb8bc7e1ec277c395b5");
const alternate = run(JSON.stringify(original));
assert.notEqual(alternate.sourceSha256, report.sourceSha256);
assert.equal(alternate.ruleDigest, report.ruleDigest);
if (conformance) {
  const { builtins } = JSON.parse(readFileSync(conformance));
  const migrated = builtins.filter(entry => entry.programJson);
  assert.equal(migrated.length, 1);
  assert.deepEqual(exact(migrated[0].programJson), program);
  assert.deepEqual(migrated[0].value, [1,1,1,2,2,2,0,1,2,1,2,3]);
}

const integer = (lo, hi) => ({ kind: "int", lo, hi });
for (const [change, refusal] of [
  [{ program }, /compiled-rule/],
  [{ slice: [{ key: "triggerObject", name: "input", objectType: "sales.Line" }] }, /slice/],
  [{ body: "input.base / 2" }, /construct/],
  [{ body: "input.unknown" }, /column/],
  [{ body: null }, /missing-body/],
  [{ params: { ...original.params, base: integer(1, 4097) }, output: integer(0, 4098) }, /4096/],
  [{ output: integer(0, 0) }, /declared output/],
  [{ bound: { kind: "bounded", lo: 0, hi: 0 } }, /derivation bound/],
  [{ ruleVersion: "2" }, /unknown variant/],
]) {
  run(encode({ ...original, ...change }), refusal);
}
run('{"body":"false",' + JSON.stringify(original).slice(1), /duplicate/i);
console.log("Pure v3 migration: 12 cases, 10 refusals, deterministic replay" + (conformance ? ", matching conformance program" : ""));
