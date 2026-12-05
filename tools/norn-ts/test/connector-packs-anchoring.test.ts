import { describe, expect, test } from "bun:test"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"

const REPO = join(TOOL_ROOT, "../..")
const PACKS = [
  { id: "stripe", entity: "stripe.ChargeObservation.entity.json", anchor: "core.Observation", mapping: "stripe.charges.mapping.json" },
  { id: "google-sheets", entity: "sheets.RowObservation.entity.json", anchor: "core.Observation", mapping: "sheets.rows.mapping.json" },
  { id: "messaging-approvals", entity: "messaging.InboundEvidence.entity.json", anchor: "core.Observation", mapping: "messaging.inbound.mapping.json" },
] as const

describe("L1/L2-anchored connector packs and emulate harness (#144)", () => {
  test("catalog registers stripe, google-sheets, and messaging-approvals as connector packs", () => {
    const catalog = JSON.parse(readFileSync(join(REPO, "registry/catalog.json"), "utf8")) as { packs: Array<{ id: string; category: string; path: string }> }
    for (const pack of PACKS) {
      const entry = catalog.packs.find((p) => p.id === pack.id)
      expect(entry).toMatchObject({ id: pack.id, category: "connector", path: `registry/packs/${pack.id}` })
      const entity = JSON.parse(readFileSync(join(REPO, `registry/packs/${pack.id}/artifacts/${pack.entity}`), "utf8"))
      expect(entity.payload.objectType.implements).toContain(pack.anchor)
      expect(existsSync(join(REPO, `registry/packs/${pack.id}/artifacts/${pack.mapping}`))).toBe(true)
    }
    expect(existsSync(join(REPO, "scripts/emulate/run_emulate_harness.mjs"))).toBe(true)
  })
})
