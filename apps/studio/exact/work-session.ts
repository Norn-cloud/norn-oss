import { WorkCatalogSchema } from "./studio-boundary.ts"
import { decodeStrict, WorkClockSchema } from "./studio-schema.ts"
import { appIcon, modelRole, templateRefusal, type AppDesign } from "./blueprint.ts"
import { boundFinanceAdapter } from "./finance-adapter.ts"
import { viewMetrics } from "./record-views.ts"
import { recordsAdapter } from "./records.ts"
import { planPipeline } from "./pipeline.ts"
import { readDocument, member } from "../src/lib/exact.ts"
import { scopedPath } from "./installed.ts"
import { businessDay, pendingName, type CellRow, type TypedKey, type WorkAdapter, type WorkContext } from "./work-items.ts"
import type { WorkPage } from "./work-pages.ts"
import { validatePage, validateViewPage } from "./work-pages.ts"
import { completeDesk, generatedPages } from "./work-generated.ts"
import type { GeneratedBudget } from "./budget-model.ts"
import { hasLocale, localizeModel, withDesks, type GeneratedDecision, type MemberModel } from "./generated-model.ts"
import { sameLanguage } from "./generated-labels.ts"
import { speaker, spoken } from "./work-words.ts"

export function deskIcon(designs: readonly Pick<AppDesign, "id" | "icon" | "kind">[], id: string) {
  return appIcon(designs.find(design => design.id === id) ?? { kind: id === "receivables" || id === "cash-count" ? id : "records" })
}

export type Send = (path: string, init: RequestInit) => Promise<Response>
export const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value)

function text(value: unknown): string {
  if (typeof value !== "string" || !value.trim() || /[\u0000-\u001f\u007f]/.test(value)) throw Error("Invalid workspace")
  return value
}

const readOptions: RequestInit = { cache: "no-store", credentials: "same-origin", redirect: "error" }
const pageSize = 200
const maxPages = 50

function authorizedDesigns(app: AppDesign, roles: string[]) {
  const directory = app.kind === "records" && !app.model.steps.some(step => step.task !== false)
  const designs = [{...app,sourceId:app.id,initialFilter:directory ? "all" : "attention"}]
  for (const page of app.surfaces ?? []) {
    const duty=page.role ? (app.kind === "records" ? modelRole(app,page.role) : app.bindings[page.role]) : ""
    if (page.role && (!duty || !roles.includes(duty)))
      throw Error("Page role is no longer assigned")
    if (page.view && !app.views?.some(v => v.key === page.view)) throw Error("Missing page view")
    const blocks = page.blocks.map(key => {
      const block = app.blocks?.find(b => b.key === key)
      if (!block) throw Error("Missing page block")
      return block
    })
    designs.push({...app,id:page.id,title:page.title,accent:page.accent,space:page.space,icon:page.icon,size:page.size,
      titleField:page.titleField,summaryField:page.summaryField,blocks,sourceId:app.id,initialFilter:page.view ? "view:" + page.view : "all"})
  }
  return designs
}

function readCatalog(value:unknown,roles:string[]) {
  const catalog=decodeStrict(WorkCatalogSchema,value)
  const objects=new Map(catalog.objects.map(object=>[object.source,object]))
  const used=new Set<string>()
  const apps=catalog.apps.map(app=>{
    const object=objects.get(app.source)
    if (!object || !Object.values(object.bindings).some(duty=>roles.includes(duty)))
      throw Error("Invalid work object reference")
    used.add(object.source)
    return {...app,...object}
  })
  if (used.size!==catalog.objects.length) throw Error("Unreferenced or duplicate work object")
  return apps
}

export function workSession(me: unknown, adapters: readonly WorkAdapter[]) {
  if (!record(me) || !record(me.user) || !record(me.organization) ||
      !Array.isArray(me.roles) || !me.roles.length || !Array.isArray(me.operationPages) ||
      typeof me.practice !== "boolean" || me.operationPages.length > 24) throw Error("No active workspace")
  const org = text(me.organization.id), env = text(me.environmentId)
  const subject = text(me.studio === true && record(me.testing) ? me.testing.id : me.user.id)
  const actor = text(me.principal)
  if (actor.split(":").length !== 2 || !actor.startsWith("user:") || actor.slice(5) !== subject)
    throw Error("Invalid workspace principal")
  const clock = me.clock === undefined ? undefined : decodeStrict(WorkClockSchema,me.clock)
  if (clock && businessDay(clock.timezone,new Date(clock.asOf)) !== clock.date) throw Error("Invalid business date")
  const roles = me.roles.map(text).sort()
  const sources = me.workCatalog===undefined ? [] : readCatalog(me.workCatalog,roles)
  const designs = sources.flatMap(app => authorizedDesigns(app,roles))
  if (new Set(designs.map(app => app.id)).size !== designs.length || (me.workCatalog!==undefined && designs.length !== me.operationPages.length))
    throw Error("Inconsistent installation")
  const installed: readonly WorkAdapter[] = designs.length ? designs.map((design): WorkAdapter => {
    const app = {...design,id:design.sourceId}
    const base = app.kind === "records" ? recordsAdapter(app) : adapters.find(a => a.id === app.kind)
    if (!base || base.namespace!==app.source) throw Error("Unavailable application")
    const adapter: WorkAdapter = app.kind !== "records" && app.model.rules.length
      ? {...base,refusalMessage: (code,language) => templateRefusal(app,code) ?? base.refusalMessage?.(code,language)}
      : app.views?.length && app.kind === "records" ? {...base,async load(context) {
      const result = await base.load(context)
      result.metrics.push(...viewMetrics(app,result.rows,result.records ?? []))
      return result
    }} : base
    const bound=app.kind==="records" ? adapter : boundFinanceAdapter(adapter,app)
    const configured:WorkAdapter = {...bound,...(app.pipeline ? {planImport:(context,source,sample) => planPipeline(app,context,source,sample)} : {})}
    return {...configured,id:design.id}
  }) : adapters
  const cashSupervisor=me.workCatalog===undefined ? "supervisor" : sources.find(app=>app.kind==="cash-count")?.bindings.supervisor
  const assignees = cashSupervisor && roles.includes(cashSupervisor) && Array.isArray(me.assignees) ? me.assignees.map(item => {
    if (!record(item)) throw Error("Invalid workspace member")
    const id = text(item.principal)
    if (id === actor || !/^user:[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(id) || id.includes(".."))
      throw Error("Invalid workspace member")
    return { id, name:text(item.name) }
  }) : undefined
  if (assignees && new Set(assignees.map(person => person.id)).size !== assignees.length) throw Error("Duplicate workspace member")
  const revision = text(me.revision), session = text(me.sessionPin)
  const versionedReveal = me.versionedReveal === true
  const pin = JSON.stringify([actor, org, env, roles, revision, session, me.practice, versionedReveal])
  const pages: WorkPage[] = []
  const ids = new Set<string>()
  for (const raw of me.operationPages) {
    const adapter = installed.find(a => record(raw) && a.id === raw.id)
    if (!adapter || ids.has(adapter.id)) throw Error("Unknown or duplicate application")
    const page = validatePage(raw, adapter)
    if (adapter.roles.some(role => roles.includes(role))) pages.push(page)
    ids.add(adapter.id)
  }
  if ((me.viewPages!==undefined && (!Array.isArray(me.viewPages) || me.viewPages.length>24)) ||
    (me.viewPagesUnavailable!==undefined && (me.viewPagesUnavailable!==true || me.viewPages!==undefined)))
    throw Error("Invalid report catalog")
  const viewPages=[]
  for (const raw of me.viewPages ?? []) {
    const page=validateViewPage(raw)
    if (ids.has(page.id)) throw Error("Duplicate report page")
    ids.add(page.id)
    viewPages.push(page)
  }
  return { pin, org, env, actor, roles, revision, session, versionedReveal, practice: me.practice, clock, pages,
    viewPages,viewPagesUnavailable:me.viewPagesUnavailable===true,assignees,designs,installed,
    memberModel:me.memberModel===true,model:null as MemberModel | null,generated:new Set<string>(),approvals:new Map<string,string>(),generatedApps:[] as ReturnType<typeof generatedPages>[number]["app"][], decisions:[] as GeneratedDecision[], budgets:[] as GeneratedBudget[], say:(text: string) => text }
}

type Active = ReturnType<typeof workSession>
const models = new Map<string, Promise<MemberModel | null>>()
const labelTables = new Map<string, Promise<Record<string, string>>>()

function memberModel(value: unknown, revision: string): MemberModel {
  if (!record(value) || value.format !== "norn-member-model/1" || value.revision !== revision || !Array.isArray(value.domains) ||
      !Array.isArray(value.objects) || !Array.isArray(value.actions) || !Array.isArray(value.decisions) || !Array.isArray(value.budgets) || value.objects.length > 400 || value.actions.length > 2000)
    throw Error("Invalid member model")
  return value as MemberModel
}

export type LabelView = { locale: string; page?: string }

async function areaLabels(send: Send, active: Active, area: string, locale: string): Promise<Record<string, string>> {
  const key = JSON.stringify([active.pin, area, locale])
  let pending = labelTables.get(key)
  if (!pending) {
    pending = send("/api/work/labels?area=" + encodeURIComponent(area) + "&locale=" + encodeURIComponent(locale),
      { ...readOptions, headers: { "x-norn-session": active.session, "x-norn-revision": active.revision } })
      .then(async response => {
        const value = response.ok ? await response.json() : null
        if (!record(value) || value.format !== "norn-member-labels/1" || value.revision !== active.revision || value.area !== area ||
            value.locale !== locale || !record(value.labels) || !Object.values(value.labels).every(item => typeof item === "string"))
          throw Error("Labels unavailable")
        return value.labels as Record<string, string>
      })
    if (labelTables.size > 24) labelTables.clear()
    labelTables.set(key, pending)
    pending.catch(() => labelTables.delete(key))
  }
  return pending
}

class ModelRefused extends Error {}
export class ModelUnread extends Error {}

export async function withGenerated(send: Send, active: Active, view: LabelView = { locale: "en" }): Promise<Active> {
  if (!active.memberModel) return active
  let pending = models.get(active.pin)
  if (!pending) {
    pending = send("/api/work/model", { ...readOptions, headers: { "x-norn-session": active.session, "x-norn-revision": active.revision } })
      .then(async response => {
        if (response.status === 404) return null
        if (response.status === 401 || response.status === 403) throw new ModelRefused()
        if (!response.ok) throw new ModelUnread()
        return response.text()
      }).catch(error => { throw error instanceof ModelRefused ? error : new ModelUnread() })
      .then(body => body === null ? null : memberModel(JSON.parse(body), active.revision))
    if (models.size > 8) models.clear()
    models.set(active.pin, pending)
    pending.catch(() => models.delete(active.pin))
  }
  const model = await pending
  if (!model) return active
  const taken = new Set(active.pages.map(page => page.id))
  const desks = active.pages.map(page => ({ id: page.id, source: page.source, actions: page.bindings.map(binding => binding.action) }))
  const build = (source: MemberModel) => generatedPages(withDesks(source, desks), active.pages.map(page => deskIcon(active.designs, page.id))).filter(entry => !taken.has(entry.page.id))
  let shown = model, built = build(model)
  const area = view.page === undefined ? "" : [...active.pages, ...built.map(entry => entry.page)].find(page => page.id === view.page)?.source.split(".")[0]
  const english = sameLanguage(view.locale, "en")
  if (area !== undefined && !english && hasLocale(model, view.locale)) {
    const labels = await areaLabels(send, active, area, view.locale).catch(() => null)
    if (labels) {
      shown = localizeModel(model, labels)
      built = build(shown)
    }
  }
  const desked = withDesks(shown, desks), say = speaker(view.locale, model, shown)
  const complete = active.pages.map(page => {
    const adapter = active.installed.find(item => item.id === page.id)
    return adapter ? completeDesk(desked, { ...page, title: say(page.title) }, english ? adapter : spoken(adapter, say, view.locale)) : { page, adapter: undefined }
  })
  const filled = new Map(complete.flatMap(entry => entry.adapter ? [[entry.page.id, entry.adapter] as const] : []))
  return { ...active, model: desked, installed: [...active.installed.map(adapter => filled.get(adapter.id) ?? adapter), ...built.map(entry => entry.adapter)],
    pages: [...complete.map(entry => entry.page), ...built.map(entry => entry.page)], generated: new Set(built.map(entry => entry.page.id)),
    approvals: new Map(built.filter(entry => entry.app.approves).map(entry => [entry.page.id, shown.budgets.find(plan => plan.versions.object === entry.page.source)?.id ?? ""])),
    generatedApps: built.map(entry => entry.app), decisions: shown.decisions, budgets: shown.budgets, say }
}

export class RecordsMoved extends Error {}
export const movedWait = 5_000
const longestPause = 200

export async function readText(response: Response, unavailable: Error) {
  if (response.ok) return response.text()
  const refusal: unknown = response.status === 409 ? await response.json().catch(() => null) : null
  throw record(refusal) && refusal.code === "object.snapshot_moved" ? new RecordsMoved(unavailable.message) : unavailable
}

export async function readRows(...args: Parameters<typeof readOnce>) {
  return patientRows(movedWait, undefined, ...args)
}

const stillAfter = 500

async function patientRows(patience: number, still: (() => Promise<unknown>) | undefined, ...args: Parameters<typeof readOnce>) {
  const until = Date.now() + patience
  let asked = Date.now()
  for (let pause = 50;; pause = Math.min(pause * 2, longestPause)) {
    try { return await readOnce(...args) }
    catch (error) { if (!(error instanceof RecordsMoved) || Date.now() >= until) throw error }
    if (still && Date.now() - asked >= stillAfter) {
      await still()
      asked = Date.now()
    }
    await new Promise(resolve => setTimeout(resolve, pause))
  }
}

async function readOnce(get: (path: string) => Promise<string>, scope: string, type: string, wanted?: string | TypedKey["where"], requireUnmasked=false, unreadable?:Record<string,unknown>[]) {
  unreadable?.splice(0)
  if (!/^[a-z][a-z0-9_]*\.[A-Z][A-Za-z0-9_]*$/.test(type)) throw Error("Invalid object type")
  const seen = new Set<string>(), cursors = new Set<string>()
  const rows: CellRow[] = []
  const where = wanted === undefined ? "" : (typeof wanted === "string" ? "&sort=revision:desc" : "") + "&filter=" +
    encodeURIComponent(JSON.stringify({all:(typeof wanted === "string" ? [{property:"record_ref",value:wanted}] : wanted).map(part => ({...part,op:"eq"}))}))
  let after = "", count = 0, approximate = false, incomplete = false
  for (let page = 0; page < maxPages; page++) {
    const path = "/v1/objects/" + type + "?limit=" + pageSize + where + (after ? "&after=" + encodeURIComponent(after) : "")
    const { document: data, numbers } = readDocument<unknown>(await get(path), "live")
    if (!record(data) || data.objectType !== type || !Array.isArray(data.records) ||
        data.records.length > pageSize || !Number.isSafeInteger(data.quarantineCount) ||
        Number(data.quarantineCount) < 0) throw Error("Invalid record page")
    if (data.quarantineCount !== 0) incomplete = true
    if (!page) {
      if (!record(data.total) || !Number.isSafeInteger(data.total.count) || Number(data.total.count) < 0 ||
          typeof data.total.approximate !== "boolean") throw Error("Missing record count")
      count = Number(data.total.count)
      approximate = data.total.approximate
    }
    for (const [index, raw] of data.records.entries()) {
      if (!record(raw) || raw.objectType !== type || raw.scope !== scope || typeof raw.withheld !== "boolean")
        throw Error("Record outside collection")
      const id = unreadable && typeof raw.id === "string" ? raw.id : text(raw.id)
      if (seen.has(id)) throw Error("Repeated record")
      seen.add(id)
      if (raw.withheld || raw.suppressed) {
        incomplete = true
        continue
      }
      try {
        text(id)
        if (!Number.isSafeInteger(raw.version) || Number(raw.version) < 1 || !record(raw.values) ||
            !Array.isArray(raw.withheldProperties) || (raw.masked !== undefined && !record(raw.masked)))
          throw Error("Invalid visible record")
        const masked = raw.masked ?? {}
        const withheld = raw.withheldProperties.map(text)
        if (withheld.length || (requireUnmasked && Object.keys(masked).length)) incomplete = true
        const hidden = new Set([...withheld, ...Object.keys(masked)])
        const revealable = Object.entries(masked).flatMap(([key, info]) =>
          record(info) && info.revealable === true && !withheld.includes(key) ? [key] : [])
        const values = Object.fromEntries(Object.entries(raw.values).flatMap(([key, value]) => {
          if (hidden.has(key)) return []
          const number = numbers.get("/records/" + index + "/values/" + member(key))
          if (number !== undefined) {
            if (/^-?(0|[1-9]\d*)$/.test(number) && Number.isSafeInteger(value)) return [[key, value]]
            if (/^-?(0|[1-9]\d*)\.\d+$/.test(number)) return [[key, number]]
            throw Error("Unrepresentable number")
          }
          return [[key, value]]
        }))
        rows.push({ id, version: Number(raw.version), values, revealable,
          state: typeof values.status === "string" ? values.status : "" })
      } catch (error) {
        if (!unreadable) throw error
        incomplete = true
        unreadable.push(raw)
      }
    }
    if (data.next === null) {
      if (approximate ? seen.size < count : seen.size !== count) throw Error("Incomplete record page")
      return { rows, incomplete: incomplete || approximate, approximate }
    }
    if (wanted !== undefined) return {rows,incomplete:true,approximate}
    after = text(data.next)
    if (!data.records.length || cursors.has(after)) throw Error("Invalid page cursor")
    cursors.add(after)
  }
  throw Error("Too many records for this workspace")
}

const revealed = new Map<string, { until: number; value: string }>()
let disclosureEpoch = 0

export function hideProtected() {
  disclosureEpoch++
  revealed.clear()
}

export class StaleSelection extends Error {}

const revealKey = (pin: string, detail: string, type: string, id: string, version: number, property: string) =>
  JSON.stringify([pin,detail,type,id,version,property])

export async function revealField(work: Awaited<ReturnType<typeof openWork>>, field: import("./work-items.ts").Reveal) {
  const { active, request, check } = work
  const { objectType, id, version, property } = field
  if (!active.versionedReveal || !work.detail || !Number.isSafeInteger(version) || version < 1)
    throw Error("A versioned record is required")
  const epoch = disclosureEpoch
  const purpose = "Review submitted count"
  const key = revealKey(active.pin,work.detail,objectType,id,version,property)
  const response = await request("/v1/objects/" + encodeURIComponent(objectType) + "/" + encodeURIComponent(id) + "/reveal", {
    method: "POST", headers: { "content-type": "application/json", "if-match": `"${version}"` },
    body: JSON.stringify({ property, expectedVersion: version, purpose, idempotencyKey: crypto.randomUUID() }),
  })
  if (response.status === 412) throw new StaleSelection()
  if (!response.ok) throw Error("Reveal unavailable")
  const { document, numbers } = readDocument<unknown>(await response.text(), "live")
  const value = numbers.get("/value")
  const receipt = record(document) && document.receipt
  if (!record(receipt) || receipt.objectType !== objectType || receipt.id !== id || receipt.version !== version ||
      receipt.actor !== active.actor || receipt.property !== property || !value || !/^-?\d+(\.\d+)?$/.test(value) ||
      receipt.purpose !== purpose || typeof receipt.receiptHash !== "string" ||
      !/^[a-f0-9]{64}$/.test(receipt.receiptHash)) throw Error("Unconfirmed disclosure")
  await check()
  if (epoch !== disclosureEpoch) throw new StaleSelection()
  for (const [k,v] of revealed) if (v.until < Date.now() || !k.startsWith("[" + JSON.stringify(active.pin) + ",")) revealed.delete(k)
  if (revealed.size >= 16) revealed.clear()
  revealed.set(key, { value, until: Date.now() + 120000 })
  return receipt.receiptHash
}

export const cutOff = (error: unknown) => error instanceof TypeError ||
  error instanceof Error && error.name === "FetchError" && (!("kind" in error) || error.kind !== "Refused")

const recentLife = 10_000
let recent: { active: Active; adapters: readonly WorkAdapter[]; until: number } | undefined

export function openedSession(me: unknown, adapters: readonly WorkAdapter[]) {
  const active = workSession(me, adapters)
  recent = { active, adapters, until: Date.now() + recentLife }
  return active
}

export function recentSession(adapters: readonly WorkAdapter[], pin: string) {
  return recent && recent.adapters === adapters && recent.active.pin === pin && recent.until > Date.now() ? recent.active : undefined
}

export async function currentSession(send: Send, adapters: readonly WorkAdapter[], expected: string) {
  try {
    const response = await send("/api/me",readOptions)
    if (!response.ok) throw Error(response.status === 401 ? "Session expired" : "Workspace unavailable")
    const active = openedSession(await response.json(),adapters)
    if (expected !== active.pin) throw Error("Workspace changed")
    return active
  } catch (error) {
    recent = undefined
    hideProtected()
    throw error
  }
}

const releaseAt = 4
const besidesRelease = (pin: string) => JSON.stringify((JSON.parse(pin) as unknown[]).filter((_, at) => at !== releaseAt))

export async function sessionNow(send: Send, adapters: readonly WorkAdapter[], pin: string): Promise<"same" | "publishing" | "renewed" | "other"> {
  try {
    const response = await send("/api/me", readOptions)
    if (response.status === 409) return "publishing"
    if (!response.ok) return "other"
    const now = workSession(await response.json(), adapters).pin
    return now === pin ? "same" : besidesRelease(now) === besidesRelease(pin) ? "renewed" : "other"
  } catch { return "other" }
}

export async function currentWork(send: Send, adapters: readonly WorkAdapter[], expected: string, view: LabelView = { locale: "en", page: "" }) {
  try {
    return await withGenerated(send,await currentSession(send,adapters,expected),view)
  } catch (error) {
    hideProtected()
    throw error
  }
}

async function workGate(send: Send, expected: string) {
  const response = await send("/api/me", readOptions).catch(() => undefined)
  if (response?.status === 401) return "expired"
  if (!response?.ok) return ""
  try {
    const me: unknown = await response.json(), pin = JSON.parse(expected) as unknown[]
    if (!record(me)) return "changed"
    const person = typeof me.principal === "string" ? me.principal : record(me.user) ? "user:" + String(me.user.id) : ""
    if (person !== pin[0]) return "changed"
    if (!record(me.organization)) return "expired"
    if (me.organization.id !== pin[1]) return "changed"
    return me.revision === pin[4] && me.sessionPin === pin[5] ? "" : "updated"
  } catch { return "changed" }
}

const draftLife = 12 * 60 * 60 * 1000
const draftLimit = 12000
const noDraft = { saved: "", page: "", record: "", step: "", value: "", answers: [] as { key: string; value: string }[] }

function draftOwner(pin: string) {
  const [actor, org, env] = JSON.parse(pin) as unknown[]
  return JSON.stringify([text(actor), text(org), text(env)])
}

const draftRules = (pin: string) => text((JSON.parse(pin) as unknown[])[4])

function draftFields(raw: unknown) {
  if (!record(raw) || typeof raw.value !== "string" || !Array.isArray(raw.answers) || raw.answers.length > 32) throw Error("Invalid draft")
  return { value: raw.value, answers: raw.answers.map(item => {
    if (!record(item) || typeof item.key !== "string" || typeof item.value !== "string") throw Error("Invalid draft")
    return { key: item.key, value: item.value }
  }) }
}

function heldDraft(pin: string, saved: string, now: number): typeof noDraft {
  try {
    const draft: unknown = JSON.parse(saved)
    if (!record(draft) || draft.owner !== draftOwner(pin) || typeof draft.at !== "number" || now - draft.at > draftLife ||
        typeof draft.record !== "string") return noDraft
    const { value, answers } = draftFields(draft)
    return { saved, page: text(draft.page), record: draft.record, step: text(draft.step), value,
      answers: draft.rules === draftRules(pin) ? answers : [...answers.filter(item => item.key !== "@rules"), { key: "@rules", value: "changed" }] }
  } catch { return noDraft }
}

export async function workReturn(send: Send, pin: string, saved: string, page: string, id: string, step: string, form: unknown, now = Date.now()) {
  if (page === "") return { gate: await workGate(send, pin), ...heldDraft(pin, saved, now) }
  try {
    const next = JSON.stringify({ owner: draftOwner(pin), rules: draftRules(pin), at: now, page: text(page), record: id, step: text(step), ...draftFields(form) })
    if (new TextEncoder().encode(JSON.stringify(next)).length > draftLimit) return { gate: "", ...noDraft }
    return { gate: "", ...heldDraft(pin, next, now) }
  } catch { return { gate: "", ...noDraft } }
}

export type ReadShare = Map<string, ReturnType<typeof readRows>>
type Followed = { pin: string; mark: string; apart: ReadonlySet<string> }
const keptFor = 25_000, joinedFor = 500
const keptRows = new Map<string, { at: number; pages: ReturnType<typeof readRows> }>()
let followed: Followed | undefined

export const forgetRows = () => keptRows.clear()

function follow(next?: Followed) {
  if (next?.pin !== followed?.pin || next?.mark !== followed?.mark) forgetRows()
  followed = next
}

function joinedRows(active: Active, type: string, read: () => ReturnType<typeof readRows>) {
  const key = JSON.stringify([active.pin, type]), held = keptRows.get(key)
  const told = followed?.pin === active.pin && !followed.apart.has(type) && !!active.model?.objects.some(object => object.type === type)
  if (held && Date.now() - held.at <= (told ? keptFor : joinedFor)) return held.pages
  const made = { at: Date.now(), pages: read() }
  keptRows.set(key, made)
  made.pages.catch(() => { if (keptRows.get(key) === made) keptRows.delete(key) })
  return made.pages
}

const namesWait = 1_000
export type ReadGroup = { reading: number; confirmed?: Promise<unknown> | undefined }

type NameMemory = { pin: string; known: Map<string, { name: string; until: number }>; asked: Map<string, Promise<void>> }
let remembered: NameMemory = { pin: "", known: new Map(), asked: new Map() }
const nameMemory = (pin: string) => remembered.pin === pin ? remembered : remembered = { pin, known: new Map(), asked: new Map() }

export async function workNames(pin: string, _shown: string) {
  if (remembered.pin === pin) await Promise.all(remembered.asked.values())
  return { ready: true, held: false, mark: "", whole: true, wait: 0 }
}

export const newsAsked = "changes:"

const later = (least: number, spread: number) => least + crypto.getRandomValues(new Uint16Array(1))[0]! % spread

export async function workNews(send: Send, adapters: readonly WorkAdapter[], pin: string, heard: string) {
  try {
    const { apart, ...news } = await askChanges(send, adapters, pin, heard)
    if (!news.held) follow(apart && { pin, mark: news.mark, apart: new Set(apart) })
    return news
  } catch {
    follow()
    return { ready: true, held: false, mark: heard, whole: true, wait: later(12_000, 6_000) }
  }
}

async function askChanges(send: Send, adapters: readonly WorkAdapter[], pin: string, heard: string): Promise<{ ready: boolean; held: boolean; mark: string; whole: boolean; wait: number; apart?: string[] }> {
  const ended = { ready: false, held: false, mark: heard, whole: true, wait: 0 }, over = (status: number) => status === 401 || status === 403
  const publishing = { ready: true, held: true, mark: heard, whole: true, wait: 400 }
  const session = async () => {
    const me = await send("/api/me", readOptions)
    if (me.status === 409) return publishing
    if (over(me.status)) return ended
    if (!me.ok) throw Error("Workspace unavailable")
    const active = workSession(await me.json(), adapters)
    return active.pin === pin ? active : ended
  }
  const active = await session()
  if ("ready" in active) return active
  const response = await send("/api/work/changed?since=" + encodeURIComponent(heard),
    { ...readOptions, headers: { "x-norn-session": active.session, "x-norn-revision": active.revision } })
  if (response.status === 409) return await session() === ended ? ended : publishing
  if (over(response.status)) return ended
  if (response.status === 429 || response.status === 503) {
    const asked = Number(response.headers.get("retry-after"))
    return { ready: true, held: false, mark: heard, whole: true, wait: 1000 * (asked >= 5 && asked <= 300 ? asked : 15) + later(0, 4_000) }
  }
  const answer: unknown = response.ok ? await response.json() : null
  if (!record(answer) || answer.format !== "norn-work-changed/1" || typeof answer.mark !== "string" || !answer.mark || answer.mark.length > 128 || typeof answer.whole !== "boolean" ||
      !Array.isArray(answer.apart) || !answer.apart.every(type => typeof type === "string"))
    throw Error("No news")
  return { ready: true, held: false, mark: answer.mark, whole: answer.whole, wait: 0, apart: answer.apart }
}

export async function openWork(send: Send, adapters: readonly WorkAdapter[], id: string, expected: string,
  {snapshot,detail = "",locale = "en",settled = false,joined = false,shared,group,patience = movedWait}: {snapshot?: ReturnType<typeof workSession>; detail?: string; locale?: string; settled?: boolean; joined?: boolean; shared?: ReadShare; group?: ReadGroup; patience?: number} = {}) {
  const confirm = () => currentWork(send,adapters,expected,{locale,page:id})
  let reading = 0, confirmed: ReturnType<typeof confirm> | undefined
  const check = () => {
    const early = confirmed
    confirmed = undefined
    return early ?? confirm()
  }
  const active = snapshot ?? await check()
  if (active.pin !== expected) throw Error("Workspace changed")
  const adapter = active.installed.find(a => a.id === id)
  const page = active.pages.find(p => p.id === id)
  if (!adapter || !page) throw Error("Application unavailable")
  const query = "orgId=" + encodeURIComponent(active.org) + "&environmentId=" + encodeURIComponent(active.env)
  const headers = { "x-norn-session": active.session, "x-norn-revision": active.revision }
  const request: Send = (path, init) => {
    confirmed = undefined
    if (group) group.confirmed = undefined
    return send("/api/host" + scopedPath(path, query), { ...init, ...readOptions, headers: { ...init.headers, ...headers } })
  }
  async function read(path: string) {
    return readText(await request(path, {}), Error("Read unavailable"))
  }
  let incomplete = false, hideAt = 0
  const names = new Map<string, string>(), waiting = new Set<string>(), memory = nameMemory(active.pin)
  const settleNames = () => {
    for (const id of waiting) {
      const known = memory.known.get(id)
      if (!known) names.set(id, pendingName)
      else {
        waiting.delete(id)
        if (known.name) names.set(id, known.name)
        else names.delete(id)
      }
    }
  }
  async function resolveNames(rows: readonly { values: Record<string, unknown> }[]) {
    const now = Date.now()
    for (const row of rows) for (const value of Object.values(row.values)) if (typeof value === "string" && !names.has(value) && /^user:[^\s]{1,250}$/.test(value)) waiting.add(value)
    for (const id of waiting) if ((memory.known.get(id)?.until ?? 0) <= now) memory.known.delete(id)
    const fresh = [...waiting].filter(id => !memory.known.has(id) && !memory.asked.has(id))
    for (let start = 0; start < fresh.length; start += 40) {
      const part = fresh.slice(start, start + 40)
      const answer = (async () => {
        const response = await send("/api/work/people?" + part.map(id => "id=" + encodeURIComponent(id)).join("&"), { ...readOptions, headers })
        if (!response.ok) return {}
        const value: unknown = await response.json()
        return record(value) && value.format === "norn-member-names/1" && value.revision === active.revision && record(value.names) ? value.names : {}
      })().catch((): Record<string, unknown> => ({})).then(found => {
        for (const id of part) {
          const name = Object.hasOwn(found, id) ? found[id] : ""
          memory.known.set(id, typeof name === "string" && name ? { name, until: Date.now() + 300_000 } : { name: "", until: Date.now() + 60_000 })
          memory.asked.delete(id)
        }
      })
      for (const id of part) memory.asked.set(id, answer)
    }
    const asked = [...waiting].flatMap(id => memory.asked.get(id) ?? [])
    if (!asked.length) return settleNames()
    if (group) {
      await Promise.race([Promise.all(asked), new Promise(resolve => setTimeout(resolve, namesWait))])
      return settleNames()
    }
    if (reading && !settled) return
    if (!confirmed) {
      confirmed = confirm()
      confirmed.catch(() => {})
    }
    await (settled ? Promise.all(asked) : Promise.race([Promise.all(asked), confirmed.catch(() => {})]))
    settleNames()
  }
  const context: WorkContext = {
    names,
    actor: active.actor, roles: active.roles, practice: active.practice, locale,
    ...(active.assignees ? {assignees:active.assignees} : {}),
    ...(active.clock ? {clock:active.clock} : {}),
    people: async action => {
      const response = await send("/api/work/people?action=" + encodeURIComponent(action), { ...readOptions, headers })
      if (!response.ok) return null
      const value: unknown = await response.json()
      if (!record(value) || value.format !== "norn-member-people/1" || value.revision !== active.revision || value.action !== action || !record(value.people))
        throw Error("Invalid member list")
      return Object.fromEntries(Object.entries(value.people).map(([key, members]) => {
        if (!Array.isArray(members) || members.length > 500) throw Error("Invalid member list")
        return [key, members.map(member => {
          if (!record(member)) throw Error("Invalid workspace member")
          return { id: text(member.id), name: text(member.name) }
        })]
      }))
    },
    read: async type => {
      if (!type.startsWith(adapter.namespace + ".") && !adapter.reads?.includes(type)) throw Error("Wrong application")
      const fresh = () => patientRows(patience, confirm, read, active.org + "/" + active.env, type)
      const pages = shared?.get(type) ?? (joined ? joinedRows(active, type, fresh) : fresh())
      shared?.set(type,pages)
      reading++
      if (group) group.reading++
      let data: Awaited<ReturnType<typeof readRows>>
      try { data = await pages }
      finally {
        reading--
        if (group && !--group.reading) {
          group.confirmed ??= currentSession(send, adapters, expected)
          group.confirmed.catch(() => {})
        }
      }
      incomplete ||= data.incomplete
      const rows = joined && detail ? structuredClone(data.rows) : data.rows
      for (const row of rows) {
        if (row.revealable) row.revealable = row.revealable.filter(property => {
          if (!detail) return true
          const key = revealKey(active.pin, detail, type, row.id, row.version, property)
          const fact = revealed.get(key)
          if (!fact) return true
          if (fact.until <= Date.now()) {
            revealed.delete(key)
            return true
          }
          hideAt = Math.min(hideAt || fact.until, fact.until)
          row.values[property] = fact.value
          return false
        })
      }
      await resolveNames(rows)
      return rows
    },
  }
  const timeline = async (reference:string) => {
    const events = await readRows(read,active.org + "/" + active.env,adapter.namespace + ".StepEvent",reference)
    await resolveNames(events.rows)
    return events
  }
  return { active, page, adapter, context, check, request, timeline, detail, get incomplete() { return incomplete }, get naming() { return waiting.size > 0 },
    get hideAfter() { return hideAt ? Math.max(1,hideAt - Date.now()) : 0 } }
}
