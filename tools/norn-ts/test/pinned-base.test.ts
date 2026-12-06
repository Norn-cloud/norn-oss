import { expect, spyOn, test } from "bun:test"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { readProject } from "../src/project.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { compileProject, loadProjectPack, pinnedBase, untrustedBase } from "../src/worker.ts"

const REGISTRY = join(TOOL_ROOT, "..", "..", "registry", "core", "artifacts")
const envelope = (artifactId: string, dependencies: ReadonlyArray<readonly [string, string?]> = []) => ({
  irVersion: "0.1", artifactId, kind: "entity",
  dependencies: dependencies.map(([id, version]) => ({ artifactId: id, kind: "entity", version: version ?? null, required: true })),
})
const ids = (artifacts: ReadonlyArray<unknown>) => artifacts.map((artifact) => (artifact as { artifactId: string }).artifactId)
const registryCopy = (id: string) => JSON.parse(readFileSync(join(REGISTRY, `${id}.json`), "utf8"))

test("a pinned core dependency the project does not declare comes from the trusted base", () => {
  expect(ids(pinnedBase([envelope("demo.A.entity", [["core.units", "1.0.0"]]), envelope("demo.B.entity", [["core.units", "1.0.0"]])]))).toEqual(["core.units"])
})

test("a pin resolves only with an exact matching version", () => {
  expect(pinnedBase([envelope("demo.A.entity", [["core.units"]])])).toEqual([])
  expect(pinnedBase([envelope("demo.A.entity", [["core.units", "1.0"]])])).toEqual([])
})

test("pins resolve by exact case-sensitive id and version, with their dependency closure", () => {
  expect(ids(pinnedBase([envelope("demo.A.entity", [["core.AgentRole.interface", "0.2.0"]])])))
    .toEqual(["core.AgentRole.interface", "core.value_types.entity", "std.value_types.entity"])
  expect(pinnedBase([envelope("demo.A.entity", [["core.agentrole.interface", "0.2.0"]])])).toEqual([])
  expect(pinnedBase([envelope("demo.A.entity", [["core.AgentRole.interface", "9.9.9"]])])).toEqual([])
})

test("a declared, non-core or unknown pin adds nothing", () => {
  expect(pinnedBase([envelope("demo.A.entity", [["core.units", "1.0.0"]]), registryCopy("core.units")])).toEqual([])
  expect(ids(pinnedBase([envelope("demo.A.entity", [["core.Entitlement.entity", registryCopy("core.Entitlement.entity").version]])]))).toEqual(["core.Entitlement.entity"])
  expect(pinnedBase([envelope("demo.A.entity", [["demo.Other.entity"], ["core.no_such_artifact"]])])).toEqual([])
  expect(pinnedBase([envelope("demo.Bare.entity")])).toEqual([])
})

test("a project copy of a trusted artifact must equal the host's trusted base", () => {
  expect(untrustedBase([registryCopy("core.units")])).toBeUndefined()
  expect(untrustedBase([{ ...registryCopy("core.units"), name: "Shadowed units" }])).toBe("core.units differs from the trusted base copy")
  expect(untrustedBase([envelope("core.invented.entity")])).toBe("core.invented.entity is in the trusted core/std namespace but not in the host's trusted base")
  expect(untrustedBase([registryCopy("core.Entitlement.entity")])).toBeUndefined()
  expect(untrustedBase([envelope("demo.A.entity")])).toBeUndefined()
})

const BATCH = `import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Batch = Norn.type({
  name: "lab.Batch", title: "Batch", version: "0.1.0",
  dependencies: [{ artifactId: "core.units", version: "1.0.0", kind: "entity" }],
  properties: Schema.Struct({
    id: Schema.String,
    weight: Norn.decimal(3, { unit: { system: "ucum", code: "g" }, rounding: "refuse", additivity: { kind: "additive" } }),
    measured_at: Norn.timestamp("utc"),
  }),
  identity: ["id"],
})
`
const question = (binding: string, call: string) => `import { Norn } from "@norn/authoring"
import { Batch } from "./batch.ts"

export const ${binding} = ${call}({
  name: "lab.monthly_weight", of: Batch,
  measure: Norn.metricId({ kind: "sum", of: Batch, property: "weight", time: "measured_at" }),
  where: [], by: [{ property: "measured_at", grain: "month" }],
  asOf: { basis: "effective", from: "2026-01-01T00:00:00Z", to: "2026-02-01T00:00:00Z", freshness: { kind: "live", maxAgeMs: 60000 } },
  population: { kind: "authorized_objects" },
})
`
type Event = { event: string; ok: boolean; artifacts?: readonly unknown[]; definitions?: readonly { kind: string; id: string }[]; diagnostics?: readonly { message: string }[] }

function withProject<T>(modules: Readonly<Record<string, string>>, run: (root: string) => T): T {
  const root = mkdtempSync(join(tmpdir(), "norn-pinned-base-"))
  try {
    mkdirSync(join(root, "src"))
    for (const [name, text] of Object.entries(modules)) writeFileSync(join(root, "src", name), text)
    writeFileSync(join(root, "norn.json"), JSON.stringify({
      format: "norn-project/1", name: "lab", sources: ["src"],
      scope: { orgId: "org_lab", environmentId: "dev" }, dev: { port: 4175, actor: "local:developer" }, cell: ".norn/cell.sqlite",
    }))
    return run(root)
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
}
const dev = (root: string) => {
  const { root: projectRoot, manifest } = readProject(root)
  return compileProject(projectRoot, manifest, 1) as unknown as Event
}

test("norn dev finds typed questions by resolved symbol, however the call is spelled", () => {
  withProject({
    "batch.ts": BATCH,
    "weight.ts": question("MonthlyWeight", "Norn.qu\\u0065stion"),
    "notes.ts": `import { Schema } from "effect"\nimport { Norn } from "@norn/authoring"\nexport const Note = Norn.type({ name: "lab.Note", title: "Open question", version: "0.1.0", properties: Schema.Struct({ id: Schema.String }), identity: ["id"] })\n`,
  }, (root) => {
    const spawn = spyOn(Bun, "spawnSync")
    try {
      const event = dev(root)
      expect(spawn.mock.calls.map(([args]) => Array.isArray(args) ? args[1] : undefined)).toEqual(["compile"])
      expect(event.ok).toBe(true)
      expect(ids(event.artifacts ?? [])).toContain("core.units")
      expect((event.definitions ?? []).map((definition) => `${definition.kind}:${definition.id}`)).toEqual(["question:lab.monthly_weight"])
    } finally { spawn.mockRestore() }
  })
}, 120_000)

test("a duplicate typed question refuses norn dev but not a hosted plan", () => {
  withProject({
    "batch.ts": BATCH,
    "weight.ts": question("MonthlyWeight", "Norn.question"),
    "again.ts": question("MonthlyWeightAgain", "Norn.question"),
  }, (root) => {
    const event = dev(root)
    expect(event.ok).toBe(false)
    expect((event.diagnostics ?? []).map((diagnostic) => diagnostic.message)).toContain("question lab.monthly_weight is declared by more than one source")
    const { root: projectRoot, manifest } = readProject(root)
    const hosted = loadProjectPack(projectRoot, manifest)
    expect(hosted.pack.ok).toBe(true)
  })
}, 120_000)

test("a Norn.question outside a named const binding refuses norn dev", () => {
  withProject({
    "batch.ts": BATCH,
    "weight.ts": `${question("MonthlyWeight", "Norn.question").replace("export const MonthlyWeight = Norn.question({", "export const questions = [Norn.question({").replace(/\}\)\n$/, "})]\n")}import { Schema } from "effect"\nexport const Scale = Norn.type({ name: "lab.Scale", title: "Scale", version: "0.1.0", properties: Schema.Struct({ id: Schema.String }), identity: ["id"] })\n`,
  }, (root) => {
    const event = dev(root)
    expect(event.ok).toBe(false)
    expect((event.diagnostics ?? []).map((diagnostic) => diagnostic.message)).toContain("questions require named const bindings")
  })
}, 120_000)

test("a hosted plan's pack is unchanged by the dev-only base and question handling", () => {
  withProject({
    "batch.ts": BATCH,
    "weight.ts": question("MonthlyWeight", "Norn.question"),
    "units.json": JSON.stringify({ ...registryCopy("core.units"), name: "Shadowed units" }),
  }, (root) => {
    expect(dev(root).ok).toBe(false)
    const { root: projectRoot, manifest } = readProject(root)
    const hosted = loadProjectPack(projectRoot, manifest)
    expect(hosted.pack.ok).toBe(true)
    if (!hosted.pack.ok) return
    expect(ids(hosted.pack.baseArtifacts)).not.toContain("core.units")
    expect(hosted.omitted).toEqual([])
  })
}, 120_000)
