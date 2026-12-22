import { expect, test } from "bun:test"
import { arabic, areaText, fill } from "../exact/area-text.ts"
import { pipelineShowcase, showPipeline } from "../exact/pipeline-showcase.ts"
import { messages as pipelineArabic } from "../exact/pipeline-showcase-ar.ts"
import { csvHeader, planReceivables } from "../exact/receivables-import.ts"
import { receivables } from "../exact/receivables.ts"
import { dayLabel, timestamp, type CellRow, type WorkContext, type WorkList } from "../exact/work-items.ts"

const isArabicText = (text: string) => /[\u0600-\u06ff]/.test(text)

test("messages fill named slots once, isolate values in Arabic and fall back to English when a table cannot load", async () => {
  expect(fill("Pay {amount} to {person}", { amount: "{person}", person: "Lina" })).toBe("Pay {person} to Lina")
  expect(fill("Pay {amount}", {})).toBe("Pay {amount}")
  expect(arabic({ "Pay {amount}": "ادفع {amount}" })("Pay {amount}", { amount: "$5.00" })).toBe("ادفع \u2068$5.00\u2069")
  const table = async () => ({ messages: { Paid: "مسدّد" } })
  expect((await areaText<"Paid">("ar-EG", table))("Paid")).toBe("مسدّد")
  expect((await areaText<"Paid">("en", () => { throw Error("English must not load a table") }))("Paid")).toBe("Paid")
  expect((await areaText<"Paid">("ar", () => Promise.reject(Error("offline"))))("Paid")).toBe("Paid")
})

test("dates name Arabic months only in Arabic", () => {
  expect([dayLabel("2026-03-07"), dayLabel("2026-03-07", "ar")]).toEqual(["7 Mar 2026", "\u20677 مارس 2026\u2069"])
  expect([timestamp("2026-12-07T09:05:00Z"), timestamp("2026-12-07T09:05:00Z", "ar")]).toEqual(["7 Dec 2026, 09:05 UTC", "\u20677 ديسمبر 2026، 09:05 UTC\u2069"])
})

test("the pipeline showcase reads in Arabic at every step while its sample records stay the same and its graph mirrors", async () => {
  const say = arabic(pipelineArabic)
  for (const { id: pipeline } of pipelineShowcase("", "", "").pipelines)
    for (const { id: scenario } of pipelineShowcase(pipeline, "", "").scenarios)
      for (const { id: step } of pipelineShowcase(pipeline, scenario, "").steps) {
        const en = pipelineShowcase(pipeline, scenario, step), ar = pipelineShowcase(pipeline, scenario, step, say)
        const prose = [ar.title, ar.subtitle, ar.caption, ar.pagerLabel, ar.verdict.label, ar.inspector.meta, ar.inspector.title, ar.inspector.note,
          ar.inspector.explanation, ar.inspector.statusLabel, ...ar.pipelines.map(p => p.label), ...ar.scenarios.map(s => s.label),
          ...ar.steps.flatMap(s => [s.kind, s.title, s.statusLabel, s.ariaLabel]), ...ar.edges.map(e => e.label).filter(Boolean)]
        expect(prose.filter(text => !isArabicText(text))).toEqual([])
        expect(ar.inspector.rule).toBe(en.inspector.rule)
        expect(ar.steps.filter(s => !isArabicText(s.detail)).every(s => /^\u2066[^\u2066-\u2069]+\u2069$/.test(s.detail))).toBe(true)
        if (en.inspector.status !== "skipped") expect([ar.inspector.input, ar.inspector.output]).toEqual([en.inspector.input, en.inspector.output])
        else expect([ar.inspector.input, ar.inspector.output].every(isArabicText)).toBe(true)
        expect(ar.steps.map(s => [s.id, ar.width - s.width - s.x, s.y, s.status, s.tone])).toEqual(en.steps.map(s => [s.id, s.x, s.y, s.status, s.tone]))
        expect(ar.edges.map(e => [e.id, ar.width - e.startX, ar.width - e.endX, ar.width - e.labelX - e.labelWidth])).toEqual(en.edges.map(e => [e.id, e.startX, e.endX, e.labelX]))
        expect(ar.stepId).toBe(en.stepId)
      }
  expect(await showPipeline("", "", "", "ar")).toEqual(pipelineShowcase("", "", "", say))
  expect(await showPipeline("", "", "", "en")).toEqual(pipelineShowcase("", "", ""))
})

const row = (id: string, values: Record<string, unknown>, state = "current"): CellRow => ({ id, version: 1, state, values })
const base = { order_ref: "ORDER-1", customer: "Customer A", account_ref: "account-A", currency: "USD" }
const order = (extra: Record<string, unknown> = {}) => row("ORDER-1", { ...base, amount_minor: 10000, received_minor: 0, reported_minor: 8000,
  report_reference: "buyer-reference", report_code: "report-A", selection: 1, selected_credit_code: "", ...extra })
const credit = (code: string, state = "current", extra: Record<string, unknown> = {}) => row(code, { ...base, credit_code: code, source_system: "bank-feed",
  source_ref: "statement-" + code, source_version: 1, digest: "digest-" + code, amount_minor: 4000, direction: "credit", booking_date: "2026-01-01",
  recorded_at: "2026-01-01T00:00:00Z", recorded_by: "user:lee", ...extra }, state)
const source = (code: string) => row("source-" + code, { source_system: "bank-feed", source_ref: "statement-" + code, current_credit_code: code, current_version: 1 })
const proposal = (state: string, extra: Record<string, unknown> = {}) => row("proposal-1", { ...base, proposal_code: "proposal-1", credit_code: "A", source_digest: "digest-A",
  amount_minor: 4000, requested_by: "user:sam", requested_at: "2026-01-03T00:00:00Z", expires_on: "2026-02-01", reviewer: "user:lee", decided_at: "2026-01-04T00:00:00Z",
  decision_reason: "Checked against the statement.", order_amount_minor: 10000, order_received_minor: 0, order_reported_minor: 8000,
  order_report_reference: "buyer-reference", order_report_code: "report-A", order_selection: 1, ...extra }, state)
const request = (state: string, extra: Record<string, unknown> = {}) => row("request-1", { ...base, reason: "Confirm the deposit for ORDER-1", requested_at: "2026-01-02T00:00:00Z",
  requested_by: "user:sam", ...extra }, state)
const report = row("report-A", { ...base, recorded_at: "2026-01-01T00:00:00Z", recorded_by: "user:sam", report_reference: "buyer-reference", reported_minor: 8000 })
const matched = { selected_credit_code: "A", selected_credit_by: "user:lee", selected_credit_at: "2026-01-02T00:00:00Z" }
type Rows = Partial<Record<"Receivable" | "BuyerReport" | "EvidenceRequest" | "BankCredit" | "CreditSource" | "AllocationProposal", CellRow[]>>

const cases: Record<string, Rows> = {
  "Paid": { Receivable: [order({ received_minor: 10000, reported_minor: 10000 })] },
  "Part paid": { Receivable: [order({ received_minor: 8000 })] },
  "Open": { Receivable: [order({ reported_minor: 0, report_reference: "" })] },
  "Missing evidence": { Receivable: [order()], BuyerReport: [report] },
  "Waiting for evidence": { Receivable: [order()], EvidenceRequest: [request("open")] },
  "Check statement": { Receivable: [order()], BankCredit: [credit("A")], CreditSource: [source("A")],
    EvidenceRequest: [request("resolved", { resolved_at: "2026-01-03T00:00:00Z", resolved_by: "user:lee", resolved_credit_code: "A" })] },
  "Multiple credits": { Receivable: [order()], BankCredit: [credit("A"), credit("B")], CreditSource: [source("A"), source("B")], EvidenceRequest: [request("open")] },
  "Ready for review": { Receivable: [order(matched)], BankCredit: [credit("A"), credit("B"), credit("C", "superseded"), credit("D", "current", { direction: "debit" })], CreditSource: [source("A"), source("B")] },
  "Awaiting decision": { Receivable: [order(matched)], BankCredit: [credit("A")], CreditSource: [source("A")], AllocationProposal: [proposal("pending")] },
  "Approved": { Receivable: [order(matched)], BankCredit: [credit("A")], CreditSource: [source("A")], AllocationProposal: [proposal("approved")] },
  "Declined": { Receivable: [order(matched)], BankCredit: [credit("A")], CreditSource: [source("A")], AllocationProposal: [proposal("declined")] },
  "Review required again": { Receivable: [order(matched)], BankCredit: [credit("A")], CreditSource: [source("A")], AllocationProposal: [proposal("approved", { expires_on: "2026-01-01" })] },
  "Conflicting requests": { Receivable: [order(matched)], BankCredit: [credit("A")], CreditSource: [source("A")], AllocationProposal: [proposal("pending"), { ...proposal("pending"), id: "proposal-2" }] },
}
const read = (rows: Rows, language: string, actor: string, roles: string[]): Promise<WorkList> => receivables.load({
  locale: language, actor, roles, practice: false, clock: { date: "2026-01-05", timezone: "UTC", asOf: "2026-01-05T00:00:00.000Z" },
  read: async type => rows[type.split(".")[1] as keyof Rows] ?? [],
} satisfies WorkContext)
const wording = (list: WorkList) => [list.empty, list.importHint ?? "", ...list.metrics.map(m => m.label), ...list.rows.flatMap(item => [
  item.status, item.reason, item.intake?.label ?? "", ...item.facts.map(f => f.label), ...item.highlights!.map(h => h.label), ...item.progress!.map(p => p.label),
  ...item.history.map(e => e.label), ...item.offers.flatMap(o => [o.label, o.consequence, o.field ?? ""]),
])].filter(Boolean)
const decisions = (list: WorkList) => list.rows.map(item => ({ id: item.id, tone: item.tone, attention: item.attention, contributions: item.contributions,
  facts: item.facts.map(f => f.id), offers: item.offers.map(o => [o.id, o.action, !!o.recovery, o.command("because the statement agrees")]) }))

test("every receivable state reads in Arabic and submits the same command as in English", async () => {
  for (const [status, rows] of Object.entries(cases)) for (const actor of ["user:sam", "user:lee"]) for (const roles of [["collector"], ["reviewer"], ["collector", "reviewer"]]) {
    const en = await read(rows, "en", actor, roles), ar = await read(rows, "ar", actor, roles)
    expect(en.rows[0]!.status).toBe(status)
    expect(wording(en).filter(isArabicText)).toEqual([])
    expect(wording(ar).filter(text => !isArabicText(text))).toEqual([])
    expect(decisions(ar)).toEqual(decisions(en))
  }
  expect(await receivables.refusalMessage!("receivables.self_review", "ar")).toMatch(/[\u0600-\u06ff]/)
  expect(await receivables.refusalMessage!("receivables.self_review")).toBe("You requested this allocation, so a different reviewer must decide it.")
  expect(await receivables.refusalMessage!("receivables.unknown", "ar")).toBeUndefined()
})

test("every import row explains itself in Arabic and records the same command as in English", async () => {
  const lines = ["order,NEW-1,Customer B,Main,USD,10.00,,,,,", "order,ORDER-1,Customer B,Main,USD,10.00,,,,,", "order,ORDER-1,Customer A,account-A,USD,100.00,,,,,",
    "order,NEW-2,Customer B,Main,JPY,10.50,,,,,", "order,NEW-3,Customer B,Main,USD,10.505,,,,,", "order,bad ref,Customer B,Main,USD,10.00,,,,,", "order,NEW-4,,,USD,10.00,,,,,",
    "order,NEW-5,Customer B,Main,dollars,10.00,,,,,", "order,NEW-6,Customer B", 'order,NEW-7,"Customer"B,Main,USD,10.00,,,,,', "refund,NEW-8,,,USD,10.00,,,,,",
    "report,MISSING,,,USD,10.00,DEP-1,,,,", "report,ORDER-1,,,USD,10.00,,,,,", "report,ORDER-1,,,EUR,10.00,DEP-1,,,,", "report,ORDER-1,,,USD,10.00,DEP-1,,,,", "report,ORDER-1,,,USD,10.00,DEP-1,,,,",
    "credit,ORDER-1,Customer A,account-A,USD,40.00,statement-A,bank-feed,2,2026-01-01,2026-01-01T09:00:00Z", "credit,ORDER-1,Customer A,account-A,USD,40.00,statement-A,bank-feed,1,2026-01-01,2026-01-01T09:00:00Z",
    "debit,ORDER-1,Customer A,account-A,USD,40.00,statement-Z,bank-feed,1,2026-01-01,2026-01-01T09:00:00Z", "credit,ORDER-1,Customer A,account-A,USD,40.00,statement-Y,bank-feed,1,2026-01-01,2026-01-01T09:00:00Z",
    "credit,ORDER-1,Customer A,account-A,USD,40.00,statement-X,bank-feed,1,2027-01-01,2027-01-01T09:00:00Z", "credit,ORDER-1,Customer A,account-A,USD,40.00,statement-W,bank-feed,x,2026-01-01,2026-01-01T09:00:00Z"]
  const rows: Rows = { Receivable: [order()], BankCredit: [credit("A")], CreditSource: [source("A")] }
  const plan = (language: string, roles: string[]) => planReceivables({ locale: language, actor: "user:sam", roles, practice: false,
    clock: { date: "2026-01-05", timezone: "UTC", asOf: "2026-01-05T00:00:00.000Z" }, read: async type => rows[type.split(".")[1] as keyof Rows] ?? [] },
    [csvHeader, ...lines].join("\n"), false)
  for (const roles of [["collector"], ["reviewer"], ["collector", "reviewer"]]) {
    const en = await plan("en", roles), ar = await plan("ar", roles)
    expect(en.filter(entry => isArabicText(entry.label + entry.reason + (entry.detail ?? "")))).toEqual([])
    expect(ar.filter(entry => !isArabicText(entry.label) || !isArabicText(entry.reason) || (entry.detail && !isArabicText(entry.detail)))).toEqual([])
    expect(ar.map(entry => [entry.status, entry.command])).toEqual(en.map(entry => [entry.status, entry.command]))
    expect(new Set(en.map(entry => entry.status)).size).toBeGreaterThan(1)
  }
})
