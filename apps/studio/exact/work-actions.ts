import { installedAction, preflightAction } from "./installed.ts"
import type { Command, Fact, Offer, WorkAdapter, WorkItem, WorkList } from "./work-items.ts"
import { bindCommand, type WorkScope } from "./work-pages.ts"
import { digest, openWork, revealField, type Send } from "./work-session.ts"

type Workspace = Awaited<ReturnType<typeof openWork>>
type ActionInput = [page: string, pin: string, id: string, offer: string, value: string, expected: string]
type QueueInput = [page: string, pin: string, id: string, term: string, offset: number, filter: string]

function response(status: string, message: string, receipt = "", proof = "", after = "") {
  return { status, message, receipt, proof, after }
}

function refused(code: string) {
  if (code.startsWith("authz.") || code.endsWith("permission_denied") || code.endsWith("self_review") ||
      code.endsWith("cashier_cannot_reconcile"))
    return response("denied", "This step needs a different authorized person. Refresh to see who can act.")
  if (code === "commit.v2.replay_mismatch" || code.endsWith("credit_not_current") ||
      code.endsWith("stale_count") || code.endsWith("proposal_expired") || code.endsWith("already_decided") || code.endsWith("not_approved"))
    return response("stale", "The record changed. Refresh and review the current details.")
  if (code.endsWith("not_assigned_cashier")) return response("denied", "Only the assigned cashier can submit this count.")
  if (code.endsWith("missing_reference")) return response("invalid", "A required reference is missing. Check the source and try again.")
  return response("refused", "The current record does not permit that change. Refresh and check the evidence.")
}

const uncertain = () => response("unknown", "No receipt was confirmed. Refresh the record and check its history before retrying the same step.")
const stale = () => response("stale", "The record or your access changed. Refresh and review the current details.")

export async function identity(work: Workspace, command: Command) {
  const { org, env, actor } = work.active
  return digest([org, env, actor, command])
}

export function permit(work: Workspace, action: string, scope: WorkScope) {
  return work.page.bindings.some(b => b.action === action && b.scope === scope && b.roles.some(r => work.active.roles.includes(r)))
}

function presented(offers: Offer[], work: Workspace, scope: WorkScope) {
  return offers.filter(o => permit(work, o.action, scope)).map(o => ({
    id: o.id, label: o.label, consequence: o.consequence, field: o.field ?? "", choices: o.choices ?? [],
    recovery: !!o.recovery, reveal: false,
  }))
}

const facts = (values: Fact[]) => values.map(({ label, value }, i) => ({ id: String(i), label, value }))

function summary(row: WorkItem, work: Workspace) {
  const { id, title, amount, status, tone, owner, reason, attention } = row
  const next = presented(row.offers, work, "record").find(o => !o.recovery)
  return { id, title, amount, status, tone, owner: owner.replace(/^user:/,""), reason, attention,
    next: work.incomplete ? "" : next?.label ?? "" }
}

async function stamp(work: Workspace, list: WorkList, selected?: WorkItem) {
  return digest([work.active.pin, work.page, selected ?? [list.rows.map(r => [r.id, r.version]), list.offers]])
}

export function unavailableQueue() {
  return { available: false, hideAfter: 0, title: "", accent: "", incomplete: true, size: 0, start: 0, end: 0,
    count: 0, all: 0, waiting: 0, rows: [], metrics: [], empty: "", detail: [], offers: [], stamp: "", next: "", imports: false, importHint: "" }
}

export async function loadQueue(send: Send, adapters: readonly WorkAdapter[], ...args: QueueInput) {
  const [page, pin, id, term, offset, filter] = args
  if (term.length > 200 || !Number.isSafeInteger(offset) || offset < 0) throw Error("Invalid queue window")
  const work = await openWork(send, adapters, page, pin)
  const list = await work.adapter.load(work.context)
  const query = term.trim().toLowerCase()
  const metric = list.metrics.find(m => m.id === filter)
  if (!metric && filter !== "attention" && filter !== "all") throw Error("Unknown queue filter")
  const matching = list.rows.filter(row => (metric ? Object.hasOwn(row.contributions, filter) : filter === "all" || row.attention) &&
    (!query || [row.title,row.id,row.status,row.owner].some(item => item.toLowerCase().includes(query))))
  const { size, title, accent } = work.page
  const start = Math.max(0, Math.min(Math.floor(offset / size), Math.ceil(matching.length / size) - 1) * size)
  const rows = matching.slice(start, start + size).map(r => ({
    ...summary(r,work), amount: metric ? r.contributions[metric.id]! : r.amount,
  }))
  const selected = id ? list.rows.find(r => r.id === id) : undefined
  const incomplete = work.incomplete
  const offers = incomplete || (id && !selected) ? [] :
    presented(selected ? selected.offers : list.offers,work,selected ? "record" : "setup")
  if (selected && !incomplete) {
    for (const [i, field] of (selected.reveals ?? []).entries())
      offers.push({ id: "reveal-" + i, label: field.label, field: "", recovery: false, choices: [], reveal: true,
        consequence: "This opens the protected value for this review. Access is recorded." })
  }
  const position = matching.findIndex(r => r.id === id)
  const next = (matching.slice(position + 1).find(r => r.attention) ??
    matching.slice(0, Math.max(0, position)).find(r => r.attention))?.id ?? ""
  const result = {
    title, accent, incomplete, size, start, end: start + rows.length, count: matching.length, rows,
    all: list.rows.length, waiting: list.rows.filter(row => row.attention).length,
    metrics: incomplete ? [] : list.metrics,
    empty: query ? "No records match this search." : metric ? "No records contribute to this total." : list.empty,
    detail: selected ? [{ ...summary(selected,work), facts: facts(selected.facts), history: facts(selected.history) }] : [],
    offers, stamp: await stamp(work,list,selected), next,
    importHint: list.importHint ?? "",
    imports: !id && !incomplete && work.page.bindings.some(b => permit(work,b.action,"import")),
  }
  await work.check()
  return { ...result, available: true, hideAfter: work.hideAfter }
}

async function candidate(work: Workspace, id: string, key: string, value: string) {
  const list = await work.adapter.load(work.context)
  const row = id ? list.rows.find(item => item.id === id) : undefined
  if ((id && !row) || work.incomplete) throw Error("Unavailable selection")
  const current = await stamp(work, list, row)
  const offer = (row ? row.offers : list.offers).find(o => o.id === key)
  if (!offer || (!offer.field && value) || (offer.choices && !offer.choices.some(item => item.id === value)))
    throw Error("Unavailable input")
  const scope = row ? "record" : "setup"
  if (!permit(work, offer.action, scope)) throw Error("Unavailable action")
  const command = offer.command(value)
  if (command.action !== offer.action) throw Error("Wrong action")
  const binding = bindCommand(work.page, scope, command)
  const token = await identity(work, command)
  const proof = await digest([current, id, key, token])
  await work.check()
  return { current, proof, offer, command, token, binding, row }
}

export async function prepareStep(send: Send, adapters: readonly WorkAdapter[], ...args: ActionInput) {
  const [page, pin, id, key, value, expected] = args
  try {
    const work = await openWork(send,adapters,page,pin)
    const { current, proof, offer, command, token } = await candidate(work,id,key,value)
    if (expected !== current) return stale()
    const result = await preflightAction(work.request, command.action, command.ids, command.input, token)
    await work.check()
    if (result.kind === "unknown") return uncertain()
    if (result.kind === "refused") return refused(result.code)
    return response("ready", offer.consequence, "", proof)
  } catch (error) {
    const message = error instanceof Error ? error.message : ""
    if (message.startsWith("Enter a ")) return response("invalid", message)
    return stale()
  }
}

export async function submitStep(send: Send, adapters: readonly WorkAdapter[], ...args: ActionInput) {
  const [page, pin, id, key, value, expected] = args
  let started = false
  try {
    const work = await openWork(send,adapters,page,pin)
    const { proof, offer, command, token, binding, row } = await candidate(work,id,key,value)
    if (proof !== expected) return stale()
    const submit: Send = (path, init) => {
      if (!path.endsWith("/preflight")) started = true
      return work.request(path,init)
    }
    const result = await installedAction(submit, command.action, command.ids, command.input, token)
    await work.check()
    if (result.kind === "unknown") return uncertain()
    if (result.kind === "refused") return refused(result.code)
    const list = await work.adapter.load(work.context).catch(() => null)
    await work.check()
    const updated = row && list?.rows.find(item => item.id === id)
    if (!list || work.incomplete || (row && (!updated || (!offer.recovery && await stamp(work,list,updated) === await stamp(work,list,row)))))
      return response("updating", "A receipt arrived. Refresh to confirm the new record.", result.receipt)
    return response("confirmed", offer.recovery ? "Original receipt confirmed." : offer.label + " · Confirmed",
      result.receipt, "", binding.after)
  } catch { return started ? uncertain() : stale() }
}

export async function showProtected(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string,
  id: string, key: string, expected: string) {
  try {
    const work = await openWork(send,adapters,page,pin)
    const list = await work.adapter.load(work.context)
    const row = list.rows.find(item => item.id === id)
    const field = row?.reveals?.find((_, i) => "reveal-" + i === key)
    if (!field || work.incomplete || expected !== await stamp(work,list,row)) return stale()
    const receipt = await revealField(work,field)
    return response("confirmed", "Access recorded. The value is available for this review.", receipt, "", "record")
  } catch { return response("denied", "This value is protected. Refresh and check your access.") }
}
