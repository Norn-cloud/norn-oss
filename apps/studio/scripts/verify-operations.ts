import { domainPath } from "./work-sources.ts"
import { rejects } from "node:assert/strict"
import { existsSync } from "node:fs"
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { inflateRawSync } from "node:zlib"
import { runOperationsHost } from "./operations-host.ts"
import { copyDemo } from "./operations-copy.ts"
import { openReleases } from "./operations-release.ts"
import { cellWrites } from "./work-reveals.ts"
import { checkWorkRecovery } from "./check-work-recovery.ts"
import { checkStudioSession } from "./check-studio-session.ts"
import { admitWorkPage } from "./work-admission.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { receivables } from "../exact/receivables.ts"
import { cashCount } from "../exact/cash-count.ts"
import { loadQueue, prepareStep, submitStep, unavailableQueue } from "../exact/work-actions.ts"
import type { Send } from "../exact/work-session.ts"

type Identity = { cookie: string; revision: string; pin: string; principal: string }
type JsonRecord = Record<string, unknown>
type Host = Awaited<ReturnType<typeof runOperationsHost>>

const expires = new Date(Date.now() + 604800000).toISOString().slice(0,10)
const namespace = "operations-lab"
const environment = "dev"
const query = `orgId=${namespace}&environmentId=${environment}`
const source = domainPath(join(import.meta.dir,"../exact"),"receivables")
const users = [
  { id: "collector-one", name: "Collector", workspaceRoles: { [namespace]: ["collector", "reviewer", "cashier"] } },
  { id: "reviewer-two", name: "Reviewer", workspaceRoles: { [namespace]: ["reviewer", "supervisor"] } },
  { id: "independent", name: "Second reviewer", workspaceRoles: { [namespace]: ["reviewer"] } },
  { id: "delegate", name: "Second collector", workspaceRoles: { [namespace]: ["collector"] } },
  { id: "observer-three", name: "Observer", workspaceRoles: { [namespace]: ["outsider"] } },
]
const workspaces = [{ id: namespace, name: "Receivables verification", environmentId: environment, practice: true,
  sourcePaths: { receivables: source, treasury: domainPath(join(import.meta.dir,"../exact"),"cash-desk") } }]

function assert(condition: unknown, detail: string): asserts condition {
  if (!condition) throw Error(detail)
}

function object(value: unknown): value is JsonRecord {
  return value !== null && typeof value === "object" && !Array.isArray(value)
}

async function json(response: Response) {
  const value: unknown = await response.json()
  if (!object(value)) throw Error("Expected a JSON object")
  return value
}

function headers(host: string, extra: Record<string, string> = {}) {
  return { origin: host, "sec-fetch-site": "same-origin", ...extra }
}

let serial = 0

async function enterSample(host: string, id: string): Promise<Identity> {
  const result = await fetch(host + "/api/demo/actors/" + id, {
    method: "POST", headers: headers(host, { "content-type": "application/json" }), body: "{}",
  })
  const cookie = result.headers.get("set-cookie")?.split(";")[0]
  assert(result.ok && cookie, "Could not start the sample session")
  const initialProfile = await json(await fetch(host + "/api/me", { headers: { cookie } }))
  assert(typeof initialProfile.sessionPin === "string", "Missing activation session pin")
  const activated = await fetch(host + `/api/workspaces/${namespace}/activate`, {
    method: "POST",
    headers: headers(host, { cookie, "content-type": "application/json", "x-norn-session": initialProfile.sessionPin }),
    body: "{}",
  })
  assert(activated.ok, `Could not activate ${namespace}`)
  const profile = await json(await fetch(host + "/api/me", { headers: { cookie } }))
  assert(typeof profile.revision === "string" && typeof profile.sessionPin === "string", "Missing action pins")
  assert(typeof profile.principal === "string" && profile.principal, "Missing signed principal")
  return { cookie, revision: profile.revision, pin: profile.sessionPin, principal: profile.principal }
}

async function action(host: string, identity: Identity, name: string, ids: Record<string, string>, input: JsonRecord) {
  const id = name.includes(".") ? name : "receivables." + name
  const response = await fetch(host + "/api/host/v2/actions/" + id + "?" + query, {
    method: "POST",
    headers: headers(host, {
      cookie: identity.cookie,
      "content-type": "application/json",
      "x-norn-revision": identity.revision,
      "x-norn-session": identity.pin,
    }),
    body: JSON.stringify({ ids, input, idempotencyKey: `verify-${name}-${++serial}` }),
  })
  return { response, value: await json(response) }
}

async function expectRefusal(host: string, identity: Identity, name: string, ids: Record<string, string>, input: JsonRecord, code: string) {
  const { response, value } = await action(host, identity, name, ids, input)
  assert(!response.ok && (object(value.refusal) ? value.refusal.code : value.code) === code,
    `${name} expected ${code}, got ${response.status} ${object(value.refusal) ? value.refusal.code : value.code}`)
}

async function read(host: string, identity: Identity, type: string, key: string) {
  const response = await fetch(`${host}/api/host/v1/objects/receivables.${type}/${encodeURIComponent(key)}?${query}`, {
    headers: { cookie: identity.cookie },
  })
  return { response, value: await json(response) }
}

async function open(host: string, actor: Identity, order: string, amount: number) {
  const result = await action(host, actor, "open_receivable", { receivable: order }, {
    order_ref: order, customer: "Northwind Trading", account_ref: "account-usd-1", currency: "USD", amount_minor: amount,
  })
  assert(result.response.ok, "Could not open the receivable")
}

async function addCredit(host: string, actor: Identity, order: string, code: string, reference: string, amount: number,
  currency = "USD", account = "account-usd-1", direction = "credit", customer = "Northwind Trading") {
  const result = await action(host, actor, "record_credit", { credit: code, source: reference }, {
    credit_code: code,
    source_system: "statement-file",
    source_ref: reference,
    source_version: 1,
    digest: "sha256:0123456789abcdef",
    order_ref: order,
    customer,
    account_ref: account,
    direction,
    amount_minor: amount,
    currency,
    booking_date: "2026-12-17",
    observed_at: "2026-12-17T12:00:00Z",
  })
  assert(result.response.ok, "Could not record the bank entry")
}

async function report(host: string, actor: Identity, order: string, code: string, amount: number, reference: string) {
  const result = await action(host, actor, "record_report", { receivable: order, report: code }, {
    report_code: code, reported_minor: amount, report_reference: reference,
  })
  assert(result.response.ok, "Could not record the buyer report")
}

async function propose(host: string, actor: Identity, order: string, credit: string, sourceId: string, code: string, amount: number) {
  const result = await action(host, actor, "propose_allocation", {
    receivable: order, credit, source: sourceId, proposal: code,
  }, { proposal_code: code, amount_minor: amount, expires_on: expires })
  assert(result.response.ok, "Could not propose the allocation")
}

async function decide(host: string, actor: Identity, order: string, credit: string, sourceId: string, proposalId: string) {
  const result = await action(host, actor, "decide_allocation", {
    proposal: proposalId, receivable: order, credit, source: sourceId,
  }, { decision: "approved", reason: "The source and amount match the requested order" })
  assert(result.response.ok, "Could not approve the allocation")
}

async function allocationAttempt(host: string, who: Identity, order: string, mode: "lose-request" | "lose-response" | "recover") {
  let committed = ""
  let submissions = 0
  const send: Send = async (path, init) => {
    const target = path.startsWith("/api/host/v2/actions/receivables.apply_allocation?")
    if (target) {
      submissions++
      if (mode === "lose-request") throw Error("Delivery interrupted")
    }
    const result = await fetch(host + path, { ...init, headers: { ...init.headers, cookie: who.cookie, origin: host } })
    if (target && mode === "lose-response") {
      const body = await json(result)
      assert(result.ok && typeof body.receiptHash === "string", "The interrupted allocation did not commit")
      committed = body.receiptHash
      throw Error("Delivery interrupted after commit")
    }
    return result
  }
  const { workPin } = await studioIdentity(send)
  const board = await loadQueue(send, adapters, "receivables", workPin, order, "", 0, "attention")
  const offer = board.offers.find(o => mode === "recover" ? o.recovery : o.id === "apply_allocation")
  assert(offer, "No permitted allocation or recovery step")
  const input = ["receivables", workPin, order, offer.id, ""] as const
  const check = await prepareStep(send, adapters, ...input, board.stamp)
  assert(check.status === "ready" && check.proof, "Could not preflight the allocation")
  const outcome = await submitStep(send, adapters, ...input, check.proof)
  assert(submissions === 1, "The client submitted a logical step more than once")
  if (mode === "recover") {
    assert(outcome.status === "confirmed" && outcome.receipt, "Recovery did not return a receipt")
    return outcome.receipt
  }
  assert(outcome.status === "unknown" && !outcome.receipt, "An interrupted reply looked definitive")
  return committed
}

async function invalidCredits(host: string, collector: Identity, reviewer: Identity) {
  const order = "ORD-1048"
  await open(host, collector, order, 1000000)
  await report(host, collector, order, "report-1048", 500000, "Deposit 1048")
  const cases = [
    ["debit", 500000, "USD", "account-usd-1", "debit", "Northwind Trading"],
    ["currency", 500000, "EUR", "account-usd-1", "credit", "Northwind Trading"],
    ["account", 500000, "USD", "other", "credit", "Northwind Trading"],
    ["party", 500000, "USD", "account-usd-1", "credit", "Another buyer"],
    ["above-report", 500001, "USD", "account-usd-1", "credit", "Northwind Trading"],
    ["above-order", 1000001, "USD", "account-usd-1", "credit", "Northwind Trading"],
  ] as const
  for (const [label, amount, currency, account, direction, customer] of cases) {
    const credit = "invalid-" + label, source = "statement-" + label
    await addCredit(host, reviewer, order, credit, source, amount, currency, account, direction, customer)
    await expectRefusal(host, reviewer, "choose_credit", { receivable: order, credit, source }, {}, "receivables.not_eligible")
  }
  const row = await read(host, collector, "Receivable", order)
  assert(object(row.value.values) && row.value.values.received_minor === 0, "Ineligible credit changed the balance")
}

async function splitPayment(host: string, collector: Identity, reviewer: Identity) {
  const order = "ORD-1049"
  await open(host, collector, order, 4820000)
  await report(host, collector, order, "report-1049", 2000000, "Split payment")
  const receipts = new Set<string>()
  let expected = 0
  for (const [part, amount] of [["a", 1234567], ["b", 765433]] as const) {
    const source = "statement-1049-" + part, credit = "credit-1049-" + part, proposal = "proposal-1049-" + part
    const pins = { receivable: order, source, credit }
    await addCredit(host, reviewer, order, credit, source, amount)
    assert((await action(host, reviewer, "choose_credit", pins, {})).response.ok, "Could not match an independent credit")
    await expectRefusal(host, collector, "propose_allocation", { ...pins, proposal: proposal + "-expired" },
      { proposal_code: proposal + "-expired", amount_minor: amount, expires_on: "2000-01-01" }, "receivables.not_eligible")
    await propose(host, collector, order, credit, source, proposal, amount)
    await decide(host, reviewer, order, credit, source, proposal)
    const result = await action(host, collector, "apply_allocation", { ...pins, proposal }, {})
    assert(result.response.ok && typeof result.value.receiptHash === "string", "A partial allocation was refused")
    receipts.add(result.value.receiptHash)
    expected += amount
    const row = (await read(host, collector, "Receivable", order)).value.values
    assert(object(row) && row.received_minor === expected && row.status === "part_paid", "Incorrect cumulative receipt")
  }
  assert(receipts.size === 2 && 4820000 - expected === 2820000, "The order should have two receipts and an outstanding balance")
}

async function checkShift(host: string, cashier: Identity, supervisor: Identity) {
  const accepted = async (actor: Identity, name: string, ids: Record<string,string>, input: JsonRecord) => {
    const result = await action(host, actor, "treasury." + name, ids, input)
    assert(result.response.ok, "Could not record " + name + " " + JSON.stringify(result.value.refusal ?? result.value.code))
  }
  const reserve = cellWrites()
  const finish = reserve("first",false)
  assert(finish && !reserve("first",true),"A reveal overlapped a pending write.")
  finish()
  const release = reserve("first",true)
  assert(release && !reserve("first",false) && !reserve("first",true),"Concurrent disclosure.")
  release()
  const reveal = (actor:Identity, account:string, version?:number) =>
    fetch(host + "/api/host/v1/objects/treasury.CashAccount/" + account + "/reveal?" + query,{
      method:"POST",headers:headers(host,{cookie:actor.cookie,"content-type":"application/json",
        "x-norn-session":actor.pin,"x-norn-revision":actor.revision,...(version ? {"if-match":'"' + version + '"'} : {})}),
      body:JSON.stringify({property:"expected_balance",expectedVersion:version,purpose:"Review submitted count",idempotencyKey:"reveal-"+account}),
    })
  for (const account of ["front", "rear"]) {
    await accepted(supervisor, "register_account", {account}, {
      assigned_cashier_id: cashier.principal, currency:"USD", account_kind:"cash_till", resource_code: account,
    })
    await accepted(supervisor, "open_shift", {account}, {expected_balance:"300.00",previous_shift:0})
    const count = account + "-1"
    const handoff = {account,count}
    await expectRefusal(host, cashier, "treasury.submit_count", handoff,
      {counted_amount:"299.99",shift_number:2}, "treasury.stale_count")
    await accepted(cashier, "submit_count", handoff, {counted_amount:"299.99",shift_number:1})
    await expectRefusal(host, cashier, "treasury.submit_count", {account,count:count+"-again"},
      {counted_amount:"299.99",shift_number:1}, "treasury.shift_not_open")
    assert((await reveal(supervisor,account)).status === 400,"Missing reveal version.")
    assert((await reveal(supervisor,account,2)).status === 412,"Stale reveal version.")
    assert((await reveal(cashier,account,3)).status === 403,"Cashier saw the protected value.")
    const current = await reveal(supervisor,account,3)
    const result = await json(current)
    assert(current.ok && object(result.receipt) && result.receipt.version === 3,"Wrong disclosure receipt.")
    const review = { ...handoff, review: "review-" + count, variance: "difference-" + count }
    await expectRefusal(host, cashier, "treasury.reconcile_count", review, {}, "action.permission_denied")
    await accepted(supervisor, "reconcile_count", review, {})
  }
  const account = "front"
  await expectRefusal(host, supervisor, "treasury.close_shift", {account,review:"review-rear-1"}, {}, "treasury.stale_count")
  await accepted(supervisor, "close_shift", {account,review:"review-front-1"}, {})
  await expectRefusal(host, supervisor, "treasury.open_shift", {account},
    {expected_balance:"300.00",previous_shift:0}, "treasury.stale_count")
  await accepted(supervisor, "open_shift", {account}, {expected_balance:"300.00",previous_shift:1})
  await expectRefusal(host, cashier, "treasury.submit_count", {account,count:"front-2"},
    {counted_amount:"299.99",shift_number:1}, "treasury.stale_count")
}

async function follow(host: string, who: Identity, path: string, origin = host) {
  const search = new URLSearchParams({ orgId: namespace, environmentId: environment, session: who.pin, revision: who.revision })
  const socket = new WebSocket(host.replace("http:", "ws:") + "/api/host/v1/subscribe?" + search, {
    headers: { cookie: who.cookie, origin }, protocols: ["norn.live.v2", "norn.live.v1"],
  } as unknown as string[])
  socket.binaryType = "arraybuffer"
  const texts: string[] = []
  let ended: number | null = null
  let wake = () => {}
  socket.onmessage = ({ data }) => {
    texts.push(typeof data === "string" ? data : inflateRawSync(data as ArrayBuffer).toString())
    wake()
  }
  socket.onclose = ({ code }) => { ended = code; wake() }
  socket.onopen = () => socket.send(JSON.stringify({ type: "subscribe", id: "s1", path: path + "?" + query }))
  const until = async (seen: () => boolean, detail: string) => {
    const limit = Date.now() + 15_000
    while (!seen()) {
      assert(Date.now() < limit, detail)
      await new Promise<void>(done => { wake = done; setTimeout(done, 100) })
    }
  }
  const caughtUp = () => socket.send(JSON.stringify({ type: "catchUp", id: "c1" }))
  const answers = () => texts.filter(text => (JSON.parse(text) as { type?: unknown }).type !== "access")
  return { texts, answers, until, caughtUp, ended: () => ended, close: () => socket.close() }
}

async function checkLive(host: string, collector: Identity, reviewer: Identity, delegate: Identity, outsider: Identity) {
  const order = "ORD-LIVE", path = "/v1/objects/receivables.Receivable/" + order
  await open(host, collector, order, 1000000)
  const [watcher, author, rotated, denied, unlisted, foreign] = await Promise.all([
    follow(host, reviewer, path), follow(host, collector, path), follow(host, delegate, path), follow(host, outsider, path),
    follow(host, reviewer, "/v1/history"), follow(host, reviewer, path, "http://elsewhere.test"),
  ])
  await watcher.until(() => watcher.answers().length > 0, "A reader received no first answer")
  await author.until(() => author.answers().length > 0, "An author received no first answer")
  await rotated.until(() => rotated.answers().length > 0, "A second reader received no first answer")
  await denied.until(() => denied.answers().length > 0, "An ungranted reader received no refusal")
  await unlisted.until(() => unlisted.texts.length > 0, "An unlisted read was not refused")
  await foreign.until(() => foreign.ended() !== null, "Another origin opened a live connection")
  const refusedOnly = () => denied.answers().every(text => text.includes('"status":403')) &&
    denied.texts.every(text => !text.includes('"values"') && !text.includes(order))
  assert(refusedOnly(), "An ungranted reader received a record")
  assert(unlisted.texts.every(text => text.includes('"live.not_subscribable"')), "The gateway followed an unlisted read")
  assert(foreign.texts.length === 0, "Another origin received an answer")
  const next = await fetch(host + "/api/workspaces/" + namespace + "/activate", {
    method: "POST", headers: headers(host, { cookie: delegate.cookie, "content-type": "application/json", "x-norn-session": delegate.pin }), body: "{}",
  })
  assert(next.ok, "Could not rotate a followed session")
  await new Promise(done => setTimeout(done, 1_100))
  const seen = rotated.texts.length
  await report(host, collector, order, "report-live-v1", 500000, "PO-7790 deposit")
  author.caughtUp()
  const shows = (text: string) => text.includes("report-live-v1") || text.includes("500000")
  await watcher.until(() => watcher.texts.some(shows), "Another person's change did not arrive")
  await author.until(() => author.texts.some(text => text.includes('"type":"caughtUp"')), "An author was never told they are caught up")
  const told = author.texts.findIndex(text => text.includes('"type":"caughtUp"'))
  assert(author.texts.slice(0, told).some(shows), "An author was caught up before their own change arrived")
  await rotated.until(() => rotated.ended() !== null, "A rotated session kept its live connection")
  assert(rotated.ended() === 4401 && rotated.texts.length === seen, "A rotated session received another person's change")
  assert(refusedOnly(), "An ungranted reader received a later change")
  for (const connection of [watcher, author, denied, unlisted]) connection.close()
}

async function checkAccess(host: string, outsider: Identity, member: Identity, order: string) {
  const send = (who: Identity): Send => (path, init) => fetch(host + path, {
    ...init, headers: { ...init.headers, cookie: who.cookie, origin: host },
  })
  const denied = send(outsider)
  const profile = await studioIdentity(denied)
  assert(profile.workApps.length === 0, "An unrelated identity saw the application")
  const inaccessible = await loadQueue(denied, adapters, "receivables", profile.workPin, order, "", 0, "all").catch(unavailableQueue)
  assert(!inaccessible.available && !inaccessible.metrics.length && !inaccessible.detail.length && !inaccessible.rows.length &&
    !inaccessible.offers.length, "A denied deep link exposed a record or total")
  const signed = send(member)
  const { workPin } = await studioIdentity(signed)
  let rotated = false
  const rotate: Send = async (path, init) => {
    const result = await signed(path, init)
    if (!rotated && path.includes("objects/receivables.Receivable?")) {
      rotated = true
      const next = await signed("/api/workspaces/" + namespace + "/activate", {
        method:"POST", headers:{"x-norn-session":member.pin,"content-type":"application/json"}, body:"{}",
      })
      assert(next.ok, "Could not rotate the workspace while loading a record")
    }
    return result
  }
  const late = await loadQueue(rotate, adapters, "receivables", workPin, order, "", 0, "all").catch(unavailableQueue)
  assert(rotated && !late.available && !late.metrics.length && !late.detail.length && !late.rows.length &&
    !late.offers.length, "A late response exposed state after changing the session")
  const old = await action(host, member, "request_evidence", { receivable:order, request:"stale" }, {request_code:"stale",reason:"Follow up"})
  assert(old.response.status === 409, "A stale session submitted an action")
  for (const endpoint of ["inbox","decisions","runs","history"]) {
    const response = await signed("/api/host/v1/" + endpoint + "?" + query, {})
    assert(response.status === 404, "Unexpected gateway access to " + endpoint)
  }
}

async function verify() {
  const run = await mkdtemp(join(tmpdir(), "receivables-"))
  const home = join(run, "host")
  const assets = join(run, "assets")
  await mkdir(assets, { mode: 0o700 })
  await writeFile(join(assets, "index.html"), "<!doctype html><title>Receivables verification</title>", { mode: 0o600 })
  const pages = [receivables, cashCount].map(app => admitWorkPage(join(import.meta.dir, "../exact"), app).projection)
  const configuration = { home, assets, port: 0, pages: () => pages, revision: () => "operations-verification-1", users, workspaces,
    identity: { kind: "sample" as const } }
  const activeHosts: Host[] = []
  const startHost = async () => {
    const host = await runOperationsHost(configuration)
    activeHosts.push(host)
    return host
  }
  const stopHost = async (host: Host) => {
    activeHosts.splice(activeHosts.indexOf(host), 1)
    await host.close()
  }
  try {
    await checkStudioSession(configuration)
    let host = await startHost()
    const collector = await enterSample(host.url, "collector-one")
    const reviewer = await enterSample(host.url, "reviewer-two")
    const independent = await enterSample(host.url, "independent")
    const delegate = await enterSample(host.url, "delegate")
    const outsider = await enterSample(host.url, "observer-three")

    await expectRefusal(host.url, collector, "open_receivable", { receivable:"invalid" }, {
      order_ref:"invalid", customer:"   ", account_ref:"Main", currency:"USD", amount_minor:100,
    }, "receivables.missing_reference")
    const order = "ORD-1045"
    const credit = "credit-ORD-1045-v1"
    const sourceId = "statement-1045"
    const proposalId = "proposal-ORD-1045-v1"
    await open(host.url, collector, order, 4820000)
    await report(host.url, collector, order, "report-1045-v1", 2000000, "PO-7781 deposit")
    const request = await action(host.url, collector, "request_evidence", { receivable: order, request: "request-1045-v1" }, {
      request_code: "request-1045-v1", reason: "Confirm the reported bank credit",
    })
    assert(request.response.ok, "Could not persist an evidence request")
    await addCredit(host.url, reviewer, order, credit, "statement-1045", 2000000)
    const selection = await action(host.url, reviewer, "choose_credit", { receivable: order, credit, source: sourceId }, {})
    assert(selection.response.ok, "Could not select the current bank entry")
    const resolvedRequest = await action(host.url, reviewer, "resolve_evidence_request", {
      request: "request-1045-v1", credit, source: sourceId,
    }, {})
    assert(resolvedRequest.response.ok, "Could not resolve the evidence request")
    await propose(host.url, collector, order, credit, sourceId, proposalId, 2000000)
    await expectRefusal(host.url, collector, "decide_allocation", { proposal: proposalId, receivable: order, credit, source: sourceId }, {
      decision: "approved", reason: "Self-review should fail",
    }, "action.permission_denied")
    await decide(host.url, reviewer, order, credit, sourceId, proposalId)
    await expectRefusal(host.url, delegate, "apply_allocation", { receivable: order, proposal: proposalId, source: sourceId, credit }, {},
      "receivables.not_approved")
    await allocationAttempt(host.url, collector, order, "lose-request")
    const uncommitted = await read(host.url, collector, "Receivable", order)
    assert(object(uncommitted.value.values) && uncommitted.value.values.received_minor === 0, "The undelivered request changed the balance")
    const receipt = await allocationAttempt(host.url, collector, order, "lose-response")
    assert(/^sha256:[0-9a-f]{64}$/.test(receipt), "No durable receipt returned by the host")
    await expectRefusal(host.url, collector, "apply_allocation", { receivable: order, proposal: proposalId, source: sourceId, credit }, {},
      "receivables.not_approved")

    const receivable = await read(host.url, collector, "Receivable", order)
    const recordedCredit = await read(host.url, collector, "BankCredit", credit)
    const proposal = await read(host.url, collector, "AllocationProposal", proposalId)
    const evidenceRequest = await read(host.url, collector, "EvidenceRequest", "request-1045-v1")
    assert(receivable.response.ok && object(receivable.value.values) && receivable.value.values.received_minor === 2000000 &&
      receivable.value.values.status === "part_paid", "Partial receipt state is incorrect")
    assert(recordedCredit.response.ok && object(recordedCredit.value.values) &&
      recordedCredit.value.values.allocated_by === collector.principal &&
      recordedCredit.value.values.allocated_proposal === proposalId && recordedCredit.value.values.allocated_amount_minor === 2000000,
      "Allocation history is incomplete")
    assert(proposal.response.ok && object(proposal.value.values) && proposal.value.values.status === "applied" &&
      proposal.value.values.reviewer === reviewer.principal, "Decision history is incomplete")
    assert(evidenceRequest.response.ok && object(evidenceRequest.value.values) && evidenceRequest.value.values.status === "resolved",
      "The durable evidence request was not resolved")
    const privateRead = await read(host.url, outsider, "Receivable", order)
    assert(privateRead.response.status === 403, "An ungranted identity read a receivable")

    const staleOrder = "ORD-1046", staleCredit = "credit-ORD-1046-v1", staleSource = "statement-1046", staleProposal = "proposal-ORD-1046-v1"
    await open(host.url, collector, staleOrder, 1000000)
    await report(host.url, collector, staleOrder, "report-1046-v1", 500000, "PO-7782 deposit")
    await addCredit(host.url, reviewer, staleOrder, staleCredit, "statement-1046", 500000)
    assert((await action(host.url, reviewer, "choose_credit", { receivable: staleOrder, credit: staleCredit, source: staleSource }, {})).response.ok,
      "Could not select the stale-test credit")
    await propose(host.url, collector, staleOrder, staleCredit, staleSource, staleProposal, 500000)
    await decide(host.url, reviewer, staleOrder, staleCredit, staleSource, staleProposal)
    await report(host.url, collector, staleOrder, "report-1046-v2", 500000, "PO-7782 revised deposit")
    await expectRefusal(host.url, collector, "apply_allocation", {
      receivable: staleOrder, proposal: staleProposal, source: staleSource, credit: staleCredit,
    }, {}, "receivables.not_approved")
    const staleRead = await read(host.url, collector, "Receivable", staleOrder)
    assert(object(staleRead.value.values) && staleRead.value.values.received_minor === 0, "A stale approved offer changed the balance")

    const conflictOrder = "ORD-1047"
    await open(host.url, collector, conflictOrder, 1000000)
    await report(host.url, collector, conflictOrder, "report-1047-v1", 500000, "PO-7783 deposit")
    await addCredit(host.url, reviewer, conflictOrder, "credit-1047-a", "statement-1047-a", 500000)
    await addCredit(host.url, reviewer, conflictOrder, "credit-1047-b", "statement-1047-b", 500000)
    await expectRefusal(host.url, collector, "propose_allocation", {
      receivable: conflictOrder, credit: "credit-1047-a", source: "statement-1047-a", proposal: "proposal-1047-before-match",
    }, { proposal_code: "proposal-1047-before-match", amount_minor: 500000, expires_on: expires }, "receivables.not_eligible")
    const details = { receivable: conflictOrder, credit: "credit-1047-a", source: "statement-1047-a" }
    const resolved = await action(host.url, reviewer, "choose_credit", {
      receivable: conflictOrder, credit: "credit-1047-a", source: "statement-1047-a",
    }, {})
    assert(resolved.response.ok, "A reviewer could not explicitly select one conflicting source")
    await propose(host.url, collector, conflictOrder, "credit-1047-a", "statement-1047-a", "proposal-1047-resolved", 500000)

    const contest = { ...details, proposal: "proposal-1047-resolved" }
    const decisions = await Promise.all([
      action(host.url,reviewer,"decide_allocation",contest,{decision:"approved",reason:"Matched deposit"}),
      action(host.url,independent,"decide_allocation",contest,{decision:"declined",reason:"Check statement"}),
    ])
    const winner = decisions.findIndex(item => item.response.ok)
    assert(winner >= 0 && decisions.filter(item => item.response.ok).length === 1, "Expected one winning decision")
    const recorded = (await read(host.url, collector, "AllocationProposal", contest.proposal)).value.values
    assert(object(recorded) && recorded.status === (winner === 0 ? "approved" : "declined") &&
      recorded.reviewer === (winner === 0 ? reviewer.principal : independent.principal), "Conflicting decisions changed the winning outcome")
    const corrected = "credit-1047-corrected"
    const correction = { credit_code: corrected, source_version: 2, digest: "sha256:0123456789abcdff", direction: "credit",
      amount_minor: 500000, booking_date: "2026-12-17", observed_at: "2026-12-17T13:00:00Z" }
    assert((await action(host.url,reviewer,"correct_credit",{...details,corrected},correction)).response.ok,
      "A correction should preserve the earlier observation")
    await expectRefusal(host.url,reviewer,"correct_credit",{...details,credit:corrected,corrected:"older"},
      {...correction,credit_code:"older",source_version:1},"receivables.credit_not_current")
    const previous = (await read(host.url,collector,"BankCredit",details.credit)).value.values
    assert(object(previous) && previous.status === "superseded" && previous.source_version === 1, "A correction erased its predecessor")
    const outdated = await action(host.url, collector, "apply_allocation", contest, {})
    assert(!outdated.response.ok, "Earlier review authorized the replacement observation")
    const after = await read(host.url, collector, "Receivable", conflictOrder)
    assert(object(after.value.values) && after.value.values.received_minor === 0, "A changed source moved the balance")

    const send = (who: Identity): Send => (path,init) => fetch(host.url + path, {
      ...init, headers:{ ...init.headers, cookie:who.cookie, origin:host.url },
    })
    await checkWorkRecovery(send(collector),send(reviewer))
    await invalidCredits(host.url, collector, reviewer)
    await splitPayment(host.url, collector, reviewer)
    await checkShift(host.url, collector, reviewer)
    await checkLive(host.url, collector, reviewer, delegate, outsider)
    await checkAccess(host.url, outsider, await enterSample(host.url, "delegate"), order)
    await stopHost(host)
    host = await startHost()
    const recovered = await enterSample(host.url, "collector-one")
    const original = await allocationAttempt(host.url, recovered, order, "recover")
    assert(original === receipt, "Restart recovery returned a different receipt")
    const durable = await read(host.url, recovered, "Receivable", order)
    assert(durable.value.version === receivable.value.version, "Recovery wrote a new order version")
    assert(durable.response.ok && object(durable.value.values) && durable.value.values.received_minor === 2000000 &&
      durable.value.values.status === "part_paid", "The committed allocation did not survive host restart")
    openReleases(home,join(import.meta.dir,"../exact"),adapters).close()
    const target=join(run,"copy")
    const copy=()=>copyDemo(assets,home,target,workspaces,"{}")
    await rejects(copy(),/Stop the previous sample/)
    assert(!existsSync(target),"Busy sample left a partial copy")
    await stopHost(host)
    const sourceFile=join(home,"cells",namespace,"sources","treasury.norn.ts")
    const typedSource=await readFile(sourceFile,"utf8")
    await writeFile(sourceFile,typedSource.replace("stale_count","another_refusal"))
    await rejects(copy(),/domain migration/)
    assert(!existsSync(target),"Changed definitions left a partial copy")
    await writeFile(sourceFile,typedSource+"\n")
    await copy()
    await rejects(copy(),/EEXIST/)
    assert(await readFile(sourceFile,"utf8")===typedSource+"\n","Copy changed the original source")
    const copied=await runOperationsHost({...configuration,home:target})
    activeHosts.push(copied)
    const person=await enterSample(copied.url,"collector-one")
    const preserved=await read(copied.url,person,"Receivable",order)
    assert(preserved.value.version===durable.value.version && object(preserved.value.values) &&
      preserved.value.values.received_minor===2000000,"The copied workspace lost the allocation")
    process.stdout.write("Signed host journey passed for partial allocation, self-review refusal, request and response loss, receipt replay, split receipts, ineligible credit refusal, stale report refusal, explicit conflict selection, competing reviews, version rollback refusal, denied reads, session rotation, live changes, actor attribution, till and shift checks, and restart recovery.\n")
  } finally {
    await Promise.all(activeHosts.splice(0).map(host => host.close()))
    await rm(run, { recursive: true, force: true })
  }
}

await verify()
