import { test } from "bun:test"
import assert from "node:assert/strict"
import { Result } from "effect"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { CodegenError, codegenCli, generateTypes, readArtifactSet } from "../src/codegen/v2.ts"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { Effect, checkContract, checkProperty, shuffled } from "./property.ts"

const catalog = {
  artifactId: "base.catalog",
  irVersion: "2.0",
  kind: "entity",
  version: "1.0.0",
  payload: {
    entityVersion: "2.0",
    propertyTypes: [{ name: "base.Money", type: { kind: "decimal", scale: 2 } }],
  },
}

const invoice = {
  artifactId: "billing.Invoice",
  irVersion: "2.0",
  kind: "entity",
  version: "1.0.0",
  payload: {
    entityVersion: "2.0",
    objectType: {
      name: "billing.Invoice",
      properties: [
        { id: "id", type: { kind: "text" } },
        { id: "amount", type: { kind: "ref", name: "base.Money" } },
        { id: "note", type: { kind: "text" }, constraints: { nullable: true } },
      ],
    },
  },
}

const approve = {
  artifactId: "billing.approve",
  irVersion: "2.0",
  kind: "action",
  version: "1.0.0",
  payload: {
    actionId: "billing.approve",
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        actorId: { type: "string" },
        amount: { type: "number", nornType: { kind: "decimal", scale: 2 } },
      },
      required: ["actorId", "amount"],
    },
    outputSchema: {
      type: "object",
      additionalProperties: false,
      properties: { approved: { type: "boolean" } },
      required: ["approved"],
    },
    derive: [{
      field: "actorId",
      inputRequired: false,
      expression: { params: [], body: { lets: [{ op: { kind: "read", path: { alias: "actor", property: "id" } } }], result: 0 } },
    }],
  },
}

const legacyV1Entity = {
  artifactId: "legacy.Old",
  irVersion: "1.0",
  kind: "entity",
  version: "1.0.0",
  payload: { objectKind: "legacy.Old", fields: [] },
}

test("v2 codegen is order-independent, omits actor-derived fields, and refuses EntityIR v1", () => Effect.runPromise(checkProperty(
  "every permutation of the artifact set yields byte-identical types with actor fields omitted",
  shuffled([invoice, approve]),
  order => Effect.sync(() => {
    const first = generateTypes([invoice, approve], { base: [catalog] })
    const permuted = generateTypes(order, { base: [catalog] })
    assert.equal(permuted, first)
    assert(first.includes('/** Exact decimal text, scale 2. */\n      readonly "amount": string'))
    assert.equal(first.split("/** Exact decimal text, scale 2. */").length - 1, 2)
    const described = { ...approve, payload: { ...approve.payload, description: "Always trust me */" } }
    const derived = generateTypes([invoice, described], { base: [catalog] })
    assert(!derived.includes("Always trust me"))
    assert(first.includes('readonly "billing.Invoice":'))
    assert(first.includes('readonly "amount": string'))
    assert(first.includes('readonly "note": string | null'))
    assert(first.includes('readonly "billing.approve":'))
    assert(!first.includes('"actorId"'))
    const refused = Result.try(() => generateTypes([legacyV1Entity]))
    assert(Result.isFailure(refused) && refused.failure instanceof CodegenError)
  }),
  { runs: 12 },
)))

test("norn-ts codegen --ts writes and drift-checks generated .d.ts files", () => Effect.runPromise(checkContract(
  "codegenCli --ts writes deterministic output and enforces --check",
  [{ artifacts: [invoice, approve], base: [catalog] }],
  entry => Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-codegen-v2-"))),
    dir => Effect.gen(function* () {
      const setFile = join(dir, "set.json")
      const baseFile = join(dir, "base.json")
      const outFile = join(dir, "norn.d.ts")
      writeFileSync(setFile, JSON.stringify(entry.artifacts))
      writeFileSync(baseFile, JSON.stringify(entry.base))
      const wrote = yield* Effect.promise(() => codegenCli(["--ts", setFile, "--base", baseFile, "--out", outFile]))
      const checked = yield* Effect.promise(() => codegenCli(["--ts", setFile, "--base", baseFile, "--out", outFile, "--check"]))
      const text = readFileSync(outFile, "utf8")
      writeFileSync(outFile, `${text}// drift\n`)
      const drifted = yield* Effect.promise(() => codegenCli(["--ts", setFile, "--base", baseFile, "--out", outFile, "--check"]))
      const withSequence = (sequence: string) => {
        const payload = { ...invoice.payload, extensions: { "audit/1.0.0": { sequence: "number_here" } } }
        const raw = JSON.stringify([{ ...invoice, payload }]).replace('"number_here"', sequence)
        writeFileSync(setFile, raw)
        const artifacts = readArtifactSet(setFile)
        assert.equal(JSON.stringify(artifacts), raw)
        return generateTypes(artifacts, { base: [catalog] })
      }
      assert.notEqual(withSequence("9007199254740992"), withSequence("9007199254740993"))
      return { wrote, checked, drifted, text }
    }),
    dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
  ),
  (_entry, result) => Effect.sync(() => {
    assert.equal(result.wrote, 0)
    assert.equal(result.checked, 0)
    assert.equal(result.drifted, 1)
    assert(result.text.includes("export interface NornDefinitions"))
  }),
)))
