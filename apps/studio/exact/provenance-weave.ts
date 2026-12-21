export type WeaveChoice = { id: string; label: string; active: boolean }
export type WeaveSpan = { id: string; text: string; fieldId: string; tone: string; masked: boolean }
export type WeaveLine = { id: string; spans: WeaveSpan[] }
export type WeaveField = {
  id: string
  kind: string
  tone: string
  matched: boolean
  value: string
  evidence: string
  transform: string
  marking: string
  marked: boolean
  visibility: string
  canReveal: boolean
  revealLabel: string
  taint: string
}
export type WeaveWire = { id: string; fieldId: string; tone: string; d: string; y1: number; y2: number }
export type WeaveStat = { label: string; value: string; tone: string }
export type WeaveGate = { id: string; name: string; status: string; detail: string; tone: string }
export type WeaveNotice = { kind: string; title: string; detail: string; hash: string; tone: string }
export type WeaveView = {
  sourceId: string
  roleId: string
  roleLabel: string
  revealField: string
  sourceTitle: string
  sourceMeta: string
  target: string
  matchedLabel: string
  sources: WeaveChoice[]
  roles: WeaveChoice[]
  lines: WeaveLine[]
  fields: WeaveField[]
  wires: WeaveWire[]
  stats: WeaveStat[]
  gates: WeaveGate[]
  notice: WeaveNotice
  width: number
  height: number
  lineHeight: number
  fieldHeight: number
  sourceTop: number
  fieldTop: number
}

type FieldSpec = {
  id: string
  kind: string
  tone: string
  value: string
  raw: string
  transform: string
  marking: string
  maskedValue: string
}

type Part = string | { field: string }

type SourceSpec = {
  id: string
  label: string
  title: string
  meta: string
  digest: string
  target: string
  evidence: string
  lines: Part[][]
  fields: FieldSpec[]
  stats: [string, string, string][]
  gates: [string, string, string, string][]
}

const field = (id: string, kind: string, tone: string, value: string, raw: string, transform: string, marking = "", maskedValue = ""): FieldSpec =>
  ({ id, kind, tone, value, raw, transform, marking, maskedValue })

const missing = (id: string, kind: string, value: string, transform: string): FieldSpec =>
  ({ id, kind, tone: "neutral", value, raw: "", transform, marking: "", maskedValue: "" })

const sources: SourceSpec[] = [
  {
    id: "invoice-pdf",
    label: "Invoice PDF",
    title: "WhatsApp + PDF · INV-20418 — SS26 Linen Prepack",
    meta: "billing@nilelooms.eg · SHA-256 9f3c...a81e",
    digest: "9f3c...a81e",
    target: "finance.Invoice",
    evidence: "Supplier Invoice PDF · INV-20418",
    lines: [
      ["From billing@nilelooms.eg · WhatsApp Business · 09:14"],
      ["Vendor ", { field: "vendor" }, " · Mahalla al-Kubra"],
      ["Invoice ", { field: "invoice_no" }, " · SS26 Linen Prepack · 240 units"],
      ["Total due ", { field: "amount_egp" }, " incl. 14% VAT"],
      ["Pay by ", { field: "due_date" }, " · net 30"],
      ["Remit to CIB account ending ", { field: "account_last4" }],
      ["Ref — no purchase order quoted"],
    ],
    fields: [
      field("vendor", "string", "indigo", "Nile Looms Textiles", " Nile Looms Textiles ", "trim + canonicalParty"),
      field("invoice_no", "string", "violet", "INV-20418", "INV-20418", "regex('^INV-\\d+$')"),
      field("amount_egp", "money", "emerald", "EGP 112,500.00", "EGP 112,500.00", "parseMoney(EGP)", "Commercial", "EGP ••••••••"),
      field("due_date", "date", "amber", "2026-12-15", "15 Dec 2026", "isoDate(en)"),
      field("account_last4", "string", "rose", "7731 · CIB", "7731", "maskIbanLast4", "Banking · PII", "•••• · Restricted"),
      missing("po_number", "string", "Not in input", "optionalLink(PurchaseOrder)"),
    ],
    stats: [["Tracked feeds", "3", "indigo"], ["Quarantined", "1", "amber"], ["Deduped", "2", "emerald"]],
    gates: [
      ["ERPNext Counter Buy Export", "98.4% rows", "2 duplicate redeliveries deduped cleanly", "emerald"],
      ["POS Closing CSV", "Quarantined", "Column drift on tax_code_v2 held before commit", "amber"],
    ],
  },
  {
    id: "assay-pdf",
    label: "Assay scan",
    title: "PDF · Assay Sheet #402 — XRF Lab Scan",
    meta: "Cairo Bullion Assay · SHA-256 4d12...c77b",
    digest: "4d12...c77b",
    target: "treasury.GoldLot",
    evidence: "Assay Sheet PDF · #402",
    lines: [
      ["Cairo Bullion Assay · XRF bench 3 · scan 11:02"],
      ["Lot ", { field: "lot_id" }, " · cast bar · sealed bag 88213"],
      ["Fineness ", { field: "karat" }, " · three-spot average"],
      ["Gross ", { field: "gross_weight_g" }, " · scale calibrated 2026-12-01"],
      ["Fine Au ", { field: "fine_gold_g" }, " · custody vault B"],
      ["Assay fee ", { field: "assay_cost_egp" }, " · billed to bullion desk"],
      ["Hallmark — seal pending, stamp image missing"],
    ],
    fields: [
      field("lot_id", "string", "indigo", "LOT-402", "LOT-402", "regex('^LOT-\\d+$')"),
      field("karat", "string", "violet", "21K · 875‰", "875‰ (21K)", "fineness(‰) → karat"),
      field("gross_weight_g", "decimal", "sky", "55.086 g", "55.086 g", "parseGrams(3dp)"),
      field("fine_gold_g", "decimal", "emerald", "48.200 g Au", "48.200 g", "gross × fineness ÷ 1000", "Custody", "••.••• g Au"),
      field("assay_cost_egp", "money", "amber", "EGP 4,850.00", "EGP 4,850.00", "parseMoney(EGP)", "Commercial", "EGP ••••••"),
      missing("hallmark_stamp", "string", "Quarantined · Awaiting seal", "requireSeal(hallmark)"),
    ],
    stats: [["Tracked feeds", "2", "indigo"], ["Quarantined", "1", "amber"], ["Deduped", "1", "emerald"]],
    gates: [
      ["XRF Bench Export", "100% rows", "Spot readings within ±0.5‰ tolerance", "emerald"],
      ["Hallmark Seal Scan", "Quarantined", "Stamp image missing · lot held from custody transfer", "amber"],
    ],
  },
  {
    id: "credit-pdf",
    label: "GL statement",
    title: "PDF + GL Extract · BEL-FAC-0019 Settlement",
    meta: "Core GL & Settlement Desk · SHA-256 7a81...e204",
    digest: "7a81...e204",
    target: "credit.LedgerPosting",
    evidence: "Settlement Statement PDF · BEL-FAC-0019",
    lines: [
      ["Core GL extract · run 2026-12-19 06:00 · settlement desk"],
      ["Facility ", { field: "facility_ref" }, " · revolving trade line"],
      ["Journal pair ", { field: "posting_pair" }, " · debit / credit"],
      ["Unreconciled ", { field: "variance_ngn" }, " · rounding on FX leg"],
      ["Limit ", { field: "exposure_limit" }, " · approved 2026-09"],
      ["Value date ", { field: "settlement_date" }, " · T+0"],
      ["Independent reviewer — not signed"],
    ],
    fields: [
      field("facility_ref", "string", "indigo", "BEL-FAC-0019", "BEL-FAC-0019", "regex('^BEL-FAC-\\d{4}$')"),
      field("posting_pair", "string", "violet", "BEL-GL-005 / 006", "BEL-GL-005 / 006", "pairJournal(debit, credit)"),
      field("variance_ngn", "money", "rose", "NGN 0.03", "NGN 0.03", "parseMoney(NGN) · |Δ| ≤ 0.05", "Credit Secret", "NGN ••••"),
      field("exposure_limit", "money", "amber", "NGN 148,500,000", "NGN 148,500,000", "parseMoney(NGN)", "Credit Secret", "NGN •••,•••,•••"),
      field("settlement_date", "date", "emerald", "2026-12-19", "19 Dec 2026", "isoDate(en)"),
      missing("reviewer_signoff", "string", "Pending independent review", "requireSignoff(independent)"),
    ],
    stats: [["Tracked feeds", "4", "indigo"], ["Quarantined", "1", "amber"], ["Deduped", "3", "emerald"]],
    gates: [
      ["Core GL Nightly Extract", "99.7% rows", "3 replayed journal lines deduped by posting key", "emerald"],
      ["FX Settlement Feed", "Quarantined", "Rate source changed mid-batch · held before posting", "amber"],
    ],
  },
]

const roles = [
  { id: "owner", label: "Owner" },
  { id: "reviewer", label: "Credit Reviewer" },
  { id: "cashier", label: "Cashier" },
  { id: "auditor", label: "External Auditor" },
]

const width = 100
const lineHeight = 52
const fieldHeight = 88

const K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
])

export function sha256Hex(text: string): string {
  const bytes = new TextEncoder().encode(text)
  const padded = new Uint8Array(Math.ceil((bytes.length + 9) / 64) * 64)
  padded.set(bytes)
  padded[bytes.length] = 0x80
  const view = new DataView(padded.buffer)
  view.setUint32(padded.length - 8, Math.floor(bytes.length / 0x20000000))
  view.setUint32(padded.length - 4, (bytes.length * 8) >>> 0)
  const h = new Uint32Array([0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19])
  const w = new Uint32Array(64)
  const rotr = (x: number, n: number) => (x >>> n) | (x << (32 - n))
  for (let offset = 0; offset < padded.length; offset += 64) {
    for (let i = 0; i < 16; i++) w[i] = view.getUint32(offset + i * 4)
    for (let i = 16; i < 64; i++) {
      const a = w[i - 15]!
      const b = w[i - 2]!
      const s0 = rotr(a, 7) ^ rotr(a, 18) ^ (a >>> 3)
      const s1 = rotr(b, 17) ^ rotr(b, 19) ^ (b >>> 10)
      w[i] = (w[i - 16]! + s0 + w[i - 7]! + s1) >>> 0
    }
    let [a, b, c, d, e, f, g, k] = [h[0]!, h[1]!, h[2]!, h[3]!, h[4]!, h[5]!, h[6]!, h[7]!]
    for (let i = 0; i < 64; i++) {
      const t1 = (k + (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) + ((e & f) ^ (~e & g)) + K[i]! + w[i]!) >>> 0
      const t2 = ((rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) >>> 0
      k = g
      g = f
      f = e
      e = (d + t1) >>> 0
      d = c
      c = b
      b = a
      a = (t1 + t2) >>> 0
    }
    const next = [a, b, c, d, e, f, g, k]
    for (let i = 0; i < 8; i++) h[i] = (h[i]! + next[i]!) >>> 0
  }
  return Array.from(h, x => x.toString(16).padStart(8, "0")).join("")
}

function visibility(spec: FieldSpec, roleId: string, revealField: string): string {
  if (spec.raw === "") return "missing"
  if (spec.marking === "") return "plain"
  if (roleId === "owner") return "visible"
  if (roleId === "reviewer") return revealField === spec.id ? "revealed" : "revealable"
  return "denied"
}

const shows = (state: string) => state === "plain" || state === "visible" || state === "revealed"

function mask(raw: string): string {
  return raw.trim().replace(/[0-9A-Za-z]/g, "•")
}

function notice(source: SourceSpec, role: { id: string; label: string }, revealField: string): WeaveNotice {
  const spec = source.fields.find(f => f.id === revealField)
  const none = { kind: "", title: "", detail: "", hash: "", tone: "neutral" }
  if (!spec || spec.marking === "" || role.id === "owner") return none
  if (role.id === "reviewer") {
    const hash = sha256Hex(`norn.reveal.v1|${source.id}|${source.digest}|${spec.id}|${spec.marking}|${role.id}`)
    return {
      kind: "receipt",
      title: `Reveal receipt · sha256:${hash} · actor: ${role.id} · field: ${spec.id}`,
      detail: `${spec.marking} marking lifted for ${role.label} on ${source.target}.${spec.id} · pinned to source SHA-256 ${source.digest}`,
      hash,
      tone: "emerald",
    }
  }
  const title = role.id === "cashier"
    ? `Access refused · Cashier role lacks reveal grant for ${spec.marking}`
    : "Access refused · External Auditor receives redacted evidence only"
  return {
    kind: "refusal",
    title,
    detail: `${source.target}.${spec.id} stays masked · no receipt issued · value never left the cell`,
    hash: "",
    tone: "rose",
  }
}

const bezier = (y1: number, y2: number) => `M 0 ${y1} C 44 ${y1}, 56 ${y2}, 100 ${y2}`

export function provenanceWeave(sourceId: string, roleId: string, revealField: string): WeaveView {
  const source = sources.find(s => s.id === sourceId) ?? sources[0]!
  const role = roles.find(r => r.id === roleId) ?? roles[1]!
  const linesHeight = source.lines.length * lineHeight
  const fieldsHeight = source.fields.length * fieldHeight
  const height = Math.max(linesHeight, fieldsHeight)
  const sourceTop = (height - linesHeight) / 2
  const fieldTop = (height - fieldsHeight) / 2
  const states = new Map(source.fields.map(spec => [spec.id, visibility(spec, role.id, revealField)]))
  const fields: WeaveField[] = source.fields.map(spec => {
    const state = states.get(spec.id)!
    const masked = spec.marking !== "" && !shows(state)
    return {
      id: spec.id,
      kind: spec.kind,
      tone: spec.tone,
      matched: spec.raw !== "",
      value: masked ? spec.maskedValue : spec.value,
      evidence: spec.raw === "" ? "No span in source" : masked ? mask(spec.raw) : spec.raw.trim(),
      transform: spec.transform,
      marking: spec.marking,
      marked: spec.marking !== "",
      visibility: state,
      canReveal: state === "revealable" || state === "denied",
      revealLabel: state === "revealable" ? "Reveal with receipt" : state === "denied" ? "Request reveal" : "",
      taint: spec.marking === "" ? "Untainted" : `${spec.marking} → ${source.target}.${spec.id}`,
    }
  })
  const lines: WeaveLine[] = source.lines.map((parts, index) => ({
    id: `line-${index}`,
    spans: parts.map((part, at) => {
      if (typeof part === "string") return { id: `line-${index}-${at}`, text: part, fieldId: "", tone: "neutral", masked: false }
      const spec = source.fields.find(f => f.id === part.field)!
      const masked = spec.marking !== "" && !shows(states.get(spec.id)!)
      return { id: `line-${index}-${at}`, text: masked ? mask(spec.raw) : spec.raw.trim(), fieldId: spec.id, tone: spec.tone, masked }
    }),
  }))
  const wires: WeaveWire[] = source.fields.flatMap((spec, index) => {
    const line = source.lines.findIndex(parts => parts.some(part => typeof part !== "string" && part.field === spec.id))
    if (line < 0) return []
    const y1 = sourceTop + line * lineHeight + lineHeight / 2
    const y2 = fieldTop + index * fieldHeight + fieldHeight / 2
    return [{ id: `wire-${spec.id}`, fieldId: spec.id, tone: spec.tone, d: bezier(y1, y2), y1, y2 }]
  })
  const matched = fields.filter(f => f.matched).length
  const marked = fields.filter(f => f.marked).length
  const matchedLabel = `${matched}/${fields.length} matched`
  return {
    sourceId: source.id,
    roleId: role.id,
    roleLabel: role.label,
    revealField,
    sourceTitle: source.title,
    sourceMeta: source.meta,
    target: source.target,
    matchedLabel,
    sources: sources.map(s => ({ id: s.id, label: s.label, active: s.id === source.id })),
    roles: roles.map(r => ({ id: r.id, label: r.label, active: r.id === role.id })),
    lines,
    fields,
    wires,
    stats: source.stats.map(([label, value, tone]) => ({ label, value, tone })),
    gates: [
      ...source.gates.map(([name, status, detail, tone], index) => ({ id: `gate-${index}`, name, status, detail, tone })),
      {
        id: `gate-${source.gates.length}`,
        name: source.evidence,
        status: matchedLabel,
        detail: `Content-hash pinned · ${marked} marked fields tainted`,
        tone: "indigo",
      },
    ],
    notice: notice(source, role, revealField),
    width,
    height,
    lineHeight,
    fieldHeight,
    sourceTop,
    fieldTop,
  }
}
