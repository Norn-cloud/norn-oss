import { dayLabel, isCurrency, money, moneyTotals, timestamp } from "./work-items.ts"
import type { CellRow, Command, Fact, Offer, RefusalStatus, WorkAdapter, WorkContext, WorkEvent, WorkItem, WorkList } from "./work-items.ts"
import { csvHeader } from "./receivables-import.ts"
import { fieldError } from "./work-form.ts"
import { personWord } from "./work-words.ts"
import { areaText, joined, type Say } from "./area-text.ts"
import type { messages } from "./receivables-ar.ts"

type Message = keyof typeof messages
type Speak = Say<Message>
const speaker = (language = "en") => areaText<Message>(language, () => import("./receivables-ar.ts"))

type Row = CellRow
type Source = { credit: Row; source: Row }

function currencyOf(row: Row) {
  const currency = row.values.currency
  if (!isCurrency(currency)) throw Error("Missing currency")
  return currency
}

const rowMoney = (row: Row, key: string) => money(amount(row, key), currencyOf(row))

function amount(row: Row, key: string) {
  const value = row.values[key]
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0 || value > 10000000000)
    throw Error("Missing amount")
  return value
}

function text(row: Row, key: string) {
  const value = row.values[key]
  if (typeof value !== "string" || !value.trim() || /[\u0000-\u001f\u007f]/.test(value)) throw Error("Missing field")
  return value
}

function grouped(rows: Row[]) {
  const groups = new Map<string, Row[]>()
  for (const row of rows) {
    const order = text(row, "order_ref")
    const group = groups.get(order) ?? []
    group.push(row)
    groups.set(order, group)
  }
  return (order: string) => groups.get(order) ?? []
}

function statementKey(row: Row) {
  return JSON.stringify([text(row, "source_system"), text(row, "source_ref")])
}

function statementVersion(credit: Row) {
  const version = credit.values.source_version
  if (typeof version !== "number" || !Number.isSafeInteger(version) || version < 1) throw Error("Missing statement version")
  return "v" + version
}

export function evidenceLabel(credit: Row) {
  return [text(credit,"source_system"), text(credit,"source_ref"), statementVersion(credit)].join(" · ")
}

function creditFacts(say: Speak, language: string, label: Message, credit: Row): Fact[] {
  const id = "credit:" + credit.id
  return [
    { id, label: say(label), value: rowMoney(credit,"amount_minor"), reading: text(credit,"source_system") + " · " + statementVersion(credit) },
    { id: id + ":reference", label: say("Statement reference"), value: text(credit,"source_ref") },
    { id: id + ":booked", label: say("Booking date"), value: dayLabel(text(credit,"booking_date"), language) },
  ]
}

function person(actor: string, context: WorkContext) {
  const handle = actor.replace(/^user:/,"")
  return context.assignees?.find(member => member.id === actor || member.id === handle)?.name ?? personWord(actor, context.names, context.locale)
}

const refusals: Readonly<Record<string, readonly [RefusalStatus, Message]>> = {
  missing_reference: ["invalid", "A required reference is missing. Check the source and try again."],
  not_eligible: ["refused", "This entry doesn’t match the order’s customer, account, currency, dates or remaining balance. Check the statement entry and the buyer’s report."],
  credit_not_current: ["stale", "The statement entry changed or was replaced. Refresh and review the current credit."],
  credit_used: ["stale", "This statement credit is already allocated. Refresh and choose a credit that is still available."],
  proposal_expired: ["stale", "The approval request expired. Review the current credit and request a new decision."],
  already_decided: ["stale", "This request was already decided. Refresh to see the decision."],
  not_approved: ["stale", "This allocation is not approved. Refresh and check the latest decision."],
  self_review: ["denied", "You requested this allocation, so a different reviewer must decide it."],
}
const refusal = (code: string) => code.startsWith("receivables.") ? refusals[code.slice(12)] : undefined

function journal(say: Speak, context: WorkContext, reports: Row[], requests: Row[], credits: Row[], proposals: Row[], order: Row) {
  const events: (WorkEvent & { time: string })[] = []
  function add(row: Row, at: string, by: string, label: Message, detail: string, paid = "") {
    const time = text(row, at)
    events.push({ time, label: say(label), value: detail, by: person(text(row, by), context), at: timestamp(time, context.locale), ...(paid ? { amount: joined(context.locale, paid) } : {}) })
  }
  for (const report of reports)
    add(report, "recorded_at", "recorded_by", "Buyer report", text(report, "report_reference"), money(amount(report, "reported_minor"), currencyOf(order)))
  for (const request of requests) {
    add(request, "requested_at", "requested_by", "Evidence requested", text(request, "reason"))
    if (request.state === "resolved") {
      const confirmed = credits.find(c => c.values.credit_code === request.values.resolved_credit_code)
      add(request, "resolved_at", "resolved_by", "Evidence confirmed",
        confirmed ? evidenceLabel(confirmed) : text(request, "resolved_reference"))
    }
  }
  for (const credit of credits) {
    add(credit, "recorded_at", "recorded_by", credit.state === "superseded" ? "Superseded entry" :
      credit.values.direction === "credit" ? "Statement credit" : "Statement debit",
      evidenceLabel(credit), rowMoney(credit, "amount_minor"))
    if (credit.state === "allocated")
      add(credit, "allocated_at", "allocated_by", "Allocated", evidenceLabel(credit), rowMoney(credit, "allocated_amount_minor"))
  }
  if (order.values.selected_credit_by) add(order, "selected_credit_at", "selected_credit_by", "Credit matched",
    String(credits.find(c => c.values.credit_code === order.values.selected_credit_code)?.values.source_ref ?? say("Statement entry")))
  for (const proposal of proposals) {
    add(proposal, "requested_at", "requested_by", "Review requested", say("Allocation"), money(amount(proposal, "amount_minor"), currencyOf(order)))
    if (proposal.state !== "pending")
      add(proposal, "decided_at", "reviewer", proposal.state === "declined" ? "Declined" : "Approved", text(proposal, "decision_reason"))
  }
  return events.sort((a,b) => b.time.localeCompare(a.time)).map(({time: _, ...event}) => event)
}

function offer(name: string, label: string, consequence: string, ids: Command["ids"],
  input: Command["input"] = {}, id = name): Offer {
  const action = "receivables." + name
  return { id, action, label, consequence, command: () => ({ action, ids, input }) }
}

function reviewDecision(say: Speak, approved: boolean, ids: Command["ids"], consequence: string): Offer {
  const decision = approved ? "approved" : "declined"
  const action = "receivables.decide_allocation"
  return { action, id: decision, label: say(approved ? "Approve allocation" : "Decline"), consequence,
    field: say("Reason for decision"), command: reason => {
      if (!reason.trim() || new TextEncoder().encode(reason).length > 120) throw fieldError(reason.trim() ? "shorten" : "enter", say("Reason for decision"), ...(reason.trim() ? ["bytes", "120"] as const : []))
      return { action, ids, input: { decision, reason: reason.trim() } }
    } }
}

function allocation(say: Speak, ids: Command["ids"], value: string, remaining: string) {
  return { ...offer("apply_allocation", say("Apply {amount}", { amount: value }), say("Record {amount} received and leave {remaining} outstanding.", { amount: value, remaining }), ids), once: true }
}

const receivableMilestones = [
  { id:"order", label:"Order" },
  { id:"report", label:"Report" },
  { id:"evidence", label:"Evidence" },
  { id:"approval", label:"Approval" },
  { id:"allocation", label:"Allocation" },
] as const

function progress(say: Speak, row: WorkItem, current: string) {
  const complete = current === "complete"
  const index = receivableMilestones.findIndex(step => step.id === current)
  if (!complete && index < 0) throw Error("Unknown receivable milestone")
  row.progress = receivableMilestones.map((step,position) => ({
    id:step.id, label:say(step.label),
    state:complete || position < index ? "done" as const : position === index ? "current" as const : "upcoming" as const,
  }))
}

function summarize(say: Speak, context: WorkContext, order: Row, sources: Map<string,Row>, reports: Row[],
  requests: Row[], credits: Row[], proposals: Row[], today: string, expiry: string): WorkItem {
  const values = order.values, ref = text(order, "order_ref")
  const total = amount(order, "amount_minor"), received = amount(order, "received_minor")
  const reported = amount(order, "reported_minor"), due = total - received
  const currency = values.currency
  if (!isCurrency(currency) || !total || due < 0 || !/^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$/.test(order.id))
    throw Error("Inconsistent receivable")
  const show = (minor: number) => money(minor, currency)
  const language = context.locale ?? "en"
  const pending = reported > received && due > 0
  const offers: Offer[] = []
  const facts: Fact[] = [
    { id: "ordered", label: say("Order value"), value: show(total), from: { how: "same", fields: ["amount_minor"] } },
    { id: "reported", label: say("Buyer reported"), reading: say("Buyer report · {record}", { record: order.id }), value: reported ? show(reported) : say("No report"), from: { how: "same", fields: ["reported_minor"] } },
    ...(reported ? [{ id: "report_reference", label: say("Report reference"), value: text(order,"report_reference"), from: { how: "same" as const, fields: ["report_reference"] } }] : []),
    { id: "received", label: say("Recorded received"), value: show(received), reading: say("Receivable · {record}", { record: order.id }), from: { how: "same", fields: ["received_minor"] } },
    { id: "outstanding", label: say("Outstanding"), value: show(due), from: { how: "minus", fields: ["amount_minor", "received_minor"] } },
  ]
  const customer = text(order,"customer"), account = text(order,"account_ref")
  const row: WorkItem = {
    id: order.id, version: order.version, title: customer, amount: show(due), attention: pending,
    highlights:[{id:"outstanding",label:say("Outstanding"),value:show(due),money:true},{id:"received",label:say("Recorded received"),value:show(received),money:true}],
    contributions: { ordered: show(total), ...(received ? {received:show(received)} : {}), ...(due ? {outstanding:show(due)} : {}) },
    owner: pending ? say("Collector") : "", reason: say(!due ? "Paid in full." : "No unresolved deposit report."),
    status: say(!due ? "Paid" : received ? "Part paid" : "Open"), tone: !due ? "emerald" : "indigo",
    facts, history: journal(say,context,reports,requests,credits,proposals,order), offers,
  }
  const evidence: Source[] = []
  for (const credit of credits) {
    const c = credit.values, source = sources.get(statementKey(credit))
    if (!source || c.source_version !== source.values.current_version || c.credit_code !== source.values.current_credit_code) continue
    if (credit.state === "allocated" && c.allocated_by === context.actor) {
      const completed = proposals.find(p => p.state === "applied" && p.values.proposal_code === c.allocated_proposal)
      if (completed) {
        const ids = { receivable: order.id, proposal: completed.id, source: source.id, credit: credit.id }
        offers.push({ ...offer("apply_allocation", say("Retrieve receipt · {reference}", { reference: text(credit,"source_ref") }), say("Look up the committed allocation for {evidence}.", { evidence: evidenceLabel(credit) }),
          ids, {}, "receipt-" + credit.id), recovery: true })
      }
    }
    if (credit.state === "current" && c.direction === "credit" && c.currency === currency && c.customer === customer &&
        c.account_ref === account && amount(credit,"amount_minor") > 0)
      evidence.push({ credit, source })
  }
  if (!pending) {
    progress(say,row,due === 0 ? "complete" : "report")
    return row
  }
  const collector = context.roles.includes("collector"), reviewer = context.roles.includes("reviewer")
  const request = requests.find(r => r.state === "open")
  const eligible = request ? evidence : evidence.filter(({credit}) =>
    amount(credit,"amount_minor") <= Math.min(due, reported - received))
  const selected = eligible.find(pair => pair.credit.values.credit_code === values.selected_credit_code)
  row.tone = "amber"
  if (!eligible.length) {
    progress(say,row,"evidence")
    row.status = say(request ? "Waiting for evidence" : "Missing evidence")
    row.reason = say(credits.some(c => c.state === "current")
      ? "No current credit matches the customer, order, account, currency and available balance. Review the statement."
      : "The buyer reported a payment. A statement credit is required before the balance can change.")
    if (request) {
      row.owner = say("Reviewer")
      if (reviewer) row.intake = { action: "receivables.record_credit", label: say("Import statement") }
    }
    if (collector && !request) {
      const code = "evidence-" + order.id + "-" + (requests.length + 1)
      offers.unshift(offer("request_evidence", say("Request evidence"), say("Ask a reviewer for the supporting bank entry. The balance stays unchanged."),
        { receivable: order.id, request: code }, { request_code: code, reason: "Confirm the deposit for " + ref }))
    }
    return row
  }
  if (!selected || request) {
    progress(say,row,"evidence")
    row.status = say(eligible.length > 1 ? "Multiple credits" : "Check statement")
    row.owner = say("Reviewer")
    row.reason = say(eligible.length > 1 ? "Several credits could match. Check each reference before choosing one."
      : "Compare the independent credit with the buyer’s report before requesting approval.")
    for (const {credit,source} of eligible) {
      const value = show(amount(credit,"amount_minor")), label = evidenceLabel(credit)
      facts.push(...creditFacts(say,language,"Statement credit",credit))
      if (!reviewer) continue
      const pins = { source: source.id, credit: credit.id }
      const reference = text(credit,"source_ref")
      offers.unshift(request
        ? offer("resolve_evidence_request", say("Confirm evidence · {reference}", { reference }), say("Close the evidence request using {amount} from {evidence} on account {account}. No balance change.", { amount: value, evidence: label, account }),
          { request: request.id, ...pins }, {}, "confirm-" + credit.id)
        : offer("choose_credit", say("Match {amount} · {reference}", { amount: value, reference }), say("Use {evidence} for the allocation preview. No balance change.", { evidence: label }),
          { receivable: order.id, ...pins }, {}, "match-" + credit.id))
    }
    return row
  }
  const { source, credit } = selected
  const minor = amount(credit,"amount_minor")
  const value = show(minor), remaining = show(due - minor)
  facts.push(...creditFacts(say,language,"Matched credit",credit), { id: "account", label: say("Account"), value: account },
    { id: "received_after", label: say("Received if applied"), value: show(received + minor) },
    { id: "outstanding_after", label: say("Outstanding if applied"), value: remaining })
  if (!today || !expiry) {
    progress(say,row,"approval")
    row.status = say("Calendar unavailable")
    row.reason = say("Refresh to check the business date before requesting, deciding or applying an allocation.")
    return row
  }
  const current = proposals.filter(p => p.values.credit_code === credit.values.credit_code &&
    p.values.source_digest === credit.values.digest && p.values.order_received_minor === received &&
    p.values.order_reported_minor === reported && p.values.order_report_reference === values.report_reference &&
    p.values.order_report_code === values.report_code && p.values.order_selection === values.selection &&
    p.values.order_amount_minor === total && p.values.amount_minor === minor && text(p,"expires_on") >= today &&
    (p.state === "pending" || p.state === "approved"))
  if (current.length > 1) {
    progress(say,row,"approval")
    row.status = say("Conflicting requests")
    row.reason = say("Several active requests cover this credit. Review the case history before continuing.")
    return row
  }
  const latest = current[0]
  const pins = { source: source.id, credit: credit.id }
  if (!latest) {
    progress(say,row,"approval")
    const last = proposals.toSorted((a,b) => text(a,"requested_at").localeCompare(text(b,"requested_at"))).at(-1)
    const declined = last?.state === "declined" && last.values.credit_code === credit.values.credit_code
    const stale = last && ["approved","pending"].includes(last.state)
    row.status = say(declined ? "Declined" : stale ? "Review required again" : "Ready for review")
    row.reason = say(declined ? "Review the reason before submitting a fresh request." :
      stale ? "The evidence changed or the request expired. Check the current credit and request a new decision." :
      "A different reviewer must approve this allocation. The balance is unchanged.")
    if (reviewer) {
      for (const other of eligible) {
        if (other.credit.id === credit.id) continue
        const label = evidenceLabel(other.credit), alternative = show(amount(other.credit,"amount_minor"))
        facts.push(...creditFacts(say,language,"Other eligible credit",other.credit))
        offers.push(offer("choose_credit", say("Match {amount} · {reference}", { amount: alternative, reference: text(other.credit,"source_ref") }),
          say("Replace the current match with {evidence}. A new review is required. No balance change.", { evidence: label }),
          { receivable: order.id, source: other.source.id, credit: other.credit.id }, {}, "match-" + other.credit.id))
      }
    }
    if (collector) {
      const code = "proposal-" + order.id + "-" + (proposals.length + 1)
      offers.unshift(offer("propose_allocation", say("Request approval"), say("Send the {amount} allocation for independent review. The request expires after {date}.", { amount: value, date: dayLabel(expiry, language) }),
        { receivable: order.id, ...pins, proposal: code }, { proposal_code: code, amount_minor: minor, expires_on: expiry }))
    }
  } else {
    const requester = text(latest,"requested_by")
    const requesterName = person(requester, context)
    facts.push({ id: "requested_by", label: say("Requested by"), value: requesterName },
      { id: "valid_through", label: say("Valid through"), value: dayLabel(text(latest,"expires_on"), language) })
    if (latest.state === "approved") {
      progress(say,row,"allocation")
      row.status = say("Approved")
      row.owner = requesterName
      row.reason = say("Approved by {person}. Only the requester can apply the payment.", { person: person(text(latest,"reviewer"), context) })
      if (collector && requester === context.actor)
        offers.unshift(allocation(say, { receivable: order.id, proposal: latest.id, ...pins }, value, remaining))
    } else {
      progress(say,row,"approval")
      row.status = say("Awaiting decision")
      row.owner = say("Reviewer")
      row.reason = say("Approval allows {person} to apply this exact credit. A decision alone leaves the balance unchanged.", { person: requesterName })
      if (reviewer && requester !== context.actor) {
        const ids = { proposal: latest.id, receivable: order.id, ...pins }
        offers.unshift(reviewDecision(say, true, ids, row.reason), reviewDecision(say, false, ids, say("Return the request to {person} without changing the balance.", { person: requesterName })))
      }
    }
  }
  return row
}

const importedActions = ["open_receivable", "record_report", "record_credit", "correct_credit"] as const
const totals = (sums: ReadonlyMap<string,number>) => sums.size ? moneyTotals(sums) : "—"

export const receivables: WorkAdapter = {
  id: "receivables", namespace: "receivables", roles: ["collector","reviewer"],
  origins: { imports: importedActions },
  actions: [...importedActions,"request_evidence","resolve_evidence_request",
    "choose_credit","propose_allocation","decide_allocation","apply_allocation"].map(name => "receivables." + name),
  async refusalMessage(code, language) {
    const message = refusal(code)?.[1]
    return message && (await speaker(language))(message)
  },
  refusalStatus: code => refusal(code)?.[0],
  async load(context): Promise<WorkList> {
    const say = await speaker(context.locale)
    const [orders, reports, requests, credits, sources, proposals] = await Promise.all([
      context.read("receivables.Receivable"), context.roles.includes("collector") ? context.read("receivables.BuyerReport") : [], context.read("receivables.EvidenceRequest"),
      context.read("receivables.BankCredit"), context.read("receivables.CreditSource"), context.read("receivables.AllocationProposal"),
    ])
    const statements = new Map(sources.map(s => [statementKey(s), s]))
    const byReport = grouped(reports), byRequest = grouped(requests), byCredit = grouped(credits), byProposal = grouped(proposals)
    const today = context.clock?.date ?? ""
    const through = new Date(today + "T00:00:00Z")
    if (today) through.setUTCDate(through.getUTCDate() + 7)
    const expiry = today ? through.toISOString().slice(0,10) : ""
    const ordered = new Map<string,number>(), paid = new Map<string,number>(), open = new Map<string,number>()
    const rows = orders.map(order => {
      const ref = text(order,"order_ref"), currency = currencyOf(order)
      const total = amount(order,"amount_minor"), received = amount(order,"received_minor")
      ordered.set(currency,(ordered.get(currency) ?? 0) + total)
      paid.set(currency,(paid.get(currency) ?? 0) + received)
      open.set(currency,(open.get(currency) ?? 0) + total - received)
      return summarize(say,context,order,statements,byReport(ref),byRequest(ref),byCredit(ref),byProposal(ref),today,expiry)
    }).sort((a,b) => Number(b.attention) - Number(a.attention) || a.id.localeCompare(b.id))
    return { rows, offers: [], empty: say(rows.length ? "No reported deposits need attention." : "Start with an order and a buyer report."),
      importHint: say(context.roles.includes("collector")
        ? "Start with orders, then add buyer reports. A report flags a discrepancy and leaves the balance unchanged."
        : orders.length ? "Add the bank statement, then open a reported payment to check the credit."
          : "Ask the collector to import the orders first. Refresh before adding your bank statement.") +
        " " + say("Header row · {columns}", { columns: csvHeader }),
      metrics: [{id:"ordered",label:say("Order value"),value:totals(ordered)}, {id:"received",label:say("Received"),value:totals(paid)},
        {id:"outstanding",label:say("Outstanding"),value:totals(open)}] }
  },
}
