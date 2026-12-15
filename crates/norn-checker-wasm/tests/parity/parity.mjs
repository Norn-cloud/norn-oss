import { currentProcess, exit } from "../../../../tools/norn-ts/src/runtime-process.ts"
import { Result, Effect, Console } from "../../../../tools/norn-ts/src/script-runtime.ts"
import assert from "node:assert/strict";
import { readFileSync } from "../../../../tools/norn-ts/src/file-system.ts";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const [pkgDir, nativeDir] = currentProcess().argv.slice(2);
if (!pkgDir || !nativeDir) {
  Effect.runSync(Console.error("usage: node parity.mjs <pkg-dir> <native-out-dir>"));
  exit(2);
}

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "../../../..");
const abi = await import(pathToFileURL(resolve(pkgDir, "norn_checker_wasm.js")).href);
abi.initSync({ module: readFileSync(resolve(pkgDir, "norn_checker_wasm_bg.wasm")) });

const read = (path) => readFileSync(join(repoRoot, path), "utf8");
const program = (c) => c.programFile ? read(c.programFile) : c.programJson;
const withInlineLayout = (artifact) => {
  const graph = artifact.payload.graph;
  graph.viewport = { x: 12.5, y: -4, zoom: 1.25 };
  graph.nodes[0].description = "editor-only node description";
  graph.edges[0].targetHandle = "editor-target";
  return artifact;
};
const arrayText = (c, key) => {
  const withLayout = c.inlineLayoutOn === key;
  const artifacts = (c[key] ?? []).map((path) => {
    const source = read(path);
    return withLayout ? JSON.stringify(withInlineLayout(JSON.parse(source))) : source;
  });
  return `[${artifacts.join(",")}]`;
};
const artifactsText = (c) => c.artifactsText ?? arrayText(c, "artifacts");
const contextText = (c) => {
  const members = [`"base":${arrayText(c, "base")}`];
  for (const [key, value] of Object.entries(c.context ?? {})) {
    members.push(`${JSON.stringify(key)}:${JSON.stringify(value)}`);
  }
  return `{${members.join(",")}}`;
};

const calls = {
  checkPolicyOverlay: (c) => {
    let base = read("crates/norn-checker/tests/fixtures/v2/treasury.json");
    for (const [id, policy] of Object.entries(c.policies)) {
      const key = '"ruleId":' + JSON.stringify(id);
      assert.equal(base.split(key).length, 2);
      base = base.replace(key, () => key + ',"onUnknown":' + JSON.stringify(policy));
    }
    const feed = JSON.parse(read(c.connector));
    Object.assign(feed.payload.mappings[0], { targetObjectKind: "treasury.CashCount", coverage: "partial" });
    return abi.checkArtifactSet(JSON.stringify([feed]), '{"base":' + base + '}');
  },
  checkLawSet: (c) => {
    const artifacts = JSON.parse(read("fixtures/law-ir/laws.json"));
    const targets = artifacts.filter((law) => law.artifactId === "erpnext.approved_amount.law");
    assert.equal(targets.length, 1);
    const response = targets[0].payload.response;
    assert.ok(response.expression.body);
    for (const [path, value] of Object.entries(c.mutations ?? {})) {
      const keys = path.slice(1).split("/");
      const key = keys.pop();
      const parent = keys.reduce((node, part) => node[part], response.expression.body);
      assert.ok(Object.hasOwn(parent, key), path);
      parent[key] = value;
    }
    const laws = JSON.stringify(artifacts);
    const base = read("fixtures/law-ir/entities.json");
    return abi.checkArtifactSet(laws, `{"base":${base}}`);
  },
  checkArtifactSet: (c) => abi.checkArtifactSet(artifactsText(c), contextText(c)),
  lifecycleDiagrams: (c) => abi.lifecycleDiagrams(artifactsText(c)),
  ruleGrades: (c) => abi.ruleGrades(artifactsText(c)),
  checkCoreProgram: (c) => abi.checkCoreProgram(program(c)),
  evaluateCoreProgram: (c) => abi.evaluateCoreProgram(program(c), c.inputsJson ?? "{}"),
  canonicalRuntimeValue: (c) => abi.canonicalRuntimeValue(c.value),
  version: () => abi.version(),
};

const { cases } = JSON.parse(readFileSync(join(here, "cases.json"), "utf8"));
let failures = 0;
for (const c of cases) {
  let output;
  const outputResult = Result.try(() => calls[c.call](c))
  if (Result.isFailure(outputResult)) {
    const error = outputResult.failure
    output = `error: ${error instanceof Error ? error.message : String(error)}`;
  } else { output = outputResult.success }
  const native = readFileSync(join(nativeDir, `${c.name}.out`), "utf8");
  if (c.expectedRuleErrors) {
    for (const raw of [native, output]) {
      const report = JSON.parse(raw);
      assert.equal(report.admitted, c.expectedAdmission.admitted, c.name);
      const errors = report.diagnostics.diagnostics.filter((d) =>
        d.code === "rule.validation.invalid_payload" && d.severity === "error");
      for (const pointer of c.expectedRuleErrors) {
        assert.ok(errors.some((d) => d.span?.pointer === pointer), c.name + " missing " + pointer);
      }
    }
  }
  if (c.call === "checkPolicyOverlay") {
    for (const raw of [native, output]) {
      const report = JSON.parse(raw);
      assert.equal(report.admitted, c.expectedAdmission.admitted, c.name);
      const errors = report.diagnostics.diagnostics.filter((d) => d.severity === "error");
      const subjects = errors.map((d) => {
        assert.equal(d.code, "lcwa.law.unhandled_unknown", c.name);
        return d.message.split(" reads incomplete ")[0];
      });
      assert.deepEqual(subjects.sort(), c.missingPolicies, c.name);
    }
  }
  if (c.call === "checkLawSet") {
    for (const raw of [native, output]) {
      const report = JSON.parse(raw);
      assert.equal(report.admitted, c.expectedAdmission.admitted, c.name);
      if (!report.admitted) {
        assert.ok(report.diagnostics.diagnostics.some((d) =>
          d.code === c.expectedDiagnostic && d.severity === "error"), c.name + " " + JSON.stringify(report.diagnostics));
      }
    }
  }
  const match = c.name === "structural-with-base" && !output.startsWith("error:")
    ? JSON.parse(output).baseMatches[0]
    : undefined;
  const confirmsBaseMatch = c.name !== "structural-with-base" ||
    (match?.baseCoverage === 1 && match?.similarityBps === 5000);
  if (output === native && confirmsBaseMatch) {
    Effect.runSync(Console.log(`ok   ${c.name} (${Buffer.byteLength(output)} bytes)`));
  } else {
    failures += 1;
    Effect.runSync(Console.log(`FAIL ${c.name}\n  native: ${native}\n  wasm:   ${output}`));
  }
}
Effect.runSync(Console.log(`${cases.length - failures}/${cases.length} cases byte-identical`));

// Exercise the public review loop using only receipt pins and explicit choices.
{
  const { artifacts } = JSON.parse(read("fixtures/ir/artifact-set/valid-retail-set.case.json"));
  const [root, ...members] = artifacts.map(path => JSON.parse(read("fixtures/" + path)));
  const [effect] = JSON.parse(read("crates/norn-checker/tests/fixtures/composition-bindings.json"));
  const slot = "norn.bindings/1.0.0";
  const pack = (id, requires, offers) => {
    const result = structuredClone(root);
    result.artifactId = result.payload.packId = id;
    result.payload.provides = [effect.capability];
    result.payload.extensions = { [slot]: { requires, offers } };
    return result;
  };
  const buyer = pack("retail.pack.buyer", { reserve: effect }, {});
  const stock = pack("retail.pack.stock", {}, { [effect.capability]: effect });
  const check = (set) => JSON.parse(abi.checkArtifactSet(JSON.stringify(set), '{"base":[]}'));
  const releases = [...members, buyer, stock];
  const pins = check(releases);
  assert.equal(pins.admitted, true, JSON.stringify(pins.diagnostics));
  const instance = (instanceId, release) => ({
    instanceId, scope: root.scope, imports: {}, instances: [],
    pack: pins.receipt.artifactSet.artifacts.find(ref => ref.artifactId === release.artifactId),
  });
  const consumer = instance("buyer", buyer);
  const provider = instance("stock", stock);
  root.payload.instances = [consumer, provider];
  const set = [root, ...releases];
  const pending = check(set);
  assert.equal(pending.admitted, false);
  assert.equal(pending.bindingObligations.length, 1);
  const [item] = pending.bindingObligations;
  assert.equal(item.reason, "review_required");
  assert.deepEqual(item.source, { import: "reserve" });
  assert.deepEqual(item.scope, root.scope);
  assert.deepEqual(item.consumer, { instanceId: consumer.instanceId, pack: consumer.pack });
  assert.equal(item.selected, null);
  assert.equal(item.proposalCount, 1);
  assert.equal(item.conflictingFields, undefined);
  assert.deepEqual(item.required, effect);
  assert.deepEqual(item.proposals, [{ provider: { instanceId: "stock", pack: provider.pack }, effect }]);
  assert.deepEqual(check([...set].reverse()).bindingObligations, [item]);
  consumer.imports.reserve = item.proposals[0].provider;
  const accepted = check(set);
  assert.equal(accepted.admitted, true, JSON.stringify(accepted.diagnostics));
  assert.equal(accepted.bindingObligations, undefined);
  stock.payload.extensions[slot].offers[effect.capability] = { ...effect, unit: "case" };
  const drift = check(set);
  assert.equal(drift.admitted, false);
  assert.ok(drift.diagnostics.diagnostics.some(d => d.code === "core.composition.unresolved_pin"));
  assert.ok(drift.bindingObligations.every(obligation => obligation.proposals.length === 0));
  Effect.runSync(Console.log("ok   pack proposal, explicit selection and release drift"));
}

Effect.runSync(Console.log(`${failures === 0 ? "PASS" : "FAIL"} client parity boundary`));
exit(failures === 0 ? 0 : 1);
