const irregular: Record<string, string> = {
  begin: "begun", bring: "brought", build: "built", buy: "bought", choose: "chosen", cut: "cut", draw: "drawn", find: "found", freeze: "frozen", get: "got", give: "given",
  hide: "hidden", hold: "held", keep: "kept", leave: "left", lend: "lent", let: "let", make: "made", pay: "paid", put: "put", reset: "reset", sell: "sold", send: "sent", set: "set",
  shut: "shut", split: "split", take: "taken", undo: "undone", withdraw: "withdrawn", write: "written",
  cancel: "cancelled", commit: "committed", drop: "dropped", permit: "permitted", plan: "planned", refer: "referred", ship: "shipped", stop: "stopped", submit: "submitted", swap: "swapped", transfer: "transferred",
}
const regular = new Set([
  "accept", "add", "adjust", "allocate", "amend", "apply", "approve", "archive", "assign", "attach", "book", "calculate", "change", "charge", "check", "clear", "close",
  "collect", "complete", "confirm", "convert", "correct", "count", "create", "credit", "decline", "deliver", "dispatch", "end", "escalate", "expire", "extend", "fail",
  "finish", "fulfil", "import", "inspect", "invoice", "issue", "link", "list", "lock", "log", "mark", "match", "merge", "move", "open", "order", "pack", "pass", "pause",
  "pick", "place", "post", "prepare", "process", "publish", "raise", "recall", "receive", "reconcile", "record", "refund", "register", "reject", "release", "remove",
  "renew", "reopen", "repair", "replace", "report", "request", "require", "reserve", "resolve", "restore", "resume", "retire", "return", "reverse", "review", "save",
  "schedule", "settle", "snooze", "start", "suspend", "terminate", "unlock", "update", "upload", "use", "validate", "verify",
])
const outside = new Set(["about", "after", "against", "as", "at", "before", "by", "down", "for", "from", "into", "on", "to", "under", "until", "with"])
const attached = new Set(["away", "back", "in", "off", "out", "over", "through", "up"])

const pastOf = (verb: string) => Object.hasOwn(irregular, verb) ? irregular[verb]! : !regular.has(verb) ? "" : verb.endsWith("e") ? verb + "d" : /[^aeiou]y$/.test(verb) ? verb.slice(0, -1) + "ied" : verb + "ed"

export function doneText(label: string, locale: string, whole = ""): string {
  const words = label.trim().split(/\s+/), language = locale.split("-")[0]
  if (language === "ar") return /^\p{Script=Arabic}/u.test(label) ? (/ة$/.test(words[0]!) ? "تمت " : "تم ") + label : ""
  const past = language === "en" && /^[A-Z][a-z]+$/.test(words[0]!) ? pastOf(words[0]!.toLowerCase()) : "", rest = words.slice(1)
  if (!past || rest.some(word => attached.has(word)) || /^[a-z]+ing$/.test(rest[0] ?? "")) return ""
  const cut = rest.join(" ").toLowerCase() === whole.toLowerCase() ? -1 : rest.findIndex(word => outside.has(word))
  const thing = (cut < 0 ? rest : rest.slice(0, cut)).join(" ").replace(/^(?:an?|the) /, ""), told = [thing, past, ...cut < 0 ? [] : rest.slice(cut)].filter(Boolean).join(" ")
  return told.charAt(0).toUpperCase() + told.slice(1)
}
