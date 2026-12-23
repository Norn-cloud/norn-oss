import { isArabic, months } from "./area-text.ts"
import { pageLocale, spokenAnswer, takesLocale } from "./page-text.ts"
import { connectors, requirements, manage } from "./connectors.ts"
import { overview as defaultOverview, shell, explorer, recordSupport, shellSupport, hostBindings, limits, sampleMaps, sampleOntology, samplePages } from "./overview.ts"
import { studioLayout } from "./layout-preview.ts"
import { phraseView, studioIntent } from "./intent.ts"
import { ruleValue, ruleView } from "./rule-sentence.ts"
import { ruleSheet } from "./rule-grid.ts"
import { layoutGraph } from "./graph.ts"
import { studioEdit, studioView } from "./studio-client.ts"
import { adapters, ordinary, mountedWork, studioIdentity, turnedAway, studioPath, sampleOrigin, signOutAt, trySample } from "./operations.ts"
import { loadInbox, prepareStep, shownQueue, submitStep, showProtected, queueInput, unavailableQueue } from "./work-actions.ts"
import { actBudget, loadPlan, previewBudget } from "./budget.ts"
import { applyPlan, checkPlan, previewPlan } from "./decide.ts"
import { importData, transferRecords } from "./work-import.ts"
import { hideProtected, RecordsMoved, workNames, workReturn } from "./work-session.ts"
import { choice, sessionSources, workspaceNavigation } from "./navigation.ts"
import { installedStudio, studioRecords } from "./studio-access.ts"
import { assertHostBinding } from "./bindings.ts"
import { changeSummary, changeTimeline, recordHistory, reportedField, sourceSummary } from "./record-history.ts"
import { reviewLookup } from "./lookup.ts"
import { installedWork } from "./installed-views.ts"
import { viewPage } from "./view-present.ts"
import { reviewChange, reportEvidence } from "./view-review.ts"
import { openDrawer, type purchasingRead } from "./installed.ts"
import { fixedOptions, declaredOptions, collectionOptions } from "./cardinality.ts"
import { exploreOntology, objectTone, explorerColors } from "./ontology.ts"
import { type OntologyType, installedOntology, collection, evidence, fieldLineage, requireRecordRead, objectLinks, objectTimeline, proposeDashboard, recordReply, reply } from "./objects.ts"
import { formatMoney } from "./record-model.ts"
import { AutomationStartError, automationCatalog, readAutomationRun, startAutomationRun } from "./automation.ts"
import { sampleOrders as orders, examples, checkSheet } from "./samples.ts"
import { workOrigin } from "./value-origin-work.ts"
import { present, type MetricValues } from "./screens.ts"
import { createClientStore, openChannel, type Ask } from "./client-store.ts"
import { joins, keptRead, shown } from "./kept-reads.ts"
import { createWorkspaceTab, organizationProfile, sessionResult, type OrganizationDirectory } from "./workspace-context.ts"
import type { Send } from "./work-session.ts"
export type { OrganizationDirectory, OrganizationOption } from "./workspace-context.ts"
import { workspace, requireShellRead, savedDashboard } from "./dashboard.ts"
import { chartData } from "./chart.ts"
import { gridData, gridRanks, type GridSource } from "./grid.ts"
import type { Result, Storage } from "./app.contract.d.ts"

export const grants = "net.fetch https://studio.example.invalid"

const operationsOrigin: string = ""
const sampleRoot: string = ""
const preview = grants.includes("http://127.0.0.1:8765")
function localScreens() {
  if (!preview) throw Error("Local preview only")
  return fetch("http://127.0.0.1:8765/__norn/screens?stream=1", {
    mode: "cors", credentials: "omit", redirect: "error", cache: "no-store",
    exactStream: event => {
      if (event.type !== "message" || typeof event.data !== "string") throw Error("Preview disconnected")
      return present(JSON.parse(event.data), limits)
    },
  })
}

const facts = [
  { key: "order_id", column: "ORDER_NO", type: "Text", samples: ["ORD-1045", "ORD-1045", "ORD-1045"], value: "ORD-1045", rule: "Match the order number across all three sources." },
  { key: "customer", column: "CUST_NAME", type: "Party", samples: ["Northwind Trading", "Northwind Trading Co.", "NORTHWIND TRADING"], value: "Northwind Trading", rule: "Compare the buyer names before linking the order to a customer." },
  { key: "amount", column: "TOTAL_AMT", type: "Money", samples: ["48,200.00", "48,200.00", "48200.00"], value: "48,200.00", rule: "The two purchase order lines add up to the total in the email." },
  { key: "currency", column: "CURR", type: "Currency", samples: ["USD", "USD", "usd"], value: "USD", rule: "Normalize the currency code to uppercase." },
  { key: "order_date", column: "ORD_DT", type: "Date", samples: ["6 Dec 2026", "2026-12-06", "06/12/2026"], value: "2026-12-06", rule: "Read the ERP date as day, month, year." },
  { key: "paid", column: "PAID_AMT", type: "Money", samples: ["20,000.00", "20,000.00", "0.00"], value: "20,000.00", rule: "The buyer says they sent the deposit. The ERP records zero received. Check the bank receipt before changing the paid amount." },
] as const

const usd = (n: number) => "$" + String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
const total = orders.reduce((sum, o) => sum + o.amount, 0)
const peak = Math.max(...orders.map(o => o.amount))
type Snapshot = Awaited<ReturnType<typeof purchasingRead>>

const dateLabel = (iso: string) => {
  const [year, month, day] = iso.split("-")
  return Number(day) + " " + months[Number(month) - 1] + " " + year
}

function operations(snapshot?: Snapshot, active:{catalog:boolean;saved:boolean;purchases?:boolean} = {catalog:false,saved:false},
  pin = "", details = false):Result<"orderBook"> {
  const overview = present(defaultOverview, limits)
  const sources = sessionSources({...active,purchases:!!snapshot || (!details && active.purchases === true)})
  const spaces = preview ? shell.spaces : shell.spaces.map(space => ({
    ...space, apps: space.apps.map(app => ({
      ...app, pages: app.pages.filter(page => sources.has(page.source)),
    })).filter(app => app.pages.some(page => page.audience !== "preview")),
  }))
  const { rows: orders, total, received, unpaid } = snapshot ?? { rows: [], total: 0, received: 0, unpaid: 0 }
  const currency = snapshot?.currency ?? ""
  const money = (amount: number) => currency === "USD" ? usd(amount) : formatMoney(String(amount), currency)
  const open = orders.filter(o => o.amount > o.received)
  const newest = orders[0]?.placed
  const oldest = orders[orders.length - 1]?.placed
  const range = !oldest || !newest ? "" : oldest === newest ? dateLabel(oldest)
    : (oldest.slice(0, 7) === newest.slice(0, 7) ? Number(oldest.slice(8)) : dateLabel(oldest)) + "–" + dateLabel(newest)
  const metrics = {
    total: { label: "Order value", value: money(total), tone: "indigo", share: 100 },
    received: { label: "Received", value: money(received), tone: "emerald", share: Math.round(received / Math.max(1, total) * 100) },
    due: { label: "Outstanding", value: money(total - received), tone: "amber", share: 100 - Math.round(received / Math.max(1, total) * 100) },
    unpaid: { label: "Open orders", value: String(unpaid), tone: "violet", share: Math.round(unpaid / Math.max(1, orders.length) * 100) },
  } satisfies MetricValues
  const statusOf = (o: { received: number; amount: number }) => o.received === 0 ? { value: "Awaiting receipt", tone: "amber" }
    : o.received === o.amount ? { value: "Paid", tone: "emerald" } : { value: "Part paid", tone: "indigo" }
  const table: GridSource = {
    columns: [{ id: "order", label: "Order", kind: "reference", width: 120 }, { id: "customer", label: "Customer", kind: "text", width: 200 },
      { id: "status", label: "Status", kind: "status", width: 156 }, { id: "day", label: "Date", kind: "date" },
      { id: "amount", label: "Order value", kind: "number", width: 124 }, { id: "due", label: "Balance", kind: "number", width: 124 }],
    rows: orders.map(o => ({ key: o.id, values: { order: o.id, customer: o.customer, status: statusOf(o), day: o.placed,
      amount: { value: o.amount, text: money(o.amount) }, due: { value: o.amount - o.received, text: money(o.amount - o.received) } } })),
  }
  const grid = gridData(table, { limit: Math.max(1, orders.length) })
  const ranks = gridRanks(table)
  return {
    columns: grid.columns,
    pin, details, currency, connected: !!snapshot, local: preview, range,
    overview, metrics: snapshot ? Object.entries(metrics).map(([id, metric]) => ({ id, ...metric })) : [],
    ...workspaceNavigation(spaces,"operations",preview,{
      purchases:{preview:{caption:snapshot ? money(total) + " ordered" : "",values:[...orders].reverse().map(o => o.amount)}},
      balance:{badge:snapshot ? String(unpaid) : "",preview:{caption:snapshot ? money(total - received) + " due" : "",values:open.map(o => o.amount-o.received)}},
    }),
    chart: chartData({ kind: "stacked", format: /^[A-Z]{3}$/.test(currency) ? { style: "currency", currency } : { style: "number" },
      formatter: money,
      series: [{ id: "received", label: "Received", tone: metrics.received.tone }, { id: "due", label: "Outstanding", tone: metrics.due.tone, hollow: true }],
      points: [...orders].reverse().map(o => ({ id: o.id, label: dateLabel(o.placed).slice(0, -5), values: [o.received, o.amount - o.received] })) }),
    share: metrics.received.share,
    previewRows: limits.preview,
    layouts: declaredOptions(limits, defaultOverview, plan => choice(plan.title, "chart", "indigo", plan.title, plan.id)),
    scopes: fixedOptions(limits, choice("All", "list", "indigo"), choice(`Open · ${unpaid}`, "timer", "amber", "Open", "Open")),
    open: String(unpaid),
    rows: orders.map((o, i) => ({
      cells: grid.rows[i]!.cells, ranks: ranks[i]!,
      id: o.id, version: o.version, flagged: o.flagged, customer: o.customer, day: dateLabel(o.placed),
      reported: o.reported > o.received ? money(o.reported) : "", reference: o.reference, canReview: preview, amount: money(o.amount),
      initials: o.customer.split(" ").map(part => part[0]).join(""),
      receivedShare: Math.round(o.received / o.amount * 100),
      received: money(o.received), due: money(o.amount - o.received), open: o.amount > o.received,
      status: statusOf(o).value, tone: statusOf(o).tone,
    })),
  }
}

const sourceSystems = [
  { id: "Email", label: "Email · Order confirmation", icon: "symbol:mail", tone: "violet", record: "Dana Okafor · Purchasing · 6 Dec, 09:14" },
  { id: "PDF", label: "PDF · Purchase order 7781", icon: "symbol:document", tone: "rose", record: "Page 1 · Northwind Trading" },
  { id: "ERP", label: "ERP · Row 214", icon: "symbol:layers", tone: "indigo", record: "ERP source row" },
]
const orderMappings = facts.map(f => ({
  id: f.key, from: f.column, to: "Order." + f.key, zen: f.type,
  label: f.key === "paid" ? "Needs receipt" : "Proposed",
  tone: f.key === "paid" ? "amber" : "neutral",
}))
const orderFields = facts.map(f => ({
  id: f.key, label: "Order." + f.key, from: f.column, to: "Order." + f.key, type: f.type, rule: f.rule,
  sources: sourceSystems.map((s, i) => ({ ...s, id: s.id, value: f.samples[i]! })),
}))
const orderRecords = orders.map(o => ({ id: o.id, cells: [o.id, o.customer.toUpperCase(), o.amount.toFixed(2), "usd",
  String(o.day).padStart(2, "0") + "/12/2026", o.received.toFixed(2)].map((value, i) => ({ id: facts[i]!.column, value })) }))
const objectColors = explorerColors(explorer)
function colorDataset<T extends {target:string}>(dataset:T) {
  return {...dataset, tone:objectTone(dataset.target,objectColors)}
}
function colorPage({assistant, ...page}: ReturnType<typeof collection> & {assistant?: "cards" | "drafts" | undefined}, denied = false) {
  const label = (state: string) => state.replace(/[_-]+/g, " ").replace(/^[a-z]/, c => c.toUpperCase())
  return {...page, denied, held:false, away:false, tone:objectTone(page.id,objectColors), reads:{
    ...recordSupport, assistant:preview || !!assistant, dashboardDrafts:preview || assistant === "drafts",
  },
    rows:page.rows.map(item => ({...item, stateLabel:label(item.state)})),
    states:page.states.map(stage => ({...stage, label:label(stage.id)}))}
}
function studioDatasets() {
  const sourceIndexes = [0, 1, 2, 4]
  return [
    { id: "Orders", title:"Orders", caption:"orders.csv", file: "orders.csv", target: "Order", count: orders.length, columns: facts.length, explanation: "",
      kind: "bars", summary: usd(total), marks: [...orders].reverse().map(o => ({
        id: o.id, name: String(o.day), value: usd(o.amount), size: Math.round(o.amount / peak * 58),
      })), records: orderRecords, mappings: orderMappings, fields: orderFields },
    ...examples.map(item => {
      const hours = item.target === "TimeEntry"
      const values = item.rows.map(row => Number(row[2]))
      const sum = values.reduce((a, b) => a + b, 0)
      const mappings = item.outputs.map((output, i) => {
        const from = item.columns[sourceIndexes[i]!]!
        const id = item.target + "." + output
        const type = output === "duration" || output === "total" ? "Number"
          : output === "milestone" || output === "invoice" ? "Reference" : "Text"
        return { id, from, to: item.target + "." + output, zen: type, label: "Mapped", tone: "indigo" }
      })
      const fields = mappings.map((mapping, i) => {
        const source = item.columns[sourceIndexes[i]!]!
        const columnIndex = sourceIndexes[i]!
        return { id: mapping.id, label: mapping.to, from: source, to: mapping.to, type: mapping.zen,
          rule: "Read " + source + " from " + item.file + " into " + mapping.to + ".",
          sources: item.rows.map(row => ({ id: row[0]!, label: item.file, icon: "symbol:document", tone: "indigo",
            record: "Row " + row[0], value: row[columnIndex]! })) }
      })
      const records = item.rows.map(row => ({ id: row[0]!, cells: item.columns.map((column, i) =>
        ({ id: column, value: row[i]! })) }))
      return { id: item.label, title:item.label, caption:item.file, file: item.file, target: item.target, count: item.rows.length,
        columns: item.columns.length, explanation: item.explanation, kind: hours ? "hours" : "receipt",
        summary: hours ? sum + " h" : usd(sum),
        marks: item.rows.map(row => ({ id: row[0]!, name: hours ? row[1]! : row[3]!,
          value: hours ? row[2]! + " h" : usd(Number(row[2])),
          size: Math.round(Number(row[2]) / Math.max(1, ...values) * 58) })),
        records, mappings, fields,
      }
    }),
  ]
}

function studio(): Result<"catalog"> {
  return {
    pillLimit:limits.pills,
    work:operations(),
    ...workspaceNavigation(shell.spaces,"studio",preview,preview ? {
      datasets:{preview:{caption:"Rows per dataset",values:[orders.length,...examples.map(item => item.rows.length)]}},
      fields:{preview:{caption:facts.length + " order fields",values:[]}},
    } : {}),
    datasets: preview ? [...studioDatasets(), ...sampleMaps].map(colorDataset) : [],
  }
}

function exampleOrders(after: string, size: number, limit: number, eager: boolean) {
  const offset = Number(after)
  if (!Number.isSafeInteger(offset) || offset < 0 || (size && (offset >= size || offset % limit)) ||
      ![50, 100, 200, 500, 1000].includes(limit) || ![0, 1000, 10000, 100000, 1000000].includes(size))
    throw Error("Invalid sample window")
  const next = offset + limit < size ? String(offset + limit) : ""
  const stages = ["Awaiting receipt", "Part paid", "Paid"]
  const paid = facts.find(f => f.key === "paid")!
  const templates = orders.map(o => {
    const source = !size && o.id === orders[0]!.id
    return { id: o.id, name: o.customer, state: stages[o.received === 0 ? 0 : o.received < o.amount ? 1 : 2]!,
      detail: {
        fields: [
          { id: "Customer", value: o.customer }, { id: "Order date", value: o.day + " Dec 2026" },
          { id: "Order value", value: usd(o.amount) }, { id: "Received", value: usd(o.received) },
          { id: "Outstanding", value: usd(o.amount - o.received) }, { id: "Currency", value: "USD" },
        ],
        note: source ? "The buyer reported a $20,000 deposit. The ERP shows $0 received. Check the bank receipt before updating the balance." : "",
        lineage: source ? ["Email", "PDF", "ERP"].map((id, i) => ({ id, value: "$" + paid.samples[i]! })) : [],
        rules: [{ id: "Payment", value: "Only recorded receipts reduce the balance." }],
        history: [{ id: o.day + " Dec 2026", value: "Order placed · " + usd(o.amount) }],
      },
    }
  })
  const data = !size ? templates : Array.from({ length: Math.min(limit, size - offset) }, (_, i) => ({
    ...templates[(offset + i) % templates.length]!, id: "ORD-" + (offset + i + 1),
  }))
  return collection("Order", data, stages, ["Order"], "", next, after, size ? String(size - limit) : "", size, eager, shell.recordSections)
}

function studioEntry<T extends { id: string }>(entry: T, fallback = "neutral") {
  return { ...entry, tone: "tone" in entry && typeof entry.tone === "string" ? entry.tone : fallback }
}

async function startRun(send: Send, flow: string, id: string, pin: string) {
  let requested = false
  let sent = false
  let refusal: {code?: unknown; message?: unknown} | undefined
  try {
    const started = await startAutomationRun(async (path, init) => {
      requested = true
      if (init.method === "POST") sent = true
      const response = await send(path, init)
      if (init.method === "POST" && !response.ok && response.status < 500) {
        const body = await response.clone().json().catch(() => undefined)
        refusal = body?.refusal ?? body?.error ?? body
      }
      return response
    }, flow, id, pin)
    return { pin: started.pin, sent, runs: [started.run], code: "", message: "" }
  } catch (error) {
    if (!sent) return { pin, sent, runs: [], code: requested ? "client.workspace" : "client.invalid_run_id",
      message: requested ? "Couldn’t confirm the workspace. Check your connection and try again."
        : "Use up to 128 letters, digits, dots, underscores, colons or hyphens for the run ID." }
    if (!(error instanceof AutomationStartError) || error.reason === "unavailable") throw error
    await workspace(send, pin)
    const readable = (value: unknown) => typeof value === "string" && value.trim() && value.length <= 400 &&
      !/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(value) ? value.trim() : ""
    const code = readable(refusal?.code) || "HTTP " + error.status
    const message = readable(refusal?.message) || error.message
    return { pin, sent, runs: [], code, message }
  }
}

const studioOrigin = preview ? "http://127.0.0.1:8765" : "https://studio.example.invalid"
const store = createClientStore({ channel: openChannel("norn.client-store"), dropped: hideProtected })
let refusals = 0, question = 0
const heeded: Send = async (path, init) => {
  const response = await fetch(studioOrigin + sampleRoot + path, init)
  if (await turnedAway(response)) {
    refusals++
    store.drop(true)
  }
  return response
}
const tab = createWorkspaceTab(store.watch(heeded), studioOrigin,
  path => studioPath(operationsOrigin, path), () => store.drop())
type Kept = Record<string, unknown> & { held?: boolean }

const unsettled = (error: unknown) => error instanceof RecordsMoved

const unread = (name: string) => (error: unknown) => {
  if (name === "workQueue" && unsettled(error)) return shown(unavailableQueue(), false, false, 0)
  throw error
}

function lasting(value: unknown) {
  const items = (Array.isArray(value) ? value : [value]) as Kept[]
  return items.length > 0 && items.every(item => item.available !== false && item.denied !== true && item.naming !== true && !item.hideAfter)
}

function shownVersions(value: unknown) {
  const found: Record<string, number> = {}
  for (const item of (Array.isArray(value) ? value : [value]) as Kept[])
    for (const row of [item.rows, item.detail].flat() as (Kept | undefined)[])
      if (row && typeof row.id === "string" && typeof row.version === "number") found[JSON.stringify([item.id ?? "", row.id])] = row.version
  return found
}

const signedOff = { name: "", email: "", org: "", pin: "", signedOut: false, ...ordinary, ...organizationProfile(null) }

const accountOf = (profile: { pin: string; workspacePin: string }) => profile.pin + profile.workspacePin
const stateOf = (profile: { access: string; mark: string }) => JSON.stringify([profile.access, profile.mark])
let entered = { account: "", state: "" }, due = false, checks = 0, reads = 0

export async function session(persisted = "", locale = "en") {
  if (preview) return signedOff
  return locale ? enter(persisted, locale) : check(persisted)
}

async function check(persisted: string) {
  const turn = ++checks, profile = await readSession(persisted, "", 15_000)
  if (turn === checks) due = accountOf(profile) === entered.account && stateOf(profile) !== entered.state
  return profile
}

async function enter(persisted: string, locale: string) {
  const turn = ++reads, renewing = due, until = Date.now() + 60_000
  for (;;) {
    try {
      const profile = await readSession(persisted, locale, renewing ? Math.max(1, Math.min(30_000, until - Date.now())) : 30_000)
      if (turn === reads) {
        due = false
        if (!profile.unread) entered = { account: accountOf(profile), state: stateOf(profile) }
      }
      return profile
    } catch (error) {
      if (!renewing || turn !== reads) throw error
      if (Date.now() + 5_000 >= until) {
        due = false
        throw error
      }
      await new Promise(done => setTimeout(done, 5_000))
      if (turn !== reads) throw error
    }
  }
}

async function readSession(persisted: string, locale: string, limit: number) {
  try {
    if (persisted) await tab.restore(persisted)
    if (!tab.recovery()) {
      const once = tab.capture(), signal = AbortSignal.timeout(limit)
      const profile = await studioIdentity((path, init) => once(path, { ...init, signal }), operationsOrigin, studioOrigin, locale, entered.account)
      if (!tab.recovery()) return profile
    }
  } catch (error) {
    if (!tab.recovery()) throw error
  }
  const recovery = tab.recovery()!
  const signedOut = recovery.reason === "UNAUTHORIZED"
  return { ...signedOff, signedOut, accountUrl: studioOrigin + "/", orgDirect: true,
    pin: signedOut ? "" : JSON.stringify([recovery.actor, null]) }
}

export function accounts(pin: string) {
  return tab.accounts(pin)
}

export async function organizationDirectory(pin: string): Promise<OrganizationDirectory & { staff: boolean }> {
  const found = await tab.directory(pin)
  return { ...found, staff: found.currentMode === "sample" && await staffPages().catch(() => false) }
}

async function staffPages() {
  const response = await fetch(studioOrigin + "/company/staff-pages.json", { credentials: "same-origin", cache: "no-store", redirect: "error" })
  if (!response.ok || !response.headers.get("content-type")?.startsWith("application/json")) return false
  const told: unknown = await response.json()
  return !!told && typeof told === "object" && "staffPages" in told && told.staffPages === 1
}

export function selectOrganization(pin: string, key: string) {
  return tab.select(pin, key)
}

export function switchAccount(pin: string, destination: string) {
  return tab.select(pin, destination, true).then(sessionResult)
}

async function pickedText(storage: Storage, path: string, limit: number, kind: string) {
  if (!/^app:\/tmp\/picked\/[A-Za-z0-9._-]+$/.test(path) || path.endsWith("/..") || path.endsWith("/."))
    throw Error("Pick one " + kind + " file.")
  const check = () => Error("Choose a smaller " + kind + " file.")
  const info = await storage.fs.stat(path)
  if (!info.isFile || info.size > limit) throw check()
  const bytes = await storage.fs.readFile(path)
  if (bytes.byteLength > limit) throw check()
  return new TextDecoder("utf-8", {fatal:true}).decode(bytes)
}

function importSource(value: unknown) {
  const source = value as { path?: unknown; contents?: unknown; kind?: unknown } | null
  if (!source || typeof source.path !== "string" || typeof source.contents !== "string" || typeof source.kind !== "string")
    throw Error("Invalid import source")
  return { path: source.path, contents: source.contents, kind: source.kind }
}

async function importRecords(workSend: Send, storage: Storage, page: string, pin: string, source: unknown, approval: string, language: string) {
  let { path, contents, kind } = importSource(source)
  if (kind !== "file" && (path || contents)) throw Error("Choose one import source")
  if (kind === "records" || kind === "incoming") return transferRecords(workSend,adapters,page,pin,approval,kind === "incoming",language)
  if (kind !== "file" && kind !== "sample") throw Error("Unknown import source")
  const sample = kind === "sample"
  if (path) {
    if (contents || sample) throw Error("Pick one CSV file")
    contents = await pickedText(storage,path,262144,"CSV")
  }
  return importData(workSend,adapters,page,pin,contents,sample,approval,language)
}

export function answer(name: string, args: readonly unknown[], _store: unknown, storage: Storage): ReturnType<typeof respond> {
  assertHostBinding(hostBindings,name,args,preview,exactHost() === "web" ? "web" : "native")
  const kept = keptRead(name)
  if (!kept || (preview && name === "objects")) return told(name, args, storage)
  const asked = kept.purpose ? args.slice(0, -1) : args, purpose = kept.purpose ? args.at(-1) : "show", owner = asked[kept.owner]
  if (purpose !== "show" && purpose !== "ahead" && purpose !== "live") throw Error("Unknown read purpose")
  const load = async () => told(name, asked, storage)
  if (purpose === "live") return load().then(value => shown(value, false, false, 0)).catch(unread(name))
  const ask: Ask<Awaited<ReturnType<typeof respond>>> = { key: [name, ...asked], owner: typeof owner === "string" ? owner : "", load,
    mark: shown, unsettled, keeps: lasting, versions: shownVersions }
  if (purpose === "ahead") return store.ahead(ask)
  const found = store.show(ask)
  return found instanceof Promise ? found.catch(unread(name)) : found
}

function told(name: string, args: readonly unknown[], storage: Storage): ReturnType<typeof respond> {
  const locale = pageLocale(name,args)
  const found = respond(name, takesLocale(name) ? args.slice(0,-1) : args, storage, locale)
  return isArabic(locale) ? spokenAnswer(name,locale,found) : found
}

function respond(name: string, args: readonly unknown[], storage: Storage, locale: string) {
  requireRecordRead(recordSupport, name, args[3])
  if (!preview) requireShellRead(shellSupport, name)
  const send = store.reader(tab.capture(), !joins(name))
  const workSend = operationsOrigin || preview ? send : mountedWork(send)
  if (name === "reviewLookup") return reviewLookup(args[0],args[1])
  if (name === "ontology" && typeof args[0] === "string") {
    if (preview) {
      const fields = orderFields.map(f => ({id:f.id, label:f.id.replace(/_/g," "), type:f.type}))
      const example: OntologyType = {id:"Order", label:"Order", namespace:"", owner:"", manager:"",
        description:"Sample purchase orders from Work.", sourceDomain:"Orders CSV",
        fields, fieldCount:fields.length, interfaces:[], outgoing:[], incoming:[],
        mappings:orderFields.map(f => ({ id:f.id, source:"orders.csv", from:f.from, to:f.to, rule:f.rule }))}
      return exploreOntology([...(sampleOntology.types as OntologyType[]), example], limits, objectColors, explorer)
    }
    if (exactHost() !== "web") throw Error("A Studio web session is required")
    return installedOntology(send, args[0]).then(catalog => exploreOntology(catalog.types, limits, objectColors, explorer))
  }
  if (name === "studioAccess" && !preview && typeof args[0] === "string" && typeof args[1] === "string" && exactHost() === "web")
    return installedStudio(send,args[0],args[1],shell.spaces,shellSupport).then(({types,datasets,...menu}) =>
      ({...menu,index:exploreOntology(types,limits,objectColors,explorer),datasets:datasets.map(colorDataset)}))
  if ((preview || exactHost() === "web") && name === "connectorCatalog" && args.length === 1 && typeof args[0] === "string")
    return preview ? {enabled:false,linked:false,scope:"",pin:"",apps:[]} : connectors(send,args[0])
  if (!preview && exactHost() === "web" && name === "connectorRequirements" && args.length === 2 && typeof args[0] === "string" && typeof args[1] === "string")
    return requirements(send,args[0],args[1])
  if (!preview && exactHost() === "web" && name === "connectorChange" && args.length === 5 && args.every(x => typeof x === "string"))
    return manage(send,...args as [string,string,string,string,string])
  if (!preview && exactHost() === "web") {
    if (name === "studioAppFile" && typeof args[0] === "string")
      return pickedText(storage,args[0],128000,"Studio app").then(text => ({text}))
    if (name === "studioLayout") return studioLayout(...args as Parameters<typeof studioLayout>)
    if (name === "drawGraph") return layoutGraph(...args as Parameters<typeof layoutGraph>)
    if (name === "ruleView") return ruleView(...args as Parameters<typeof ruleView>)
    if (name === "ruleSheet") return ruleSheet(...args as Parameters<typeof ruleSheet>)
    if (name === "ruleValue") return ruleValue(...args as Parameters<typeof ruleValue>)
    if (name === "studioIntent") return phraseView(studioIntent(...args as Parameters<typeof studioIntent>))
    if (name === "studioView") return studioView(workSend,...args as [string,string,string,string,string])
      .then(panel => ({ ...panel, stateTone: "stateTone" in panel && typeof panel.stateTone === "string" ? panel.stateTone : "neutral",
        apps: panel.apps.map(entry => studioEntry(entry)), rows: panel.rows.map(entry => studioEntry(entry)),
        starters: panel.starters.map(entry => studioEntry(entry)), members: panel.members.map(entry => studioEntry(entry)), cases: panel.cases.map(entry => studioEntry(entry)) }))
    if (name === "studioEdit") return studioEdit(workSend,...args as [string,string,string,string,string,unknown])
      .then(result => ({ ...result, checks: result.checks.map((entry, index) => studioEntry(entry,
        result.outcome === "allowed" ? "emerald" : result.stopped && index === result.checks.length - 1 ? "rose" : "neutral")) }))
  }
  if (name === "workInbox" && typeof args[0] === "string") return loadInbox(workSend,adapters,args[0],typeof args[1] === "string" ? args[1] : "en")
  if (name === "workQueue") return shownQueue(workSend,adapters,...queueInput(...args as [string,string,string,unknown]))
  if (name === "valueOrigin" && typeof args[0] === "string" && typeof args[2] === "string")
    return workOrigin(workSend,adapters,args[0],args[1],args[2])
  if (name === "loadPlan") return loadPlan(workSend,adapters,...args as [string,string,string])
  if (name === "previewPlan") return previewPlan(...args as [string,unknown])
  if (name === "previewBudget") return previewBudget(...args as [string,unknown])
  if (name === "checkPlan") return checkPlan(workSend,adapters,...args as [string,string,string,unknown])
  if (name === "actBudget") return actBudget(workSend,adapters,...args as [string,string,string,unknown,string,string,string])
  if (name === "applyPlan") return applyPlan(workSend,adapters,...args as [string,string,string,unknown,string,string])
  if (name === "checkStep") return prepareStep(workSend,adapters,...args as [string,string,string,string,unknown,string])
  if (name === "submitStep") return submitStep(workSend,adapters,...args as [string,string,string,string,unknown,string])
  if (name === "workNames" && typeof args[0] === "string") return workNames(...args as [string,string])
  if (name === "workReturn") return workReturn(workSend,...args as [string,string,string,string,string,unknown])
  if (name === "showProtected") return showProtected(workSend,adapters,...args as [string,string,string,string,string,string])
  if (name === "inspectImport") return importRecords(workSend,storage,String(args[0]),String(args[1]),args[2],"",String(args[3]))
  if (name === "recordImport" && args[3]) return importRecords(workSend,storage,...args as [string,string,unknown,string,string])
  if (name === "trySample" && operationsOrigin === sampleOrigin && !preview && exactHost() === "web") return trySample(send,args[0])
  if (name === "profile" && args.length === 2 && args.every(item => typeof item === "string")) {
    if (!preview && exactHost() !== "web") throw Error("A Studio web session is required")
    if (typeof args[1] === "string" && args[1].startsWith("@")) return { ...signedOff, asked: Date.now(), beat: Number(args[1].slice(1)), refusals }
    if (typeof args[0] === "string" && typeof args[1] === "string" && args[1].startsWith("?")) {
      const now = Number(args[1].slice(1))
      if (now !== question) {
        question = now
        store.returned()
      }
      return session(args[0], "")
    }
    return session(...args as [string?, string?])
  }
  if (!preview && name === "accounts" && args.length === 1 && typeof args[0] === "string" && exactHost() === "web")
    return accounts(args[0])
  if (!preview && name === "organizationDirectory" && args.length === 1 && typeof args[0] === "string" && exactHost() === "web")
    return organizationDirectory(args[0])
  if (!preview && name === "selectOrganization" && args.length === 2 && typeof args[0] === "string" && typeof args[1] === "string" && exactHost() === "web")
    return selectOrganization(args[0], args[1])
  if (!preview && name === "sessionChange" && args.length === 2 && typeof args[0] === "string" && typeof args[1] === "string" && exactHost() === "web")
    return operationsOrigin === sampleOrigin && args[1].startsWith("/") ? signOutAt((path, init) => fetch(studioOrigin + path, init), args[1]).finally(() => store.drop(true))
      : switchAccount(args[0], args[1])
  if (name === "keepPage" && preview && args.length === 3 && typeof args[0] === "string" &&
      typeof args[1] === "string" && typeof args[2] === "boolean") {
    return send("/__norn/page", {method:"POST",redirect:"error",credentials:"same-origin",
      headers:{"content-type":"application/json"},body:JSON.stringify({id:args[0],ticket:args[1],save:args[2]})
    }).then(response => {
      if (!response.ok) throw Error("Page changed")
      return response.json()
    })
  }
  if (name === "previewPage" && preview && typeof args[0] === "string" && typeof args[1] === "number") {
    return send("/__norn/page", {method:"POST",redirect:"error",credentials:"same-origin",
      headers:{"content-type":"application/json"},body:JSON.stringify({source:args[0],revision:args[1]})
    }).then(response => {
      if (!response.ok) throw Error("Page preview refused")
      return response.json()
    })
  }
  if (name === "compose" && preview && typeof args[0] === "string" && typeof args[1] === "boolean" && typeof args[2] === "boolean") {
    return send("/__norn/compose", { method: "POST", redirect: "error", credentials: "same-origin",
      headers: { "content-type": "application/json" }, body: JSON.stringify({ title: args[0], open: args[1], chart: args[2] })
    }).then(response => {
      if (!response.ok) throw Error("Screen unavailable")
      return response.json()
    })
  }
  if (name === "openDrawer" && preview && typeof args[0] === "string" && typeof args[1] === "string")
    return openDrawer((path, init) => send("/__norn" + path, init), args[0], args[1])
  if (name === "objectLinks" && !preview && typeof args[0] === "string" && typeof args[1] === "string" &&
      typeof args[2] === "string" && exactHost() === "web")
    return objectLinks(send, args[0], args[1], args[2]).then(result => [{
      ...result, items:result.items.map(link => ({...link,tone:objectTone(link.type,objectColors)})),
    }])
  if (!preview && exactHost() === "web" && typeof args[0] === "string" && typeof args[1] === "string" &&
      typeof args[2] === "string") {
    const type = args[0], id = args[1], pin = args[2]
    if (name === "objectTimeline" && typeof args[3] === "number")
      return recordSupport.changes ? recordHistory(send,type,id,pin,args[3]).then(doc=>[changeTimeline(doc)]) :
        objectTimeline(send,type,id,pin).then(result=>[result])
    if (typeof args[3] === "string" && typeof args[4] === "number") {
      const field = args[3]
      if (name === "evidence")
        return recordSupport.changes
          ? recordHistory(send,type,id,pin,args[4]).then(field === "Lineage" ? sourceSummary : changeSummary)
          : evidence(send,type,id,pin,field)
      if (name === "fieldLineage")
        return recordSupport.changes ? recordHistory(send,type,id,pin,args[4]).then(doc=>[reportedField(doc,field)]) :
          fieldLineage(send,type,id,pin,field).then(result=>result ? [{...result,status:"recorded"}] : [])
    }
  }
  if (name === "automationCatalog" && preview) return []
  if (name === "automationCatalog" && !preview && typeof args[0] === "string" && typeof args[1] === "string" && exactHost() === "web")
    return automationCatalog(send, args[0], args[1]).then(result => [result])
  if (name === "startAutomationRun" && !preview && typeof args[0] === "string" && typeof args[1] === "string" &&
      typeof args[2] === "string" && exactHost() === "web")
    return startRun(send, args[0], args[1], args[2])
  if (name === "readAutomationRun" && !preview && typeof args[0] === "string" && typeof args[1] === "string" && exactHost() === "web")
    return readAutomationRun(send, args[0], args[1])
  if (name === "proposeDashboard" && !preview && typeof args[0] === "string" && typeof args[1] === "string" && exactHost() === "web")
    return proposeDashboard(send, args[0], args[1])
  if (name === "objects" && typeof args[0] === "string" && typeof args[1] === "string") {
    const after = typeof args[2] === "string" ? args[2] : ""
    const focus = typeof args[3] === "string" ? args[3] : ""
    if (preview && args[0] && args[0] !== "Order") {
      const type = args[0]
      const page = (samplePages as ReturnType<typeof exampleOrders>[]).find(p => p.id === type)
      return [colorPage(page ?? collection(type, [], [], [type], "", "", "", "", 0, false, shell.recordSections))]
    }
    let current: ReturnType<typeof exampleOrders> | undefined
    if (preview) return fetch("http://127.0.0.1:8765/__norn/window", {
      credentials: "omit", redirect: "error", cache: "no-store",
      exactStream: event => {
        if (event.type !== "message" || typeof event.data !== "string") throw Error("Preview disconnected")
        const { size, update, limit, eager } = JSON.parse(event.data)
        if (!current || !update) current = exampleOrders(after, size, limit, eager === true)
        const first = current.rows[0]
        if (!update || first?.id !== "ORD-1") return [colorPage(current)]
        const name = orders[0]!.customer + " · " + update
        const rows = current.rows.slice()
        rows[0] = Object.freeze({ ...first, name, search: (name + " " + first.id).toLowerCase() })
        return [colorPage({ ...current, rows })]
      },
    })
    if (exactHost() !== "web") throw Error("A Studio web session is required")
    if (!args[1]) throw Error("Missing Studio scope")
    return studioRecords(send, args[0], args[1], after, focus, shell.recordSections).then(({page,denied}) => [colorPage(page,denied)])
  }
  if (name === "cards" && typeof args[0] === "string" && typeof args[1] === "string")
    return preview ? reply(send,args[0]) : recordReply(send,args[0],args[1])
  if (name === "installedViews" && !preview && exactHost() === "web" && args.length === 3 &&
      typeof args[0] === "string" && typeof args[1] === "string" && typeof args[2] === "string")
    return viewPage(send, args[0], args[1], args[2], locale)
  if (name === "reportEvidence" && !preview && exactHost() === "web" && args.length === 3 &&
      typeof args[0] === "string" && typeof args[1] === "string" && typeof args[2] === "string")
    return reportEvidence(send,args[0],args[1],args[2])
  if ((name === "checkReport" || name === "saveReport") && !preview && exactHost() === "web") {
    const [pin, identity, key, op, value, proof] = args as readonly string[]
    if (!pin || !identity || key === undefined || !op || value === undefined || (name === "saveReport" && !proof))
      throw Error("Incomplete review request")
    const contents = op === "open" || op === "correct" || op === "recover_correction"
      ? pickedText(storage,value,65536,"report summary") : Promise.resolve(value)
    return contents.then(text => reviewChange(send,pin,identity,key,op,text,proof))
  }
  if (!preview && name === "saved" && args.length === 2 && args[1] !== "" && typeof args[0] === "string" && typeof args[1] === "string") {
    if (exactHost() !== "web") throw Error("A Studio web session is required")
    return savedDashboard(send, args[0], args[1])
  }
  if (name === "compareInputs" && args.length === 2) {
    const cents = (value: unknown) => {
      if (typeof value !== "string" || !/^\d{1,10}(?:\.\d{1,2})?$/.test(value)) return null
      const [units, fraction = ""] = value.split(".")
      return Number(units) * 100 + Number(fraction.padEnd(2, "0"))
    }
    const a = cents(args[0]), b = cents(args[1])
    return a === null || b === null ? {valid:false,delta:""} : {valid:true,delta:String((b-a)/100)}
  }
  if (name === "checkSheet" && args.length === 3) {
    const draft = checkSheet(args[0], args[1], args[2])
    return { ...draft, sources:collectionOptions(draft.columns.map(col => choice(col.id, "layers", "indigo")), limits) }
  }
  if (name === "setOrderFlag" && preview && args.length === 3 && typeof args[0] === "string" &&
      typeof args[1] === "number" && typeof args[2] === "boolean") {
    return send("/__norn/purchasing", { method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
      headers: { "content-type": "application/json" }, body: JSON.stringify({ id: args[0], version: args[1], flagged: args[2] }),
    }).then(async response => {
      const result = await response.json()
      if (response.ok && result.status === "confirmed") return { status: "confirmed" }
      if (response.status === 403 || response.status === 409) return { status: "refused" }
      throw Error("Unconfirmed review")
    })
  }
  if (name === "orderBook" && typeof args[0] === "string" && typeof args[1] === "boolean") {
    const [pin,details] = args
    if (!preview) return exactHost() === "web" ? installedWork(send,pin,shellSupport.saved,details)
      .then(({snapshot,...active}) => operations(snapshot,active,pin,details)) : operations(undefined,undefined,pin,details)
    return fetch("http://127.0.0.1:8765/__norn/purchasing", {
      credentials: "omit", redirect: "error", cache: "no-store",
      exactStream: event => {
        if (event.type !== "message" || typeof event.data !== "string") throw Error("Purchasing disconnected")
        return operations(JSON.parse(event.data))
      },
    })
  }
  if (args.length !== 0) throw new Error("Unexpected sample parameters")
  switch (name) {
    case "localScreens": return localScreens()
    case "catalog": return studio()
    default: throw new Error("Unknown sample source")
  }
}
