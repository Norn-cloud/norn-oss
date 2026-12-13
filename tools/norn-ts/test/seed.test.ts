import { Effect, Result } from "effect"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { ProjectError } from "../src/project.ts"
import { plannedCalls, seedSession } from "../src/seed.ts"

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

test("all seed principals require a readable in-project token after symlink resolution", () => {
  for (const file of [DESCRIPTOR.tokenFile, DESCRIPTOR.reviewer.tokenFile, DESCRIPTOR.principals[0]!.tokenFile]) {
    for (const mode of ["missing", "directory", "link", "parent", "escape", "valid"]) {
      const lab = project()
      return Effect.runSync(Effect.ensuring(Effect.sync(() => {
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
      }), Effect.sync(() => { lab.done() })))
    }
  }
})

test("seed_session_refuses_a_malformed_descriptor_as_a_project_error", () => {
  const malformed: unknown[] = [
    "not json",
    [],
    { ...DESCRIPTOR, scope: undefined },
    { ...DESCRIPTOR, scope: { orgId: "local" } },
    { ...DESCRIPTOR, scope: "local/dev" },
    { ...DESCRIPTOR, actor: undefined },
    { ...DESCRIPTOR, actor: 7 },
    { ...DESCRIPTOR, reviewer: "local:developer+reviewer" },
    { ...DESCRIPTOR, principals: {} },
    { ...DESCRIPTOR, principals: [null] },
    { ...DESCRIPTOR, principals: [{ tokenFile: ".norn/dev.principal.1.token" }] },
    { ...DESCRIPTOR, principals: [{ actor: "clerk:hana" }] },
  ]
  for (const descriptor of malformed) {
    const lab = project(descriptor)
    Effect.runSync(Effect.ensuring(Effect.sync(() => {
      assert.equal(refusal(() => seedSession(lab.root)).code, "cli.project.io")
    }), Effect.sync(() => { lab.done() })))
  }
})

test.each(["config", "master", "transactional"])("catalog dispatch preserves commitments only for admitted nontransactional writes for %s", tier => {
  for (const op of ["create", "update", "uncontrolledDrift"]) {
    for (const key of ["qa", "other"]) {
      const row = { objectType: "ops.Role", key: "qa" }
      const call = { action: "ops.save", idempotencyKey: "k", input: { ...row, key, fields: { label: "QA" } } }
      const plan = { format: "norn.apply.plan/1", steps: [{ ...row, op, tier, call }] }
      const allowed = tier !== "transactional" && op !== "uncontrolledDrift" && key === row.key
      if (allowed) assert.deepEqual(plannedCalls(plan, "owner"), [{ ...call, actor: "owner" }])
      else assert.throws(() => plannedCalls(plan, "owner"), ProjectError)
    }
  }
})
