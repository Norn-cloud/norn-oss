import { describe, expect, test } from "bun:test"
import { provenanceWeave, sha256Hex } from "../exact/provenance-weave.ts"

const sourceIds = ["invoice-pdf", "assay-pdf", "credit-pdf"]
const roleIds = ["owner", "reviewer", "cashier", "auditor"]

const keys = {
  view: ["sourceId", "roleId", "roleLabel", "revealField", "sourceTitle", "sourceMeta", "target", "matchedLabel", "sources", "roles", "lines", "fields", "wires", "stats", "gates", "notice", "width", "height", "lineHeight", "fieldHeight", "sourceTop", "fieldTop"],
  choice: ["id", "label", "active"],
  line: ["id", "spans"],
  span: ["id", "text", "fieldId", "tone", "masked"],
  field: ["id", "kind", "tone", "matched", "value", "evidence", "transform", "marking", "marked", "visibility", "canReveal", "revealLabel", "taint"],
  wire: ["id", "fieldId", "tone", "d", "y1", "y2"],
  stat: ["label", "value", "tone"],
  gate: ["id", "name", "status", "detail", "tone"],
  notice: ["kind", "title", "detail", "hash", "tone"],
}

const sorted = (o: object) => Object.keys(o).sort()
const expectKeys = (o: object, expected: string[]) => expect(sorted(o)).toEqual([...expected].sort())

function walk(value: unknown, path: string, out: string[]) {
  if (value === undefined || value === null || (typeof value === "number" && !Number.isFinite(value))) out.push(path)
  else if (Array.isArray(value)) value.forEach((v, i) => walk(v, `${path}[${i}]`, out))
  else if (typeof value === "object") for (const [k, v] of Object.entries(value)) walk(v, `${path}.${k}`, out)
}

const pathPattern = /^M 0 (-?\d+(?:\.\d+)?) C 44 \1, 56 (-?\d+(?:\.\d+)?), 100 \2$/

describe("provenanceWeave", () => {
  for (const sourceId of sourceIds) for (const roleId of roleIds) {
    test(`${sourceId} as ${roleId} is a strict, JSON-clean WeaveView`, () => {
      const view = provenanceWeave(sourceId, roleId, "")
      const bad: string[] = []
      walk(view, "view", bad)
      expect(bad).toEqual([])
      expect(JSON.parse(JSON.stringify(view))).toEqual(view)
      expectKeys(view, keys.view)
      view.sources.forEach(c => expectKeys(c, keys.choice))
      view.roles.forEach(c => expectKeys(c, keys.choice))
      view.lines.forEach(l => { expectKeys(l, keys.line); l.spans.forEach(s => expectKeys(s, keys.span)) })
      view.fields.forEach(f => expectKeys(f, keys.field))
      view.wires.forEach(w => expectKeys(w, keys.wire))
      view.stats.forEach(s => expectKeys(s, keys.stat))
      view.gates.forEach(g => expectKeys(g, keys.gate))
      expectKeys(view.notice, keys.notice)
      expect(view.sourceId).toBe(sourceId)
      expect(view.roleId).toBe(roleId)
      expect(view.fields).toHaveLength(6)
      expect(view.sources.filter(s => s.active).map(s => s.id)).toEqual([sourceId])
      expect(view.roles.filter(r => r.active).map(r => r.id)).toEqual([roleId])
    })
  }

  for (const sourceId of sourceIds) {
    test(`${sourceId} wires are cubic Béziers inside the 100 × height box`, () => {
      const view = provenanceWeave(sourceId, "owner", "")
      const matched = view.fields.filter(f => f.matched)
      expect(view.width).toBe(100)
      expect(view.wires.map(w => w.fieldId)).toEqual(matched.map(f => f.id))
      for (const wire of view.wires) {
        const hit = pathPattern.exec(wire.d)
        expect(hit).not.toBeNull()
        expect(Number(hit![1])).toBe(wire.y1)
        expect(Number(hit![2])).toBe(wire.y2)
        expect(wire.y1).toBeGreaterThan(0)
        expect(wire.y1).toBeLessThan(view.height)
        expect(wire.y2).toBeGreaterThan(0)
        expect(wire.y2).toBeLessThan(view.height)
        const line = view.lines.findIndex(l => l.spans.some(s => s.fieldId === wire.fieldId))
        expect(wire.y1).toBe(view.sourceTop + line * view.lineHeight + view.lineHeight / 2)
        const index = view.fields.findIndex(f => f.id === wire.fieldId)
        expect(wire.y2).toBe(view.fieldTop + index * view.fieldHeight + view.fieldHeight / 2)
      }
      expect(view.height).toBe(Math.max(view.lines.length * view.lineHeight, view.fields.length * view.fieldHeight))
      const pdf = view.gates.at(-1)!
      expect(pdf.status).toBe(`${matched.length}/6 matched`)
      expect(pdf.detail).toBe(`Content-hash pinned · ${view.fields.filter(f => f.marked).length} marked fields tainted`)
    })
  }

  test("invoice demo matches the published fields and gate rows", () => {
    const view = provenanceWeave("invoice-pdf", "owner", "")
    expect(view.sourceTitle).toBe("WhatsApp + PDF · INV-20418 — SS26 Linen Prepack")
    expect(view.sourceMeta).toBe("billing@nilelooms.eg · SHA-256 9f3c...a81e")
    expect(view.target).toBe("finance.Invoice")
    expect(view.fields.map(f => [f.id, f.kind, f.tone, f.value, f.transform, f.marking])).toEqual([
      ["vendor", "string", "indigo", "Nile Looms Textiles", "trim + canonicalParty", ""],
      ["invoice_no", "string", "violet", "INV-20418", "regex('^INV-\\d+$')", ""],
      ["amount_egp", "money", "emerald", "EGP 112,500.00", "parseMoney(EGP)", "Commercial"],
      ["due_date", "date", "amber", "2026-12-15", "isoDate(en)", ""],
      ["account_last4", "string", "rose", "7731 · CIB", "maskIbanLast4", "Banking · PII"],
      ["po_number", "string", "neutral", "Not in input", "optionalLink(PurchaseOrder)", ""],
    ])
    expect(view.stats).toEqual([
      { label: "Tracked feeds", value: "3", tone: "indigo" },
      { label: "Quarantined", value: "1", tone: "amber" },
      { label: "Deduped", value: "2", tone: "emerald" },
    ])
    expect(view.gates.map(g => [g.name, g.status, g.detail, g.tone])).toEqual([
      ["ERPNext Counter Buy Export", "98.4% rows", "2 duplicate redeliveries deduped cleanly", "emerald"],
      ["POS Closing CSV", "Quarantined", "Column drift on tax_code_v2 held before commit", "amber"],
      ["Supplier Invoice PDF · INV-20418", "5/6 matched", "Content-hash pinned · 2 marked fields tainted", "indigo"],
    ])
  })

  test("unknown source and role fall back to the invoice as reviewer", () => {
    const view = provenanceWeave("nope", "nobody", "")
    expect(view.sourceId).toBe("invoice-pdf")
    expect(view.roleId).toBe("reviewer")
  })
})

describe("markings and reveal", () => {
  const markedPairs = sourceIds.flatMap(sourceId =>
    provenanceWeave(sourceId, "owner", "").fields.filter(f => f.marked).map(f => ({ sourceId, field: f })))

  test("every demo has two marked fields", () => {
    for (const sourceId of sourceIds) expect(markedPairs.filter(p => p.sourceId === sourceId)).toHaveLength(2)
  })

  for (const { sourceId, field } of markedPairs) {
    const secret = field.value
    const leaks = (view: ReturnType<typeof provenanceWeave>) => {
      const f = view.fields.find(x => x.id === field.id)!
      const span = view.lines.flatMap(l => l.spans).find(s => s.fieldId === field.id)!
      return { f, span, json: JSON.stringify({ f, span }) }
    }

    test(`${sourceId}.${field.id}: owner sees the value and marking`, () => {
      const { f, span } = leaks(provenanceWeave(sourceId, "owner", field.id))
      expect(f.visibility).toBe("visible")
      expect(f.canReveal).toBe(false)
      expect(span.masked).toBe(false)
      expect(f.marking).not.toBe("")
      expect(provenanceWeave(sourceId, "owner", field.id).notice.kind).toBe("")
    })

    test(`${sourceId}.${field.id}: reviewer is masked until reveal, then gets a receipt`, () => {
      const before = provenanceWeave(sourceId, "reviewer", "")
      const masked = leaks(before)
      expect(masked.f.visibility).toBe("revealable")
      expect(masked.f.canReveal).toBe(true)
      expect(masked.f.revealLabel).toBe("Reveal with receipt")
      expect(masked.f.value).not.toBe(secret)
      expect(masked.span.masked).toBe(true)
      expect(masked.json).not.toContain(secret)
      expect(before.notice.kind).toBe("")

      const after = provenanceWeave(sourceId, "reviewer", field.id)
      const shown = leaks(after)
      expect(shown.f.visibility).toBe("revealed")
      expect(shown.f.value).toBe(secret)
      expect(shown.span.masked).toBe(false)
      expect(after.notice.kind).toBe("receipt")
      expect(after.notice.hash).toMatch(/^[0-9a-f]{64}$/)
      expect(after.notice.title).toBe(`Reveal receipt · sha256:${after.notice.hash} · actor: reviewer · field: ${field.id}`)
      expect(provenanceWeave(sourceId, "reviewer", field.id).notice).toEqual(after.notice)
      const others = after.fields.filter(x => x.marked && x.id !== field.id)
      for (const other of others) expect(other.visibility).toBe("revealable")
    })

    for (const roleId of ["cashier", "auditor"]) {
      test(`${sourceId}.${field.id}: ${roleId} reveal is refused and stays hidden`, () => {
        const view = provenanceWeave(sourceId, roleId, field.id)
        const { f, span, json } = leaks(view)
        expect(f.visibility).toBe("denied")
        expect(f.value).not.toBe(secret)
        expect(span.masked).toBe(true)
        expect(json).not.toContain(secret)
        expect(view.notice.kind).toBe("refusal")
        expect(view.notice.hash).toBe("")
        expect(view.notice.title).toBe(roleId === "cashier"
          ? `Access refused · Cashier role lacks reveal grant for ${field.marking}`
          : "Access refused · External Auditor receives redacted evidence only")
        expect(JSON.stringify(view)).not.toContain(secret)
      })
    }
  }

  test("unmarked fields never carry a notice or reveal button", () => {
    for (const sourceId of sourceIds) for (const roleId of roleIds) {
      const view = provenanceWeave(sourceId, roleId, "")
      for (const f of view.fields.filter(x => !x.marked)) {
        expect(f.canReveal).toBe(false)
        expect(provenanceWeave(sourceId, roleId, f.id).notice.kind).toBe("")
      }
    }
  })

  test("sha256Hex matches the standard vectors", () => {
    expect(sha256Hex("")).toBe("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
    expect(sha256Hex("abc")).toBe("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    expect(sha256Hex("a".repeat(1000))).toBe(new Bun.CryptoHasher("sha256").update("a".repeat(1000)).digest("hex"))
  })
})
