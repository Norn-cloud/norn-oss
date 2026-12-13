import { test } from "bun:test"
import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { compileProjectPack } from "../src/worker.ts"
import { readProject } from "../src/project.ts"
import { APPLY_PATH, PLAN_PATH, change, post } from "../src/apply.ts"
import { Arbitrary, Effect, Schema, between, checkProperty, literals, matching, oneOf } from "./property.ts"

const respond = (seen: string[], refusal: string | null, revision: number) => (request: Request) => Effect.runPromise(Effect.gen(function* () {
            const url = new URL(request.url)
            const body = (yield* Effect.promise(() => request.json())) as { expectedVersion?: number }
            seen.push(JSON.stringify([url.pathname, url.searchParams.get("orgId"), url.searchParams.get("environmentId"), body.expectedVersion]))
            if (url.pathname === refusal) return Response.json({ code: "defs.refused", message: "refused", diagnostics: [] }, { status: 422 })
            if (url.pathname === PLAN_PATH) return Response.json({ baseVersion: revision, nextVersion: revision + 1, unchanged: false, added: [], changed: [], same: [], newObjectTypes: [], checkedObjects: 0, diagnostics: [] })
            return Response.json({ outcome: "installed", definitionsVersion: revision + 1, previousVersion: revision, receiptSha256: "ab", commitSeq: 9 })
          }))

test("apply cannot cross a refusal or a tenant boundary and always uses the planned revision", () => Effect.runPromise(checkProperty(
  "plan then apply stay in the requested tenant and stop at the first refusal",
  Arbitrary.all({ org: matching(/^[a-z &=%\/?#+]{1,16}$/), env: matching(/^[a-z0-9_-]{1,12}$/), refusal: oneOf<string | null>(literals([PLAN_PATH, APPLY_PATH]), Arbitrary.Constant(null)), revision: between(0, 1_000_000) }),
  ({ org, env, refusal, revision }) => {
    const seen: string[] = []
    return Effect.acquireUseRelease(
      Effect.sync(() => Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: respond(seen, refusal, revision) })),
      server => Effect.promise(() => change({ url: server.url.origin, org, env, headers: {} }, "apply", [], true)).pipe(Effect.map(result => {
        assert(result.ok === (refusal === null))
        const trace = [JSON.stringify([PLAN_PATH, org, env, null])]
        if (refusal !== PLAN_PATH) trace.push(JSON.stringify([APPLY_PATH, org, env, revision]))
        assert.deepEqual(seen, trace)
      })),
      server => Effect.sync(() => { server.stop(true) }),
    )
  },
  { runs: 30 },
)))

test("project imports enforce confinement before parsing or trusting JSON", () => Effect.runPromise(checkProperty(
  "a symlinked import outside the project is refused whatever it contains",
  Arbitrary.all({ content: oneOf(Arbitrary.schema(Schema.String), Arbitrary.map(Arbitrary.schema(Schema.Json), value => JSON.stringify(value))), name: matching(/^[a-z][a-z0-9-]{0,12}$/) }),
  ({ content, name }) => Effect.acquireUseRelease(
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
      symlinkSync(file, join(project, `src/${name}.json`))
      writeFileSync(file, content)
      assert.throws(() => compileProjectPack(project, manifest), /does not resolve inside the project/)
    }),
    root => Effect.sync(() => rmSync(root, { recursive: true, force: true })),
  ),
  { runs: 25 },
)))

test("plan and apply refuse redirects and enforce response byte limits before decoding", () => Effect.runPromise(checkProperty(
  "only a bounded direct 200 response is decoded",
  Arbitrary.all({ path: literals([PLAN_PATH, APPLY_PATH]), status: literals([200, 301, 302, 303, 307, 308]), limit: between(16, 512), repeat: between(1, 400) }),
  ({ path, status, limit, repeat }) => {
    let calls = 0
    const body = JSON.stringify({ value: "é".repeat(repeat) })
    const fetchImpl = (_url: string, init?: RequestInit) => Promise.resolve().then(() => {
      calls++
      assert.equal(init?.redirect, "manual")
      assert(init?.signal instanceof AbortSignal)
      return new Response(body, { status, headers: { location: "https://other.example" } })
    })
    const target = { url: "https://studio.example", org: "o", env: "dev", headers: {}, maxResponseBytes: limit, fetchImpl }
    const oversized = new TextEncoder().encode(body).length > limit
    if (status === 200 && !oversized) return Effect.promise(() => post(target, path, {})).pipe(Effect.map(() => assert.equal(calls, 1)))
    return Effect.promise(() => assert.rejects(post(target, path, {}), status === 200 ? /exceeds size limit/ : /unexpected redirect/))
      .pipe(Effect.map(() => assert.equal(calls, 1)))
  },
  { runs: 60 },
)))
