import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runOperationsHost } from "./operations-host.ts"

type Identity = { email: string; cookie: string; revision: string; pin: string }
type JsonRecord = Record<string, unknown>
type Host = Awaited<ReturnType<typeof runOperationsHost>>

const expires = new Date(Date.now() + 604800000).toISOString().slice(0,10)
const namespace = "receivables-lab"
const environment = "dev"
const query = `orgId=${namespace}&environmentId=${environment}`
const source = join(import.meta.dir, "../exact/receivables.norn.ts")
const users = [
  { id: "collector-one", email: "collector@example.test", name: "Collector", workspaceRoles: { [namespace]: ["collector", "reviewer"] } },
  { id: "reviewer-two", email: "reviewer@example.test", name: "Reviewer", workspaceRoles: { [namespace]: ["reviewer"] } },
  { id: "observer-three", email: "observer@example.test", name: "Observer", workspaceRoles: { [namespace]: ["outsider"] } },
]
const workspaces = [{ id: namespace, name: "Receivables verification", environmentId: environment, practice: true,
  sourcePaths: { receivables: source } }]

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

async function signIn(host: string, email: string, codes: Array<{ email: string; code: string }>): Promise<Identity> {
  const sent = await fetch(host + "/api/auth/email-otp/send-verification-otp", {
    method: "POST",
    headers: headers(host, { "content-type": "application/json" }),
    body: JSON.stringify({ email, type: "sign-in" }),
  })
  assert(sent.ok, `Could not request a verification code for ${email}`)
  const code = codes.findLast(item => item.email === email)?.code
  assert(code, `No verification code was issued for ${email}`)
  const signedIn = await fetch(host + "/api/auth/sign-in/email-otp", {
    method: "POST",
    headers: headers(host, { "content-type": "application/json" }),
    body: JSON.stringify({ email, otp: code }),
  })
  assert(signedIn.ok, `Could not sign in ${email}`)
  const cookie = signedIn.headers.get("set-cookie")?.split(";")[0]
  assert(cookie, "Sign in did not return a session cookie")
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
  return { email, cookie, revision: profile.revision, pin: profile.sessionPin }
}

async function action(host: string, identity: Identity, name: string, ids: Record<string, string>, input: JsonRecord) {
  const response = await fetch(`${host}/api/host/v2/actions/receivables.${name}?${query}`, {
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
  currency = "USD", account = "account-usd-1", direction = "credit") {
  const result = await action(host, actor, "record_credit", { credit: code, source: reference }, {
    credit_code: code,
    source_system: "statement-file",
    source_ref: reference,
    source_version: 1,
    digest: "sha256:0123456789abcdef",
    order_ref: order,
    customer: "Northwind Trading",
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

async function verify() {
  const run = await mkdtemp(join(tmpdir(), "receivables-"))
  const home = join(run, "host")
  const assets = join(run, "assets")
  await mkdir(assets, { mode: 0o700 })
  await writeFile(join(assets, "index.html"), "<!doctype html><title>Receivables verification</title>", { mode: 0o600 })
  const codes: Array<{ email: string; code: string }> = []
  const configuration = { home, assets, port: 0, revision: () => "receivables-verification-1", users, workspaces,
    onOtp: (value: { email: string; code: string }) => codes.push(value) }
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
    let host = await startHost()
    const collector = await signIn(host.url, "collector@example.test", codes)
    const reviewer = await signIn(host.url, "reviewer@example.test", codes)
    const outsider = await signIn(host.url, "observer@example.test", codes)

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
    const applied = await action(host.url, collector, "apply_allocation", { receivable: order, proposal: proposalId, source: sourceId, credit }, {})
    assert(applied.response.ok, "Could not apply the reviewed allocation")
    await expectRefusal(host.url, collector, "apply_allocation", { receivable: order, proposal: proposalId, source: sourceId, credit }, {},
      "receivables.not_approved")

    const receivable = await read(host.url, collector, "Receivable", order)
    const recordedCredit = await read(host.url, collector, "BankCredit", credit)
    const proposal = await read(host.url, collector, "AllocationProposal", proposalId)
    const evidenceRequest = await read(host.url, collector, "EvidenceRequest", "request-1045-v1")
    assert(receivable.response.ok && object(receivable.value.values) && receivable.value.values.received_minor === 2000000 &&
      receivable.value.values.status === "part_paid", "Partial receipt state is incorrect")
    assert(recordedCredit.response.ok && object(recordedCredit.value.values) &&
      recordedCredit.value.values.allocated_by === "user:collector-one" &&
      recordedCredit.value.values.allocated_proposal === proposalId && recordedCredit.value.values.allocated_amount_minor === 2000000,
      "Allocation history is incomplete")
    assert(proposal.response.ok && object(proposal.value.values) && proposal.value.values.status === "applied" &&
      proposal.value.values.reviewer === "user:reviewer-two", "Decision history is incomplete")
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
    const resolved = await action(host.url, reviewer, "choose_credit", {
      receivable: conflictOrder, credit: "credit-1047-a", source: "statement-1047-a",
    }, {})
    assert(resolved.response.ok, "A reviewer could not explicitly select one conflicting source")
    await propose(host.url, collector, conflictOrder, "credit-1047-a", "statement-1047-a", "proposal-1047-resolved", 500000)

    await stopHost(host)
    host = await startHost()
    const recovered = await signIn(host.url, "collector@example.test", codes)
    const durable = await read(host.url, recovered, "Receivable", order)
    assert(durable.response.ok && object(durable.value.values) && durable.value.values.received_minor === 2000000 &&
      durable.value.values.status === "part_paid", "The committed allocation did not survive host restart")
    process.stdout.write("Signed host journey passed for partial allocation, self-review refusal, replay refusal, stale report refusal, explicit conflict selection, denied read, actor attribution, and restart recovery.\n")
  } finally {
    await Promise.all(activeHosts.splice(0).map(host => host.close()))
    await rm(run, { recursive: true, force: true })
  }
}

await verify()
