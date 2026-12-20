import type { CellRow, Command, Fact, Offer, WorkAdapter, WorkContext, WorkItem, WorkList } from "./work-items.ts"

type Row = CellRow
type Source = { credit: Row; source: Row }

export function usd(minor: number) {
  if (!Number.isSafeInteger(minor) || minor < 0) throw Error("Invalid USD balance")
  const fraction = minor % 100
  return "$" + String(Math.floor(minor / 100)).replace(/\B(?=(\d{3})+(?!\d))/g, ",") +
    (fraction ? "." + String(fraction).padStart(2, "0") : "")
}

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

function creditFact(label: string, credit: Row): Fact {
  return {
    label, reading: text(credit,"source_system") + " · " + statementVersion(credit),
    value: [usd(amount(credit,"amount_minor")),text(credit,"source_ref"),text(credit,"booking_date")].join(" · "),
  }
}

function person(actor: string) {
  return actor.replace(/^user:/,"")
}

function journal(reports: Row[], requests: Row[], credits: Row[], proposals: Row[], order: Row) {
  const events: { time: string; label: string; value: string }[] = []
  function add(row: Row, at: string, by: string, label: string, value: string) {
    const time = text(row, at)
    const display = time.replace("T", " ").replace(/:\d\d(?:\.\d+)?Z$/, " UTC")
    events.push({ time, label, value: value + " · " + person(text(row, by)) + " · " + display })
  }
  for (const report of reports)
    add(report, "recorded_at", "recorded_by", "Buyer report", usd(amount(report, "reported_minor")) + " · " + text(report, "report_reference"))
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
      usd(amount(credit, "amount_minor")) + " · " + evidenceLabel(credit))
    if (credit.state === "allocated")
      add(credit, "allocated_at", "allocated_by", "Allocated", usd(amount(credit, "allocated_amount_minor")) + " · " + evidenceLabel(credit))
  }
  if (order.values.selected_credit_by) add(order, "selected_credit_at", "selected_credit_by", "Credit matched",
    String(credits.find(c => c.values.credit_code === order.values.selected_credit_code)?.values.source_ref ?? "Statement entry"))
  for (const proposal of proposals) {
    add(proposal, "requested_at", "requested_by", "Review requested", usd(amount(proposal, "amount_minor")))
    if (proposal.state !== "pending")
      add(proposal, "decided_at", "reviewer", proposal.state === "declined" ? "Declined" : "Approved", text(proposal, "decision_reason"))
  }
  return events.sort((a,b) => b.time.localeCompare(a.time)).map(({label,value}) => ({label,value}))
}

function offer(name: string, label: string, consequence: string, ids: Command["ids"],
  input: Command["input"] = {}, id = name): Offer {
  const action = "receivables." + name
  return { id, action, label, consequence, command: () => ({ action, ids, input }) }
}

function reviewDecision(approved: boolean, ids: Command["ids"], consequence: string): Offer {
  const decision = approved ? "approved" : "declined"
  const action = "receivables.decide_allocation"
  return { action, id: decision, label: approved ? "Approve allocation" : "Decline", consequence,
    field: "Reason for decision", command: reason => {
      if (!reason.trim() || new TextEncoder().encode(reason).length > 120) throw Error("Enter a short decision reason")
      return { action, ids, input: { decision, reason: reason.trim() } }
    } }
}

function allocation(ids: Command["ids"], value: string, remaining: string) {
  return offer("apply_allocation", "Apply " + value, "Record " + value + " received and leave " + remaining + " outstanding.", ids)
}

const receivableMilestones = [
  { id:"order", label:"Order" },
  { id:"report", label:"Report" },
  { id:"evidence", label:"Evidence" },
  { id:"approval", label:"Approval" },
  { id:"allocation", label:"Allocation" },
]

function progress(row: WorkItem, current: string) {
  const index = receivableMilestones.findIndex(step => step.id === current)
  row.progress = receivableMilestones.map((step,position) => ({
    ...step,
    state:position === 0 || index < 0 || position < index ? "done" as const : position === index ? "current" as const : "upcoming" as const,
  }))
}

function summarize(context: WorkContext, order: Row, sources: Map<string,Row>, reports: Row[],
  requests: Row[], credits: Row[], proposals: Row[], today: string, expiry: string): WorkItem {
  const values = order.values, ref = text(order, "order_ref")
  const total = amount(order, "amount_minor"), received = amount(order, "received_minor")
  const reported = amount(order, "reported_minor"), due = total - received
  if (values.currency !== "USD" || !total || due < 0 || !/^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$/.test(order.id))
    throw Error("Inconsistent receivable")
  const pending = reported > received && due > 0
  const offers: Offer[] = []
  const facts: Fact[] = [
    { label: "Order value", value: usd(total) },
    { label: "Buyer reported", reading: "Buyer report · " + order.id, value: reported ? usd(reported) + " · " + text(order,"report_reference") : "No report" },
    { label: "Recorded received", value: usd(received), reading: "Receivable · " + order.id },
    { label: "Outstanding", value: usd(due) },
  ]
  const customer = text(order,"customer"), account = text(order,"account_ref")
  const row: WorkItem = {
    id: order.id, version: order.version, title: customer, amount: usd(due), attention: pending,
    highlights:[{id:"3",label:"Outstanding",value:usd(due)},{id:"2",label:"Recorded received",value:usd(received)}],
    contributions: { ordered: usd(total), ...(received ? {received:usd(received)} : {}), ...(due ? {outstanding:usd(due)} : {}) },
    owner: pending ? "Collector" : "", reason: !due ? "Paid in full." : "No unresolved deposit report.",
    status: !due ? "Paid" : received ? "Part paid" : "Open", tone: !due ? "emerald" : "indigo",
    facts, history: journal(reports,requests,credits,proposals,order), offers,
  }
  const evidence: Source[] = []
  for (const credit of credits) {
    const c = credit.values, source = sources.get(statementKey(credit))
    if (!source || c.source_version !== source.values.current_version || c.credit_code !== source.values.current_credit_code) continue
    if (credit.state === "allocated" && c.allocated_by === context.actor) {
      const completed = proposals.find(p => p.state === "applied" && p.values.proposal_code === c.allocated_proposal)
      if (completed) {
        const ids = { receivable: order.id, proposal: completed.id, source: source.id, credit: credit.id }
        offers.push({ ...offer("apply_allocation", "Retrieve receipt · " + evidenceLabel(credit), "Look up the committed allocation for " + evidenceLabel(credit) + ".",
          ids, {}, "receipt-" + credit.id), recovery: true })
      }
    }
    if (credit.state === "current" && c.direction === "credit" && c.currency === "USD" && c.customer === customer &&
        c.account_ref === account && amount(credit,"amount_minor") > 0)
      evidence.push({ credit, source })
  }
  if (!pending) {
    progress(row,due === 0 ? "" : "report")
    return row
  }
  const collector = context.roles.includes("collector"), reviewer = context.roles.includes("reviewer")
  const request = requests.find(r => r.state === "open")
  const eligible = request ? evidence : evidence.filter(({credit}) =>
    amount(credit,"amount_minor") <= Math.min(due, reported - received))
  const selected = eligible.find(pair => pair.credit.values.credit_code === values.selected_credit_code)
  row.tone = "amber"
  if (!eligible.length) {
    progress(row,"evidence")
    row.status = request ? "Waiting for evidence" : "Missing evidence"
    row.reason = credits.some(c => c.state === "current")
      ? "No current credit matches the customer, order, account, currency and available balance. Review the statement."
      : "The buyer reported a payment. A statement credit is required before the balance can change."
    if (request) {
      row.owner = "Reviewer"
      if (reviewer) row.intake = { action: "receivables.record_credit", label: "Import statement" }
    }
    if (collector && !request) {
      const code = "evidence-" + order.id + "-" + (requests.length + 1)
      offers.unshift(offer("request_evidence", "Request evidence", "Ask a reviewer for the supporting bank entry. The balance stays unchanged.",
        { receivable: order.id, request: code }, { request_code: code, reason: "Confirm the deposit for " + ref }))
    }
    return row
  }
  if (!selected || request) {
    progress(row,"evidence")
    row.status = eligible.length > 1 ? "Multiple credits" : "Check statement"
    row.owner = "Reviewer"
    row.reason = eligible.length > 1 ? "Several credits could match. Check each reference before choosing one."
      : "Compare the independent credit with the buyer’s report before requesting approval."
    for (const {credit,source} of eligible) {
      const value = usd(amount(credit,"amount_minor")), label = evidenceLabel(credit)
      facts.push(creditFact("Statement credit",credit))
      if (!reviewer) continue
      const pins = { source: source.id, credit: credit.id }
      offers.unshift(request
        ? offer("resolve_evidence_request", "Confirm evidence · " + label, "Close the evidence request using " + value + " on account " + account + ". No balance change.",
          { request: request.id, ...pins }, {}, "confirm-" + credit.id)
        : offer("choose_credit", "Match " + value + " · " + label, "Use this entry for the allocation preview. No balance change.",
          { receivable: order.id, ...pins }, {}, "match-" + credit.id))
    }
    return row
  }
  const { source, credit } = selected
  const minor = amount(credit,"amount_minor")
  const value = usd(minor), remaining = usd(due - minor)
  facts.push(creditFact("Matched credit",credit),
    { label: "Account", value: account }, { label: "If applied", value: usd(received + minor) + " received · " + remaining + " outstanding" })
  if (!today || !expiry) {
    progress(row,"approval")
    row.status = "Calendar unavailable"
    row.reason = "Refresh to check the business date before requesting, deciding or applying an allocation."
    return row
  }
  const current = proposals.filter(p => p.values.credit_code === credit.values.credit_code &&
    p.values.source_digest === credit.values.digest && p.values.order_received_minor === received &&
    p.values.order_reported_minor === reported && p.values.order_report_reference === values.report_reference &&
    p.values.order_report_code === values.report_code && p.values.order_selection === values.selection &&
    p.values.order_amount_minor === total && p.values.amount_minor === minor && text(p,"expires_on") >= today &&
    (p.state === "pending" || p.state === "approved"))
  if (current.length > 1) {
    progress(row,"approval")
    row.status = "Conflicting requests"
    row.reason = "Several active requests cover this credit. Review the case history before continuing."
    return row
  }
  const latest = current[0]
  const pins = { source: source.id, credit: credit.id }
  if (!latest) {
    progress(row,"approval")
    const last = proposals.toSorted((a,b) => text(a,"requested_at").localeCompare(text(b,"requested_at"))).at(-1)
    const declined = last?.state === "declined" && last.values.credit_code === credit.values.credit_code
    const stale = last && ["approved","pending"].includes(last.state)
    row.status = declined ? "Declined" : stale ? "Review required again" : "Ready for review"
    row.reason = declined ? "Review the reason before submitting a fresh request." :
      stale ? "The evidence changed or the request expired. Check the current credit and request a new decision." :
      "A different reviewer must approve this allocation. The balance is unchanged."
    if (reviewer) {
      for (const other of eligible) {
        if (other.credit.id === credit.id) continue
        const label = evidenceLabel(other.credit), alternative = usd(amount(other.credit,"amount_minor"))
        facts.push(creditFact("Other eligible credit",other.credit))
        offers.push(offer("choose_credit", "Match " + alternative + " · " + label,
          "Replace the current match with this entry. A new review is required. No balance change.",
          { receivable: order.id, source: other.source.id, credit: other.credit.id }, {}, "match-" + other.credit.id))
      }
    }
    if (collector) {
      const code = "proposal-" + order.id + "-" + (proposals.length + 1)
      offers.unshift(offer("propose_allocation", "Request approval", "Send the " + value + " allocation for independent review. The request expires after " + expiry + ".",
        { receivable: order.id, ...pins, proposal: code }, { proposal_code: code, amount_minor: minor, expires_on: expiry }))
    }
  } else {
    const requester = text(latest,"requested_by")
    facts.push({ label: "Requested by", value: person(requester) + " · Valid through " + text(latest,"expires_on") })
    if (latest.state === "approved") {
      progress(row,"allocation")
      row.status = "Approved"
      row.owner = requester
      row.reason = "Approved by " + person(text(latest,"reviewer")) + ". Only the requester can apply the payment."
      if (collector && requester === context.actor)
        offers.unshift(allocation({ receivable: order.id, proposal: latest.id, ...pins }, value, remaining))
    } else {
      progress(row,"approval")
      row.status = "Awaiting decision"
      row.owner = "Reviewer"
      row.reason = "Approval allows " + person(requester) + " to apply this exact credit. A decision alone leaves the balance unchanged."
      if (reviewer && requester !== context.actor) {
        const ids = { proposal: latest.id, receivable: order.id, ...pins }
        offers.unshift(reviewDecision(true, ids, row.reason), reviewDecision(false, ids, "Return the request to " + person(requester) + " without changing the balance."))
      }
    }
  }
  return row
}

const importedActions = ["open_receivable", "record_report", "record_credit", "correct_credit"] as const

export const receivables: WorkAdapter = {
  id: "receivables", namespace: "receivables", roles: ["collector","reviewer"],
  origins: { imports: importedActions },
  actions: [...importedActions,"request_evidence","resolve_evidence_request",
    "choose_credit","propose_allocation","decide_allocation","apply_allocation"].map(name => "receivables." + name),
  async load(context): Promise<WorkList> {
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
    let total = 0, received = 0
    const rows = orders.map(order => {
      const ref = text(order,"order_ref")
      total += amount(order,"amount_minor")
      received += amount(order,"received_minor")
      return summarize(context,order,statements,byReport(ref),byRequest(ref),byCredit(ref),byProposal(ref),today,expiry)
    }).sort((a,b) => Number(b.attention) - Number(a.attention) || a.id.localeCompare(b.id))
    return { rows, offers: [], empty: rows.length ? "No reported deposits need attention." : "Start with an order and a buyer report.",
      importHint: context.roles.includes("collector")
        ? "Start with orders, then add buyer reports. A report flags a discrepancy and leaves the balance unchanged."
        : orders.length ? "Add the bank statement, then open a reported payment to check the credit."
          : "Ask the collector to import the orders first. Refresh before adding your bank statement.",
      metrics: [{id:"ordered",label:"Order value",value:usd(total)}, {id:"received",label:"Received",value:usd(received)},
        {id:"outstanding",label:"Outstanding",value:usd(total - received)}] }
  },
}
