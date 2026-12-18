import { choice, navigation } from "./navigation.ts"

const spaces = [
  choice("Operations", "layers", "indigo", "Ops", "ops"),
  choice("My desk", "person", "emerald", "Mine", "mine"),
]
const view = (id: string, label: string, icon: string, tone: string) => choice(label, icon, tone, label, id)
const work = navigation(
  {
    id: "mapper",
    label: "Reconciliation",
    icon: "layers",
    tone: "indigo",
    pages: [
      view("all", "Inbox", "mail", "indigo"),
      view("incoming", "Messages", "mail", "violet"),
      view("pending", "Needs review", "calendar", "gold"),
    ],
  },
  {
    id: "lake",
    label: "Documents",
    icon: "document",
    tone: "emerald",
    pages: [
      view("receipts", "All documents", "document", "emerald"),
      view("pdfs", "PDFs", "document", "rose"),
      view("images", "Images", "layers", "sky"),
    ],
  },
  {
    id: "collections",
    label: "Matches",
    icon: "checkmark",
    tone: "gold",
    pages: [view("proposals", "Proposed matches", "checkmark", "emerald")],
  },
)
const personal = navigation(
  {
    id: "purchasing",
    label: "My requests",
    icon: "person",
    tone: "emerald",
    pages: [
      view("requests", "All requests", "person", "emerald"),
      view("leave", "Time off", "calendar", "violet"),
      view("support", "Get help", "layers", "indigo"),
    ],
  },
  {
    id: "flows",
    label: "History",
    icon: "clock",
    tone: "indigo",
    pages: [view("sent", "Submitted", "checkmark", "emerald")],
  },
)

type Row = { id: string; title: string; channel: string; done: boolean; section: string }
const isPersonal = (section: string) => personal.pages.some((page) => page.id === section)
function directory(section: string, rows: Row[]) {
  const mine = isPersonal(section)
  const nav = mine ? personal : work
  const selected = nav.pages.find((page) => page.id === section)
  if (!selected) throw Error("Unavailable view")
  const list = rows.filter((row) => {
    if (mine !== (row.section === "requests" || row.section === "leave" || row.section === "support")) return false
    switch (section) {
      case "requests":
      case "all":
        return true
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
  return { spaces, ...nav, mine, title: selected.label, rows: display }
}
export const grants = "net.fetch http://127.0.0.1:8793"
export async function answer(name: string, args: readonly unknown[]) {
  if (name === "hint") {
    const text = String(args[0]).toLowerCase().trim().slice(-750)
    const records = args[1] as { phrase: string; title: string }[]
    if (text.length < 3) return { label: "", completion: "" }
    const matches = records.flatMap((r) => {
      if ((" " + text + " ").includes(" " + r.phrase + " ")) return [{ label: r.title, completion: "" }]
      for (let i = Math.max(0, text.length - r.phrase.length); i <= text.length - 3; i++) {
        if (i > 0 && text.charAt(i - 1) !== " ") continue
        const end = text.slice(i)
        if (r.phrase.startsWith(end)) return [{ label: r.title, completion: r.phrase.slice(end.length) }]
      }
      return []
    })
    const best = matches[0]
    if (!best || matches.some((v) => v.label !== best.label)) return { label: "", completion: "" }
    return best
  }
  if (name === "desk" && !args[0]) return {}
  if (name === "advice" && (!args[0] || !args[1])) return {}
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
