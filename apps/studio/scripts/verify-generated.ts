import { domainPath } from "./work-sources.ts"
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runOperationsHost } from "./operations-host.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { entryPoints, generatedPageId, withDesks, type MemberModel } from "../exact/generated-model.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import type { Send } from "../exact/work-session.ts"

const namespace = "generated-lab"
const environment = "dev"
const users = [
  { id: "collector-one", name: "Collector", workspaceRoles: { [namespace]: ["collector"] } },
  { id: "reviewer-two", name: "Reviewer", workspaceRoles: { [namespace]: ["reviewer"] } },
  { id: "observer-three", name: "Observer", workspaceRoles: { [namespace]: ["outsider"] } },
  { id: "supervisor-four", name: "Supervisor", workspaceRoles: { [namespace]: ["supervisor"] } },
  { id: "cashier-five", name: "Cashier", workspaceRoles: { [namespace]: ["cashier"] } },
]
const definitions = join(import.meta.dir, "../exact")
const workspaces = [{ id: namespace, name: "Generated screens", environmentId: environment, practice: true,
  sourcePaths: { receivables: domainPath(definitions, "receivables"), treasury: domainPath(definitions, "cash-desk") } }]

function assert(condition: unknown, detail: string): asserts condition {
  if (!condition) throw Error(detail)
}

async function member(host: string, id: string): Promise<Send> {
  const headers = (extra: Record<string, string> = {}) => ({ origin: host, "sec-fetch-site": "same-origin", ...extra })
  const started = await fetch(host + "/api/demo/actors/" + id, { method: "POST", headers: headers({ "content-type": "application/json" }), body: "{}" })
  const cookie = started.headers.get("set-cookie")?.split(";")[0]
  assert(started.ok && cookie, "Could not start the sample session for " + id)
  const first = await (await fetch(host + "/api/me", { headers: { cookie } })).json() as { sessionPin: string }
  const activated = await fetch(host + `/api/workspaces/${namespace}/activate`, {
    method: "POST", headers: headers({ cookie, "content-type": "application/json", "x-norn-session": first.sessionPin }), body: "{}" })
  assert(activated.ok, "Could not activate the workspace for " + id)
  return (path, init) => fetch(host + path, { ...init, headers: { ...init.headers as Record<string, string>, cookie, origin: host } })
}

const form = (answers: Record<string, string>) => ({ value: "", answers: Object.entries(answers).map(([key, value]) => ({ key, value })) })

async function model(send: Send) {
  const me = await (await send("/api/me", {})).json() as { sessionPin: string; revision: string }
  const response = await send("/api/work/model", { headers: { "x-norn-session": me.sessionPin, "x-norn-revision": me.revision } })
  assert(response.ok, "The member model is unavailable: " + response.status)
  return await response.json() as MemberModel
}

async function step(send: Send, pin: string, page: string, record: string, offer: string, answers: Record<string, string>) {
  const board = await loadQueue(send, adapters, page, pin, record, "", 0, "all")
  assert(board.available, "The generated page " + page + " did not load")
  assert(board.offers.some(item => item.id === offer), "The generated page " + page + " does not offer " + offer +
    " (has " + board.offers.map(item => item.id).join(", ") + ")")
  const check = await prepareStep(send, adapters, page, pin, record, offer, form(answers), board.stamp)
  if (!["ready", "replay"].includes(check.status)) return { check, outcome: null }
  return { check, outcome: await submitStep(send, adapters, page, pin, record, offer, form(answers), check.proof) }
}

async function verify() {
  const run = await mkdtemp(join(tmpdir(), "generated-"))
  const assets = join(run, "assets")
  await mkdir(assets, { mode: 0o700 })
  await writeFile(join(assets, "index.html"), "<!doctype html><title>Generated screens</title>", { mode: 0o600 })
  const host = await runOperationsHost({ home: join(run, "host"), assets, port: 0, pages: () => [], revision: () => "generated-1",
    users, workspaces, identity: { kind: "sample" as const } })
  const journey: string[] = []
  try {
    const collector = await member(host.url, "collector-one")
    const reviewer = await member(host.url, "reviewer-two")
    const observer = await member(host.url, "observer-three")

    const owned = await model(collector)
    const points = entryPoints(owned)
    const identity = await studioIdentity(collector)
    const pages = new Set(identity.workApps.map(app => app.id))
    assert(owned.actions.length === 5 && new Set(points.map(point => point.action)).size === owned.actions.length &&
      points.every(point => pages.has(point.page)), "Some granted actions have no generated entry point")
    assert(identity.workApps.every(app => !/[._]/.test(app.title)) &&
      identity.workspaces.some(group => group.title === "Receivables"), "Generated navigation shows technical names or no domain group")
    journey.push("navigation: " + identity.workApps.length + " generated areas under Receivables, " + points.length + "/" + owned.actions.length + " actions reachable")

    const page = "g-receivables-receivable", pin = identity.workPin, order = "ORD-2001"
    const opened = { order_ref: order, customer: "Harbor Supplies", account_ref: "account-usd-1", currency: "USD", amount_minor: "250000" }
    const refused = await step(collector, pin, page, "", "receivables-open_receivable", { ...opened, order_ref: "ORD-2000", customer: "   " })
    assert(refused.check.status === "invalid" && refused.check.message === "Enter Customer", "A blank required field reached the engine: " + JSON.stringify(refused))
    journey.push("form: blank customer stopped before submit (" + refused.check.message + ")")
    const first = await step(collector, pin, page, "", "receivables-open_receivable", opened)
    assert(first.check.status === "ready" && first.outcome?.status === "confirmed" && first.outcome.receipt, "Opening a receivable did not return a receipt: " + JSON.stringify(first))
    journey.push("queue -> confirm -> receipt: " + first.outcome.receipt.slice(0, 19))
    const again = await step(collector, pin, page, "", "receivables-open_receivable", opened)
    assert(again.check.status === "ready" && again.outcome?.status === "confirmed" && again.outcome.receipt === first.outcome.receipt,
      "Repeating the same request did not replay the original receipt: " + JSON.stringify(again))
    journey.push("repeat: the engine returned the original receipt; the response carries no replay outcome, so no \"Already recorded\" is shown")
    const conflict = await step(collector, pin, page, "", "receivables-open_receivable", { ...opened, amount_minor: "260000" })
    assert(conflict.check.status === "refused" && conflict.check.message, "Reopening a recorded receivable with other values was not refused by the engine: " + JSON.stringify(conflict))
    assert(!/declared precondition|disclosure authority|conflicts with current state/i.test(conflict.check.message), "The refusal shows engine wording: " + conflict.check.message)
    journey.push("refusal: " + conflict.check.message)

    const record = await loadQueue(collector, adapters, page, pin, order, "", 0, "all")
    const detail = record.detail[0]
    assert(detail && detail.title === "Harbor Supplies" && detail.amount.includes("2,500.00") &&
      detail.facts.some(fact => fact.label === "Order reference" && fact.value === order), "The record page does not show the recorded values")
    const evidence = await step(collector, pin, page, order, "receivables-record_report",
      { report_code: "report-2001", report_reference: "Deposit 2001", reported_minor: "100000" })
    assert(evidence.outcome?.status === "confirmed", "Recording evidence on the record failed: " + JSON.stringify(evidence))
    journey.push("record -> evidence: buyer report recorded with receipt " + evidence.outcome.receipt.slice(0, 19))
    const history = (await loadQueue(collector, adapters, page, pin, order, "", 0, "all")).detail[0]
    assert(history?.activityState === "ready" && history.activity.length >= 2, "The record's activity does not show its recorded changes: " + JSON.stringify(history?.activity))
    journey.push("activity: " + history.activity.length + " recorded changes on the record")

    const reviewing = await studioIdentity(reviewer)
    assert(!reviewing.workApps.length || !(await loadQueue(reviewer, adapters, page, reviewing.workPin, "", "", 0, "all"))
      .offers.some(item => item.id === "receivables-open_receivable"), "A reviewer was offered an action they are not granted")
    const forced = await reviewer("/api/host/v2/actions/receivables.open_receivable?orgId=" + namespace + "&environmentId=" + environment, {
      method: "POST", headers: { "content-type": "application/json", "x-norn-revision": "generated-1",
        "x-norn-session": (await (await reviewer("/api/me", {})).json() as { sessionPin: string }).sessionPin },
      body: JSON.stringify({ ids: { receivable: "ORD-2002" }, input: { ...opened, order_ref: "ORD-2002", amount_minor: 1 }, idempotencyKey: "forced-2002" }) })
    const denial = await forced.json() as { refusal?: { code?: string } }
    assert(!forced.ok && denial.refusal?.code, "A second actor without the grant could commit the action")
    journey.push("second actor without grant: not offered; forced request refused with " + denial.refusal.code)

    const supervisor = await member(host.url, "supervisor-four")
    const treasury = await model(supervisor)
    const tills = entryPoints(withDesks(treasury, []))
    const desk = await studioIdentity(supervisor)
    const areas = new Set(desk.workApps.map(app => app.id))
    assert(treasury.actions.length === 4 && tills.length === treasury.actions.length &&
      new Set(tills.map(point => point.action)).size === treasury.actions.length && tills.every(point => areas.has(point.page)),
      "Some granted treasury actions have no generated entry point: " + JSON.stringify(tills))
    assert(desk.workspaces.some(group => group.title === "Finance") && !areas.has(generatedPageId("treasury.CountVariance")) &&
      treasury.objects.every(object => object.domain === "treasury"), "The cash count applet did not group or hide treasury objects")
    journey.push("treasury navigation: " + desk.workApps.length + " generated areas, " + tills.length + "/" + treasury.actions.length + " supervisor actions reachable, variances hidden")
    const till = generatedPageId("treasury.CashAccount"), tillPin = desk.workPin
    const setup = await loadQueue(supervisor, adapters, till, tillPin, "", "", 0, "all")
    const cashier = setup.offers.find(offer => offer.id === "treasury-register_account")?.inputs.find(input => input.key === "assigned_cashier_id")
    assert(cashier?.kind === "reference" && JSON.stringify(cashier.options) === JSON.stringify([{ id: "user:cashier-five", label: "Cashier" }]),
      "Registering a till did not offer the workspace's cashiers: " + JSON.stringify(cashier))
    const wrong = await step(supervisor, tillPin, till, "", "treasury-register_account",
      { resource_code: "till-8", account_kind: "cash_till", currency: "USD", assigned_cashier_id: "user:observer-three" })
    assert(wrong.check.status === "invalid", "A person who cannot count the till was accepted: " + JSON.stringify(wrong))
    journey.push("till registration: offers " + cashier.options.map(option => option.label).join(", ") + "; another member is refused before submit")
    const registered = await step(supervisor, tillPin, till, "", "treasury-register_account",
      { resource_code: "till-9", account_kind: "cash_till", currency: "USD", assigned_cashier_id: "user:cashier-five" })
    assert(registered.check.status === "ready" && registered.outcome?.status === "confirmed" && registered.outcome.receipt,
      "Registering a till did not return a receipt: " + JSON.stringify(registered))
    journey.push("treasury queue -> confirm -> receipt: " + registered.outcome.receipt.slice(0, 19))
    const stale = await step(supervisor, tillPin, till, "till-9", "treasury-open_shift", { expected_balance: "100.00", previous_shift: "4" })
    assert(stale.check.status === "refused" && stale.check.message && !stale.outcome, "Opening a shift with a stale count was not refused by the engine: " + JSON.stringify(stale))
    assert(!/declared precondition|disclosure authority|conflicts with current state/i.test(stale.check.message), "The refusal shows engine wording: " + stale.check.message)
    journey.push("treasury refusal: " + stale.check.message)

    const requests: string[] = []
    const reading: Send = (path, init) => { requests.push(path); return supervisor(path, init) }
    const arabic = /[\u0600-\u06ff]/
    const named = await studioIdentity(reading, "", "", "ar")
    assert(named.workspaces.some(group => group.title === "المالية") && named.workApps.some(app => app.title === "الأدراج النقدية"),
      "Generated navigation is not in Arabic: " + JSON.stringify(named.workApps.map(app => app.title)))
    const tables = () => requests.filter(path => path.startsWith("/api/work/labels")).map(path => new URL(path, host.url).searchParams.get("area"))
    assert(JSON.stringify(tables()) === JSON.stringify([""]), "Navigation loaded an area's labels: " + JSON.stringify(tables()))
    const board = await loadQueue(reading, adapters, till, tillPin, "till-9", "", 0, "all", "ar")
    assert(board.available && JSON.stringify(tables()) === JSON.stringify(["", "treasury"]), "The page did not load only its own area's labels: " + JSON.stringify(tables()))
    assert([...board.columns.map(column => column.label), ...board.offers.map(offer => offer.label), ...board.detail.flatMap(detail => detail.facts.map(fact => fact.label))]
      .every(label => arabic.test(label) || label === "ID") && arabic.test(board.title) && board.detail[0]?.status === "مغلقة", "The till page still shows English labels: " + JSON.stringify(board))
    journey.push("arabic: navigation, columns, actions, fields and status come from the installed lexicon; only the open area's labels load")

    const outsider = await model(observer)
    assert(!outsider.actions.length && !outsider.objects.length, "A member without duties saw generated areas")
    const hidden = await studioIdentity(observer)
    assert(!hidden.workApps.some(app => app.id.startsWith("g-treasury-") || app.id.startsWith("g-receivables-")), "The outsider can navigate to generated areas")
    journey.push("outsider: no generated areas in receivables or treasury")
    process.stdout.write("Generated journey passed\n" + journey.map(line => "- " + line).join("\n") + "\n")
  } finally {
    await host.close()
    await rm(run, { recursive: true, force: true })
  }
}

await verify()
