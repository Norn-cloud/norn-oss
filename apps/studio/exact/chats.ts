import { chatAction, type ChatVerb, type GeneratedChats } from "./generated-model.ts"
import { installedAction } from "./installed.ts"
import { formValue, response } from "./work-actions.ts"
import { recordInitials, type CellRow, type WorkAdapter } from "./work-items.ts"
import { currentWork, hostRequest, memberNames, openWork, readRows, type Newest, type ReadShare, type Send } from "./work-session.ts"

const shownChats = 8
const together = 5 * 60_000
const tones = ["violet", "sky", "emerald", "amber"] as const

type Target = { kind: string; type: string; id: string }
const noCard = { kind: "", state: "", title: "", status: "", tone: "neutral", note: "", label: "", reference: "", page: "", record: "" }
type Card = typeof noCard
const refusedCard = (kind: string): Card => ({ ...noCard, kind, state: "denied" })

const text = (row: CellRow, key: string) => typeof row.values[key] === "string" ? row.values[key] : ""
const count = (row: CellRow, key: string) => Number.isSafeInteger(row.values[key]) ? Number(row.values[key]) : 0
const moment = (row: CellRow, key: string) => {
  const at = Date.parse(text(row, key))
  if (!Number.isFinite(at)) throw Error("Invalid chat time")
  return at
}

async function room(send: Send, adapters: readonly WorkAdapter[], pin: string, source: string, locale: string) {
  const active = await currentWork(send, adapters, pin, { locale })
  const chats = active.chats.find(item => item.chat === source)
  if (!chats) throw Error("Chats unavailable")
  const request = hostRequest(send, active)
  const read = (type: string, newest?: Newest) => readRows(async path => {
    const response = await request(path, {})
    if (!response.ok) throw Error("Read unavailable")
    return response.text()
  }, active.org + "/" + active.env, type, newest)
  return { active, chats, request, read }
}
type Room = Awaited<ReturnType<typeof room>>

export async function chatList(send: Send, adapters: readonly WorkAdapter[], pin: string, source: string, which: string, locale: string) {
  const { active, chats, read } = await room(send, adapters, pin, source, locale), every = which === "all"
  const open = (await read(chats.chat)).rows.filter(row => every || text(row, "status") === "open")
    .map(row => ({ row, at: moment(row, "last_at") })).sort((a, b) => b.at - a.at || a.row.id.localeCompare(b.row.id))
  const shown = every ? open : open.slice(0, shownChats), now = new Date()
  const name = await memberNames(send, active, shown.flatMap(({ row }) => text(row, "last_sender") || []))
  return { canStart: chats.canStart, more: open.length - shown.length, rows: shown.map(({ row, at }) => ({
    id: row.id, title: text(row, "title"), lastSender: name(text(row, "last_sender")), when: whenName(new Date(at), now, locale),
    number: count(row, "messages"), mine: text(row, "last_sender") === active.actor, archived: text(row, "status") === "archived",
  })) }
}

export async function chatAbout(send: Send, adapters: readonly WorkAdapter[], pin: string, source: string, page: string, record: string) {
  const { active, chats, read } = await room(send, adapters, pin, source, "en")
  const type = active.pages.find(item => item.id === page)?.source
  if (!type) throw Error("Page unavailable")
  const found = (await read(chats.chat, { property: "about_id", value: record, sort: "last_at" })).rows
    .find(row => text(row, "status") === "open" && text(row, "about_type") === type)
  return { id: found?.id ?? "" }
}

function cards(send: Send, adapters: readonly WorkAdapter[], { active }: Room, locale: string) {
  const shared: ReadShare = new Map(), lists = new Map<string, ReturnType<typeof listed>>()
  const listed = async (page: string) => {
    const work = await openWork(send, adapters, page, active.pin, { locale, shared, settled: true })
    return { label: work.page.title, rows: (await work.adapter.load(work.context)).rows }
  }
  return async ({ kind, type, id }: Target): Promise<Card> => {
    if (kind === "page") {
      const plan = [...active.budgets, ...active.decisions].find(item => item.id === id)
      const title = plan?.label ?? active.pages.find(page => page.id === id)?.title
      return title ? { ...noCard, kind, state: "ready", title, page: id } : refusedCard(kind)
    }
    for (const page of active.pages.filter(page => page.source === type)) {
      if (!lists.has(page.id)) lists.set(page.id, listed(page.id))
      const list = await lists.get(page.id)!.catch(() => undefined)
      const row = list?.rows.find(row => row.id === id)
      if (list && row) return { kind, state: "ready", title: row.title, status: row.status, tone: row.tone, note: row.amountDetailOnly ? "" : row.amount, label: list.label,
        reference: row.coded || row.title.split(" · ").includes(id) ? "" : id, page: page.id, record: id }
    }
    return refusedCard(kind)
  }
}

export async function chatCard(send: Send, adapters: readonly WorkAdapter[], pin: string, source: string, page: string, record: string, locale: string) {
  const place = await room(send, adapters, pin, source, locale)
  const type = place.active.pages.find(item => item.id === page)?.source ?? ""
  return cards(send, adapters, place, locale)(record ? { kind: "record", type, id: record } : { kind: "page", type: "", id: page })
}

const midnight = (day: Date) => new Date(day.getFullYear(), day.getMonth(), day.getDate()).getTime()
const daysAgo = (at: Date, now: Date) => Math.round((midnight(now) - midnight(at)) / 86_400_000)

function whenName(at: Date, now: Date, locale: string) {
  const ago = daysAgo(at, now)
  if (ago <= 0) return new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" }).format(at)
  if (ago === 1) return dayName(at, now, locale)
  return new Intl.DateTimeFormat(locale, { day: "numeric", month: "short", ...at.getFullYear() === now.getFullYear() ? {} : { year: "numeric" as const } }).format(at)
}

function dayName(at: Date, now: Date, locale: string) {
  const ago = daysAgo(at, now)
  if (ago === 0 || ago === 1) {
    const word = new Intl.RelativeTimeFormat(locale, { numeric: "auto" }).format(-ago, "day")
    return word.charAt(0).toLocaleUpperCase(locale) + word.slice(1)
  }
  return new Intl.DateTimeFormat(locale, { weekday: "long", day: "numeric", month: "long", ...at.getFullYear() === now.getFullYear() ? {} : { year: "numeric" as const } }).format(at)
}

const noPage = { state: "missing", id: "", title: "", canWrite: false, opener: false, archived: false, older: false, last: 0, lastMine: false, about: [] as Card[], days: [] as { id: string; label: string; messages: unknown[] }[] }

export async function chatPage(send: Send, adapters: readonly WorkAdapter[], pin: string, source: string, id: string, locale: string) {
  const place = await room(send, adapters, pin, source, locale), { active, chats, read } = place
  const [found, sent] = await Promise.all([read(chats.chat, { property: "chat_ref", value: id, sort: "opened_at" }), read(chats.message, { property: "chat_ref", value: id, sort: "number" })])
  const chat = found.rows.find(row => row.id === id)
  if (!chat) return noPage
  const card = cards(send, adapters, place, locale), rows = [...sent.rows].reverse()
  const name = await memberNames(send, active, rows.map(row => text(row, "sender")))
  const clock = new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" }), now = new Date()
  const people = [...new Set(rows.map(row => text(row, "sender")))]
  const messages = await Promise.all(rows.map(async (row, index) => {
    const at = new Date(moment(row, "sent_at")), before = rows[index - 1], sender = text(row, "sender"), day = dayName(at, now, locale), kind = text(row, "attached")
    const joined = !!before && text(before, "sender") === sender && at.getTime() - moment(before, "sent_at") < together && dayName(new Date(moment(before, "sent_at")), now, locale) === day
    return { day, id: row.id, number: count(row, "number"), sender: name(sender), initials: recordInitials(name(sender)), tone: tones[people.indexOf(sender) % tones.length]!, mine: sender === active.actor, lead: !joined,
      time: clock.format(at), words: text(row, "words"), edited: text(row, "edited_at") !== "", deleted: row.values.deleted === true,
      cards: kind === "record" || kind === "page" ? [await card({ kind, type: text(row, "attached_type"), id: text(row, "attached_id") })] : [] }
  }))
  const days = messages.reduce<{ id: string; label: string; messages: typeof messages }[]>((all, message) => {
    if (all.at(-1)?.label === message.day) all.at(-1)!.messages.push(message)
    else all.push({ id: message.id, label: message.day, messages: [message] })
    return all
  }, [])
  return { state: "ready", id, title: text(chat, "title"), canWrite: chats.canStart, opener: text(chat, "opened_by") === active.actor, archived: text(chat, "status") === "archived",
    older: sent.incomplete, last: messages.at(-1)?.number ?? 0, lastMine: messages.at(-1)?.mine ?? false,
    about: text(chat, "about_id") ? [await card({ kind: "record", type: text(chat, "about_type"), id: text(chat, "about_id") })] : [], days }
}

const attempts = new Map<string, string>()
const answers = { status: "", code: "", id: "" }

export async function chatAct(send: Send, adapters: readonly WorkAdapter[], pin: string, source: string, verb: string, chat: string, raw: unknown) {
  const { message = "", words = "", title = "", page = "", record = "" } = raw && typeof raw === "object" ? raw as Record<string, unknown> : {}
  if (![message, words, title, page, record].every((item): item is string => typeof item === "string")) throw Error("Invalid message")
  const bytes = (value: string) => new TextEncoder().encode(value.trim()).length
  if (bytes(words) > 4000 || bytes(title) > 160) return { ...answers, status: "refused", code: "too_long" }
  const attempt = JSON.stringify([pin, source, verb, chat, message, words, title, page, record]), key = attempts.get(attempt) ?? crypto.randomUUID()
  attempts.set(attempt, key)
  let sending = false
  try {
    const { active, chats, request } = await room(send, adapters, pin, source, "en")
    const type = page && record ? active.pages.find(item => item.id === page)?.source : ""
    if (type === undefined) throw Error("Page unavailable")
    const bound = commandOf(chats, verb, chat, key, { message, words: words.trim(), title: title.trim(), page, record, type })
    sending = true
    const result = await installedAction(request, bound.action, bound.ids, bound.input, key)
    if (result.kind === "unknown") return { ...answers, status: "unsure" }
    attempts.delete(attempt)
    return result.kind === "refused" ? { ...answers, status: "refused", code: result.code.split(".").at(-1)! } : { ...answers, status: "done", id: verb === "start_chat" ? key : chat }
  } catch (error) {
    if (sending) return { ...answers, status: "unsure" }
    if (error instanceof TypeError) return { ...answers, status: "offline" }
    return { ...answers, status: "stale" }
  }
}

function commandOf(source: GeneratedChats, verb: string, chat: string, key: string, value: { message: string; words: string; title: string; page: string; record: string; type: string }) {
  const { message, words, title, page, record, type } = value, command = (name: ChatVerb, ids: Record<string, string>, input: Record<string, string>) => ({ action: chatAction(source, name), ids, input })
  switch (verb) {
    case "start_chat": return command(verb, { chat: key }, { chat_ref: key, title, about_type: type, about_id: record })
    case "post_message": return command(verb, { chat, message: key }, { message_ref: key, words, attached: record ? "record" : page ? "page" : "none", attached_type: type, attached_id: record || page })
    case "edit_message": return command(verb, { chat, message }, { words })
    case "delete_message": return command(verb, { chat, message }, {})
    case "rename_chat": return command(verb, { chat }, { title })
    case "archive_chat":
    case "reopen_chat": return command(verb, { chat }, {})
    default: throw Error("Unknown chat action")
  }
}

const mark = "@chats:"
export const isChats = (page: unknown): page is string => typeof page === "string" && page.startsWith(mark)

const blank = { ...noPage, canStart: false, rows: [] as Awaited<ReturnType<typeof chatList>>["rows"], more: 0, cards: [] as Card[] }

export async function chatRead(send: Send, adapters: readonly WorkAdapter[], source: string, pin: string, id: string, raw: unknown) {
  const { ask, page, record, locale } = raw && typeof raw === "object" ? raw as Record<string, unknown> : {}
  if (typeof ask !== "string" || typeof page !== "string" || typeof record !== "string" || typeof locale !== "string") throw Error("Invalid chat question")
  const language = /^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8}){0,3}$/.test(locale) ? locale : "en"
  switch (ask) {
    case "latest":
    case "all": return { ...blank, ...await chatList(send, adapters, pin, source, ask, language) }
    case "page": return { ...blank, ...await chatPage(send, adapters, pin, source, id, language) }
    case "about": return { ...blank, ...await chatAbout(send, adapters, pin, source, page, record) }
    case "card": return { ...blank, cards: [await chatCard(send, adapters, pin, source, page, record, language)] }
    default: throw Error("Unknown chat question")
  }
}

export async function chatStep(send: Send, adapters: readonly WorkAdapter[], place: string, pin: string, chat: string, verb: string, raw: unknown) {
  const { value, answers } = formValue(raw)
  const { status, code, id } = await chatAct(send, adapters, pin, place.slice(mark.length), verb, chat, { ...answers, words: value })
  return { ...response(status, code), record: id }
}
