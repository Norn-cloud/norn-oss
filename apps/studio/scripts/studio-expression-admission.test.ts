import { expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { parseExpression } from "../exact/expression.ts"
import type { DraftDomain, DraftObject, DraftType } from "../exact/studio-schema.ts"
import { domainProgram } from "./domain-source.ts"
import { nativeCli } from "./native-cli.ts"
import { objectScope } from "./studio-declarations.ts"

const integer: DraftType = { kind: "int", lo: 0, hi: 200 }
const money: DraftType = { kind: "decimal", lo: "0.00", hi: "1000.00", scale: 2 }
function object(name: string, types: Record<string, DraftType>, anchor = "core.Process"): DraftObject {
  return {
    name,
    implements: [anchor],
    fields: Object.entries(types).map(([name, type]) => ({ name, type })),
    links: [],
    unique: [],
    ownedRows: [],
  }
}

test("the native checker admits computed guards, contextual reads, no overlap, timers and transfers together", () => {
  const line = object("Line", {
    total: money,
    maybe: { kind: "option", inner: integer },
    rows: { kind: "list", maxLen: 10, inner: { kind: "record", members: [{ name: "quantity", type: integer }] } },
    enabled: { kind: "bool" },
    captured: { kind: "instant" },
    author: { kind: "text", maxBytes: 256 },
  })
  const batch = object("Batch", { ready: { kind: "bool" } })
  batch.ownedRows.push({ name: "parts", of: "example.Part", max: 10 })
  const domain: DraftDomain = {
    namespace: "example",
    access: "example.reader",
    version: "1.0.0",
    scope: ["org", "environment"],
    readerRoles: ["reviewer"],
    interfaces: [],
    settings: [{ key: "threshold", type: integer, value: 5, effectiveFrom: "2026-01-01" }],
    objects: [
      line,
      batch,
      object("Part", { row_id: { kind: "text", maxBytes: 64 }, position: integer, quantity: integer }, "billing.Line"),
      object("Wallet", { balance: money }, "finance.CashContainer"),
      object("Window", {
        room: { kind: "text", maxBytes: 64 },
        starts_on: { kind: "date" },
        ends_on: { kind: "date" },
      }),
    ],
    declarations: [],
  }
  line.links.push({ name: "window", target: "example.Window", cardinality: "one" })
  const scope = objectScope(domain, "Line", "line", "ctx.line")
  const input = (value: string) => parseExpression(value, scope)
  const terms = [
    "round(div(line.total, 3, 4, half_even), 2, half_even) >= 1.00",
    "orElse(line.maybe, 0) > settings.threshold",
    "isSome(line.maybe)",
    "match(line.maybe, none => false, some => true)",
    "fold(line.rows, 0, (acc,item) => acc + item.quantity) >= 0",
    "line.captured < now && actor != line.author",
    "line.window.starts_on > today",
  ]
  const base = {
    bindings: [{ name: "line", object: "Line", mode: "pin" }],
    inputs: [],
    writes: [{ binding: "line", property: "enabled", expression: input("false") }],
    guards: [],
    ownedRows: [],
    links: [],
    transfers: [],
    timers: [],
    commands: [],
  }
  domain.declarations.push(
    { kind: "refusal", id: "denied", spec: { status: "precondition", payload: [], message: "Check" } },
    { kind: "ledger", id: "cash", spec: { object: "Wallet", quantity: "balance", unit: "minor_unit" } },
    {
      kind: "noOverlap",
      id: "windows",
      owner: "Window",
      spec: { start: "starts_on", end: "ends_on", partitionBy: ["room"] },
    },
    {
      kind: "action",
      id: "finish",
      spec: {
        ...base,
        writes: [...base.writes, { binding: "line", property: "maybe", expression: input("null") }],
        links: [{ binding: "line", property: "window", expression: input("line.author") }],
      },
    },
    {
      kind: "action",
      id: "replace_parts",
      spec: {
        ...base,
        bindings: [{ name: "batch", object: "Batch", mode: "pin" }],
        ownedRows: [{ binding: "batch", collection: "parts", input: "parts" }],
        writes: [{ binding: "batch", property: "ready", expression: input("true") }],
      },
    },
    {
      kind: "action",
      id: "adjust",
      spec: {
        ...base,
        bindings: [...base.bindings, ...["buyer", "seller"].map((name) => ({ name, object: "Wallet", mode: "pin" }))],
        guards: terms.map((t) => ({ refusal: "denied", expression: input(t), payload: {} })),
        transfers: [{ ledger: "cash", from: "buyer", to: "seller", amount: input("line.total") }],
        timers: [{ id: "reminder", action: "finish", after: "PT1H" }],
      },
    },
  )
  const staging = mkdtempSync(join(tmpdir(), "studio-expressions-"))
  try {
    const file = join(staging, "example.ts")
    writeFileSync(file, domainProgram([domain]))
    const result = Bun.spawnSync(
      [nativeCli(), "check", "--source", file, "--foundation", "--org", "company", "--env", "dev", "--json"],
      { cwd: staging },
    )
    expect(result.exitCode, result.stderr.toString() || result.stdout.toString().slice(0, 800)).toBe(0)
    const report: { admitted: boolean; diagnostics: { diagnostics: { severity: string; code: string }[] } } = JSON.parse(
      result.stdout.toString(),
    )
    expect(report.admitted).toBe(true)
    const found = report.diagnostics.diagnostics.filter(
      (told) => told.severity !== "warning" || told.code !== "verification.analysis.advisory",
    )
    expect(found).toEqual([])
  } finally {
    rmSync(staging, { recursive: true, force: true })
  }
})
