import { expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { nativeCli } from "../scripts/native-cli.ts"

const packDir = resolve(import.meta.dir, "../../../packs/studio-ui")
const kinds = ["metrics", "chart", "timeline", "calendar", "roster", "gallery"] as const
const digestA = "a".repeat(64)
const digestB = "b".repeat(64)
const digestC = "c".repeat(64)

type Extension = {
  object?: { name: string; scope: string[]; implements?: string[]; unique?: string[][] }
  action?: { access: string; scope: string[]; contract: { actionId: string; bindings: unknown[] }; inputSchema: Record<string, unknown> }
  access?: { policyId: string; roles?: string[] }
}
type Artifact = { artifactId: string; payload: { extensions?: Record<string, Extension> } }

type ViewPageFacts = {
  page: string
  title: string
  source: string
  definition: string
  content: string
  widgets: { kind: string; view: string; schema: string }[]
}

const validFacts: ViewPageFacts = {
  page: "operations",
  title: "Operations overview",
  source: "purchasing.Order",
  definition: digestA,
  content: digestB,
  widgets: kinds.map((kind, i) => ({ kind, view: `purchasing.view_${i}`, schema: digestC })),
}

function hash(value: unknown) {
  return createHash("sha256").update(JSON.stringify(value)).digest("hex")
}

function runCli(args: string[], cwd = packDir) {
  return Bun.spawnSync([nativeCli(), ...args, "--org", "local", "--env", "dev"], { cwd, timeout: 15_000 })
}

function compilePack(): Artifact[] {
  const res = runCli(["compile", "exact"])
  if (res.exitCode !== 0) throw Error(res.stdout.toString() + res.stderr.toString())
  return JSON.parse(res.stdout.toString()) as Artifact[]
}

function selectEntry(program: Artifact[], actionId: string, objectType: string): Artifact[] {
  const def = (id: string) => program.find(a => a.artifactId === id)?.payload.extensions?.["norn.v2/1.0.0"]
  const action = def(actionId + ".action")?.action
  const policy = def(action?.access + ".policy")?.access
  const object = def(objectType + ".entity")?.object
  expect(action?.contract.actionId).toBe(actionId)
  expect(action?.access).toBe("studio.page_author")
  expect(policy?.policyId).toBe("studio.page_author")
  expect(policy?.roles).toEqual(["designer"])
  expect(action?.scope).toEqual(["org", "environment"])
  expect(object?.scope).toEqual(["org", "environment"])
  expect(action?.contract.bindings).toEqual([{ mode: "produce", name: "change", objectType }])
  const ids = new Set([actionId + ".action", objectType + ".entity", "studio.page_author.policy", "canon.Catalog.entity"])
  const artifacts = program.filter(a => ids.has(a.artifactId))
  expect(artifacts).toHaveLength(4)
  return artifacts
}

function withArtifacts<T>(artifacts: Artifact[], run: (file: string) => T): T {
  const temp = mkdtempSync(join(tmpdir(), "studio-view-page-"))
  try {
    const file = join(temp, "definitions.json")
    writeFileSync(file, JSON.stringify(artifacts), { mode: 0o600 })
    return run(file)
  } finally {
    rmSync(temp, { recursive: true, force: true })
  }
}

function runPerform(artifactsFile: string, input: Record<string, unknown>, role: string, objectId: string, key: string) {
  return runCli([
    "perform",
    "studio.admit_view_page",
    "--artifacts",
    artifactsFile,
    "--actor",
    "preview-author",
    "--role",
    role,
    "--idempotency-key",
    key,
    "--input",
    JSON.stringify({ ids: { change: objectId }, input }),
  ])
}

test("ViewPage companion admits standalone and with full studio-ui pack without weakening WorkPage", () => {
  const program = compilePack()
  const ids = new Set(program.map(a => a.artifactId))
  expect(ids.has("studio.ViewPage.entity")).toBe(true)
  expect(ids.has("studio.admit_view_page.action")).toBe(true)
  expect(ids.has("studio.WorkPage.entity")).toBe(true)
  expect(ids.has("studio.admit_work_page.action")).toBe(true)

  const viewEntry = selectEntry(program, "studio.admit_view_page", "studio.ViewPage")
  const viewCheck = withArtifacts(viewEntry, file => runCli(["check", "--artifacts", file, "--format", "compact"]))
  expect(viewCheck.exitCode).toBe(0)
  const viewReport = JSON.parse(viewCheck.stdout.toString())
  expect(viewReport.admitted).toBe(true)
  expect(viewReport.lawHonestySummary.total).toBe(5)
  expect(viewReport.lawHonestySummary.byEnforcement.enforced).toBe(5)
  expect(viewReport.ruleFuelRisks ?? []).toHaveLength(0)

  const workEntry = selectEntry(program, "studio.admit_work_page", "studio.WorkPage")
  const workCheck = withArtifacts(workEntry, file => runCli(["check", "--artifacts", file, "--format", "compact"]))
  expect(workCheck.exitCode).toBe(0)
  const workReport = JSON.parse(workCheck.stdout.toString())
  expect(workReport.admitted).toBe(true)
  expect(workReport.lawHonestySummary.total).toBe(6)
  expect(workReport.lawHonestySummary.byEnforcement.enforced).toBe(6)

  const packCheck = runCli([
    "check",
    "--source",
    ".",
    "--foundation",
    "--strict-anchoring",
    "--forbid-structural-duplicates",
    "--format",
    "compact",
  ])
  expect(packCheck.exitCode).toBe(0)
  const packReport = JSON.parse(packCheck.stdout.toString())
  expect(packReport.admitted).toBe(true)
  expect(packReport.anchoringSummary.total).toBe(0)
  expect(packReport.ontologyLintSummary.total).toBe(0)
  expect(packReport.lawHonestySummary.total).toBe(120)
  expect(packReport.lawHonestySummary.byEnforcement.enforced).toBe(120)
  expect((packReport.ruleFuelRisks ?? []).some((r: { artifactId?: string }) => r.artifactId === "studio.ViewPage.entity")).toBe(false)
}, 20_000)

test("studio.admit_view_page admits all six read widget kinds and up to 24 widgets with exact output", () => {
  const viewEntry = selectEntry(compilePack(), "studio.admit_view_page", "studio.ViewPage")
  withArtifacts(viewEntry, file => {
    const explicitId = "view-page-explicit"
    const res = runPerform(file, { ...validFacts, id: explicitId }, "designer", explicitId, hash({ explicitId }))
    expect(res.exitCode).toBe(0)
    const parsed = JSON.parse(res.stdout.toString())
    expect(parsed.outcome).toBe("committed")
    expect(parsed.actionId).toBe("studio.admit_view_page")
    expect(parsed.objectType).toBe("studio.ViewPage")
    expect(parsed.objectId).toBe(explicitId)
    expect(parsed.receipt.receiptHash).toMatch(/^sha256:[a-f0-9]{64}$/)
    expect(parsed.output.change).toEqual({
      id: explicitId,
      code: validFacts.page,
      label: validFacts.title,
      ...validFacts,
    })

    const maxWidgets = Array.from({ length: 24 }, (_, i) => ({
      kind: kinds[i % kinds.length]!,
      view: `purchasing.v_${i}`,
      schema: digestC,
    }))
    const maxRes = runPerform(file, { ...validFacts, id: digestA, widgets: maxWidgets }, "designer", digestA, hash(maxWidgets))
    expect(maxRes.exitCode).toBe(0)
    const maxOut = JSON.parse(maxRes.stdout.toString())
    expect(maxOut.output.change.id).toBe(digestA)
    expect(maxOut.output.change.widgets).toHaveLength(24)
  })
}, 20_000)

test("studio.admit_view_page refuses wrong roles, empty or excess widgets, bad kinds, malformed digests and invalid identifiers", () => {
  const viewEntry = selectEntry(compilePack(), "studio.admit_view_page", "studio.ViewPage")
  withArtifacts(viewEntry, file => {
    for (const role of ["viewer", "member", "buyer", "admin"]) {
      const denied = runPerform(file, { ...validFacts, id: digestA }, role, digestA, hash({ role }))
      expect(denied.exitCode).not.toBe(0)
      expect(denied.stdout.toString() + denied.stderr.toString()).toContain("action.permission_denied")
    }

    const cases: readonly [string, Record<string, unknown>, string][] = [
      ["empty widgets", { ...validFacts, id: digestA, widgets: [] }, "studio.view_page.populated_widgets"],
      ["25 widgets", { ...validFacts, id: digestA, widgets: Array.from({ length: 25 }, (_, i) => ({ kind: "metrics", view: `ops.v_${i}`, schema: digestC })) }, "action.invalid_input"],
      ["bad kind table", { ...validFacts, id: digestA, widgets: [{ kind: "table", view: "ops.v1", schema: digestC }] }, "action.invalid_input"],
      ["bad kind orders", { ...validFacts, id: digestA, widgets: [{ kind: "orders", view: "ops.v1", schema: digestC }] }, "action.invalid_input"],
      ["bad kind empty", { ...validFacts, id: digestA, widgets: [{ kind: "", view: "ops.v1", schema: digestC }] }, "action.invalid_input"],
      ["short definition", { ...validFacts, id: digestA, definition: "a".repeat(63) }, "studio.view_page.installed_definition"],
      ["overlong definition", { ...validFacts, id: digestA, definition: "a".repeat(65) }, "action.invalid_input"],
      ["padded definition", { ...validFacts, id: digestA, definition: " " + "a".repeat(63) }, "studio.view_page.installed_definition"],
      ["blank definition", { ...validFacts, id: digestA, definition: " ".repeat(64) }, "studio.view_page.installed_definition"],
      ["short content", { ...validFacts, id: digestA, content: "b".repeat(63) }, "studio.view_page.page_revision"],
      ["overlong content", { ...validFacts, id: digestA, content: "b".repeat(65) }, "action.invalid_input"],
      ["padded content", { ...validFacts, id: digestA, content: "b".repeat(63) + " " }, "studio.view_page.page_revision"],
      ["blank content", { ...validFacts, id: digestA, content: " ".repeat(64) }, "studio.view_page.page_revision"],
      ["short widget schema", { ...validFacts, id: digestA, widgets: [{ kind: "metrics", view: "ops.v1", schema: "c".repeat(63) }] }, "studio.view_page.bound_widgets"],
      ["overlong widget schema", { ...validFacts, id: digestA, widgets: [{ kind: "metrics", view: "ops.v1", schema: "c".repeat(65) }] }, "action.invalid_input"],
      ["padded widget schema", { ...validFacts, id: digestA, widgets: [{ kind: "metrics", view: "ops.v1", schema: " " + "c".repeat(63) }] }, "studio.view_page.bound_widgets"],
      ["empty id", { ...validFacts, id: "" }, "studio.view_page.named_view_page"],
      ["untrimmed id", { ...validFacts, id: " view-1" }, "studio.view_page.named_view_page"],
      ["empty page", { ...validFacts, id: digestA, page: "" }, "studio.view_page.named_view_page"],
      ["blank page", { ...validFacts, id: digestA, page: "   " }, "studio.view_page.named_view_page"],
      ["untrimmed page", { ...validFacts, id: digestA, page: " operations" }, "studio.view_page.named_view_page"],
      ["empty title", { ...validFacts, id: digestA, title: "" }, "studio.view_page.named_view_page"],
      ["blank title", { ...validFacts, id: digestA, title: "   " }, "studio.view_page.named_view_page"],
      ["empty source", { ...validFacts, id: digestA, source: "" }, "studio.view_page.installed_definition"],
      ["short source", { ...validFacts, id: digestA, source: "ab" }, "studio.view_page.installed_definition"],
      ["untrimmed source", { ...validFacts, id: digestA, source: " purchasing.Order" }, "studio.view_page.installed_definition"],
      ["empty widget view", { ...validFacts, id: digestA, widgets: [{ kind: "metrics", view: "", schema: digestC }] }, "studio.view_page.bound_widgets"],
      ["short widget view", { ...validFacts, id: digestA, widgets: [{ kind: "metrics", view: "ab", schema: digestC }] }, "studio.view_page.bound_widgets"],
      ["untrimmed widget view", { ...validFacts, id: digestA, widgets: [{ kind: "metrics", view: "ops.v1 ", schema: digestC }] }, "studio.view_page.bound_widgets"],
    ]

    for (const [index, [label, candidate, expectedCode]] of cases.entries()) {
      const objectId = typeof candidate.id === "string" && candidate.id ? candidate.id : "fallback-id"
      const res = runPerform(file, candidate, "designer", objectId, hash({ index, label }))
      expect(res.exitCode, label).not.toBe(0)
      expect(res.stdout.toString() + res.stderr.toString(), label).toContain(expectedCode)
    }
  })
}, 25_000)
