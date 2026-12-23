import { isolate } from "./area-text.ts"
import { boardView } from "./board.ts"
import { builtCollectionViews, collectionSwitch, declaredOptions, fixedOptions, uiLimits, type Presentation } from "./cardinality.ts"
import { sameLanguage } from "./generated-labels.ts"
import { reviewChoices, reviewSummary, type ReviewReading, type ReviewValue } from "./review.ts"
import { stageLabel, happened } from "./record-model.ts"
import { sourceSelection } from "./record-views.ts"
import { recordBlocks } from "./record-blocks.ts"
import { recordVersions } from "./record-versions.ts"
import { activityFrom, historyRows, type ActivityEntry, type HistoryRow, type RecordTransition } from "./record-surface.ts"
import { installedAction, preflightAction } from "./installed.ts"
import { dayEntry, FieldError, type FieldProblem } from "./work-form.ts"
import type { ChangeText, LimitText } from "./rule-limits.ts"
import type { CellRow, Command, Commits, Fact, FilledValue, WorkFormAnswer, Offer, WorkAdapter, WorkEvent, WorkItem, WorkList } from "./work-items.ts"
import { itemSheets, sinceShown, type HeldItems, type ItemSheet, type ItemView } from "./item-rows.ts"
import { bindCommand, type WorkScope } from "./work-pages.ts"
import { doneText } from "./work-done.ts"
import { personWord } from "./work-words.ts"
import { type DayWindow, digest, recordInitials, timestamp } from "./work-items.ts"
import { currentWork, cutOff, hideProtected, openWork, RecordsMoved, revealField, StaleSelection, readRows, readText, type ReadShare, type Send } from "./work-session.ts"

type Workspace = Awaited<ReturnType<typeof openWork>>
type ActionInput = [page: string, pin: string, id: string, offer: string, value: unknown, expected: string]
export type QueueInput = [page: string, pin: string, id: string, term: string, offset: number, filter: string, locale?: string, versions?: boolean, days?: DayWindow]

const noProblem: FieldProblem = { code: "enter", field: "", rule: "", low: "", high: "", row: "", cell: "" }

type Review = { checked: WorkFormAnswer[]; filled: FilledValue[]; limit?: LimitText; changes?: ChangeText[]; calculated?: string[]; items?: ItemView[] }
const noReview: Review = { checked: [], filled: [] }
const noLimit: LimitText = { kind: "", name: "", value: "", bound: "", field: "", pass: "", said: "", ask: "", own: false, named: false }

function response(status: string, message: string, receipt = "", proof = "", after = "", problem = noProblem, review = noReview) {
  return { status, message, receipt, proof, after, problem, page: "", record: "", about: "", trace: "", limit: noLimit, changes: [], calculated: [], sheets: [] as ItemSheet[], items: [] as ItemView[], fixes: "", ...review }
}

export function countItems(value: unknown) {
  return { ...response("counted", ""), sheets: itemSheets(value) }
}

type FilterChoice = { id: string; label: string; owner: string; short: string; tone: string; icon: string }

type Refused = { code: string; message: string; explanation: string }

const ended = (text: string) => { const trimmed = text.trim(); return trimmed + (/[.!?؟…:][)\]"'’”»]*$/.test(trimmed) ? "" : ".") }
const sentence = (text: string) => { const whole = ended(text); return whole.charAt(0).toUpperCase() + whole.slice(1) }

const generic: [RegExp, string, string][] = [
  [/^a declared precondition does not hold/i, "This change breaks one of the record’s rules. Your access doesn’t show which one.", "withheld"],
  [/^the request conflicts with current state/i, "The current record does not permit that change. Refresh and check the evidence.", "withheld"],
  [/^not found/i, "One of the records you chose can’t be used here. Choose another one.", "invalid"],
  [/^the request is invalid/i, "Check the values and try again.", "invalid"],
]

const clashed = (code: string) => code === "action.idempotency_conflict" || code === "commit.v2.replay_mismatch"

async function refused({ code, message, explanation }: Refused, adapter?: WorkAdapter, locale?: string) {
  const domain = await adapter?.refusalMessage?.(code, locale)
  if (domain) return response(adapter?.refusalStatus?.(code) ?? "refused", domain)
  if (code.startsWith("authz.") || code.endsWith("permission_denied"))
    return response("denied", "This step needs a different authorized person. The record shows who can act.")
  if (clashed(code))
    return response("stale", "The record changed. Refresh and review the current details.")
  if (code === "claim.already_produced" || code === "action.write.unique_conflict") return response("invalid", "This number or name is already in use, or was used before. Enter a new one.")
  const hidden = /^diagnostic detail is unavailable/i.test(explanation.trim())
  const plain = hidden || !explanation.trim() ? generic.find(([pattern]) => pattern.test(message.trim())) : undefined
  if (plain) return response(plain[2], plain[1])
  const server = [message, hidden ? "" : explanation].filter(Boolean).map(sentence).join(" ")
  return response("refused", server || "The current record does not permit that change. Refresh and check the evidence.")
}

const either = (names: readonly string[], locale = "en") => new Intl.ListFormat(/^en(-US)?$/i.test(locale) ? "en-GB" : locale, { type: "disjunction" }).format(names)

async function stopped(result: Refused, adapter: WorkAdapter, offer: Offer, answers: Record<string, string>, command: Command, locale?: string) {
  const answer = await refused(result, adapter, locale)
  if (answer.status !== "refused") return answer
  const fixes = either(offer.fixes?.(result.code, answers, command.input) ?? [], locale)
  const found = offer.limit?.(result.code, answers, command.input)
  if (!found) return { ...answer, fixes }
  const { written, ...limit } = found, whole = written ? answer.message.trim() : ""
  const [, said = whole, ask = ""] = /^(.*?[.!?؟])\s+(\S.*)$/s.exec(whole) ?? []
  const named = [limit.bound, limit.bound.replace(/\.0+(?!\d)/, "")].some(bound => said.includes(bound))
  return { ...answer, limit: { ...limit, said: said && isolate(ended(said)), ask: ask && isolate(ended(ask)), named }, fixes }
}

const taken = (code: string) => ["claim.already_produced", "claim.already_consumed", "action.write.unique_conflict"].includes(code)

async function usedNumber(work: Workspace, offer: Offer, answers: Record<string, string>, command: Command) {
  const { org, env } = work.active
  const found = await Promise.all((offer.typedKeys?.(answers, command.input) ?? []).map(async ({ type, field, where }) => {
    const { rows } = await readRows(async path => readText(await work.request(path, {}), Error("Read unavailable")), org + "/" + env, type, where)
    return rows.some(row => where.every(part => row.values[part.property] === part.value)) ? [field] : []
  }).map(read => read.catch(() => [])))
  const field = found.flat()[0]
  return field === undefined ? undefined : response("invalid", "", "", "", "", { ...noProblem, rule: "used", cell: field })
}

const uncertain = () => response("unknown", "No receipt was confirmed. Refresh the record and check its history before retrying the same step.")
const sent = (after: string) => response("sent", "Sent. You can’t see the result of this one. Someone who can see it can confirm.", "", "", after)
const unchecked = (tried = false) => response("unchecked", tried ? "We couldn’t confirm whether this was recorded. Check again: if it was, it won’t be recorded twice." : "Couldn’t check this change, so nothing was submitted. Try again.")
const recordedBefore = () => response("refused", "An earlier try was already recorded, so this one was not. Close this form and check the record.")
const stale = () => response("stale", "The record, its rules or your access changed. Refresh and review the current details.")
const offline = () => response("offline", "Couldn’t reach the workspace. Check your connection, then try again.")
const signedOut = () => response("expired", "Your session ended. Sign in again.")
const changed = /^(?:Workspace changed|Unavailable (?:selection|input|action)|Wrong action|Application unavailable|Page duty is no longer assigned)$/

function interrupted(error: unknown, tried = false) {
  const message = error instanceof Error ? error.message : ""
  if (error instanceof FieldError) return response("invalid", message, "", "", "", error.problem)
  if (/^(Enter|Choose|Shorten) /.test(message)) return response("invalid", message)
  if (message === "Invalid form values") return response("invalid", "Check the values and try again.")
  if (message === "Session expired") return signedOut()
  if (cutOff(error)) return offline()
  if (changed.test(message)) return stale()
  return tried ? unchecked(true) : response("failed", "Something went wrong before anything was submitted. Refresh and try again.")
}

type Trace = { action: string; ids: Record<string, string>; input: Command["input"]; token: string; fresh: string; page: string; record: string; made: string }

const traceLimit = 4000

function traceOf(offer: Offer, command: Command, token: string) {
  const { action, ids, input } = command, guarded = offer.guarded || offer.fields?.some(field => field.guarded)
  const kept = { action, ids, token, fresh: offer.fresh ?? "", page: offer.lands?.page ?? "", record: offer.lands ? ids[offer.lands.binding] ?? "" : "", made: crypto.randomUUID() }
  const whole = JSON.stringify({ ...kept, input: guarded ? {} : input })
  return whole.length > traceLimit ? JSON.stringify({ ...kept, input: {} }) : whole
}

function sentBefore(form: unknown): Trace | undefined {
  const answers = form && typeof form === "object" && "answers" in form && Array.isArray(form.answers) ? form.answers : []
  const value = String(answers.find(answer => answer?.key === "@unsure")?.value ?? ""), at = value.indexOf("|")
  if (at < 0 || !attemptOf(value)) return
  try {
    const trace = JSON.parse(value.slice(at + 1)) as Partial<Trace> | null
    if (trace && typeof trace.action === "string" && typeof trace.token === "string" && typeof trace.page === "string" && typeof trace.record === "string" &&
      trace.ids && Object.values(trace.ids).every(id => typeof id === "string") && trace.input && typeof trace.input === "object") return trace as Trace
  } catch { }
}

const attemptOf = (value: string) => /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}/.exec(value)?.[0] ?? ""

export function permit(work: Workspace, action: string, scope: WorkScope) {
  return work.page.bindings.some(b => b.action === action && b.roles.some(r => work.active.roles.includes(r)) &&
    (b.scope === scope || (scope === "import" && !!work.adapter.planImport && b.scope === "setup" &&
      action.endsWith(".create") && work.page.source.endsWith(".Record"))))
}

function comparison(values: Fact[]) {
  const readings: ReviewReading[] = []
  const fields: ReviewValue[] = []
  for (const [index, fact] of values.entries()) {
    const row = { id: String(index), label: fact.label, value: fact.value }
    if (fact.reading) readings.push({ ...row, tone: "indigo", icon: "symbol:document", record: fact.reading })
    else fields.push({ ...row, tone: "neutral" })
  }
  return readings.length ? [reviewSummary({
    title: "Recorded values",
    notice: "These values come from the records you can read. No original document is attached here.",
    readings, fields,
  })] : []
}

function people(choices: Offer["choices"]) {
  return reviewChoices({ kind: "collection" }, (choices ?? []).map(person => ({
    id: person.id, title: person.name, detail: "",
  })))
}

const switchRoom = 36

export function fieldSwitch(field: Pick<NonNullable<Offer["fields"]>[number], "kind" | "options">) {
  const limits = uiLimits()
  const values = field.kind === "bool" ? [{ id: "true", label: "Yes" }, { id: "false", label: "No" }] : field.kind === "enum" ? field.options ?? [] : []
  const fits = values.length > 1 && values.length <= limits.pills && values.reduce((sum, value) => sum + value.label.length, 0) <= switchRoom
  return declaredOptions(limits, (fits ? values : []) as unknown as readonly [{ id: string; label: string }], ({ id, label }) => ({ id, label, owner: "", short: "", tone: "", icon: "" }))
}

const formInputs = (fields: Offer["fields"]) => (fields ?? []).map(({ summed = "", ...field }) =>
  ({ ...field, switched: fieldSwitch(field).items, unit: field.unit ?? "", unitFrom: field.unitFrom ?? "", now: field.now ?? "", hint: field.hint ?? "", code: field.code ?? "", detail: field.detail ?? "", guarded: !!field.guarded,
    columns: (field.columns ?? []).map(column => ({ ...column, options: column.options.map(({ id, label }) => ({ id, label, unit: "", fills: [] })) })), sheet: field.columns ? JSON.stringify({ columns: field.columns, summed, label: field.label, total: field.detail ?? "" }) : "", most: field.most ?? 0,
    options: (field.options ?? []).map(option => ({ id: option.id, label: option.label, unit: option.unit ?? "", fills: option.fills ?? [] })) }))

function presented(offers: Offer[], work: Workspace, scope: WorkScope, shown: ReadonlyMap<string, ItemView[]> = new Map()) {
  const allowed = offers.filter(o => permit(work, o.action, scope))
  const direct = allowed.filter(o => !o.recovery && !o.optional)
  const primary = direct.find(o => o.primary)?.id ?? (direct.length === 1 ? direct[0]!.id : undefined)
  return allowed.map(o => ({
    id: o.id, label: o.label, consequence: o.consequence, field: o.field ?? "", inputs: formInputs(o.fields), choices: people(o.choices),
    recovery: !!o.recovery, reveal: false, primary: o.id === primary, effects: [...o.effects ?? []], effectSummary: o.effectSummary ?? "",
    outcomes: o.outcomes ?? [], subject: "", adds: o.adds ?? [], items: o.items ? shown.get(o.id) ?? [] : [], guarded: !!o.guarded,
  }))
}

const facts = (values: Fact[]) => values.map(({ id, label, value }, i) => ({ id: id ?? String(i), label, value }))
const events = (values: WorkEvent[]) => values.map(({ label, value, amount, by, at }, i) =>
  ({ id: String(i), label, value, amount: amount ?? "", by: by ?? "", at: at ?? "" }))

const step = (next = "") => ({ next })

function assignedStep(row: WorkItem, work: Workspace) {
  if (work.incomplete) return step()
  const actions = row.offers.filter(o => !o.recovery && !o.optional && permit(work, o.action, "record"))
  if (actions.length) return step(actions.map(action => action.label).join(" · "))
  if (row.intake && permit(work,row.intake.action,"import")) return step(row.intake.label)
  const hidden = work.active.versionedReveal ? row.reveals?.[0] : undefined
  return step(hidden?.subject || hidden?.label)
}

const needsYou = (row: WorkItem, work: Workspace) => row.attention && (work.incomplete || !!assignedStep(row,work).next)

function headline(row: WorkItem, work: Workspace, detail = false, metric?: string) {
  const { id, title, amount, status, tone, owner, attention } = row
  const reason = !work.active.versionedReveal && row.reveals?.length
    ? "Protected values are unavailable until this workspace supports version checks." : row.reason
  const initials = row.initials ?? recordInitials(title)
  const reference = row.coded || title.split(" · ").includes(id) ? "" : id
  const displayAmount = !detail && row.amountDetailOnly ? "" : metric ? row.contributions[metric]! : amount
  return { id, title, initials, face:row.face ?? "", amount:displayAmount, amountLabel:row.amountLabel ?? "", status, tone,
    owner:personWord(owner,work.context.names,work.context.locale), reason, attention, reference, ...assignedStep(row,work) }
}

function summary(row: WorkItem, work: Workspace, metric?: string) {
  const shown = headline(row, work, false, metric)
  return { ...shown, aside: row.apart ?? (shown.reference ? "" : row.aside ?? ""), icon: row.icon ?? "", lane: row.lane ?? "", open: row.open ?? 0 }
}

async function recordHistory(work:Workspace,list:WorkList,selected:WorkItem) {
  const values = list.records?.find(row => row.id === selected.id)?.values
  if (typeof values?.reference !== "string" || !Number.isSafeInteger(values.revision)) return selected.history
  const unavailable = {label:"Step history unavailable",value:"Refresh the record to check its latest revision."}
  try {
    const {rows,incomplete} = await work.timeline(values.reference)
    if (!rows.length) return [...selected.history,{label:"No recorded steps",value:"History starts with the next change."}]
    const steps:WorkEvent[] = []
    let expected = Number(values.revision)
    for (const {values:entry} of rows.slice(0,40)) {
      if (entry.record_ref !== values.reference || entry.revision !== expected ||
          typeof entry.step_label !== "string" || typeof entry.actor_id !== "string" ||
          typeof entry.from_stage !== "string" || typeof entry.to_stage !== "string" ||
          typeof entry.occurred_at !== "string") return [unavailable]
      const path = entry.from_stage && entry.from_stage !== entry.to_stage ?
        stageLabel(entry.from_stage) + " → " + stageLabel(entry.to_stage) : stageLabel(entry.to_stage)
      steps.push({label:happened(entry.step_label),value:path,by:personWord(entry.actor_id,work.context.names,work.context.locale),at:timestamp(entry.occurred_at,work.context.locale)})
      expected--
    }
    if (incomplete || rows.length > 40 || expected > 0) steps.push({label:"Earlier changes",value:
      "Showing recorded steps from revision " + (expected + 1) + "."})
    return steps
  } catch { return [unavailable] }
}

async function objectActivity(work: Workspace, type: string, id: string, names: WorkItem["fieldNames"], locale: string, guarded: boolean): Promise<{ history: HistoryRow[]; activity: ActivityEntry[]; activityState: string; activityMore: boolean }> {
  let state = "unavailable"
  try {
    const response = await work.request("/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(id) + "/lineage", {})
    if (response.ok) {
      const doc: unknown = JSON.parse(await response.text())
      const history = historyRows(doc, type, id)
      return { history, activity: activityFrom(history, [], names, locale), activityState: "ready", activityMore: (doc as { truncated?: unknown }).truncated === true }
    } else if (guarded && (response.status === 404 || response.status === 403)) state = "protected"
    else if (response.status === 403) state = "denied"
  } catch {}
  return { history: [], activity: [], activityState: state, activityMore: false }
}

const knownCommits = new Map<string, Promise<readonly number[]>>()

const commitsOf = (work: Workspace): Commits => (type, row) => {
  const key = JSON.stringify([work.active.pin, type, row.id, row.version]), known = knownCommits.get(key)
  if (known) return known
  const found = (async () => {
    const response = await work.request("/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(row.id) + "/lineage", {})
    const doc: unknown = response.ok ? JSON.parse(await response.text()) : undefined
    const commits = doc === undefined || (doc as { truncated?: unknown }).truncated === true ? [] : historyRows(doc, type, row.id).map(version => version.commit)
    if (doc === undefined) knownCommits.delete(key)
    return commits
  })()
  if (knownCommits.size > 5000) knownCommits.clear()
  knownCommits.set(key, found)
  found.catch(() => knownCommits.delete(key))
  return found
}

const noItems: ItemView = { state: "failed", label: "", columns: [], lines: [], total: "", totalLabel: "", changed: false }

async function loaded<T>(work: Workspace, type: string, view: (commits: Commits, rows?: readonly CellRow[]) => Promise<T>, fresh: boolean) {
  const response = fresh ? await readRows(async path => {
    const answer = await work.request(path, {})
    if (!answer.ok) throw Error("Read unavailable")
    return answer.text()
  }, work.active.org + "/" + work.active.env, type) : undefined
  if (response?.incomplete) throw Error("Incomplete items")
  return view(commitsOf(work), response?.rows)
}

async function heldBy(work: Workspace, { id, holds }: WorkItem): Promise<(HeldItems & { id: string })[]> {
  if (!holds) return []
  const first = work.incomplete ? undefined : await loaded(work, holds.type, holds.view, false).catch(() => undefined)
  if (first && (first.view.state === "unshared" || first.view.lines.length)) return [{ id, ...first }]
  return [{ id, ...await loaded(work, holds.type, holds.view, true).catch((): HeldItems => ({ view: noItems, partial: false })) }]
}

async function itemsOf(work: Workspace, offer: Offer, id: string, fresh: boolean): Promise<ItemView[]> {
  if (!offer.items) return []
  const { type, view } = offer.items
  const found = await loaded(work, type, view, fresh).catch((): ItemView => noItems)
  return [sinceShown(JSON.stringify([work.active.pin, work.page.id, id, type]), found)]
}

async function withRecalled(work: Workspace, offer: Offer): Promise<Offer> {
  const values = await offer.recall!(commitsOf(work)).catch((): Record<string, undefined> => ({}))
  return { ...offer, fields: (offer.fields ?? []).map(field => values[field.key] === undefined ? field : { ...field, value: values[field.key]!, code: "" }) }
}

async function stamp(work: Workspace, list: WorkList, selected?: WorkItem) {
  if (!selected) return digest([work.active.pin, work.page, [list.rows.map(r => [r.id, r.version]), list.offers]])
  const { highlights: _highlights, progress: _progress, amountDetailOnly: _amountDetailOnly, ...current } = selected
  return digest([work.active.pin, work.page, current])
}

export async function loadInbox(send: Send, adapters: readonly WorkAdapter[], pin: string, locale = "en") {
  const snapshot = await currentWork(send,adapters,pin,{locale})
  const lists = new Map<string,WorkList>()
  const destinations = new Set<string>()
  const noSource = {plan:"",incoming:0,sourceTitle:"",sourceUnavailable:false}
  const placed = new Set(snapshot.pages.filter(page => !snapshot.generated.has(page.id)).map(page => page.source))
  const working = new Map(snapshot.generatedApps.filter(app => app.tasks).map(app => [app.id, app.space]))
  const apps = snapshot.pages.filter(page => !snapshot.generated.has(page.id) || snapshot.approvals.has(page.id) || (working.has(page.id) && !placed.has(page.source))).flatMap(page => {
    const design = snapshot.designs.find(d => d.id === page.id)
    return design && design.id !== design.sourceId ? [] : [{page,design}]
  })
  const view = sameLanguage(locale,"en") ? {snapshot} : {locale}
  const leader = (index: number) => {
    const source = apps[index]!.design?.source
    return source === undefined ? index : apps.findIndex(app => app.design?.source === source)
  }
  const shared: ReadShare = new Map(), turns = [0,1,2,3].map(() => Promise.resolve())
  let turn = 0
  const open = (id: string) => {
    const read = async (turn?: Promise<void>) => {
      await turn
      const work = await openWork(send,adapters,id,pin,{...view,...snapshot.generated.has(id) ? {shared} : {}})
      return {work,list:await work.adapter.load(work.context)}
    }
    if (!snapshot.generated.has(id)) return read()
    const lane = turn++ % turns.length, result = read(turns[lane])
    turns[lane] = result.then(() => {},() => {})
    return result
  }
  const leading = apps.map((app,index) => leader(index) === index ? open(app.page.id).catch(() => undefined) : undefined)
  const loaded = await Promise.all(apps.map(async ({page:{id,title,accent,size},design},index) => {
    const space = design?.space ?? snapshot.generatedApps.find(app => app.id === id)?.space ?? "Finance"
    const failed = {entry:{...noSource,id,title,accent,space,available:false,incomplete:true,rows:[],waiting:0,all:0}}
    const shared = leading[index] ? undefined : await leading[leader(index)]
    try {
      if (shared && !shared.work.incomplete) {
        const work = await openWork(send,adapters,id,pin,view)
        const destination = !!design?.feed?.inbox && permit(work,work.adapter.namespace + ".create","import")
        return {id,list:shared.list,destination,...(design?.feed?.inbox ? {entry:
          {...noSource,id,title:work.page.title,accent,space:work.active.say(space),available:true,incomplete:work.incomplete,rows:[],waiting:0,all:shared.list.rows.length}} : {})}
      }
      const own = leading[index] ? await leading[index] : await open(id)
      if (!own) return failed
      const {work,list} = own
      const records = !work.incomplete && design?.kind === "records" && !!list.records
      const waiting = work.incomplete ? [] : list.rows.filter(row => needsYou(row,work))
      if (snapshot.approvals.has(id) && !waiting.length && !work.incomplete) return {id,entry:undefined}
      const named = {title:work.page.title,space:work.active.say(space)}
      const rows = work.incomplete ? [] : waiting.slice(0,Math.min(4,size)).map(row => summary(row,work))
      return {id,...(records ? {list} : {}),
        destination:records && !!design?.feed?.inbox && permit(work,work.adapter.namespace + ".create","import"),
        entry:{...noSource,plan:snapshot.approvals.get(id) ?? "",id,accent,...named,available:true,incomplete:work.incomplete,rows,waiting:waiting.length,all:list.rows.length}}
    } catch { return failed }
  }))
  const entries = loaded.flatMap(item => item.entry ? [item.entry] : [])
  for (const item of loaded) {
    if ("list" in item && item.list) lists.set(item.id,item.list)
    if ("destination" in item && item.destination) destinations.add(item.id)
  }
  for (const target of entries) {
    if (!destinations.has(target.id)) continue
    const feed = snapshot.designs.find(d => d.id === target.id)?.feed
    const source = feed && snapshot.designs.find(d => d.id === feed.app && d.id === d.sourceId)
    const view = source?.views?.find(v => v.key === feed?.view)
    if (!source || !feed || !view) continue
    const list = lists.get(source.id), existing = lists.get(target.id)?.records
    if (!list || !existing) {
      target.sourceUnavailable = true
      continue
    }
    try {
      target.incoming = sourceSelection(source,feed,list,existing).length
      if (target.incoming) target.sourceTitle = source.title + " · " + view.label
    } catch { target.sourceUnavailable = true }
  }
  await currentWork(send,adapters,pin)
  return entries.sort((a,b) => Number(b.waiting + b.incoming > 0) - Number(a.waiting + a.incoming > 0))
}

export function queueInput(page: string, pin: string, id: string, raw: unknown): QueueInput {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw Error("Invalid queue window")
  const { term, start, filter, locale, versions, from, to } = raw as Record<string, unknown>
  if (typeof term !== "string" || typeof start !== "number" || typeof filter !== "string") throw Error("Invalid queue window")
  const plain = [page, pin, id, term, start, filter, localeOf(locale), versions === true] as const
  if (from === undefined && to === undefined) return [...plain]
  if (typeof from !== "string" || typeof to !== "string") throw Error("Invalid queue window")
  return [...plain, { from, to }]
}

const viewLabels: Partial<Record<Presentation, string>> = { "list-detail": "List", table: "Table", board: "Board", calendar: "Calendar",
  timeline: "Timeline", gallery: "Gallery", map: "Places" }

const paneViews = 3

function viewChoices(list?: WorkList) {
  const limits = uiLimits()
  return collectionSwitch(list?.shape ?? { kind: "collection" }, { ...limits, pills: Math.min(limits.pills, paneViews) }, view => ({ id: view, label: viewLabels[view] ?? view, owner: "", short: "", tone: "", icon: "" }),
    builtCollectionViews.filter(view => view === "table" ? !!list?.table?.columns.length : view !== "board" || !!list?.lanes?.length))
}

const queueFilters = () => fixedOptions(uiLimits(), ...(["attention", "all"] as const).map(id => ({ id, label: id, owner: "", short: "", tone: "", icon: "" })) as [FilterChoice, FilterChoice])

const permitted = (moves: readonly RecordTransition[], opened: ReadonlySet<string>, incomplete: boolean) => moves.map(move =>
  !move.available || opened.has(move.id) ? move : { ...move, available: false, reason: incomplete ? "paused" : "unavailable" })

export function unavailableQueue() {
  return { available: false, naming: false, hideAfter: 0, title: "", accent: "", incomplete: true, size: 0, start: 0, end: 0,
    count: 0, all: 0, waiting: 0, rows: [], metrics: [], blocks:[], views: viewChoices(), filters: queueFilters(), board: boardView({ lanes: [], rows: [], moves: new Map(), counts: new Map() }), columns: [], table: [], sampleImport:false, empty: "", emptyCode: "", detail: [], offers: [], stamp: "", basis: "", next: "", nextStart:0, prior: "", priorStart:0, imports: false, linkedSource:"", importHint: "", days: dayEntry(), stepNames: [] }
}

const longestWindow = 62
function dayNumber(day: string) {
  const at = /^\d{4}-\d\d-\d\d$/.test(day) ? Date.parse(day) : NaN
  return Number.isFinite(at) && new Date(at).toISOString().startsWith(day) ? at / 86_400_000 : NaN
}
const validWindow = ({ from, to }: DayWindow) => dayNumber(to) >= dayNumber(from) && dayNumber(to) - dayNumber(from) < longestWindow

function daysIn({ from, to }: DayWindow, rows: readonly WorkItem[], work: Workspace) {
  const placed = rows.flatMap(row => row.when?.start ? [{ row, start: row.when.start, end: row.when.end, change: row.when.change }] : [])
  return { from, to, undated: rows.filter(row => row.when && !row.when.start).length,
    rows: placed.filter(({ start, end }) => start.slice(0, 10) <= to && (end > start ? end : start).slice(0, 10) >= from).map(({ row, start, end, change }) => ({
      row: { id: row.id, title: row.title, status: row.status, tone: row.tone ?? "" }, start, end, change: !change || !change.available ? change
        : work.incomplete ? { ...change, available: false, reason: "paused" }
        : row.offers.some(offer => offer.id === change.step && permit(work, offer.action, "record")) ? change : { ...change, available: false, reason: "unavailable" } })) }
}

const lastRead = new Map<string, Awaited<ReturnType<typeof loadQueue>>>()

export async function shownQueue(send: Send, adapters: readonly WorkAdapter[], ...args: QueueInput) {
  const key = JSON.stringify(args)
  try {
    const queue = await loadQueue(send, adapters, ...args)
    lastRead.delete(key)
    if (!queue.hideAfter) lastRead.set(key, queue)
    for (const old of lastRead.keys()) if (lastRead.size > 8) lastRead.delete(old)
    return queue
  } catch (error) {
    const queue = error instanceof RecordsMoved ? lastRead.get(key) : undefined
    return queue ? { ...queue, incomplete: true } : unavailableQueue()
  }
}

export async function loadQueue(send: Send, adapters: readonly WorkAdapter[], ...args: QueueInput) {
  const [page, pin, id, term, offset, filter, locale = "en", versions = false, days] = args
  if (term.length > 200 || !Number.isSafeInteger(offset) || offset < 0) throw Error("Invalid queue window")
  if (days && !validWindow(days)) throw Error("Invalid queue window")
  const work = await openWork(send, adapters, page, pin, {detail:id,locale})
  const list = await work.adapter.load(work.context)
  const query = term.trim().toLowerCase()
  const metric = list.metrics.find(m => m.id === filter)
  if (!metric && filter !== "attention" && filter !== "all") throw Error("Unknown queue filter")
  const matching = list.rows.filter(row => (metric ? Object.hasOwn(row.contributions, filter) : filter === "all" || needsYou(row,work)) &&
    (!query || [row.title,row.id,row.code ?? "",row.status,row.owner].some(item => item.toLowerCase().includes(query))))
  const { size, title, accent } = work.page
  const start = Math.max(0, Math.min(Math.floor(offset / size), Math.ceil(matching.length / size) - 1) * size)
  const measure = metric && !metric.id.startsWith("view:") && !metric.id.startsWith("stage:") ? metric.id : undefined
  const rows = matching.slice(start, start + size).map(r => summary(r,work,measure))
  const selected = id ? list.rows.find(r => r.id === id) : undefined
  const recalled = selected && !work.incomplete ? await Promise.all(selected.offers.map(offer => offer.recall && permit(work, offer.action, "record") ? withRecalled(work, offer) : offer)) : []
  const shown = new Map(await Promise.all(work.incomplete ? [] : recalled.map(async offer => [offer.id, permit(work, offer.action, "record") ? await itemsOf(work, offer, id, false) : []] as const)))
  const incomplete = work.incomplete
  const offers = incomplete || (id && !selected) ? [] :
    presented(selected ? recalled : list.offers,work,selected ? "record" : "setup",shown)
  if (selected && !incomplete && work.active.versionedReveal) {
    for (const [i, field] of (selected.reveals ?? []).entries())
      offers.push({ id: "reveal-" + i, label: field.label, field: "", inputs: [], recovery: false, choices: people([]), reveal: true, guarded: false, effects: [], effectSummary: "",
        outcomes: [], subject: field.subject ?? "", adds: [], items: [],
        consequence: "This opens the protected value for this review. Access is recorded.", primary: false })
  }
  const position = matching.findIndex(r => r.id === id)
  const following = matching.findIndex((row,index) => index > position && needsYou(row,work))
  const target = following >= 0 ? following : matching.findIndex((row,index) => index < position && needsYou(row,work))
  const next = matching[target]?.id ?? ""
  const nextStart = target < 0 ? start : Math.floor(target / size) * size
  const before = matching.findLastIndex((row, index) => index < position && needsYou(row,work))
  const back = before >= 0 ? before : matching.findLastIndex((row, index) => index > position && needsYou(row,work))
  const prior = position < 0 ? "" : matching[back]?.id ?? "", priorStart = back < 0 ? start : Math.floor(back / size) * size
  const design = work.active.designs.find(a => a.id === page)
  const origin = design?.feed && work.active.designs.find(d=>d.id===design.feed!.app && d.id===d.sourceId)
  const selector = origin?.views?.find(view=>view.key===design?.feed?.view)
  const linkedSource = origin && permit(work,work.adapter.namespace+".create","import")
    ? origin.title + (selector ? " · " + selector.label : "") : ""
  const history = selected && design?.history && design.kind === "records" ?
    await recordHistory(work,list,selected) : selected?.history ?? []
  const { history: entries, ...activity } = !selected?.activity ? { history: [], activity: [], activityState: "", activityMore: false } : incomplete ? { history: [], activity: [], activityState: "unavailable", activityMore: false } :
    await objectActivity(work,selected.activity,selected.id,selected.fieldNames,locale,!!selected.guarded)
  const layers = selected?.layers ? [await selected.layers(entries)] : []
  const versioned = selected && versions ? await recordVersions(work,list,selected,locale).catch(() => []) : []
  const opened = new Set(offers.map(offer => offer.id))
  const lifecycle = selected?.lifecycle
  const transitions = permitted(lifecycle?.transitions ?? [], opened, incomplete)
  const onPage = new Map(matching.slice(start, start + size).map(row => [row.id, row]))
  const lanes = list.lanes ?? []
  const reveals = (selected?.reveals ?? []).flatMap((field, i) => opened.has("reveal-" + i) ? [{ id: field.property, label: field.label, value: "reveal-" + i }] : [])
  const result = {
    days: dayEntry(), stepNames: (work.adapter.stepNames ?? []).map(name => ({ ...name, done: name.done ?? doneText(name.label, locale) })),
    blocks:design?.kind === "records" ? recordBlocks(design,list.records ?? [],incomplete,id) : [],
    sampleImport:work.active.practice && (design?.sourceId ?? page) === "receivables",
    title, accent, incomplete, size, start, end: start + rows.length, count: matching.length, rows,
    views: viewChoices(list), filters: queueFilters(),
    board: boardView({ lanes, rows: lanes.length ? rows : [], moves: new Map(!lanes.length ? [] : rows.map(({ id }) => { const row = onPage.get(id)!
      return [id, permitted(row.moves ?? [], new Set(incomplete ? [] : row.offers.filter(offer => permit(work, offer.action, "record")).map(offer => offer.id)), incomplete)] })),
      counts: new Map(incomplete ? [] : lanes.map(lane => [lane.id, matching.filter(row => row.lane === lane.id).length])) }),
    columns: list.table?.columns ?? [], table: rows.flatMap(row => list.table?.rows.filter(line => line.id === row.id) ?? []),
    all: list.rows.length, waiting: list.rows.filter(row => needsYou(row,work)).length,
    metrics: incomplete ? [] : list.metrics,
    empty: query ? "No records match this search." : metric ? "No records match this view." : list.empty,
    emptyCode: query ? "search" : metric ? "view" : list.emptyCode ?? "",
    detail: selected ? [{ ...headline(selected,work,true), waiting: selected.waiting ?? "", waitingWhy: selected.waitingWhy ?? "", later: selected.later ?? "",
      intake: !incomplete && selected.intake && permit(work,selected.intake.action,"import") ? selected.intake.label : "",
      facts: facts(selected.facts), progress:selected.progress ?? [],
      highlights:(selected.highlights ?? []).map(({id,label,value,tone,money},i) => ({id:String(i),fact:id,label,value,tone:tone ?? "",money:!!money})),
      evidence: comparison(selected.facts), history: events(history), groups: selected.groups ?? [], states: lifecycle?.states ?? [],
      transitions, timers: lifecycle?.timers ?? [], claims: lifecycle?.claims ?? [], layers, related: selected.related ?? [], items: await heldBy(work, selected), reveals, versions: versioned, ...activity }] : [],
    offers, stamp: await stamp(work,list,selected), basis: await digest([work.active.pin, page, id, selected?.version ?? 0]), next, nextStart, prior, priorStart,
    linkedSource,importHint: list.importHint ?? "",
    imports: !id && !incomplete && work.page.bindings.some(b => permit(work,b.action,"import")),
  }
  await work.check()
  return { ...result, ...days ? { calendar: daysIn(days, matching, work) } : {}, available: true, naming: work.naming, hideAfter: work.hideAfter }
}

const localeOf = (value: unknown) => typeof value === "string" && /^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8}){0,3}$/.test(value) ? value : "en"
const formLocale = (raw: unknown) => raw && typeof raw === "object" && "locale" in raw ? localeOf(raw.locale) : "en"

function formValue(raw: unknown) {
  if (typeof raw === "string") return { value: raw, answers: {} as Record<string, string>, attempt: "" }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw Error("Invalid form values")
  const form = raw as { value?: unknown; answers?: unknown }
  if (typeof form.value !== "string" || !Array.isArray(form.answers) || form.answers.length > 33)
    throw Error("Invalid form values")
  const answers: Record<string, string> = {}
  let attempt = ""
  for (const rawAnswer of form.answers) {
    if (!rawAnswer || typeof rawAnswer !== "object" || Array.isArray(rawAnswer)) throw Error("Invalid form values")
    const answer = rawAnswer as { key?: unknown; value?: unknown }
    if (answer.key === "@unsure" && !attempt && typeof answer.value === "string") {
      attempt = attemptOf(answer.value)
      continue
    }
    if (typeof answer.key !== "string" || !/^[a-z][a-z0-9_]{0,47}$/.test(answer.key) ||
        typeof answer.value !== "string" || new TextEncoder().encode(answer.value).length > 65536 ||
        Object.hasOwn(answers, answer.key)) throw Error("Invalid form values")
    answers[answer.key] = answer.value
  }
  if (Object.keys(answers).length > 32) throw Error("Invalid form values")
  return { value: form.value, answers, attempt }
}

async function candidate(work: Workspace, id: string, key: string, rawValue: unknown, sent = "") {
  const { value, answers: entered, attempt: earlier } = formValue(rawValue)
  const attempt = attemptOf(sent) || earlier || crypto.randomUUID()
  const list = await work.adapter.load(work.context)
  const row = id ? list.rows.find(item => item.id === id) : undefined
  if ((id && !row) || work.incomplete) throw Error("Unavailable selection")
  const current = await stamp(work, list, row)
  const offer = (row ? row.offers : list.offers).find(o => o.id === key)
  if (!offer || (!offer.field && !offer.fields?.length && !offer.choices?.length && value) ||
      (offer.choices && !offer.choices.some(item => item.id === value))) throw Error("Unavailable input")
  const scope = row ? "record" : "setup"
  if (!permit(work, offer.action, scope)) throw Error("Unavailable action")
  const supplied = !!sent || Object.keys(entered).some(name => !offer.fields?.some(field => field.key === name))
  const answers = !supplied && offer.supply ? { ...entered, ...await offer.supply(entered, attempt) } : entered
  const command = offer.commandFields ? await offer.commandFields(answers, attempt) : offer.command(value)
  if (command.action !== offer.action) throw Error("Wrong action")
  const binding = offer.bind ? offer.bind(command) : work.adapter.bind ? work.adapter.bind(command, scope) : bindCommand(work.page, scope, command)
  const { org, env, actor } = work.active
  const token = await digest([org, env, actor, offer.once || offer.recovery ? command : attempt])
  const proof = attempt + "." + await digest([current, id, key, token, command])
  const items = sent ? [] : await itemsOf(work, offer, id, true)
  const recorded = !!earlier && !row && list.rows.some(item => Object.values(command.ids).includes(item.id))
  await work.check()
  return { current, proof, offer, command, token, binding, row, answers, before: new Set(list.rows.map(item => item.id)), retried: !!earlier, recorded, items, review: { ...offer.review?.(answers) ?? noReview, ...offer.changes?.(command.input) } }
}

const tried = (raw: unknown) => { try { return !!formValue(raw).attempt } catch { return false } }

export async function prepareStep(send: Send, adapters: readonly WorkAdapter[], ...args: ActionInput) {
  const [page, pin, id, key, value, expected] = args
  if (key === "@sent") return traceStep(send, adapters, page, pin, id, value)
  const locale = formLocale(value)
  try {
    const work = await openWork(send,adapters,page,pin,{detail:id,locale,settled:true})
    const { current, proof, offer, command, token, review, answers, retried, items } = await candidate(work,id,key,value)
    if (expected !== current) return stale()
    const result = await preflightAction(work.request, command.action, command.ids, command.input, token)
    const used = (result.kind === "ready" ? !result.replay && !retried : result.kind === "refused" && taken(result.code)) ? await usedNumber(work, offer, answers, command) : undefined
    await work.check()
    if (result.kind === "unknown") return { ...unchecked(retried), items }
    if (result.kind === "refused") return { ...retried && clashed(result.code) ? recordedBefore() : used ?? await stopped(result, work.adapter, offer, answers, command, locale), items }
    if (used) return { ...used, items }
    if (items.some(view => view.state === "failed")) return { ...retried ? unchecked(true) : response("failed", "Couldn’t load the items, so this can’t be confirmed. Try again."), items }
    if (result.replay && !offer.recovery) return response("replay", "Already recorded. Get the original receipt instead of recording it again.", "", proof, "", noProblem, { ...review, items })
    return { ...response("ready", offer.consequence, "", proof, "", noProblem, { ...review, items }), trace: traceOf(offer, command, token) }
  } catch (error) { return interrupted(error, tried(value)) }
}

function landed(work: Workspace, list: WorkList | null, offer: Offer, command: Command, row: WorkItem | undefined, answers: Record<string, string>, before: ReadonlySet<string>) {
  const added = offer.numbered ? list?.rows.filter(item => !before.has(item.id)) ?? [] : []
  const named = [...Object.values(command.ids), ...Object.values(command.input).filter(value => typeof value === "string")]
  const made = row ? undefined : added.length === 1 ? added[0] : list?.rows.find(item => Object.values(command.ids).includes(item.id))
  const elsewhere = !row && !made && offer.lands ? { page: offer.lands.page, record: command.ids[offer.lands.binding] ?? "" } : undefined
  const near = row ?? made ?? (elsewhere?.record ? undefined : list?.rows.find(item => named.includes(item.id)))
  const shown = row ?? made ?? near
  const current = shown && (list?.rows.find(item => item.id === shown.id) ?? shown), amount = current && !current.amountDetailOnly ? current.amount : ""
  const told = offer.told?.(answers, command.input)
  const about = told ? [told[0] || amount, ...told.slice(1)] : (shown ? [amount, shown.coded || shown.id === shown.title ? "" : shown.id, shown.title] : [])
  return { ...elsewhere?.record ? elsewhere : near ? { page: work.page.id, record: near.id } : { page: "", record: "" }, about: about.filter(Boolean).join(" · ") }
}

async function renewed(work: Workspace, offer: Offer, id: string) {
  const list = offer.items ? await work.adapter.load(work.context).catch(() => null) : null
  const current = list?.rows.find(item => item.id === id)?.offers.find(item => item.id === offer.id)
  return current ? itemsOf(work, current, id, true) : []
}

export async function submitStep(send: Send, adapters: readonly WorkAdapter[], ...args: ActionInput) {
  const [page, pin, id, key, value, expected] = args
  const locale = formLocale(value)
  let started = false
  try {
    const work = await openWork(send,adapters,page,pin,{detail:id,locale,settled:true})
    const { proof, offer, command, token, binding, row, answers, before, retried, recorded } = await candidate(work,id,key,value,expected || "none")
    if (proof !== expected) return stale()
    const submit: Send = (path, init) => {
      if (!path.endsWith("/preflight")) started = true
      return work.request(path,init)
    }
    const result = await installedAction(submit, command.action, command.ids, command.input, token)
    const used = result.kind === "refused" && taken(result.code) ? await usedNumber(work, offer, answers, command) : undefined
    await work.check()
    if (result.kind === "unknown") return started ? uncertain() : unchecked(retried)
    if (result.kind === "refused") return retried && clashed(result.code) ? recordedBefore() : { ...used ?? await stopped(result, work.adapter, offer, answers, command, locale), items: await renewed(work, offer, id) }
    if (result.kind === "sent") return { ...sent(row ? "record" : "queue"), ...row ? { page: work.page.id, record: row.id } : {} }
    const list = await work.adapter.load(work.context).catch(() => null)
    const place = landed(work, list, offer, command, row, answers, before), after = place.record ? "record" : binding.after
    if ((result.replayed || recorded) && !offer.recovery) return { ...response("replayed", offer.label, result.receipt, "", after), ...place }
    await work.check()
    const updated = row && list?.rows.find(item => item.id === id)
    const created = !row && offer.id === "create-record" && list?.rows.some(item => item.id === command.ids.record)
    if (!list || work.incomplete || (offer.id === "create-record" && !created) ||
        (row && !offer.elsewhere && (!updated || (!offer.recovery && await stamp(work,list,updated) === await stamp(work,list,row)))))
      return { ...retried && list && !work.incomplete ? response("replayed", offer.label, result.receipt, "", after) :
        response("updating", "A receipt arrived. Refresh to confirm the change.", result.receipt, "", after), ...place }
    return { ...response("confirmed", offer.recovery ? "Original receipt confirmed." : (work.adapter.stepNames?.find(name => name.id === offer.id)?.done ?? doneText(offer.label, locale)) || offer.label + " · Confirmed",
      result.receipt, "", after), ...place }
  } catch (error) { return started ? uncertain() : interrupted(error, tried(value)) }
}

const traced = (status: string, page = "", record = "", about = "") => ({ ...response(status, ""), page, record, about })

async function traceStep(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, id: string, value: unknown) {
  const locale = formLocale(value), sent = sentBefore(value)
  if (!sent) return traced("unknown")
  try {
    const work = await openWork(send, adapters, page, pin, { detail: id, locale, settled: true })
    if (!work.page.bindings.some(binding => binding.action === sent.action)) return traced("unknown")
    if (!sent.fresh || !sent.ids[sent.fresh]) return traced("unknown")
    const ask: Send = (path, init) => path.endsWith("/preflight") ? work.request(path, init) : Promise.reject(Error("A look-up only checks"))
    const result = await preflightAction(ask, sent.action, { ...sent.ids, [sent.fresh]: "check-" + crypto.randomUUID() }, sent.input, sent.token)
    if (result.kind === "unknown") return traced("offline")
    if (result.kind === "ready" || !clashed(result.code)) {
      await work.check()
      return traced(result.kind === "ready" ? "open" : "unknown")
    }
    const list = await work.adapter.load(work.context)
    await work.check()
    const row = list.rows.find(item => item.id === id) ?? list.rows.find(item => Object.values(sent.ids).includes(item.id))
    const about = row ? [row.amountDetailOnly ? "" : row.amount, row.coded || row.id === row.title ? "" : row.id, row.title].filter(Boolean).join(" · ") : ""
    return row ? traced("recorded", work.page.id, row.id, about) : traced("recorded", sent.record ? sent.page : "", sent.record)
  } catch (error) { return traced(cutOff(error) ? "offline" : "unknown") }
}

export async function showProtected(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string,
  id: string, key: string, expected: string, locale = "en") {
  let answered = 0
  try {
    const work = await openWork(send,adapters,page,pin,{detail:id,locale,settled:true})
    const list = await work.adapter.load(work.context)
    const row = list.rows.find(item => item.id === id)
    const field = row?.reveals?.find((_, i) => "reveal-" + i === key)
    if (!field || work.incomplete || expected !== await stamp(work,list,row)) throw new StaleSelection()
    const request: Send = async (path, init) => {
      const answer = await work.request(path,init)
      if (path.endsWith("/reveal")) answered = answer.status
      return answer
    }
    const receipt = await revealField({ ...work, request },field)
    return response("confirmed", "Access recorded. The value is available for this review.", receipt, "", "record")
  } catch (error) {
    hideProtected()
    const message = error instanceof Error ? error.message : ""
    const toQueue = (result: ReturnType<typeof response>) => ({ ...result, after: "queue" })
    if (error instanceof StaleSelection || changed.test(message))
      return response("stale", "The record changed. Select it again to review the current values.", "", "", "queue")
    if (message === "Session expired") return toQueue(signedOut())
    if (answered === 401 || answered === 403)
      return response("denied", "The value is protected. Check your access and select the record again.", "", "", "queue")
    if (cutOff(error)) return toQueue(offline())
    return response("denied", "Couldn’t open the protected value, so it stays hidden. Select the record and try again.", "", "", "queue")
  }
}
