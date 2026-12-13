import { Result } from "effect"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { ProjectError } from "../src/project.ts"
import { plannedCalls, seedSession } from "../src/seed.ts"
import { Arbitrary, Effect, Schema, checkProperty, literals, matching, oneOf } from "./property.ts"

const DESCRIPTOR = {
  format: "norn-dev/1", url: "http://127.0.0.1:4174", tokenFile: ".norn/dev.token",
  scope: { orgId: "local", environmentId: "dev" }, actor: "local:developer",
  reviewer: { actor: "local:developer+reviewer", tokenFile: ".norn/dev.reviewer.token" },
  principals: [{ actor: "clerk:hana", roles: ["warehouse_clerk"], tokenFile: ".norn/dev.principal.1.token" }],
}

function project(descriptor: unknown = DESCRIPTOR): { root: string; outside: string; done: () => void } {
  const base = mkdtempSync(join(tmpdir(), "norn-seed-"))
  const root = join(base, "project")
  const outside = join(base, "outside")
  mkdirSync(join(root, ".norn"), { recursive: true })
  mkdirSync(outside)
  writeFileSync(join(outside, "secret"), "outside-secret\n")
  for (const file of ["dev.token", "dev.reviewer.token", "dev.principal.1.token"]) writeFileSync(join(root, ".norn", file), `${file}-bearer\n`)
  writeFileSync(join(root, ".norn/dev.json"), typeof descriptor === "string" ? descriptor : JSON.stringify(descriptor))
  return { root, outside, done: () => rmSync(base, { recursive: true, force: true }) }
}

const refusal = (run: () => unknown): ProjectError => {
  const failure = Result.try(run)
  assert(Result.isFailure(failure) && failure.failure instanceof ProjectError)
  return failure.failure
}

const TOKEN_FILES = [DESCRIPTOR.tokenFile, DESCRIPTOR.reviewer.tokenFile, DESCRIPTOR.principals[0]!.tokenFile]

test("all seed principals require a readable in-project token after symlink resolution", () => Effect.runPromise(checkProperty(
  "a token is read only from a regular file inside the project",
  Arbitrary.all({ file: literals(TOKEN_FILES), mode: literals(["missing", "directory", "link", "parent", "escape", "valid"]) }),
  ({ file, mode }) => Effect.acquireUseRelease(Effect.sync(() => project()), lab => Effect.sync(() => {
    const path = join(lab.root, file)
    if (mode === "valid") {
      assert.deepEqual([...seedSession(lab.root).tokens.values()].sort(), ["dev.principal.1.token-bearer", "dev.reviewer.token-bearer", "dev.token-bearer"])
      return
    }
    rmSync(path)
    if (mode === "directory") mkdirSync(path)
    if (mode === "link") symlinkSync(join(lab.outside, "secret"), path)
    if (mode === "parent" || mode === "escape") {
      symlinkSync(lab.outside, join(lab.root, "linked"))
      writeFileSync(join(lab.root, ".norn/dev.json"), JSON.stringify(DESCRIPTOR).replace(file, mode === "parent" ? "linked/secret" : "../outside/secret"))
    }
    const error = refusal(() => seedSession(lab.root))
    assert(!error.message.includes("outside-secret"))
    if (["link", "parent", "escape"].includes(mode)) assert.match(error.message, /outside the project/)
  }), lab => Effect.sync(() => lab.done())),
  { runs: 40 },
)))

const REQUIRED = ["format", "url", "scope", "scope.orgId", "scope.environmentId", "actor", "tokenFile", "reviewer.actor", "reviewer.tokenFile", "principals.0", "principals.0.actor", "principals.0.tokenFile"]
const corrupt = (path: string, value: unknown) => {
  const copy: Record<string, unknown> = structuredClone(DESCRIPTOR)
  const keys = path.split(".")
  const last = keys.pop()!
  const parent = keys.reduce<Record<string, unknown>>((node, key) => node[key] as Record<string, unknown>, copy)
  if (value === undefined) delete parent[last]
  else parent[last] = value
  return JSON.stringify(copy)
}
const junk = oneOf<unknown>(Arbitrary.schema(Schema.Finite), Arbitrary.schema(Schema.Boolean), Arbitrary.Constant({}))

test("seed_session_refuses_a_malformed_descriptor_as_a_project_error", () => Effect.runPromise(checkProperty(
  "any missing, mistyped or unparsable descriptor member is a cli.project.io refusal",
  oneOf<string>(
    Arbitrary.map(Arbitrary.all({ path: literals([...REQUIRED, "reviewer", "principals"]), value: junk }), ({ path, value }) => corrupt(path, value)),
    Arbitrary.map(literals(REQUIRED), path => corrupt(path, undefined)),
    matching(/^[a-z {[,:]{0,24}$/),
    Arbitrary.map(Arbitrary.schema(Schema.Array(Schema.Finite)), value => JSON.stringify(value)),
  ),
  descriptor => Effect.acquireUseRelease(Effect.sync(() => project(descriptor)), lab => Effect.sync(() => {
    assert.equal(refusal(() => seedSession(lab.root)).code, "cli.project.io")
  }), lab => Effect.sync(() => lab.done())),
  { runs: 80 },
)))

test("catalog dispatch preserves commitments only for admitted nontransactional writes", () => Effect.runPromise(checkProperty(
  "only an unchanged-key config or master create or update becomes a call",
  Arbitrary.all({ tier: literals(["config", "master", "transactional"]), op: literals(["create", "update", "uncontrolledDrift"]), key: oneOf(Arbitrary.Constant("qa"), matching(/^[a-z]{1,6}$/)), actor: matching(/^[a-z]{1,8}$/) }),
  ({ tier, op, key, actor }) => Effect.sync(() => {
    const row = { objectType: "ops.Role", key: "qa" }
    const call = { action: "ops.save", idempotencyKey: "k", input: { ...row, key, fields: { label: "QA" } } }
    const plan = { format: "norn.apply.plan/1", steps: [{ ...row, op, tier, call }] }
    if (tier !== "transactional" && op !== "uncontrolledDrift" && key === row.key) assert.deepEqual(plannedCalls(plan, actor), [{ ...call, actor }])
    else assert.throws(() => plannedCalls(plan, actor), ProjectError)
  }),
)))
