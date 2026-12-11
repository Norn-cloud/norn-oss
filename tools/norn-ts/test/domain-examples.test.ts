import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Agg, Norn, T } from "../src/v2/index.ts"
import { resolveNornBin } from "../src/native-compiler.ts"

const root = join(import.meta.dir, "../../../fixtures/authoring_v2/domain_examples")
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
    const calls = generated.match(/export interface \w+Call \{[^]*?\n\}/g) ?? []
    expect(calls).toHaveLength(ns === "review" ? 3 : 2)
    expect(calls.join("")).not.toContain("submitted_by")
    expect(calls.join("")).toContain(ns === "review" ? "readonly revision: number" : "readonly price_cents: number")
    expect(calls.join("")).toContain("readonly label: string")
    console.info(ns, { projections: projections.length, copies: copies.length, generatedCalls: calls.length })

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
    writeFileSync(join(dir, "tsconfig.json"), JSON.stringify({ extends: join(root, "tsconfig.json"), files: [client, next] }))
    const checked = Bun.spawnSync([join(import.meta.dir, "../node_modules/.bin/tsrs"), "-p", dir])
    expect(checked.exitCode, checked.stdout.toString() + checked.stderr.toString()).toBe(0)
    const upgrade = { source: "next.ts", actor: actor("owner", "owner") }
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
      { op: "plan", ...upgrade, expect: { unchanged: false } },
      { op: "apply", ...upgrade, expect: { unchanged: false } },
      read(ns === "review" ? "published" : outcome),
      action(decide, revoked, revision, "authz.denied"),
    ]
    const scenario = join(dir, "journey.json")
    writeFileSync(scenario, JSON.stringify({ name: ns, org: "org_demo", env: "dev", steps }))
    for (const [flag, path] of [["--source", source], ["--artifacts", artifacts]] as const) {
      run("test", ...base, flag, path, scenario)
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}, 60_000)
