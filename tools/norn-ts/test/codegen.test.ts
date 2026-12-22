import { test } from "bun:test"
import assert from "node:assert/strict"
import { Result } from "effect"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { CodegenError, codegenCli, generateTypes, readArtifactSet } from "../src/codegen/v2.ts"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { Arbitrary, Effect, between, checkContract, checkProperty, literals, shuffled } from "./property.ts"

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

const digits = Arbitrary.map(between(0, 40), step => String(9007199254740982n + BigInt(step)))
test("codegen writes what the definitions say, passes its own check, and any later difference is drift", () => Effect.runPromise(checkContract(
  "generated definitions with exact digits, written, checked, edited and changed",
  Arbitrary.all({ digits, other: digits, scale: between(0, 6), rescaled: between(0, 6), at: between(0, 5000), noise: literals([" ", "x", "\n"]) }),
  input => Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-codegen-v2-"))),
    dir => Effect.promise(async () => {
      const setFile = join(dir, "set.json"), baseFile = join(dir, "base.json"), outFile = join(dir, "norn.d.ts")
      const run = (...flags: ReadonlyArray<string>) => codegenCli(["--ts", setFile, "--base", baseFile, "--out", outFile, ...flags])
      const define = (sequence: string, scale: number) => {
        const extended = { ...invoice, payload: { ...invoice.payload, extensions: { "audit/1.0.0": { sequence: "number_here" } } } }
        const raw = JSON.stringify([extended, approve]).replace('"number_here"', sequence)
        writeFileSync(setFile, raw)
        writeFileSync(baseFile, JSON.stringify([{ ...catalog, payload: { ...catalog.payload, propertyTypes: [{ name: "base.Money", type: { kind: "decimal", scale } }] } }]))
        assert.equal(JSON.stringify(readArtifactSet(setFile)), raw)
      }
      define(input.digits, input.scale)
      const missing = await run("--check")
      const wrote = await run()
      const text = readFileSync(outFile, "utf8")
      const checked = await run("--check")
      writeFileSync(outFile, `${text.slice(0, input.at)}${input.noise}${text.slice(input.at)}`)
      const edited = await run("--check")
      writeFileSync(outFile, text)
      define(input.other, input.rescaled)
      const changed = await run("--check")
      return { missing, wrote, checked, edited, changed, text, left: readFileSync(outFile, "utf8") }
    }),
    dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
  ),
  (input, result) => Effect.sync(() => {
    const same = input.digits === input.other && input.scale === input.rescaled
    assert.deepEqual([result.missing, result.wrote, result.checked, result.edited, result.changed], [1, 0, 0, 1, same ? 0 : 1])
    assert(result.text.includes(`/** Exact decimal text, scale ${input.scale}. */\n    readonly "amount": string`))
    assert.equal(result.left, result.text)
  }),
  { runs: 60 },
)), 60_000)
