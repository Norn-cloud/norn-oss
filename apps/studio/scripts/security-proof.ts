import assert from "node:assert/strict"
import type { login } from "./check-studio-authoring.ts"
import { adapters } from "../exact/operations.ts"
import { openWork, workSession } from "../exact/work-session.ts"

type Session = Awaited<ReturnType<typeof login>>
export type ProofOutcome = { id: string; label: string; passed: boolean; detail: string }

const app = "requests"
const namespace = "company_" + app
const scope = "?orgId=company&environmentId=dev"

async function host(user: Session) {
  const me = await user.me()
  const headers = { "x-norn-session": me.sessionPin, "x-norn-revision": me.revision }
  const call = async (method: "GET" | "POST", path: string, body?: unknown, extra: Record<string, string> = {}) => {
    const response = await user.send("/api/host" + path + scope, { method, headers: { ...headers, ...extra }, ...(body === undefined ? {} : { body: JSON.stringify(body) }) })
    const text = await response.text()
    let data: Record<string, unknown> = {}
    try { data = JSON.parse(text) } catch { data = { text } }
    return { status: response.status, data }
  }
  const act = (action: string, record: string, revision: number, input: Record<string, unknown>) =>
    call("POST", "/v2/actions/" + namespace + "." + action, { ids: { record, event: record + "-" + revision }, input, idempotencyKey: crypto.randomUUID() })
  const read = (record: string) => call("GET", "/v1/objects/" + namespace + ".Record/" + record)
  const reveal = async (record: string, property: string) => {
    const current = await read(record)
    const version = Number((current.data as { version?: unknown }).version ?? 0)
    return call("POST", "/v1/objects/" + namespace + ".Record/" + record + "/reveal",
      { property, expectedVersion: version, purpose: "Review submitted count", idempotencyKey: crypto.randomUUID() }, { "if-match": `"${version}"` })
  }
  return { act, read, reveal }
}

async function workOffers(user: Session) {
  const snapshot = workSession(await user.me(), adapters)
  const page = snapshot.pages.find(item => snapshot.installed.some(adapter => adapter.id === item.id && adapter.namespace === namespace))
  if (!page) return { listed: false, offers: [] as string[] }
  const { adapter, context } = await openWork(user.send, adapters, page.id, snapshot.pin, { snapshot })
  const list = await adapter.load(context)
  const offers = [...list.offers.map(offer => "new:" + offer.action), ...list.rows.flatMap(row => row.offers.map(offer => row.id + ":" + offer.action))]
  return { listed: true, offers: [...new Set(offers)].sort() }
}

const value = (document: Record<string, unknown>, field: string) => {
  const values = (document.values ?? document.properties ?? document) as Record<string, unknown>
  return JSON.stringify(values[field] ?? null)
}

async function publish(alex: Session) {
  await alex.run("releases", "@", "review")
  const review = await alex.get("releases", "@")
  assert.match(review.review, /^[a-f0-9]{64}$/)
  const widening = review.fields.some(field => field.key === "widening")
  if (widening) await assert.rejects(alex.submit(review, "publish"), /Confirm the wider access/)
  return alex.submit(review, "publish", widening ? { widening: "confirm" } : {})
}

export async function securityProof(users: { alex: Session; sam: Session; kim: Session; pat: Session }): Promise<ProofOutcome[]> {
  const { alex, sam, kim, pat } = users
  await alex.run("apps", "+records", "create", { title: "Requests" })
  await alex.run("model", "+", "save", { label: "Account", kind: "text" }, app)
  await alex.run("people", "+", "save", { user: "sam", duty: namespace + "_editor" }, app)
  await alex.run("people", "+", "save", { user: "kim", duty: namespace + "_reviewer" }, app)
  await alex.run("security", "+role", "create-role", { label: "Auditor", key: "duty_auditor" }, app)
  await alex.run("markings", "+", "save", { label: "Account number", key: "account_number", "field:Record:account": "yes" }, app)
  await alex.run("security", "+policy", "create-policy", { label: "Audit", key: "audit", reader: "duty_auditor" }, app)
  await alex.run("security", "policy:audit", "save", {
    ["act:duty_auditor:" + namespace + ".approve"]: "yes", "reveal:duty_auditor:account_number": "yes",
  }, app)
  await alex.run("separation", "+", "choose", { action: namespace + ".approve" }, app)
  await alex.run("separation", "new:" + namespace + ".approve", "save", { rule: "makerChecker", field: "created_by" }, app)
  await alex.run("people", "+", "save", { user: "pat", duty: "duty_auditor" }, app)
  await alex.run("people", "+", "save", { user: "sam", duty: "duty_auditor" }, app)
  const matrix = (await alex.get("security", "@", app)).matrices[0]
  assert(matrix?.rows.some(row => row.id === "role:duty_auditor"), "the matrix shows the new role")
  await publish(alex)

  const [asSam, asKim, asPat] = await Promise.all([host(sam), host(kim), host(pat)])
  const outcomes: ProofOutcome[] = []
  const record = async (outcome: ProofOutcome) => { outcomes.push(outcome) }
  for (const id of ["req-1", "req-2"]) {
    const created = await asSam.act("create", id, 1, { reference: id, name: "Sample " + id, account: "ACCT-" + id.slice(-1) + "00042" })
    assert.equal(created.status, 200, JSON.stringify(created.data))
    const submitted = await asSam.act("submit", id, 2, { previous: 1 })
    assert.equal(submitted.status, 200, JSON.stringify(submitted.data))
  }
  const work = await workOffers(pat)
  const expected = ["req-1:" + namespace + ".approve", "req-2:" + namespace + ".approve"]
  const makerChecker = await asSam.act("approve", "req-1", 3, { previous: 2 })
  const granted = await asPat.act("approve", "req-1", 3, { previous: 2 })
  await record({ id: "granted", label: "Granted action succeeds for the new role", passed: granted.status === 200, detail: "pat · approve · " + granted.status + " " + JSON.stringify(granted.data).slice(0, 300) })
  const ungranted = await asPat.act("create", "req-3", 1, { reference: "req-3", name: "Sample req-3", account: "ACCT-300042" })
  await record({ id: "ungranted", label: "Ungranted action is refused", passed: ungranted.status === 403, detail: "pat · create · " + ungranted.status + " " + JSON.stringify(ungranted.data).slice(0, 200) })
  await record({ id: "second-actor", label: "Maker-checker refuses the person who created the record", passed: makerChecker.status === 403,
    detail: "sam (creator, holds Auditor) · approve · " + makerChecker.status + " " + JSON.stringify(makerChecker.data).slice(0, 300) })
  await record({ id: "work", label: "Work offers the new role exactly its granted action", passed: work.listed && JSON.stringify(work.offers) === JSON.stringify(expected),
    detail: "pat · Work " + (work.listed ? "lists Requests" : "hides Requests") + " · offers " + (work.offers.join(", ") || "none") })
  const masked = await asKim.read("req-1")
  const kimReveal = await asKim.reveal("req-1", "account")
  const patRead = await asPat.read("req-1")
  const patReveal = await asPat.reveal("req-1", "account")
  const shown = JSON.stringify((patReveal.data as { value?: unknown }).value ?? null)
  await record({ id: "masked", label: "Marked field is masked without the reveal grant", passed: masked.status === 200 && !value(masked.data, "account").includes("ACCT") && kimReveal.status === 403,
    detail: "kim · read " + masked.status + " account=" + value(masked.data, "account") + " · reveal " + kimReveal.status })
  await record({ id: "revealed", label: "Marked field is visible with the reveal grant", passed: patRead.status === 200 && patReveal.status === 200 && shown.includes("ACCT-100042"),
    detail: "pat · read account=" + value(patRead.data, "account") + " · reveal " + patReveal.status + " " + shown })
  const message = (error: unknown) => error instanceof Error ? error.message : String(error)
  await alex.run("security", "policy:audit", "save", { "read:duty_auditor": "no", "reveal:duty_auditor:account_number": "no" }, app)
  const emptied = await publish(alex).then(() => "published", message)
  const kept = await (await host(pat)).reveal("req-1", "account")
  await record({ id: "emptied", label: "Leaving a live policy out is refused while the cell still enforces it", passed: emptied.includes("stays active in the cell") && kept.status === 200,
    detail: "alex · publish · " + emptied.slice(0, 200) + " · pat · reveal " + kept.status })
  await alex.run("releases", "@", "discard", { discard: "confirm" })
  const removed = await alex.run("security", "policy:audit", "delete", {}, app).then(() => "deleted", message)
  await record({ id: "deleted", label: "Deleting a live policy is refused", passed: removed.includes("Policy Audit is live, and the cell keeps every installed policy."), detail: "alex · delete · " + removed.slice(0, 200) })
  await alex.run("security", "policy:audit", "save", { ["act:duty_auditor:" + namespace + ".approve"]: "no", "reveal:duty_auditor:account_number": "no" }, app)
  await publish(alex)
  const revoked = await (await host(pat)).act("approve", "req-2", 3, { previous: 2 })
  await record({ id: "revoked", label: "Revoked grant is refused on the next request", passed: revoked.status === 403, detail: "pat · approve after revoke · " + revoked.status })
  const hidden = await (await host(pat)).reveal("req-1", "account")
  await record({ id: "unrevealed", label: "Revoked reveal is refused on the next request", passed: hidden.status === 403, detail: "pat · reveal after revoke · " + hidden.status })
  return outcomes
}
