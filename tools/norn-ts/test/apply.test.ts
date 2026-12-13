import { test } from "bun:test"
import assert from "node:assert/strict"
import { Effect } from "effect"
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { compileProjectPack } from "../src/worker.ts"
import { readProject } from "../src/project.ts"
import { APPLY_PATH, PLAN_PATH, change, post } from "../src/apply.ts"

const respond = (seen: string[], refusal: string | null, revision: number) => (request: Request) => Effect.runPromise(Effect.gen(function* () {
            const url = new URL(request.url)
            const body = (yield* Effect.promise(() => request.json())) as { expectedVersion?: number }
            seen.push(JSON.stringify([url.pathname, url.searchParams.get("orgId"), url.searchParams.get("environmentId"), body.expectedVersion]))
            if (url.pathname === refusal) return Response.json({ code: "defs.refused", message: "refused", diagnostics: [] }, { status: 422 })
            if (url.pathname === PLAN_PATH) return Response.json({ baseVersion: revision, nextVersion: revision + 1, unchanged: false, added: [], changed: [], same: [], newObjectTypes: [], checkedObjects: 0, diagnostics: [] })
            return Response.json({ outcome: "installed", definitionsVersion: revision + 1, previousVersion: revision, receiptSha256: "ab", commitSeq: 9 })
          }))

test("apply cannot cross a refusal or a tenant boundary and always uses the planned revision", () => Effect.runPromise(Effect.gen(function* () {
    for (const org of ["org a", "org&b"]) for (const env of ["prod", "test"]) {
      for (const refusal of [PLAN_PATH, APPLY_PATH, null]) {
        const revision = org.length + env.length
        const seen: string[] = []
        const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: respond(seen, refusal, revision) })
        ;(yield* Effect.ensuring(Effect.gen(function* () {
            const result = (yield* Effect.promise(() => change({ url: server.url.origin, org, env, headers: {} }, "apply", [], true)))
            assert(result.ok === (refusal === null))
            const trace = [JSON.stringify([PLAN_PATH, org, env, null])]
            if (refusal !== PLAN_PATH) trace.push(JSON.stringify([APPLY_PATH, org, env, revision]))
            assert.deepEqual(seen, trace)
          }), Effect.sync(() => { server.stop(true) })))
      }
    }
  })))

test.each(["secret", "{}", "[]"])("project imports enforce confinement before parsing or trusting JSON for %s", content => Effect.runSync(Effect.acquireUseRelease(
  Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-project-"))),
  root => Effect.sync(() => {
    const project = join(root, "project")
    mkdirSync(join(project, "src"), { recursive: true })
    writeFileSync(join(project, "norn.json"), JSON.stringify({
      format: "norn-project/1", name: "project", sources: ["src"], scope: { orgId: "o", environmentId: "e" },
      dev: { port: 4174, actor: "local:developer" }, cell: ".norn/cell.sqlite",
    }))
    const { manifest } = readProject(project)
    const file = join(root, "outside.json")
    symlinkSync(file, join(project, "src/leak.json"))
    writeFileSync(file, content)
    assert.throws(() => compileProjectPack(project, manifest), /does not resolve inside the project/)
  }),
  root => Effect.sync(() => rmSync(root, { recursive: true, force: true })),
)))

test("plan and apply refuse redirects and enforce response byte limits before decoding", () => Effect.runPromise(Effect.gen(function* () {
    for (const path of [PLAN_PATH, APPLY_PATH]) for (const status of [200, 301, 302, 307, 308]) {
      let calls = 0
      const fetchImpl = (_url: string, init?: RequestInit) => Promise.resolve().then(() => {
        calls++
        assert.equal(init?.redirect, "manual")
        assert(init?.signal instanceof AbortSignal)
        return new Response(JSON.stringify({ value: "é".repeat(200) }), { status, headers: { location: "https://other.example" } })
      })
      const target = { url: "https://studio.example", org: "o", env: "dev", headers: {}, maxResponseBytes: 256, fetchImpl }
      ;(yield* Effect.promise(() => assert.rejects(post(target, path, {}), status === 200 ? /exceeds size limit/ : /unexpected redirect/)))
      assert(calls === 1)
    }
  })))
