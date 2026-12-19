import { choice, navigation } from "./navigation.ts"
import { draftIntent } from "./draft.ts"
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
      view("receipts", "All documents", "document", "emerald"),
      view("pdfs", "PDFs", "document", "rose"),
      view("images", "Images", "image", "sky"),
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
function example(id: string, label: string, icon: string, tone: string, mine: boolean) {
  return { id, label, icon: "symbol:" + icon, tone, runs: intentRuns(label, draftIntent(label, mine).highlights) }
}
const requests = [
  example("leave", "I want to take time off next weekend", "calendar", "violet", true),
  example("help", "I can’t sign in", "lock", "indigo", true),
]
const messages = [example("match", "I sent Ahmed 5k for site expenses", "mail", "indigo", false)]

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
      case "pdfs":
        return row.channel === "PDF"
      case "images":
        return row.channel === "IMAGE"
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
            : "symbol:layers"
    return { ...r, subtitle, tone, icon }
  })
  const examples = section === "write" ? requests : section === "match" ? messages : []
  return { spaces, ...nav, mine, inspect: selected.owner === "lake", title: selected.label, examples, rows: display }
}
export const grants = "net.fetch http://127.0.0.1:8793"
export async function answer(name: string, args: readonly unknown[]) {
  if (name === "hint") {
    const value = String(args[0])
    const { options, highlights, ...hint } = draftIntent(value, args[1] === true)
    const source = options.length ? ({ kind: "fixed", size: 2 } as const) : ({ kind: "collection" } as const)
    return { ...hint, runs: intentRuns(value, highlights), choices: reviewChoices(source, options) }
  }
  // Blank composers have no record selection. Keystrokes and choices are local.
  if (name === "queue" && (args[0] === "write" || args[0] === "match")) return directory(args[0], [])
  if (!["desk", "change", "advice", "queue"].includes(name)) throw Error("Unknown request")
  const body =
    name === "desk" ? [args[0]] : name === "queue" ? [isPersonal(String(args[0])) ? "mine" : "ops"] : args
  const response = await fetch("http://127.0.0.1:8793/" + name, {
    method: "POST",
    headers: { "content-type": "application/json" },
    redirect: "error",
    body: JSON.stringify(body),
  })
  if (!response.ok) throw Error("Unavailable")
  const data = await response.json()
  return name === "queue" ? directory(String(args[0]), data as Row[]) : data
}
