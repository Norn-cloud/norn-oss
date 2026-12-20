import { expect, test } from "bun:test"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { businessClock } from "../scripts/work-identity.ts"
import { receivables } from "../exact/receivables.ts"
import type { CellRow, WorkContext } from "../exact/work-items.ts"

const orderRef = "ORDER-1"

function row(id: string, values: Record<string, unknown>, state = "current"): CellRow {
  return { id, version: 1, state, values }
}

function receivable(selected = "", selection = 0): CellRow {
  return row(orderRef, {
    order_ref: orderRef, customer: "Customer A", account_ref: "account-A", currency: "USD",
    amount_minor: 10000, received_minor: 0, reported_minor: 8000, report_reference: "buyer-reference",
    report_code: "report-A", status: "open", selection, selected_credit_code: selected,
    selected_credit_by: selected ? "user:operator-A" : "", selected_credit_at: "2026-01-02T00:00:00Z",
  })
}

function credit(code: string, ref: string, version: number, state = "current"): CellRow {
  return row(code, {
    credit_code: code, source_system: "bank-feed", source_ref: ref, source_version: version,
    digest: "digest-" + version, order_ref: orderRef, customer: "Customer A", account_ref: "account-A",
    currency: "USD", amount_minor: 4000, direction: "credit", booking_date: "2026-01-01",
    observed_at: "2026-01-01T00:00:00Z", recorded_at: `2026-01-0${version}T00:00:00Z`,
    recorded_by: "user:reviewer-A", status: state, allocated_to: "", allocated_by: "",
    allocated_proposal: "", allocated_amount_minor: 0, allocated_at: "2026-01-01T00:00:00Z",
  }, state)
}

function source(code: string, ref: string, version: number): CellRow {
  return row(ref, {
    source_system: "bank-feed", source_ref: ref, current_credit_code: code, current_version: version,
  })
}

function declinedProposal(code: string, selection: number): CellRow {
  return row("proposal-old", {
    proposal_code: "proposal-old", order_ref: orderRef, credit_code: code, source_system: "bank-feed",
    source_ref: "statement-A", source_version: 1, source_digest: "digest-1", amount_minor: 4000,
    definition_version: "1.0.0", requested_by: "user:operator-A", requested_at: "2026-01-03T00:00:00Z",
    expires_on: "2099-01-01", status: "declined", reviewer: "user:reviewer-A",
    decided_at: "2026-01-04T00:00:00Z", decision_reason: "Evidence did not match.", order_amount_minor: 10000,
    order_received_minor: 0, order_reported_minor: 8000, order_report_reference: "buyer-reference",
    order_report_code: "report-A", order_selection: selection,
  }, "declined")
}

function context(data: Record<string, CellRow[]>, roles = ["collector", "reviewer"]): WorkContext {
  return {
    actor: "user:reviewer-A", roles, practice: true,
    clock:{date:"2026-01-05",timezone:"UTC",asOf:"2026-01-05T00:00:00.000Z"},
    read: async objectType => data[objectType] ?? [],
  }
}

test("crossing business midnight after preflight cannot silently change the submitted terms", async () => {
  const page: WorkPage = {
    id:"receivables",title:"Receivables",size:12,source:"receivables.Receivable",definition:"a".repeat(64),accent:"indigo",
    bindings:[{ action:"receivables.propose_allocation",scope:"record",after:"record",roles:["collector"],
      ids:["receivable","source","credit","proposal"],inputs:[
        {name:"proposal_code",kind:"text"},{name:"amount_minor",kind:"int"},{name:"expires_on",kind:"date"},
      ] }],
  }
  const profile = { operations:true,principal:"user:reviewer-A",organization:{id:"office"},user:{id:"reviewer-A"},
    roles:["collector"],environmentId:"local",revision:"1",sessionPin:"current",practice:false,operationPages:[page],
    clock:businessClock("America/New_York",Date.parse("2028-03-01T04:59:59Z")) }
  const adapters = [receivables]
  const {pin} = workSession(profile,adapters)
  const data = context({
    "receivables.Receivable":[receivable("credit-A",3)],
    "receivables.BankCredit":[credit("credit-A","statement-A",1)],
    "receivables.CreditSource":[source("credit-A","statement-A",1)],
  })
  const requests:string[] = []
  const send:Send = async (path,init) => {
    if (path === "/api/me") return Response.json(profile)
    const route = new URL(path,"http://127.0.0.1").pathname
    if (init.method === "POST") {
      const body = JSON.parse(String(init.body))
      requests.push(route + " " + body.input.expires_on)
      return Response.json({ok:true})
    }
    const objectType = route.split("/").at(-1)!
    const records = (await data.read(objectType)).map(item => ({...item,objectType,scope:"office/local",
      withheld:false,withheldProperties:[],values:{...item.values,status:item.values.status ?? item.state}}))
    return Response.json({objectType,records,quarantineCount:0,next:null,total:{count:records.length,approximate:false}})
  }
  const queue = () => loadQueue(send,adapters,page.id,pin,orderRef,"",0,"all")
  const step = [page.id,pin,orderRef,"propose_allocation",""] as const
  const proposed = await prepareStep(send,adapters,...step,(await queue()).stamp)
  expect(proposed.status).toBe("ready")
  expect(requests).toEqual(["/api/host/v2/actions/receivables.propose_allocation/preflight 2028-03-07"])
  profile.clock = businessClock("America/New_York",Date.parse("2028-03-01T05:00:00Z"))
  expect((await submitStep(send,adapters,...step,proposed.proof)).status).toBe("stale")
  expect(requests).toHaveLength(1)
  const replacement = await prepareStep(send,adapters,...step,(await queue()).stamp)
  expect(replacement.status).toBe("ready")
  expect(replacement.proof).not.toBe(proposed.proof)
  expect(requests[1]).toBe("/api/host/v2/actions/receivables.propose_allocation/preflight 2028-03-08")
  expect(() => workSession({...profile,clock:{...profile.clock,date:"2028-02-29"}},adapters)).toThrow("Invalid business date")
})

test("a proposal is valid through the local expiry day and a fresh default never extends its terms", async () => {
  const prior = declinedProposal("credit-A", 3)
  const pending = row(prior.id, { ...prior.values, expires_on: "2028-02-29", status: "pending" }, "pending")
  const data = {
    "receivables.Receivable": [receivable("credit-A", 3)],
    "receivables.BankCredit": [credit("credit-A", "statement-A", 1)],
    "receivables.CreditSource": [source("credit-A", "statement-A", 1)],
    "receivables.AllocationProposal": [pending],
  }
  const work = context(data)
  const before = businessClock("America/New_York", Date.parse("2028-03-01T04:59:59Z"))
  const after = businessClock("America/New_York", Date.parse("2028-03-01T05:00:00Z"))
  expect(before.date).toBe("2028-02-29")
  expect(after.date).toBe("2028-03-01")
  const lastDay = (await receivables.load({ ...work, clock: before })).rows[0]!
  expect(lastDay.offers.map(offer => offer.id)).toContain("approved")
  expect(lastDay.facts.find(fact => fact.label === "Requested by")?.value).toContain("Valid through 2028-02-29")
  const nextDay = (await receivables.load({ ...work, clock: after })).rows[0]!
  expect(nextDay.status).toBe("Review required again")
  expect(nextDay.offers.map(offer => offer.id)).not.toContain("approved")
  expect(nextDay.offers.find(offer => offer.id === "propose_allocation")?.command("").input).toMatchObject({
    expires_on: "2028-03-08", proposal_code: "proposal-ORDER-1-2",
  })
  expect(pending.values.expires_on).toBe("2028-02-29")
  delete work.clock
  const unavailable = (await receivables.load(work)).rows[0]!
  expect(unavailable.status).toBe("Calendar unavailable")
  expect(unavailable.offers).toHaveLength(0)
})

test("confirmed evidence history keeps the exact superseded statement version after correction", async () => {
  const old = credit("credit-v1", "statement-A", 1, "superseded")
  const corrected = credit("credit-v2", "statement-A", 2)
  const request = row("request-A", {
    request_code: "request-A", order_ref: orderRef, requested_by: "user:operator-A",
    requested_at: "2026-01-02T00:00:00Z", reason: "Confirm deposit", customer: "Customer A",
    account_ref: "account-A", currency: "USD", status: "resolved", resolved_by: "user:reviewer-A",
    resolved_at: "2026-01-03T00:00:00Z", resolved_reference: "statement-A", resolved_credit_code: "credit-v1",
  }, "resolved")
  const result = await receivables.load(context({
    "receivables.Receivable": [receivable()], "receivables.EvidenceRequest": [request],
    "receivables.BankCredit": [old, corrected], "receivables.CreditSource": [source("credit-v2", "statement-A", 2)],
  }))

  const history = result.rows[0]!.history
  expect(history.find(event => event.label === "Evidence confirmed")?.value).toContain("bank-feed · statement-A · v1")
  expect(history.find(event => event.label === "Superseded entry")?.value).toContain("bank-feed · statement-A · v1")
  expect(history.find(event => event.label === "Statement credit")?.value).toContain("bank-feed · statement-A · v2")
})

test("a declined credit can be replaced by another eligible credit and gets a new review request", async () => {
  const first = credit("credit-A", "statement-A", 1)
  const second = credit("credit-B", "statement-B", 1)
  const declined = declinedProposal("credit-A", 3)
  const sources = [source("credit-A", "statement-A", 1), source("credit-B", "statement-B", 1)]
  const data = {
    "receivables.Receivable": [receivable("credit-A", 3)],
    "receivables.BankCredit": [first, second], "receivables.CreditSource": sources,
    "receivables.AllocationProposal": [declined],
  }
  const before = await receivables.load(context(data))
  const choice = before.rows[0]!.offers.find(offer => offer.action === "receivables.choose_credit" && offer.id === "match-credit-B")
  expect(choice).toBeDefined()
  expect(choice!.command("")).toMatchObject({
    action: "receivables.choose_credit", ids: { receivable: orderRef, source: "statement-B", credit: "credit-B" },
  })
  expect(before.rows[0]!.offers.some(offer => offer.action === "receivables.apply_allocation")).toBe(false)

  const after = await receivables.load(context({
    ...data, "receivables.Receivable": [receivable("credit-B", 4)],
  }))
  const proposal = after.rows[0]!.offers.find(offer => offer.action === "receivables.propose_allocation")
  expect(after.rows[0]!.status).toBe("Ready for review")
  expect(proposal?.command("").ids).toMatchObject({ receivable: orderRef, source: "statement-B", credit: "credit-B" })
  expect(proposal?.command("").input?.proposal_code).toBe("proposal-ORDER-1-2")
  expect(after.rows[0]!.offers.some(offer => offer.action === "receivables.apply_allocation")).toBe(false)
})
