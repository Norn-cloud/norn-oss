import { choice, navigation } from "./navigation.ts"
import { draftIntent, maxMessageUnits, monthGrid } from "./draft.ts"
import { intentRuns, reviewChoices } from "./review.ts"

const spaces = [
  choice("Operations", "layers", "indigo", "Ops", "ops"),
  choice("My desk", "person", "emerald", "Mine", "mine"),
]
const view = (id: string, label: string, icon: string, tone: string) => choice(label, icon, tone, label, id)
const work = navigation(
  {
    id: "lake",
    label: "Data lake",
    icon: "document",
    tone: "emerald",
    pages: [
      view("all", "All sources", "layers", "indigo"),
      view("incoming", "Messages", "mail", "violet"),
      view("receipts", "Documents", "document", "emerald"),
      view("pending", "Needs review", "review", "gold"),
      view("proposals", "Proposed matches", "checkmark", "emerald"),
    ],
  },
  {
    id: "mapper",
    label: "Reconciliation",
    icon: "layers",
    tone: "indigo",
    pages: [
      view("match", "New match", "compose", "indigo"),
      view("drafts", "My messages", "mail", "violet"),
    ],
  },
)
const personal = navigation(
  {
    id: "requests",
    label: "My requests",
    icon: "compose",
    tone: "emerald",
    pages: [
      view("write", "New request", "compose", "indigo"),
      view("requests", "All requests", "inbox", "emerald"),
      view("leave", "Time off", "calendar", "violet"),
      view("support", "Get help", "help", "indigo"),
    ],
  },
  {
    id: "history",
    label: "History",
    icon: "document",
    tone: "indigo",
    pages: [view("sent", "Submitted", "checkmark", "emerald")],
  },
)

type Row = { id: string; title: string; channel: string; done: boolean; section: string }
const isPersonal = (section: string) => personal.pages.some((page) => page.id === section)
function queryOf(value: string) {
  const match = /(?:^|\s)@([^@\n]*)$/u.exec(value)
  return (match?.[1] ?? value).trim().slice(-180)
}

function insertLabel(draft: string, label: string, mine: boolean, valueChoice: boolean) {
  if (!label || label.length > maxMessageUnits) throw Error("No display name")
  const mention = /(?:^|\s)@([^@\n]*)$/u.exec(draft)
  const term = draft.trimEnd()
  const lower = term.toLowerCase()
  const typed = draftIntent(term, mine)
  const picked = draftIntent(label, mine)
  const title = label.toLowerCase()
  let value = label
  if (mention) value = draft.slice(0, draft.lastIndexOf("@")) + label
  else if (lower.includes(title) || (valueChoice && typed.kind && picked.kind === typed.kind)) value = term
  else if (lower && !title.startsWith(lower)) {
    const tail = term.split(/\s+/).at(-1) ?? ""
    if (tail && title.startsWith(tail.toLowerCase())) value = term.slice(0, term.length - tail.length) + label
    else if (!valueChoice || tail !== term) value = term + " " + label
  }
  if (value.length > maxMessageUnits) throw Error("Message too long")
  const intent = draftIntent(value, mine)
  return { value, dates: valueChoice && mine && intent.kind === "leave" && !intent.options.length && !intent.prompt }
}

function directory(section: string, rows: Row[]) {
  const mine = isPersonal(section)
  const nav = mine ? personal : work
  const selected = nav.pages.find((page) => page.id === section)
  if (!selected) throw Error("Unavailable view")
  const list = rows.filter((row) => {
    if (mine !== (row.section === "requests" || row.section === "leave" || row.section === "support")) return false
    switch (section) {
      case "write":
      case "match":
        return false
      case "requests":
      case "all":
        return true
      case "drafts":
        return row.channel === "Draft"
      case "pending":
        return !row.done
      case "proposals":
      case "sent":
        return row.done
      default:
        return row.section === section
    }
  })
  const display = list.map((r) => {
    const { channel } = r
    const subtitle = r.done
      ? mine
        ? "Sent"
        : "Proposed"
      : channel === "IMAGE"
        ? "Image"
        : channel === "AUDIO"
          ? "Audio"
          : channel === "VIDEO"
            ? "Video"
            : channel
    const tone =
      channel === "PDF" ? "rose" : channel === "Email" ? "indigo" : channel === "IMAGE" ? "gold" : "emerald"
    const icon =
      channel === "Email"
        ? "symbol:mail"
        : channel === "Message" || channel === "People"
          ? "symbol:person"
          : channel === "PDF"
            ? "symbol:document"
            : channel === "IMAGE"
              ? "symbol:image"
              : "symbol:layers"
    return { ...r, subtitle, tone, icon }
  })
  return { spaces, ...nav, mine, inspect: selected.owner === "lake", title: selected.label, rows: display }
}
export const grants = "net.fetch http://127.0.0.1:8793"
let typing = 0
export async function answer(name: string, args: readonly unknown[]) {
  if (name === "month") return monthGrid(Number(args[0]), String(args[1]), String(args[2]))
  if (name === "hint") {
    const value = String(args[0])
    const { options, highlights, ...hint } = draftIntent(value, args[1] === true)
    const source = options.length ? ({ kind: "fixed", size: options.length } as const) : ({ kind: "collection" } as const)
    return { ...hint, mention: /(?:^|\s)@[^@\n]*$/u.test(value), runs: intentRuns(value, highlights), choices: reviewChoices(source, options) }
  }
  if (name === "queue" && (args[0] === "write" || args[0] === "match")) return directory(args[0], [])
  const lookup = name === "lookup"
  const insert = name === "insert"
  let body: readonly unknown[] = args
  if (lookup || insert) {
    const serial = ++typing
    if (lookup && !args[3] && args[0]) {
      await new Promise(resolve => setTimeout(resolve, 85))
      if (typing !== serial) throw Error("Query changed")
    }
    name = "search"
    body = [args[1] === true ? "mine" : "ops", insert ? "" : queryOf(String(args[0])), args[2], insert ? "" : args[3]]
  } else if (name === "desk") body = [args[0]]
  else if (name === "queue") body = [isPersonal(String(args[0])) ? "mine" : "ops"]
  else if (name !== "change" && name !== "advice") throw Error("Unknown request")
  const response = await fetch("http://127.0.0.1:8793/" + name, {
    method: "POST",
    headers: { "content-type": "application/json" },
    redirect: "error",
    body: JSON.stringify(body),
  })
  if (!response.ok) throw Error("Unavailable")
  const data = await response.json()
  if (lookup) {
    const { kind, state, title, subtitle, next, rows, fields } = data
    return { kind, state, title, subtitle, next, rows, fields }
  }
  if (insert) {
    if (data.kind !== "value" && data.kind !== "record") throw Error("Selection unavailable")
    return insertLabel(String(args[0]), data.insert, args[1] === true, data.kind === "value")
  }
  return name === "queue" ? directory(String(args[0]), data as Row[]) : data
}
