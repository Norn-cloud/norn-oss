import { test } from "bun:test"
import assert from "node:assert/strict"
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { resolveNornBin } from "../src/native-compiler.ts"
import { Effect, checkProperty } from "./property.ts"

const root = join(import.meta.dir, "../../../fixtures/authoring_v2/domain_examples")
const scope = ["--org", "org_demo", "--env", "dev"]
const catalog = join(root, "../../../registry/packs/canon/artifacts/canon.Catalog.interface.json")
const cases = [
  { ns: "review", object: "Manuscript", create: "submit", decide: "accept", maker: "author", checker: "reviewer", outcome: "accepted" },
  { ns: "store", object: "Listing", create: "request", decide: "approve", maker: "clerk", checker: "supervisor", outcome: "approved" },
] as const

function run(...args: string[]) {
  const result = Bun.spawnSync([resolveNornBin(), ...args])
  const text = result.stdout.toString() + result.stderr.toString()
  if (result.exitCode !== 0) assert.fail(text)
  return text
}

function inTempDir<T>(prefix: string, use: (dir: string) => T): T {
  const dir = mkdtempSync(join(tmpdir(), prefix))
  return Effect.runSync(Effect.ensuring(Effect.sync(() => { return use(dir) }), Effect.sync(() => { rmSync(dir, { recursive: true, force: true }) })))
}

function typecheck(dir: string, ...files: string[]) {
  writeFileSync(join(dir, "tsconfig.json"), JSON.stringify({ extends: join(root, "tsconfig.json"), files }))
  const checked = Bun.spawnSync([join(import.meta.dir, "../node_modules/.bin/tsrs"), "-p", dir])
  if (checked.exitCode !== 0) assert.fail(checked.stdout.toString() + checked.stderr.toString())
}

const actor = (userId: string, ...roles: string[]) => ({ userId, roles, attributes: { subject_id: userId } })

test("every domain example enforces independent approval and preserves its typed client", () => Effect.runPromise(checkProperty(
  "the native journey runner accepts each domain's maker-checker journey across source and artifact boots",
  cases,
  domain => Effect.sync(() => inTempDir("domain-", dir => {
  const { ns, object, create, decide, maker, checker, outcome } = domain
  const source = join(root, ns + ".ts")
  const base = ["--base", catalog]
  if (ns === "review") base.push("--base", join(root, "submission.ts"))
  run("check", "--strict-anchoring", "--source", source, ...base, ...scope)
  if (ns === "review") assert.throws(() => run("check", "--strict-anchoring", "--source", source, "--base", catalog, ...scope), /anchoring\.domain\.unanchored_object/)
  const authored = readFileSync(source, "utf8")
  const asynchronous = join(dir, "async.ts")
  writeFileSync(asynchronous, authored.replace("decide: (ctx)", "decide: async (ctx)"))
  assert.throws(() => run("check", "--source", asynchronous, ...base, ...scope), /NORN-V2-LAMBDA/)
  const client = join(dir, "client.ts")
  const artifacts = join(dir, "definitions.json")
  run("compile", source, ...scope, "--client-out", client, "--out", artifacts)
  const author = actor("a", maker)
  const reviewer = actor("b", checker)
  const editor = actor("c", "editor")
  const revoked = actor("b", "guest")
  const item = "item-1"
  const revision = ns === "review" ? { revision: 2 } : {}
  let key = 0
  const action = (id: string, who: ReturnType<typeof actor>, input: object, refusalCode?: string) => ({
    op: "action", actionId: ns + "." + id, actor: who, idempotencyKey: "step-" + ++key,
    input: { ids: { item }, input }, expect: refusalCode ? { refusalCode } : { assertReceipt: true },
  })
  const read = (status: string) => ({
    op: "get_object", type: ns + "." + object, id: item, actor: reviewer,
    expect: { fields: { submitted_by: "a", status, ...revision } },
  })
  const next = join(dir, "next.ts")
  writeFileSync(next, authored.replace('version: "1.0.0"', 'version: "1.1.0"')
    .replace("properties: {", "properties: { note: T.option(T.text({ maxBytes: 120 })),"))
  typecheck(dir, client, next)
  run("compile", next, ...scope, "--out", join(dir, "next.json"))
  const boot = join(dir, "boot")
  mkdirSync(boot)
  const basePacks = ["catalog.json"]
  copyFileSync(catalog, join(boot, "catalog.json"))
  if (ns === "review") {
    copyFileSync(join(root, "submission.ts"), join(boot, "submission.ts"))
    basePacks.push("submission.ts")
  }
  copyFileSync(source, join(boot, "app.ts"))
  copyFileSync(artifacts, join(boot, "app.json"))
  writeFileSync(join(boot, "norn.json"), JSON.stringify({ format: "norn-project/1", name: ns, sources: ["app.ts"], basePacks }))
  const steps = [
    action(create, author, { id: item, code: "CAT-1", label: "Atlas", ...(ns === "review" ? revision : { price_cents: 500 }) }),
    read("pending"),
    { ...read("pending"), actor: revoked, expect: { refusalCode: "authz.denied" } },
    action(decide, revoked, revision, "authz.denied"),
    action(decide, actor("a", maker, checker), revision, "authz.denied"),
    ...(ns === "review" ? [
      action("publish", editor, {}, "review.not_accepted"),
      action(decide, reviewer, { revision: 1 }, "review.stale_revision"),
    ] : []),
    read("pending"),
    action(decide, reviewer, revision),
    read(outcome),
    action(decide, reviewer, revision, ns + ".already_decided"),
    ...(ns === "review" ? [
      action("publish", editor, {}),
      read("published"),
      action("publish", editor, {}, "review.not_accepted"),
    ] : []),
  ]
  const scenario = join(dir, "journey.json")
  for (const pack of [{ source: "next.ts" }, { artifacts: "next.json" }]) {
    const upgrade = { ...pack, actor: actor("owner", "owner"), expect: { unchanged: false } }
    const journey = [...steps, { op: "plan", ...upgrade }, { op: "apply", ...upgrade },
      read(ns === "review" ? "published" : outcome), action(decide, revoked, revision, "authz.denied")]
    writeFileSync(scenario, JSON.stringify({ name: ns, org: "org_demo", env: "dev", steps: journey }))
    for (const [flag, file] of [["--source", "app.ts"], ["--artifacts", "app.json"]] as const) {
      run("test", flag, join(boot, file), scenario)
    }
  }
})),
)), 120_000)
