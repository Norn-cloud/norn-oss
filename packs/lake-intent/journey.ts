import { Database } from "bun:sqlite"
import { cell } from "./cell.ts"
import { message, scope, tasks, transfers } from "./inbox.ts"
import { inferenceDigest, schema, scopedInbox } from "./adapter/scoped.ts"
import { eligible, resolver, scopedReader, sha, type Observation } from "./adapter/resolve.ts"
import { retain } from "./adapter/review.ts"
import { suggest, weekends, type Inference } from "./adapter/decide.ts"
import { submitRequest } from "./requests.ts"
import { mediaSample } from "./media-samples.ts"

const samples = [
  ["transfer", "Site expenses", "Message", "I sent Ahmed 5k for site expenses."],
  ["leave", "Weekend leave", "People", "I want to take time off next weekend."],
  ["help", "Sign-in incident", "Support", "All customers are locked out and cannot sign in."],
] as const
const files = { pdf: "Expense receipt", image: "Payment image", audio: "Voice note", video: "Screen recording" }
type Item = { title: string; channel: string; source: Observation; uri?: string; remote: boolean }
type Decision = { choice: string | null; abstention?: string | null }
type Plan = Awaited<ReturnType<ReturnType<typeof scopedInbox>["inspect"]>>
type Option = { id: string; title: string; detail: string; chip: string }
const choices: Record<string, string> = {
  transfer: "Transfer",
  help: "Access issue",
  leave: "Time off",
  urgent: "Urgent",
  routine: "Routine",
  accounts: "Account support",
  payments: "Payments",
  people: "People",
}
const stamp = (d: string) =>
  new Date(d).toLocaleDateString("en-GB", { month: "short", day: "numeric", timeZone: "UTC" })
function optionsFor(kind: string, plan: Plan, source: Observation): Option[] {
  if (kind === "transfer" && (plan.reason === "review" || plan.reason === "ambiguous"))
    return plan.options.filter(eligible).map((o) => ({
      id: o.id,
      title: o.label,
      detail: o.hits.map((h) => source.segments[h.segment]!.text.slice(h.start, h.end)).join(" · "),
      chip: o.hits.length + " matches",
    }))
  if (kind === "leave" && source.segments.some((s) => /\bnext weekend\b/i.test(s.text)))
    return weekends(source.occurredOn, "Africa/Cairo", 5).map((w, i) => ({
      id: w.start,
      title: i ? "Following weekend" : "This weekend",
      detail: "Fri " + stamp(w.start) + " – Sat " + stamp(w.end),
      chip: "2 days",
    }))
  if (kind === "help")
    return [
      { id: "urgent", title: "Urgent", detail: "Many people cannot use the service", chip: "Account support" },
      { id: "routine", title: "Routine", detail: "A non-urgent access question", chip: "Account support" },
    ]
  return []
}
function calendar(start: string) {
  const first = Date.parse(start + "T00:00:00Z")
  return ["M", "T", "W", "T", "F", "S", "S"].map((day, i) => ({
    id: String(i),
    day,
    value: String(new Date(first + (i - 4) * 86400000).getUTCDate()),
    marked: i === 4 || i === 5,
  }))
}
function quotes(source: Observation, plan: Plan) {
  const used = new Set<string>()
  return source.segments.flatMap((s, segment) => {
    if (used.has(s.text)) return []
    used.add(s.text)
    const hits = plan.options
      .flatMap((o) => o.hits)
      .filter((h) => h.segment === segment)
      .sort((a, b) => a.start - b.start)
    const chunks: { id: string; text: string; field: string }[] = []
    let pos = 0
    function push(end: number, field = "") {
      if (end > pos) chunks.push({ id: String(pos), text: s.text.slice(pos, end), field })
      pos = end
    }
    for (const hit of hits)
      if (hit.start >= pos) {
        push(hit.start)
        push(hit.end, hit.field)
      }
    push(s.text.length)
    const locator =
      s.kind === "video"
        ? "Frame at " + s.sampleMs / 1000 + "s"
        : s.kind === "audio"
          ? "Audio · " + (s.endMs / 1000).toFixed(1) + "s"
          : s.kind === "text"
            ? "Original message"
            : s.kind === "pdf"
              ? "Page " + s.page
              : "Image"
    const point =
      s.kind === "image" || s.kind === "pdf"
        ? " · " + Math.round(s.box[0] * 100) + "% from left, " + Math.round(s.box[1] * 100) + "% from top"
        : ""
    const highlights = hits
      .filter((hit, i) => hits.findIndex((h) => h.field === hit.field && h.start === hit.start) === i)
      .map((h) => ({
        id: h.field + String(h.start),
        label: h.field === "amount" ? "Amount" : h.field === "name" ? "Person" : "Site",
        quote: s.text.slice(h.start, h.end),
        span: "Characters " + (h.start + 1) + "–" + h.end,
      }))
    return [{ id: String(segment), locator, chunks, point, highlights }]
  })
}

type Connection = Parameters<Parameters<typeof cell>[0]>
export async function journey([request, transport, connection]: Connection, run?: Inference) {
  const db = new Database(":memory:")
  db.run("PRAGMA foreign_keys=ON")
  db.exec(schema)
  const principal = [scope.org, scope.environment, scope.tenant, scope.actor] as const
  const session = () =>
    scopedInbox(db, { principal: scope, baseUrl: connection.baseUrl, bearer: connection.bearer("reviewer") })
  const { version } = await request("/v1/definitions")
  if (typeof version !== "number") throw Error("Definitions unavailable")
  const definitions = version
  const items = new Map<string, Item>()
  const outcomes = new Map<string, { text: string; choice: string; receipt: string }>()
  const predictions = new Map<string, { revision: string; values: Record<string, Decision> }>()
  const busy = new Set<string>()
  for (const t of transfers) {
    const created = await transport.submit("inbox.register", {
      ids: { target: t.id },
      input: { title: t.label },
      idempotencyKey: "register-" + t.id,
    })
    if (!created.ok) throw Error("Unable to seed targets")
  }
  async function add(ref: string, item: Item) {
    const { source, uri } = item
    const body = uri ? "Classify the attached message." : source.segments.map((s) => s.text).join("\n")
    await retain(
      resolver(scopedReader(scope, new Map([[ref, source]]), new Map([[ref, []]]), true)),
      transport,
      scope,
      ref,
    )
    db.transaction(() => {
      db.run("INSERT INTO observation_access VALUES (?,?,?,?,?,?,1,?,unixepoch()+28800)", [
        ...principal,
        ref,
        JSON.stringify(source),
        item.remote && run ? inferenceDigest(body, tasks, uri) : null,
      ])
      for (const target of transfers)
        db.run("INSERT INTO candidate_access VALUES (?,?,?,?,?,?,?,?)", [
          ...principal,
          ref,
          target.id,
          target.revision,
          JSON.stringify(target.signals),
        ])
    })()
    items.set(ref, item)
  }
  for (const [ref, title, channel, text] of samples)
    await add(ref, { title, channel, source: { ...message(text), record: ref }, remote: true })
  function granted(ref: string) {
    return !!db
      .query(
        "SELECT 1 FROM observation_access WHERE org=? AND environment=? AND tenant=? AND actor=? AND ref=? AND expires>unixepoch()",
      )
      .get(...principal, ref)
  }
  const loading = new Map<string, Promise<void>>()
  async function ensure(ref: string) {
    if (!items.has(ref) && Object.hasOwn(files, ref)) {
      const kind = ref as keyof typeof files
      if (!loading.has(ref))
        loading.set(
          ref,
          mediaSample(kind)
            .then((data) => add(ref, { title: files[kind], channel: kind.toUpperCase(), remote: true, ...data }))
            .finally(() => loading.delete(ref)),
        )
      await loading.get(ref)
    }
    const item = items.get(ref)
    if (!item || !granted(ref)) throw Error("Unavailable")
    return item
  }
  function queue() {
    const order = [
      ...samples.map(([id]) => id),
      ...Object.keys(files),
      ...[...items.keys()].filter((id) => id.startsWith("note-")),
    ]
    return order.flatMap((id) => {
      const item = items.get(id)
      if (!item && Object.hasOwn(files, id))
        return [{ id, title: files[id as keyof typeof files], channel: id.toUpperCase(), done: false }]
      return item && granted(id) ? [{ id, title: item.title, channel: item.channel, done: outcomes.has(id) }] : []
    })
  }
  async function detail(ref: string) {
    const item = await ensure(ref)
    const plan = await session().inspect(ref)
    const { source } = item
    const local = suggest(tasks, source.segments.map((s) => s.text).join("\n"))
    const live = predictions.get(ref)
    const remote = live?.revision === plan.revision ? live.values : undefined
    const labels = ["Intent", "Priority", "Team"]
    const readings = ["intent", "priority", "queue"].map((key, i) => {
      const choice = (remote ?? local)[key]?.choice
      return { id: key, label: labels[i]!, value: choice ? choices[choice]! : "Unclear" }
    })
    const ambiguous = (local.intent?.matches.length ?? 0) > 1
    const kind = ambiguous
      ? "unknown"
      : (local.intent?.choice ?? (plan.options.some(eligible) ? "transfer" : "unknown"))
    const options = optionsFor(kind, plan, source).map((o) => ({
      ...o,
      week: kind === "leave" ? calendar(o.id) : [],
    }))
    const prompt = !options.length
      ? "More information needed"
      : kind === "leave"
        ? "Which weekend did you mean?"
        : kind === "help"
          ? "How urgent is this issue?"
          : options.length === 1
            ? "Is this the right transfer?"
            : "Which transfer was this?"
    const note = ambiguous
      ? "This message contains multiple requests. Edit it to review one at a time."
      : !options.length
        ? kind === "leave"
          ? "Include a weekend, for example “time off next weekend”."
          : "No reliable match. Edit the message to add more detail."
        : kind === "leave"
          ? "Thursday, 17 December 2026 · Cairo"
          : kind === "help"
            ? "Choose a priority before creating the ticket."
            : options.length > 1
              ? "Several records match the name and amount. Choose the site to continue."
              : "Check the matched details before staging a proposal."
    const result = outcomes.get(ref)
    const hints = Object.entries(tasks.intent.choices).flatMap(([key, v]) =>
      v.phrases.map((phrase) => ({ phrase, title: choices[key]! })),
    )
    return {
      hints,
      original: source.segments
        .map((s) => s.text)
        .join(" ")
        .slice(0, 750),
      ref,
      title: item.title,
      channel: item.channel,
      kind,
      revision: plan.revision,
      menu: queue(),
      prompt,
      note,
      options,
      lines: quotes(source, plan),
      readings,
      canPredict: Boolean(run && item.remote && !remote),
      live: !!remote,
      done: result?.text ?? "",
      selected: result?.choice ?? "",
      receipt: result?.receipt ?? "",
      button: kind === "leave" ? "Submit request" : kind === "help" ? "Create ticket" : "Propose match",
      evidence: source.extractor.includes("tesseract")
        ? "Text read by OCR"
        : source.extractor.includes("pocketsphinx")
          ? "Speech transcription"
          : "Direct text",
      time: source.occurredOn.slice(0, 10),
    }
  }
  async function change(verb: string, ref: string, pin: string, value: string) {
    if (verb === "compose") {
      const text = value.trim()
      if (!text || text.length > 750) throw Error("Message unavailable")
      const id = "note-" + sha(text).slice(0, 32)
      if (items.has(id)) {
        await ensure(id)
        return id
      }
      if (busy.has("compose")) throw Error("Busy")
      if ([...items.keys()].filter((k) => k.startsWith("note-")).length >= 20) throw Error("Draft limit")
      busy.add("compose")
      try {
        await add(id, {
          title: text.length > 35 ? text.slice(0, 32) + "…" : text,
          channel: "Draft",
          source: { ...message(text), record: id },
          remote: false,
        })
        return id
      } finally {
        busy.delete("compose")
      }
    }
    if (busy.has(ref)) throw Error("Busy")
    busy.add(ref)
    try {
      const current = await detail(ref)
      if (current.revision !== pin) throw Error("Stale")
      const item = await ensure(ref)
      if (verb === "predict" && run && current.canPredict) {
        const predicted = await session().predict(ref, tasks, run, item.uri)
        if (predicted.revision !== pin) throw Error("Stale")
        predictions.set(ref, { revision: pin, values: predicted.decisions })
        return ref
      }
      if (verb !== "confirm") throw Error("Unavailable")
      const option = current.options.find((o) => o.id === value)
      if (!option) throw Error("Choose an option")
      const previous = outcomes.get(ref)
      if (previous) {
        if (previous.choice !== value) throw Error("Already submitted")
        return ref
      }
      const inbox = session()
      const plan = await inbox.inspect(ref)
      if (plan.revision !== pin) throw Error("Stale")
      if (current.kind === "transfer") {
        const review = await inbox.review(ref, pin, value, definitions)
        if (!review.ok) throw Error("Refused")
        outcomes.set(ref, {
          choice: value,
          text: option.title + " proposed for review. No transfer was changed.",
          receipt: review.receipt,
        })
      } else if (current.kind === "help" || current.kind === "leave") {
        const dates = weekends(item.source.occurredOn, "Africa/Cairo", 5).find((d) => d.start === value)
        const result = await submitRequest(transport, {
          kind: current.kind,
          observation: plan.id,
          start: dates?.start ?? "",
          end: dates?.end ?? "",
          priority: dates ? "routine" : value,
          queue: dates ? "people" : "accounts",
        })
        outcomes.set(ref, {
          choice: value,
          text: dates
            ? "Leave requested for " + option.detail + ". Awaiting approval."
            : option.title + " ticket created for Account support.",
          receipt: result.receipt,
        })
      } else throw Error("Unavailable")
      return ref
    } finally {
      busy.delete(ref)
    }
  }
  return { queue, detail, change, close: () => db.close() }
}
