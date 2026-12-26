import { ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import { assertShape } from "./contract-shapes.ts"
import { domainPath } from "./work-sources.ts"
import { mkdir, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runOperationsHost } from "./operations-host.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { entryPoints, generatedPageId, withDesks, type MemberModel } from "../exact/generated-model.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import { admitWorkPage } from "./work-admission.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { openWork, type Send } from "../exact/work-session.ts"
import { installedAction } from "../exact/installed.ts"

const namespace = "generated-lab"
const environment = "dev"
const users = [
  { id: "collector-one", name: "Collector", workspaceRoles: { [namespace]: ["collector"] } },
  { id: "reviewer-two", name: "Reviewer", workspaceRoles: { [namespace]: ["reviewer"] } },
  { id: "observer-three", name: "Observer", workspaceRoles: { [namespace]: ["outsider"] } },
  { id: "supervisor-four", name: "Supervisor", workspaceRoles: { [namespace]: ["supervisor"] } },
  { id: "cashier-five", name: "Cashier", workspaceRoles: { [namespace]: ["cashier"] } },
  { id: "issuer-six", name: "Issuer", workspaceRoles: { [namespace]: ["issuer"] } },
]
let installed: WorkPage[] = []
const definitions = join(import.meta.dir, "../exact")
const workspaces = [{ id: namespace, name: "Generated screens", environmentId: environment, practice: true,
  sourcePaths: { receivables: domainPath(definitions, "receivables"), treasury: domainPath(definitions, "cash-desk"),
    passes: join(import.meta.dir, "../test/fixtures/passes.norn.ts") } }]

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

async function step(send: Send, pin: string, page: string, record: string, offer: string, answers: Record<string, string>, earlier = "") {
  const board = await loadQueue(send, adapters, page, pin, record, "", 0, "all")
  assert(board.available, "The generated page " + page + " did not load")
  assert(board.offers.some(item => item.id === offer), "The generated page " + page + " does not offer " + offer +
    " (has " + board.offers.map(item => item.id).join(", ") + ")")
  const check = await prepareStep(send, adapters, page, pin, record, offer, form({ ...answers, ...earlier ? { "@unsure": earlier } : {} }), board.stamp)
  if (!["ready", "replay"].includes(check.status)) return { check, outcome: null }
  const all = { ...answers, ...Object.fromEntries(check.filled.map(item => [item.key, item.value])) }
  return { check, outcome: await submitStep(send, adapters, page, pin, record, offer, form({ ...all, ...earlier ? { "@unsure": earlier } : {} }), check.proof) }
}

async function verify() {
  const run = ownedScratch(join(tmpdir(), "generated-"))
  const assets = join(run, "assets")
  await mkdir(assets, { mode: 0o700 })
  await writeFile(join(assets, "index.html"), "<!doctype html><title>Generated screens</title>", { mode: 0o600 })
  const host = await runOperationsHost({ home: join(run, "host"), assets, port: 0, pages: () => installed, revision: () => "generated-1",
    users, workspaces, identity: { kind: "sample" as const } })
  const journey: string[] = []
  const reach = async (send: Send) => {
    const who = await studioIdentity(send), offers = new Set<string>()
    for (const app of who.workApps) {
      const list = await loadQueue(send, adapters, app.id, who.workPin, "", "", 0, "all")
      assert(list.available, "The page " + app.id + " did not load")
      const records = await Promise.all(list.rows.map(row => loadQueue(send, adapters, app.id, who.workPin, row.id, "", 0, "all")))
      for (const line of list.table) for (const cell of line.cells) if (cell.status)
        assert(cell.value === list.rows.find(row => row.id === line.id)?.status, "The table and the list of " + app.id + " disagree about " + line.id)
      for (const result of [list, ...records]) assertShape(join(import.meta.dir, ".."), "WorkQueue", result, "work.contract")
      const work = await openWork(send, adapters, app.id, who.workPin)
      const known = await work.adapter.load(work.context)
      const actions = new Map([...known.offers, ...known.rows.flatMap(row => row.offers)].map(offer => [offer.id, offer.action]))
      for (const offer of [...list.offers, ...records.flatMap(record => record.offers)]) if (!offer.recovery && !offer.reveal) offers.add(actions.get(offer.id)!)
    }
    return offers
  }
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
      identity.workspaces.some(space => space.pins.some(app => app.label === "Receivables")), "Generated navigation shows technical names or no app")
    journey.push("navigation: " + identity.workApps.length + " generated areas under Receivables, " + points.length + "/" + owned.actions.length + " actions reachable")

    const page = "g-receivables-receivable", pin = identity.workPin, order = "ORD-2001"
    const opened = { order_ref: order, customer: "Harbor Supplies", account_ref: "Operating", currency: "USD", amount_minor: "2,500.00" }
    const refused = await step(collector, pin, page, "", "receivables-open_receivable", { ...opened, order_ref: "ORD-2000", customer: "   " })
    assert(refused.check.status === "invalid" && refused.check.message === "Enter Customer", "A blank required field reached the engine: " + JSON.stringify(refused))
    journey.push("form: blank customer stopped before submit (" + refused.check.message + ")")
    const first = await step(collector, pin, page, "", "receivables-open_receivable", opened)
    assert(first.check.status === "ready" && first.outcome?.status === "confirmed" && first.outcome.receipt, "Opening a receivable did not return a receipt: " + JSON.stringify(first))
    journey.push("queue -> confirm -> receipt: " + first.outcome.receipt.slice(0, 19))
    const again = await step(collector, pin, page, "", "receivables-open_receivable", opened, first.check.proof)
    assert(again.check.status === "ready" && again.outcome?.status === "replayed" && again.outcome.receipt === first.outcome.receipt,
      "Trying the same attempt again did not return its own receipt: " + JSON.stringify(again))
    journey.push("try again: the same attempt returned its original receipt and says it was already recorded")
    const conflict = await step(collector, pin, page, "", "receivables-open_receivable", { ...opened, amount_minor: "2,600.00" })
    const usedNumber = (check: typeof conflict.check) => check.status === "invalid" && check.problem.rule === "used" && check.problem.cell === "order_ref" && !check.proof
    assert(usedNumber(conflict.check), "Reopening a recorded receivable with other values was not refused at its number: " + JSON.stringify(conflict))
    assert(!conflict.check.message, "The refusal shows engine wording: " + conflict.check.message)
    journey.push("refusal: the number is already used, said at its field")
    const lane = await openWork(collector, adapters, page, pin), elsewhere = "ORD-2010"
    const kept = await installedAction(lane.request, "receivables.open_receivable", { receivable: "imported-2010" }, { ...opened, order_ref: elsewhere, amount_minor: 250000 }, crypto.randomUUID())
    assert(kept.kind === "committed", "A receivable stored under another id was not recorded: " + JSON.stringify(kept))
    const reused = await step(collector, pin, page, "", "receivables-open_receivable", { ...opened, order_ref: elsewhere })
    assert(usedNumber(reused.check), "The check accepted a number that a record stored under another id already uses: " + JSON.stringify(reused))
    journey.push("check: a number used by a record stored under another id is refused at its field")
    const otherCase = await step(collector, pin, page, "", "receivables-open_receivable", { ...opened, order_ref: elsewhere.toLowerCase() })
    assert(usedNumber(otherCase.check), "The check accepted a used number typed in lower case: " + JSON.stringify(otherCase))
    journey.push("check: a used number typed in lower case is refused at its field")

    const issuer = await member(host.url, "issuer-six"), passes = generatedPageId("passes.Pass"), passPin = (await studioIdentity(issuer)).workPin
    const issued = await step(issuer, passPin, passes, "", "passes-issue", { pass_number: "P-1", holder: "Harbor Supplies" })
    assert(issued.outcome?.status === "confirmed", "Issuing a pass was not confirmed: " + JSON.stringify(issued))
    const old = issued.outcome.record
    const renewed = await step(issuer, passPin, passes, old, "passes-replace", { pass_number: "P-1" })
    assert(renewed.check.status === "invalid" && renewed.check.problem.rule === "used" && renewed.check.problem.cell === "pass_number",
      "Replacing a pass under its own number was not refused at its number: " + JSON.stringify(renewed))
    const desks = await openWork(issuer, adapters, passes, passPin)
    const direct = await installedAction(desks.request, "passes.replace", { pass: old, next: "pass-next" }, { pass_number: "P-1" }, crypto.randomUUID())
    assert(direct.kind === "refused" && direct.code === "action.write.unique_conflict", "The engine let a used-up record's number be used again: " + JSON.stringify(direct))
    const replaced = await step(issuer, passPin, passes, old, "passes-replace", { pass_number: "P-2" })
    assert(replaced.outcome?.status === "confirmed", "Replacing a pass under a new number was not confirmed: " + JSON.stringify(replaced))
    journey.push("replace: a used-up record keeps its number, as the engine requires; a new number is confirmed")

    const record = await loadQueue(collector, adapters, page, pin, order, "", 0, "all")
    const detail = record.detail[0]
    assert(detail && detail.title === "Harbor Supplies" && detail.amount.includes("2,500.00") &&
      detail.facts.some(fact => fact.label === "Order reference" && fact.value === order), "The record page does not show the recorded values")
    const evidence = await step(collector, pin, page, order, "receivables-record_report",
      { report_reference: "Deposit 2001", reported_minor: "1,000.00" })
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

    const credits = generatedPageId("receivables.BankCredit"), creditPin = reviewing.workPin
    const blank = await loadQueue(reviewer, adapters, credits, creditPin, "", "", 0, "all")
    const recording = blank.offers.find(offer => offer.id === "receivables-record_credit")
    const known = recording?.inputs.find(input => input.key === "order_ref")?.options.find(option => option.id === order)
    assert(recording && known && !recording.inputs.some(input => ["credit_code", "digest", "observed_at", "source_version", "x_new_source"].includes(input.key)),
      "Recording a credit asks a person for a system value: " + JSON.stringify(recording?.inputs.map(input => input.key)))
    const credited = await step(reviewer, creditPin, credits, "", "receivables-record_credit", { order_ref: order, ...Object.fromEntries(known.fills.map(fill => [fill.key, fill.value])),
      amount_minor: "1,000.00", direction: "credit", booking_date: "2026-12-01", source_system: "bank", source_ref: "statement-2001" })
    assert(credited.check.status === "ready" && credited.check.filled.filter(item => !item.stated).length === 4 && credited.check.filled.some(item => item.stated && item.value === "by_hand") && credited.outcome?.status === "confirmed" && credited.outcome.receipt,
      "Recording a credit without system values did not return a receipt: " + JSON.stringify(credited))
    const entry = (await loadQueue(reviewer, adapters, credits, creditPin, "", "", 0, "all")).rows[0]
    assert(entry && credited.outcome.after === "record" && credited.outcome.page === credits && credited.outcome.record === entry.id, "A recorded credit does not lead to its own record: " + JSON.stringify(credited.outcome))
    assert(["$1,000.00", order].every(part => credited.outcome!.about.split(" · ").includes(part)) && credited.outcome.about.split(" · ").length === 3,
      "The credit receipt does not name its amount, order and customer: " + credited.outcome.about)
    const shown = entry && (await loadQueue(reviewer, adapters, credits, creditPin, entry.id, "", 0, "all")).detail[0]
    assert(shown?.amount === "$1,000.00" && shown.groups.find(group => group.code === "unset")?.values.some(value => value.id === "allocated_at"),
      "An unallocated credit shows an allocation time: " + JSON.stringify(shown?.groups))
    journey.push("credit: order picked, amount typed as 1,000.00, " + credited.check.filled.map(item => item.label.toLowerCase()).join(", ") + " filled in; receipt " + credited.outcome.receipt.slice(0, 19))

    const supervisor = await member(host.url, "supervisor-four")
    const treasury = await model(supervisor)
    const tills = entryPoints(withDesks(treasury, []))
    const desk = await studioIdentity(supervisor)
    const areas = new Set(desk.workApps.map(app => app.id))
    assert(treasury.actions.length === 4 && tills.length === treasury.actions.length &&
      new Set(tills.map(point => point.action)).size === treasury.actions.length && tills.every(point => areas.has(point.page)),
      "Some granted treasury actions have no generated entry point: " + JSON.stringify(tills))
    assert(desk.workspaces.some(space => space.pins.some(app => app.label === "Finance")) && !areas.has(generatedPageId("treasury.CountVariance")) &&
      treasury.objects.every(object => object.domain === "treasury"), "The cash count applet did not group or hide treasury objects")
    journey.push("treasury navigation: " + desk.workApps.length + " generated areas, " + tills.length + "/" + treasury.actions.length + " supervisor actions reachable, variances hidden")
    const till = generatedPageId("treasury.CashAccount"), tillPin = desk.workPin
    const setup = await loadQueue(supervisor, adapters, till, tillPin, "", "", 0, "all")
    const cashier = setup.offers.find(offer => offer.id === "treasury-register_account")?.inputs.find(input => input.key === "assigned_cashier_id")
    assert(cashier?.kind === "reference" && cashier.options.map(option => option.id + "=" + option.label).join() === "user:cashier-five=Cashier",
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
    const sealed = (await loadQueue(supervisor, adapters, till, tillPin, "till-9", "", 0, "all")).detail[0]
    assert(sealed?.activityState === "protected" && !sealed.activity.length, "A record whose history is withheld does not say so: " + JSON.stringify([sealed?.activityState, sealed?.activity]))
    assert(sealed.facts.some(fact => fact.id === "assigned_cashier_id" && fact.value === "Cashier"), "The till shows an account ID where the workspace knows the name: " + JSON.stringify(sealed.facts))
    journey.push("till: history withheld for protected fields is stated; cashier shown by name")
    const opening = await step(supervisor, tillPin, till, "till-9", "treasury-open_shift", { expected_balance: "100.00" })
    assert(opening.outcome?.status === "confirmed" && opening.check.filled.some(item => item.key === "previous_shift" && item.value === "0"),
      "Opening a shift did not take the shift number from the till: " + JSON.stringify(opening))
    journey.push("treasury shift: opened with the till's own shift number " + opening.check.filled[0]!.value)

    const requests: string[] = []
    const reading: Send = (path, init) => { requests.push(path); return supervisor(path, init) }
    const arabic = /[\u0600-\u06ff]/
    const named = await studioIdentity(reading, "", "", "ar")
    assert(named.workspaces.some(space => space.title === "العمل" && space.pins.some(app => app.label === "المالية")) && named.workApps.some(app => app.title === "الأدراج النقدية"),
      "Generated navigation is not in Arabic: " + JSON.stringify([...named.workspaces.map(space => [space.title, space.pins.map(app => app.label)]), named.workApps.map(app => app.title)]))
    const tables = () => requests.filter(path => path.startsWith("/api/work/labels")).map(path => new URL(path, host.url).searchParams.get("area"))
    assert(JSON.stringify(tables()) === JSON.stringify([""]), "Navigation loaded an area's labels: " + JSON.stringify(tables()))
    const board = await loadQueue(reading, adapters, till, tillPin, "till-9", "", 0, "all", "ar")
    assert(board.available && JSON.stringify(tables()) === JSON.stringify(["", "treasury"]), "The page did not load only its own area's labels: " + JSON.stringify(tables()))
    assert([...board.columns.map(column => column.label), ...board.offers.map(offer => offer.label), ...board.detail.flatMap(detail => detail.facts.map(fact => fact.label))]
      .every(label => arabic.test(label) || label === "ID") && arabic.test(board.title) && board.detail[0]?.status === "مفتوحة", "The till page still shows English labels: " + JSON.stringify(board))
    journey.push("arabic: navigation, columns, actions, fields and status come from the installed lexicon; only the open area's labels load")

    const outsider = await model(observer)
    assert(!outsider.actions.length && !outsider.objects.length, "A member without roles saw generated areas")
    const hidden = await studioIdentity(observer)
    assert(!hidden.workApps.some(app => app.id.startsWith("g-treasury-") || app.id.startsWith("g-receivables-")), "The outsider can navigate to generated areas")
    journey.push("outsider: no generated areas in receivables or treasury")
    const members = [collector, reviewer, supervisor], open = await Promise.all(members.map(reach))
    installed = adapters.map(adapter => admitWorkPage(definitions, adapter).projection)
    const composed = await Promise.all(members.map(reach))
    const names = new Map([["Record credit", "receivables"], ["Open receivable", "receivables"], ["Register account", "cash-count"]])
    for (const [index, offers] of open.entries()) {
      const actions = (await model(members[index]!)).actions
      const lost = [...offers].filter(action => !composed[index]!.has(action))
      assert(!lost.length, "Installing the hand-written pages hid " + lost.join(", "))
      for (const [label, page] of names) if (actions.some(action => action.label === label)) {
        const who = await studioIdentity(members[index]!)
        const list = await loadQueue(members[index]!, adapters, page, who.workPin, "", "", 0, "all")
        assert(list.offers.some(offer => offer.label === label), "The installed page " + page + " has no way to " + label)
      }
    }
    journey.push("installed pages: " + installed.map(page => page.id).join(" and ") + " keep every action offered before they were installed (" +
      open.map(offers => offers.size).join(", ") + ")")
    process.stdout.write("Generated journey passed\n" + journey.map(line => "- " + line).join("\n") + "\n")
  } finally {
    await host.close()
    await rm(run, { recursive: true, force: true })
  }
}

await verify()
