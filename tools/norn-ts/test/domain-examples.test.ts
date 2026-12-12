import { expect, test } from "bun:test"
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import ts from "typescript"
import { Agg, Norn, T } from "../src/v2/index.ts"
import { resolveNornBin } from "../src/native-compiler.ts"

const root = join(import.meta.dir, "../../../fixtures/authoring_v2/domain_examples")
const studyRoot = join(import.meta.dir, "../../../fixtures/authoring_v2/study")
const scope = ["--org", "org_demo", "--env", "dev"]
const cases = [
  { ns: "review", object: "Manuscript", create: "submit", decide: "accept", maker: "author", checker: "reviewer", outcome: "accepted" },
  { ns: "store", object: "Listing", create: "request", decide: "approve", maker: "clerk", checker: "supervisor", outcome: "approved" },
] as const

function run(...args: string[]) {
  const result = Bun.spawnSync([resolveNornBin(), ...args])
  const text = result.stdout.toString() + result.stderr.toString()
  if (result.exitCode !== 0) throw new Error(text)
  return text
}

test("grouping by status requires a stored property or a lifecycle", () => {
  const d = Norn.domain({ namespace: "sample", version: "1.0.0", scope: ["org"], access: "sample.policy" })
  const from = Norn.object(d, { name: "Entry", properties: { label: T.text({ maxBytes: 120 }) } })
  expect(from.lifecycle).toBeNull()
  // @ts-expect-error No lifecycle or declared status on Entry.
  Norn.view(d, { id: "counts", from, groupBy: ["status"], select: { count: Agg.count() } })
})

test("qualified catalog identities stay in the declaring domain", () => {
  const d = Norn.domain({ namespace: "sales", version: "1.0.0", scope: ["org"], access: "sales.policy" })
  const standalone = Norn.lexicon({ id: "sales.invoice.labels" })
  expect(standalone.id).toBe("sales.invoice")
  expect(standalone.title).toBe(standalone.id)
  expect(Norn.lexicon(d, { id: "sales.invoice" }).id).toBe(standalone.id)
  expect(() => Norn.lexicon(d, { id: "other.invoice" })).toThrow()
})

function inputs(client: string) {
  const file = ts.createSourceFile("client.ts", client, ts.ScriptTarget.Latest, true)
  const calls = file.statements.filter(ts.isInterfaceDeclaration).filter((decl) => decl.name.text.endsWith("Call"))
  return Object.fromEntries(calls.map((decl) => {
    const input = decl.members.find((member) => member.name?.getText() === "input")
    if (!input || !ts.isPropertySignature(input) || !input.type || !ts.isTypeLiteralNode(input.type)) throw new Error(decl.getText())
    const fields = input.type.members.map((field) => {
      if (!ts.isPropertySignature(field) || field.questionToken || !field.type) throw new Error(field.getText())
      return [field.name.getText(), field.type.getText()]
    })
    return [decl.name.text.slice(0, -4), Object.fromEntries(fields)]
  }))
}

function typecheck(dir: string, ...files: string[]) {
  writeFileSync(join(dir, "tsconfig.json"), JSON.stringify({ extends: join(root, "tsconfig.json"), files }))
  const checked = Bun.spawnSync([join(import.meta.dir, "../node_modules/.bin/tsrs"), "-p", dir])
  if (checked.exitCode !== 0) throw new Error(checked.stdout.toString() + checked.stderr.toString())
}

test("direct writes infer from their destinations even with crossed names and an explicit input", () => {
  const dir = mkdtempSync(join(tmpdir(), "renamed-"))
  try {
    const source = join(dir, "review.ts"), client = join(dir, "client.ts")
    const crossed = readFileSync(join(root, "review.ts"), "utf8")
      .replace("label: ctx.input.label", "label: ctx.input.revision")
      .replace("revision: ctx.input.revision", "revision: ctx.input.label")
      .replace("code: ctx.input.code", "code: ctx.input.reference")
    const declare = (field: string) => crossed.replace("produces:", `input: { id: Manuscript.properties.${field} }, produces:`)
    for (const body of [crossed, declare("id")]) {
      writeFileSync(source, body)
      run("compile", source, ...scope, "--client-out", client)
      expect(inputs(readFileSync(client, "utf8")).Submit).toEqual({ id: "string", reference: "string", label: "number", revision: "string" })
      typecheck(dir, source, client)
    }
    writeFileSync(source, declare("revision"))
    expect(() => typecheck(dir, source)).toThrow(/not assignable/)
    expect(() => run("compile", source, ...scope)).toThrow("NORN-V2-TYPE")
    writeFileSync(source, crossed.replace("ctx.input.revision, StaleRevision", "ctx.input.missing, StaleRevision"))
    expect(() => run("compile", source, ...scope)).toThrow("NORN-V2-INPUT")
    writeFileSync(source, crossed.replace("label: ctx.input.revision", "label: undefined"))
    expect(() => run("compile", source, ...scope)).toThrow()
  } finally { rmSync(dir, { recursive: true, force: true }) }
}, 60_000)

const actor = (userId: string, ...roles: string[]) => ({ userId, roles, attributes: { subject_id: userId } })

test.each(cases)("$ns enforces independent approval and preserves its typed client", (domain) => {
  const { ns, object, create, decide, maker, checker, outcome } = domain
  const source = join(root, ns + ".ts")
  const catalog = join(root, "../../../registry/packs/canon/artifacts/canon.Catalog.interface.json")
  const base = ["--base", catalog]
  if (ns === "review") base.push("--base", join(root, "submission.ts"))
  const dir = mkdtempSync(join(tmpdir(), "domain-"))
  try {
    run("check", "--strict-anchoring", "--source", source, ...base, ...scope)
    if (ns === "review") expect(() => run("check", "--strict-anchoring", "--source", source, "--base", catalog, ...scope))
      .toThrow("anchoring.domain.unanchored_object")
    const authored = readFileSync(source, "utf8")
    const projections = authored.match(/\w+\.properties\.\w+/g) ?? []
    const copies = authored.match(/(\w+): ctx\.input\.\1\b/g) ?? []
    expect(copies).toHaveLength(4)
    expect(projections).toHaveLength(ns === "review" ? 1 : 0)
    const client = join(dir, "client.ts")
    const artifacts = join(dir, "definitions.json")
    run("compile", source, ...scope, "--client-out", client, "--out", artifacts)
    const generated = readFileSync(client, "utf8")
    expect(generated).toContain(`"${ns}.already_decided"`)
    expect(generated).toContain(`"${ns}.by_status"`)
    expect(generated).toContain(`ObjectId<"${ns}.${object}">`)
    const calls = inputs(generated)
    const common = { id: "string", code: "string", label: "string" }
    expect(calls).toEqual(ns === "review"
      ? { Submit: { ...common, revision: "number" }, Accept: { revision: "number" }, Publish: {} }
      : { Request: { ...common, price_cents: "number" }, Approve: {} })
    console.info(ns, { projections: projections.length, copies: copies.length, generatedCalls: Object.keys(calls).length })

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
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}, 60_000)

test("ranked prerequisites, replay and correction", () => {
  const dir = mkdtempSync(join(tmpdir(), "study-")), source = join(studyRoot, "study.ts"), client = join(dir, "client.ts")
  try {
    run("check", "--source", source, ...scope)
    run("compile", source, ...scope, "--client-out", client)
    typecheck(dir, source, client)
    run("test", "--source", source, join(studyRoot, "study.scenario.json"))
  } finally { rmSync(dir, { recursive: true, force: true }) }
}, 60_000)
