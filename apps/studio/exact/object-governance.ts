type Category = "banking" | "pii" | "commercial"
type Field = { id: string; label: string; kind: string }

export type FieldMarking = { marked: boolean; label: string; category: string; tone: string }
export type MarkedFieldPolicy = {
  id: string; label: string; kind: string; marking: string; tone: string
  sampleValue: string; maskedValue: string
  ownerAccess: string; reviewerAccess: string; operatorAccess: string; auditorAccess: string
  revealReceipt: string
}
export type GovernanceRole = {
  id: string; label: string; summary: string
  readLevel: string; readTone: string; writeLevel: string; writeTone: string
  revealAllowed: boolean; revealLabel: string; revealTone: string
}
export type GovernanceLaw = { id: string; title: string; expression: string; scope: string; enforcement: string; tone: string }
export type GovernanceAction = {
  id: string; title: string; transition: string; guard: string; actorRole: string; receipted: boolean; tone: string
}
export type ObjectGovernanceData = {
  markedCount: number; lawCount: number; actionCount: number; roleCount: number
  markedFields: MarkedFieldPolicy[]; roles: GovernanceRole[]; laws: GovernanceLaw[]; actions: GovernanceAction[]
}
export type ObjectGovernanceInput = {
  id: string; label: string; description: string; fields: readonly Field[]
  incomingCount: number; outgoingCount: number; mappingCount: number; interfaces: readonly string[]
}

const markings: { category: Category; label: string; tone: string; terms: readonly string[] }[] = [
  { category: "banking", label: "Marked · Banking", tone: "rose",
    terms: ["iban", "account", "bank", "card", "routing", "swift"] },
  { category: "pii", label: "Marked · PII", tone: "amber",
    terms: ["email", "phone", "mobile", "contact", "address", "national_id", "tax_id", "ssn", "passport"] },
  { category: "commercial", label: "Marked · Commercial", tone: "violet",
    terms: ["credit_limit", "exposure", "limit", "margin", "rate", "interest", "spread", "variance", "salary", "wage",
      "cost", "price", "fee", "discount", "commercial", "advance", "collateral", "balance", "amount", "paid",
      "received", "outstanding", "principal", "fine_gold"] },
]

const words = (value: string) => value.replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
  .toLowerCase().split(/[^a-z0-9]+/).filter(Boolean)

const names = (value: string, term: string) => {
  const joined = "_" + words(value).join("_") + "_"
  return joined.includes(`_${term}_`) || joined.includes(`_${term}s_`)
}

export function fieldMarking(fieldId: string, fieldType: string): FieldMarking {
  const hit = markings.find(m => m.terms.some(term => names(fieldId, term) || names(fieldType, term)))
  return hit ? { marked: true, label: hit.label, category: hit.category, tone: hit.tone }
    : { marked: false, label: "", category: "", tone: "neutral" }
}

function sample(field: Field, category: string) {
  const has = (...terms: string[]) => terms.some(term => names(field.id, term) || names(field.kind, term))
  if (category === "banking") return has("swift") ? "DEMOEGCX" : has("iban") ? "EG00 •••• •••• 7731" : "•••• 7731"
  if (category === "pii") {
    if (has("email")) return "name@example.com"
    if (has("phone", "mobile")) return "+20 100 000 4821"
    if (has("address")) return "12 Example Street, Cairo"
    return has("national_id", "tax_id", "ssn", "passport") ? "•••• 5093" : "Sample Contact"
  }
  if (has("rate", "margin", "interest", "spread", "discount")) return "12.50%"
  return has("fine_gold") ? "1,250.000 g" : "EGP 112,500.00"
}

const rounds = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]

function sha256(text: string) {
  const bytes = [...new TextEncoder().encode(text)]
  const bits = bytes.length * 8
  bytes.push(0x80)
  while (bytes.length % 64 !== 56) bytes.push(0)
  for (let shift = 7; shift >= 0; shift--) bytes.push(Math.floor(bits / 2 ** (shift * 8)) % 256)
  const hash = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19]
  const turn = (x: number, n: number) => (x >>> n) | (x << (32 - n))
  for (let at = 0; at < bytes.length; at += 64) {
    const w: number[] = []
    for (let i = 0; i < 64; i++) {
      w.push(i < 16
        ? (bytes[at + i * 4]! << 24) | (bytes[at + i * 4 + 1]! << 16) | (bytes[at + i * 4 + 2]! << 8) | bytes[at + i * 4 + 3]!
        : (w[i - 16]! + (turn(w[i - 15]!, 7) ^ turn(w[i - 15]!, 18) ^ (w[i - 15]! >>> 3)) + w[i - 7]! +
          (turn(w[i - 2]!, 17) ^ turn(w[i - 2]!, 19) ^ (w[i - 2]! >>> 10))) | 0)
    }
    let [a, b, c, d, e, f, g, h] = hash as [number, number, number, number, number, number, number, number]
    for (let i = 0; i < 64; i++) {
      const first = (h + (turn(e, 6) ^ turn(e, 11) ^ turn(e, 25)) + ((e & f) ^ (~e & g)) + rounds[i]! + w[i]!) | 0
      const second = ((turn(a, 2) ^ turn(a, 13) ^ turn(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0
      h = g; g = f; f = e; e = (d + first) | 0; d = c; c = b; b = a; a = (first + second) | 0
    }
    for (const [i, value] of [a, b, c, d, e, f, g, h].entries()) hash[i] = (hash[i]! + value) | 0
  }
  return hash.map(value => (value >>> 0).toString(16).padStart(8, "0")).join("")
}

type Family = "posting" | "order" | "gold" | "people" | "cash" | "credit" | "generic"

const families: [Family, readonly string[]][] = [
  ["posting", ["posting", "ledger"]],
  ["order", ["order", "invoice", "receivable"]],
  ["gold", ["gold", "lot", "assay"]],
  ["people", ["leave", "employee", "person"]],
  ["cash", ["cash", "count", "till"]],
  ["credit", ["facility", "credit"]],
]

function familyOf(id: string): Family {
  const local = id.split(".").at(-1)!
  return families.find(([, terms]) => terms.some(term => names(local, term)))?.[0] ?? "generic"
}

type Law = [id: string, title: string, expression: string, tone: string]

function domainLaws(family: Family, fields: readonly Field[]): Law[] {
  const ids = new Set(fields.map(field => field.id))
  const pick = (...options: string[]) => options.find(option => ids.has(option))
  const laws: Law[] = []
  const add = (needed: (string | undefined)[], law: () => Law) => { if (needed.every(Boolean)) laws.push(law()) }
  if (family === "credit") {
    const used = pick("exposure", "utilized", "drawn", "outstanding"), cap = pick("credit_limit", "limit")
    add([used, cap], () => ["exposure_within_limit", "Exposure stays within the limit", `assert(${used} >= 0 && ${used} <= ${cap})`, "rose"])
    add([cap], () => ["limit_non_negative", "Limit is never negative", `assert(${cap} >= 0)`, "violet"])
  }
  if (family === "posting") {
    const gl = pick("gl_amount"), bank = pick("bank_amount"), debit = pick("debit"), credit = pick("credit")
    add([gl, bank], () => ["ledger_bank_match", "Ledger matches bank or is accepted", `assert(abs(${gl} - ${bank}) == 0 || review.accepted)`, "indigo"])
    add([debit, credit], () => ["balanced_entry", "Debits equal credits", `assert(${debit} == ${credit})`, "indigo"])
    const amount = pick("amount")
    add([amount, !gl && !debit ? "y" : undefined], () => ["posting_non_zero", "Posting amount is non-zero", `assert(${amount} != 0)`, "indigo"])
  }
  if (family === "order") {
    const got = pick("received", "received_amount", "paid", "paid_amount"), due = pick("amount", "total", "total_amount")
    add([got, due], () => ["receipt_within_amount", "Receipts never exceed the amount", `assert(${got} <= ${due} && ${due} > 0)`, "emerald"])
    add([due, got ? undefined : "y"], () => ["amount_positive", "Amount is positive", `assert(${due} > 0)`, "emerald"])
  }
  if (family === "gold") {
    const into = pick("in_fine_g"), out = pick("out_fine_g"), fine = pick("fine_gold", "fine_weight_g", "fine_g")
    add([into, out], () => ["fine_weight_conserved", "Fine weight is conserved", `assert(abs(${into} - ${out}) == 0.000)`, "gold"])
    add([fine], () => ["fine_weight_non_negative", "Fine weight is never negative", `assert(${fine} >= 0.000)`, "gold"])
  }
  if (family === "people") {
    const start = pick("start_date", "from_date"), end = pick("end_date", "to_date"), days = pick("days", "leave_days"), left = pick("balance", "leave_balance")
    add([start, end], () => ["date_order", "End does not precede start", `assert(${end} >= ${start})`, "sky"])
    add([days, left], () => ["leave_within_balance", "Leave stays within balance", `assert(${days} <= ${left})`, "sky"])
  }
  if (family === "cash") {
    const counted = pick("counted", "counted_amount"), expected = pick("expected", "expected_amount")
    add([counted, expected], () => ["count_reconciles", "Count reconciles or is accepted", `assert(${counted} == ${expected} || review.accepted)`, "amber"])
    add([counted], () => ["count_non_negative", "Counted cash is never negative", `assert(${counted} >= 0)`, "amber"])
  }
  return laws
}

type Step = [id: string, title: string, transition: string, guard: string, actorRole: string, tone: string]

const dual = "Dual control · Reviewer ≠ Proposer"

const steps: Record<Family, Step[]> = {
  credit: [
    ["approve_facility", "Approve facility", "Draft → Reviewed → Committed", dual, "Reviewer", "indigo"],
    ["change_limit", "Change limit", "Proposed → Approved → Committed", dual, "Owner", "rose"],
  ],
  posting: [
    ["post_entry", "Post entry", "Draft → Reviewed → Committed", dual, "Reviewer", "indigo"],
    ["reverse_entry", "Reverse entry", "Committed → Reversed", "Reason required · original entry kept", "Owner", "amber"],
  ],
  order: [
    ["confirm_order", "Confirm", "Draft → Reviewed → Committed", dual, "Reviewer", "indigo"],
    ["record_receipt", "Record receipt", "Open → Partially received → Received", "Quantity within open amount", "Operator", "emerald"],
  ],
  gold: [
    ["accept_assay", "Accept assay", "Received → Assayed → Accepted", "Dual control · Assayer ≠ Approver", "Reviewer", "gold"],
    ["transfer_lot", "Transfer lot", "Accepted → In transit → Received", "Fine weight reconciled on receipt", "Operator", "amber"],
  ],
  people: [
    ["request_change", "Request change", "Draft → Submitted → Approved", "Dual control · Approver ≠ Requester", "Reviewer", "indigo"],
    ["amend_record", "Amend record", "Approved → Amended", "Reason required · history kept", "Owner", "amber"],
  ],
  cash: [
    ["submit_count", "Submit count", "Open → Counted → Submitted", "Counter records before expected is shown", "Operator", "amber"],
    ["approve_count", "Approve count", "Submitted → Reviewed → Committed", "Dual control · Reviewer ≠ Counter", "Reviewer", "indigo"],
  ],
  generic: [
    ["propose_change", "Propose change", "Draft → Proposed", "Declared field types only", "Operator", "sky"],
    ["approve_change", "Approve change", "Proposed → Reviewed → Committed", dual, "Reviewer", "indigo"],
  ],
}

export function projectObjectGovernance(input: ObjectGovernanceInput): ObjectGovernanceData {
  const markedFields = input.fields.flatMap((field): MarkedFieldPolicy[] => {
    const mark = fieldMarking(field.id, field.kind)
    return mark.marked ? [{
      id: field.id, label: field.label, kind: field.kind, marking: mark.label, tone: mark.tone,
      sampleValue: sample(field, mark.category), maskedValue: "••••••••",
      ownerAccess: "Visible", reviewerAccess: "Reveal w/ receipt", operatorAccess: "Masked", auditorAccess: "Redacted",
      revealReceipt: "sha256:" + sha256(JSON.stringify([input.id, field.id, mark.category])).slice(0, 16),
    }] : []
  })
  const marked = markedFields.length > 0, linked = input.incomingCount + input.outgoingCount > 0
  const role = (id: string, label: string, summary: string, read: [string, string], write: [string, string],
    reveal: [boolean, string, string]): GovernanceRole => ({
    id, label, summary, readLevel: read[0], readTone: read[1], writeLevel: write[0], writeTone: write[1],
    revealAllowed: reveal[0], revealLabel: reveal[1], revealTone: reveal[2],
  })
  const roles = [
    role("owner", "Owner", `Accountable for ${input.label} records and their policy.`,
      ["All fields", "emerald"], ["Commit", "emerald"], [true, "Visible", "emerald"]),
    role("reviewer", "Reviewer", `Approves ${input.label} changes proposed by someone else.`,
      [marked ? "Masked by default" : "All fields", marked ? "amber" : "emerald"], ["Approve", "indigo"],
      [true, "Reveal w/ receipt", "indigo"]),
    role("operator", "Operator", `Prepares ${input.label} changes for review.`,
      [marked ? "Unmarked only" : "All fields", marked ? "amber" : "emerald"], ["Propose", "sky"], [false, "No reveal", "neutral"]),
    role("auditor", "External Auditor", `Inspects ${input.label} history without changing it.`,
      [marked ? "Redacted" : "All fields", marked ? "amber" : "emerald"], ["None", "neutral"], [false, "No reveal", "neutral"]),
  ]
  const family = familyOf(input.id)
  const structural: Law[] = [
    ["identity_immutable", "Identity never changes", "assert(next.id == prior.id)", "indigo"],
    ...(linked ? [["linked_referential_integrity", "Links point at existing records", "assert(links.all(target.exists))", "sky"] as Law] : []),
    ...(marked ? [["marking_non_leakage", "Marked values never leak unmarked", "assert(output.marking >= input.marking)", "violet"] as Law] : []),
    ["field_bounds_enforced", "Values match their declared types", "assert(fields.all(value.type == declared.type))", "emerald"],
  ]
  const laws = [...domainLaws(family, input.fields), ...structural].slice(0, 4)
    .map(([id, title, expression, tone]): GovernanceLaw => ({ id, title, expression, scope: input.id, enforcement: "Preview · Law", tone }))
  const linkStep: Step[] = linked
    ? [["update_links", "Update links", "Linked → Reviewed → Committed", "Target must exist · receipted", "Operator", "sky"]] : []
  const actions = [...steps[family], ...linkStep].slice(0, 3)
    .map(([id, title, transition, guard, actorRole, tone]): GovernanceAction =>
      ({ id, title, transition, guard, actorRole, receipted: true, tone }))
  return { markedCount: markedFields.length, lawCount: laws.length, actionCount: actions.length, roleCount: roles.length,
    markedFields, roles, laws, actions }
}
