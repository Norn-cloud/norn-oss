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
  compareClients: (c) => abi.compareClients(JSON.stringify({
    probe: JSON.parse(read(c.probe)),
    exercises: [{ surface: "web", expectedAccess: "allowed", outcome: { projection: JSON.parse(read(c.report)) } }],
  })),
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
  analyzeStructural: (c) =>
    abi.analyzeStructural(artifactsText(c), c.base ? contextText(c) : undefined),
  checkCoreProgram: (c) => abi.checkCoreProgram(program(c)),
  evaluateCoreProgram: (c) => abi.evaluateCoreProgram(program(c), c.inputsJson ?? "{}"),
  canonicalRuntimeValue: (c) => abi.canonicalRuntimeValue(c.value),
  functionContract: (c) =>
    abi.functionContract(
      read(c.manifest),
      c.invocation ? read(c.invocation) : undefined,
      c.receipt ? read(c.receipt) : undefined,
    ),
  checkAgent: (c) => abi.checkAgent(c.agentJson, c.contextJson),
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

const reference = JSON.parse(read("fixtures/completeness/commerce.report.json"));
const exercise = (surface, expectedAccess, outcome) => ({ surface, expectedAccess, outcome });
const result = (input) => JSON.parse(abi.compareClient(JSON.stringify(reference), JSON.stringify(input)));
const operationResult = Result.try(() => {
  assert.equal(result(exercise("web", "allowed", { projection: reference })).verdict, "match");
  const probe = JSON.parse(read("fixtures/completeness/commerce.json"));
  const batch = (exercises) => JSON.parse(abi.compareClients(JSON.stringify({ probe, exercises })));
  const web = exercise("web", "allowed", { projection: reference });
  for (const [first, second] of [["order", "order"], ["ord\\u0065r", "order"], ["caf\\u00e9", "cafe\\u0301"]]) {
    const ambiguous = JSON.stringify(probe).replace('"order":"o1"', `"${first}":"other","${second}":"o1"`);
    assert.throws(() => abi.compareCompleteness(ambiguous), /duplicate JSON key/);
    assert.throws(() => abi.compareClients(`{"probe":${ambiguous},"exercises":[]}`), /duplicate JSON key/);
  }
  const matrix = batch([web]);
  assert.deepEqual(matrix.reference, reference);
  assert.deepEqual(matrix.clients.map(({surface, verdict}) => [surface, verdict]), [
    ["cli", "unknown"], ["hosted", "unknown"], ["web", "match"], ["native", "unknown"],
  ]);
  assert.throws(() => batch([web, web]), /duplicate client surface/);
  const changed = structuredClone(reference);
  changed.findings[0].reason = "unknown_applicability";
  assert.equal(result(exercise("native", "allowed", { projection: changed })).verdict, "mismatch");
  assert.equal(result(exercise("hosted", "allowed", "untested")).verdict, "unknown");
  const pins = Object.fromEntries(["profileRevision", "bindingRevision", "definitionRevision", "scopeRef", "runRef", "windowRef", "origin"].map((key) => [key, reference[key]]));
  const denied = { deniedRead: { citation: { ref: "denial", origin: reference.origin, grade: "runtime-enforced" }, pins } };
  const deniedResult = result(exercise("native", "denied", denied));
  assert.equal(deniedResult.verdict, "match");
  assert.equal(deniedResult.evidenceCount, 1);
  assert.deepEqual(deniedResult.evidenceGrades, ["runtime-enforced"]);
  for (const grade of ["sampled", "structural", "bounded", "exhaustive-finite", "checked-proof", "unknown"]) {
    const input = structuredClone(denied);
    input.deniedRead.citation.grade = grade;
    const restricted = exercise("native", "denied", input);
    const expected = grade === "sampled" ? "match" : "unknown";
    assert.equal(result(restricted).verdict, expected);
    assert.equal(batch([restricted]).clients.find(c => c.surface === "native").verdict, expected);
    assert.equal(result(exercise("native", "allowed", input)).verdict, "mismatch");
  }
  for (const key of Object.keys(pins)) {
    const input = structuredClone(denied);
    input.deniedRead.pins[key] = key === "origin" ? "live" : `other-${key}`;
    input.deniedRead.citation.origin = input.deniedRead.pins.origin;
    assert.equal(result(exercise("native", "denied", input)).verdict, "mismatch", key);
  }
  const rejectSelfMatch = (invalid, label) => {
    const same = exercise("web", "allowed", { projection: invalid });
    const check = outcome => JSON.parse(abi.compareClient(JSON.stringify(invalid), JSON.stringify(outcome)));
    assert.equal(check(same).verdict, "mismatch", label);
    assert.equal(check(exercise("web", "allowed", "untested")).verdict, "unknown", label);
  };
  for (const key of [...Object.keys(pins), "citation"]) {
    const invalid = structuredClone(reference);
    if (key === "origin") invalid.origin = "live";
    else if (key === "citation") invalid.findings.flatMap(f => f.evidence)[0].ref = " ";
    else invalid[key] = " ";
    rejectSelfMatch(invalid, key);
  }
  for (const [label, corrupt] of Object.entries({
    duplicateTrigger: r => r.findings.push(structuredClone(r.findings[0])),
    conflictingTrigger: r => r.findings.push({ ...r.findings[0], verdict: "satisfied", reason: "matched" }),
    changedAnalysis: r => r.findings.push({ ...r.findings[0], triggerRef: "another", analysis: "decision" }),
    contradictoryWindow: r => r.findings.unshift({
      ...r.findings[0], triggerRef: undefined, verdict: "not_triggered", reason: "no_trigger",
      evidence: [{ ref: r.windowRef, origin: r.origin, grade: "structural" }],
    }),
    denominator: r => { r.applicableAssertions++; },
    empty: r => { r.findings = []; },
    assertion: r => { r.findings[0].assertionId = " "; },
    reason: r => { r.findings[0].reason = "matched"; },
    unsupportedSuccess: r => Object.assign(r.findings[0], { verdict: "satisfied", reason: "matched", evidence: [] }),
    unsupportedFailure: r => Object.assign(r.findings[0], { verdict: "counterexample", reason: "key_mismatch", evidence: [] }),
    missingWindow: r => Object.assign(r.findings[0], { verdict: "proven_absence", reason: "complete_window" }),
    unrelatedWindow: r => {
      Object.assign(r.findings[0], { verdict: "proven_absence", reason: "complete_window" });
      r.findings[0].evidence.push({ ref: "other-window", origin: r.origin, grade: "structural" });
    },
    absentOnSatisfied: r => Object.assign(r.findings[0], { verdict: "satisfied", reason: "matched", capability: "absent" }),
    completeUnresolvedBinding: r => Object.assign(r.findings[0], {
      triggerRef: undefined, verdict: "missing_evidence", reason: "unresolved_binding",
    }),
    presentOnUnknownCapability: r => Object.assign(r.findings[0], {
      triggerRef: undefined, verdict: "missing_evidence", reason: "unknown_capability",
    }),
    triggeredUnknownApplicability: r => Object.assign(r.findings[0], {
      verdict: "missing_evidence", reason: "unknown_applicability",
    }),
    orphanCapabilityGap: r => {
      r.findings.push({
        ...r.findings[0], requirementId: "gap-only", assertionId: "gap", triggerRef: undefined,
        analysis: "capability_gap", capability: "absent", verdict: "proven_absence",
        reason: "unsupported_transition", evidence: [{ ref: "closed", origin: r.origin, grade: "structural" }],
      });
    },
    gapWithPresentCapability: r => {
      r.findings.unshift({
        ...r.findings[0], triggerRef: undefined, analysis: "capability_gap", capability: "absent",
        verdict: "proven_absence", reason: "unsupported_transition",
        evidence: [{ ref: "closed", origin: r.origin, grade: "structural" }],
      });
    },
  })) {
    const invalid = structuredClone(reference);
    corrupt(invalid);
    rejectSelfMatch(invalid, label);
  }
  const multiple = structuredClone(reference);
  multiple.findings.push({ ...multiple.findings[0], triggerRef: "another" });
  const distinct = exercise("web", "allowed", { projection: multiple });
  assert.equal(JSON.parse(abi.compareClient(JSON.stringify(multiple), JSON.stringify(distinct))).verdict, "match");
  const gapReport = structuredClone(reference);
  gapReport.findings[0].capability = "unknown";
  gapReport.findings[0].reason = "unlinked_effect";
  gapReport.findings.unshift({
    ...gapReport.findings[0], triggerRef: undefined, analysis: "capability_gap", capability: "absent",
    verdict: "proven_absence", reason: "unsupported_transition",
    evidence: [{ ref: "closed", origin: gapReport.origin, grade: "structural" }],
  });
  const gapOutcome = exercise("web", "allowed", { projection: gapReport });
  assert.equal(JSON.parse(abi.compareClient(JSON.stringify(gapReport), JSON.stringify(gapOutcome))).verdict, "match");
  const emptyRef = structuredClone(probe);
  emptyRef.evidence[0].observations[0].versionRefs.push(" ");
  assert.throws(() => abi.compareCompleteness(JSON.stringify(emptyRef)), /empty observation version reference/);
  for (const journey of ["commerce", "operations", "publication"]) {
    const fixture = suffix => JSON.parse(read(`fixtures/completeness/${journey}${suffix}.json`));
    const base = fixture("");
    const policy = fixture(".policy");
    for (const window of fixture(".windows")) {
      base.evidence.push({ pins: { ...base.pins }, observations: [], window });
    }
    const controls = Object.entries(fixture(".cases"));
    assert.ok(controls.length > 0);
    for (const [label, control] of controls) {
      const probe = structuredClone(base);
      const events = probe.evidence[0].observations;
      if (control.replay !== undefined) events.push(structuredClone(events[control.replay]));
      if (control.remove !== undefined) events.splice(control.remove, 1);
      for (const [pointer, value] of Object.entries(control.set ?? {})) {
        const path = pointer.split("/").slice(1);
        let target = probe;
        for (const key of path.slice(0, -1)) {
          assert.ok(Object.hasOwn(target, key), pointer);
          target = target[key];
        }
        assert.ok(Object.hasOwn(target, path.at(-1)), pointer);
        target[path.at(-1)] = value;
      }
      const evidence = structuredClone(probe.evidence);
      const exercises = [exercise("web", "allowed", { evidence })];
      const expectedParity = label === "foreign scope" ? "mismatch" : "match";
      for (const order of ["original", "reversed"]) {
        if (order === "reversed") events.reverse();
        const { reference, clients } = JSON.parse(abi.compareClients(JSON.stringify({ probe, exercises, policy })));
        assert.deepEqual(clients.map(c => [c.surface, c.verdict]), [
          ["cli", "unknown"], ["hosted", "unknown"], ["web", expectedParity], ["native", "unknown"],
        ], `${journey} ${label} raw evidence (${order})`);
        const matches = reference.findings.filter(f =>
          f.assertionId === control.assertion && (f.triggerRef ?? null) === control.trigger);
        assert.deepEqual(matches.map(f => [f.verdict, f.reason]),
          [[control.verdict, control.reason]], `${journey} ${label} (${order})`);
      }
    }
    Effect.runSync(Console.log(`ok   ${journey} ${controls.length} reviewed controls in both orders`));
  }
  const doc = JSON.parse(read("fixtures/completeness/publication.json"));
  const policy = JSON.parse(read("fixtures/completeness/publication.policy.json"));
  for (const window of JSON.parse(read("fixtures/completeness/publication.windows.json"))) {
    doc.evidence.push({ pins: doc.pins, observations: [], window });
  }
  const checkReview = () => JSON.parse(abi.compareClients(JSON.stringify({
    probe: doc, exercises: [], policy,
  }))).reference.findings.find(f => f.assertionId === "review").verdict;
  const [submitted, approved, requested] = doc.evidence[0].observations;
  assert.equal(checkReview(), "satisfied");
  for (const event of [submitted, approved, requested]) event.keys.reviewer = "writer";
  assert.equal(checkReview(), "counterexample");
  doc.evidence[0].observations.push({ ...approved, instanceRef: "replayed-approval" });
  assert.equal(checkReview(), "counterexample");
  delete submitted.keys.author;
  assert.equal(checkReview(), "missing_evidence");
  submitted.keys.author = "other";
  const permission = doc.evidence[0].observations[3];
  const publication = () => JSON.parse(abi.compareClients(JSON.stringify({
    probe: doc, exercises: [], policy,
  }))).reference.findings.find(f => f.assertionId === "publication");
  assert.equal(publication().verdict, "satisfied");
  permission.commitSeq = 6;
  assert.equal(publication().verdict, "counterexample");
  assert.ok(publication().evidence.some(c => c.ref === permission.commitRef));
  doc.evidence[0].observations.reverse();
  assert.equal(publication().verdict, "counterexample");
  policy.decisions.push(policy.decisions[0]);
  assert.throws(publication, /invalid decision gate/);
  policy.decisions.pop();
  policy.bindingRevision = "stale";
  assert.throws(checkReview, /stale comparison policy/);
  Effect.runSync(Console.log("ok   completeness client parity controls"));
})
if (Result.isFailure(operationResult)) {
  const error = operationResult.failure
  failures += 1;
  Effect.runSync(Console.error(`FAIL completeness client parity controls\n  ${error}`));
}
Effect.runSync(Console.log(`${failures === 0 ? "PASS" : "FAIL"} client parity boundary`));
exit(failures === 0 ? 0 : 1);
