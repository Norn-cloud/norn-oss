import { Database } from "bun:sqlite"
import { reviewChoices, reviewSource, type ReviewTone, type ReviewInput } from "../../apps/studio/exact/review.ts"
import { cell } from "./cell.ts"
import { message, scope, transfers } from "./inbox.ts"
import { datesFor, draftIntent, maxMessageUnits, requestOptions, tasks } from "./draft.ts"
import { inferenceDigest, schema, scopedInbox } from "./adapter/scoped.ts"
import { eligible, resolver, scopedReader, sha, type Observation } from "./adapter/resolve.ts"
import { retain } from "./adapter/review.ts"
import { objectSearch } from "./adapter/object-search.ts"
import type { Inference } from "./adapter/decide.ts"
import { suggest } from "./adapter/phrases.ts"
import { submitRequest } from "./requests.ts"
import { mail, previewBoxes, folder, requester, mentions, phrase, receiptDetails } from "./display.ts"
import { mediaSample, type Media } from "./media-samples.ts"

const samples = [
  ["mail", mail.subject, "Email", mail.body],
  ["transfer", "Site expenses", "Message", "I sent Ahmed 5k for site expenses."],
  ["leave", "Weekend leave", "People", "I want to take time off next weekend."],
  ["help", "Sign-in incident", "Support", "All customers are locked out and cannot sign in."],
] as const
const files = { pdf: "Transfer receipt", image: "Payment screenshot", audio: "Voice note", video: "Screen recording" }
type Item = { title: string; channel: string; source: Observation; uri?: string; remote: boolean; media?: Media }
type Advice = { intent: string; priority: string; suggestion: string; team: string; status: string }
type Plan = Awaited<ReturnType<ReturnType<typeof scopedInbox>["inspect"]>>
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
function optionsFor(kind: string, plan: Plan, source: Observation) {
  if (kind === "transfer" && (plan.reason === "review" || plan.reason === "ambiguous")) {
    const matches = plan.options.filter(eligible)
    // The question already explains the evidence shared by multiple candidates.
    const shared = matches.length > 1 ? "" : "Name and amount match"
    return matches.map((o) => ({
      id: o.id,
      title: o.label,
      detail: o.hits.some((h) => h.field === "site") ? "Recipient, amount and site match." : shared,
      chip: "",
      week: [],
    }))
  }
  return requestOptions(
    kind,
    source.segments.map((s) => s.text).join("\n"),
    source.occurredOn,
  )
}
const tones: Record<string, ReviewTone> = {
  name: "violet",
  request: "violet",
  dates: "indigo",
  amount: "indigo",
  fee: "amber",
  reference: "rose",
  site: "emerald",
  priority: "amber",
}
function segments(source: Observation) {
  return source.segments.map((s) => {
    const locator =
      s.kind === "video"
        ? "Frame at " + s.sampleMs / 1000 + "s"
        : s.kind === "audio"
          ? "Audio · " + (s.endMs / 1000).toFixed(1) + "s"
          : s.kind === "text"
            ? source.source === "email"
              ? "Original email"
              : "Original message"
            : s.kind === "pdf"
              ? "Page " + s.page
              : "Image"
    const point =
      s.kind === "image" || s.kind === "pdf"
        ? " · " + Math.round(s.box[0] * 100) + "% from left, " + Math.round(s.box[1] * 100) + "% from top"
        : ""
    return { text: s.text, locator, point }
  })
}

function documentKind(channel: string): ReviewInput["kind"] {
  switch (channel) {
    case "Email":
      return "email"
    case "IMAGE":
      return "image"
    case "PDF":
      return "pdf"
    case "AUDIO":
      return "audio"
    case "VIDEO":
      return "video"
    default:
      return "text"
  }
}

type Connection = Parameters<Parameters<typeof cell>[0]>
export async function journey(
  [request, transport, connection]: Connection,
  run?: Inference,
  loadSample: typeof mediaSample = mediaSample,
) {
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
  const predictions = new Map<string, Promise<Advice>>()
  const token = crypto.randomUUID()
  const finder = (role: "requester" | "reviewer", actor: string) => objectSearch(async () => ({
    ...scope,
    actor,
    session: token,
    grants: role,
    send(path, init) {
      const headers = new Headers(init.headers)
      headers.set("authorization", connection.bearer(role))
      return fetch(connection.baseUrl + path, { ...init, headers })
    },
  }))
  const mine = finder("requester", "requester_1")
  const operations = finder("reviewer", scope.actor)
  function search(space: string, query: string, selected: string, after: string) {
    if (space !== "mine" && space !== "ops") throw Error("Unavailable space")
    return (space === "mine" ? mine : operations)(query, selected, after)
  }
  const sectionFor = (ref: string, source: Observation) => {
    if (ref.startsWith("note-ops-")) return "incoming"
    const intent = suggest(tasks, source.segments.map((s) => s.text).join(" ")).intent?.choice ?? ""
    if (ref.startsWith("note-mine-") && intent !== "help" && intent !== "leave") return "requests"
    return folder(ref, intent)
  }
  const busy = new Set<string>()
  for (const t of transfers) {
    const created = await transport.submit("inbox.register", {
      ids: { target: t.id },
      input: { id: t.id, title: t.label },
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
      for (const target of requester(sectionFor(ref, source)) ? [] : transfers)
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
    await add(ref, {
      title,
      channel,
      source: {
        ...message(text),
        record: ref,
        ...(ref === "mail" ? { source: "email", digest: sha(JSON.stringify(mail)) } : {}),
      },
      remote: true,
    })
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
          loadSample(kind)
            .then((data) => add(ref, { title: files[kind], channel: kind.toUpperCase(), remote: true, ...data }))
            .finally(() => loading.delete(ref)),
        )
      await loading.get(ref)
    }
    const item = items.get(ref)
    if (!item || !granted(ref)) throw Error("Unavailable")
    return item
  }
  function queue(space: string) {
    if (space !== "ops" && space !== "mine") throw Error("Unavailable space")
    const order = [
      ...samples.map(([id]) => id),
      ...Object.keys(files),
      ...[...items.keys()].filter((id) => id.startsWith("note-")),
    ]
    return order.flatMap((id) => {
      const item = items.get(id)
      const section = item ? sectionFor(id, item.source) : folder(id, "")
      if (requester(section) !== (space === "mine")) return []
      if (!item && Object.hasOwn(files, id))
        return [{ id, title: files[id as keyof typeof files], channel: id.toUpperCase(), done: false, section }]
      return item && granted(id)
        ? [{ id, title: item.title, channel: item.channel, done: outcomes.has(id), section }]
        : []
    })
  }
  async function detail(ref: string) {
    const item = await ensure(ref)
    const plan = await session().inspect(ref)
    const { source } = item
    const local = suggest(tasks, source.segments.map((s) => s.text).join("\n"))
    const personal = requester(sectionFor(ref, source))
    const mediaPath = item.media ? "/source/" + token + "/" + ref : ""
    const ambiguous = (local.intent?.matches.length ?? 0) > 1
    const kind = ambiguous
      ? "unknown"
      : (local.intent?.choice ?? (plan.options.some(eligible) ? "transfer" : "unknown"))
    const wrongSpace = personal ? kind === "transfer" : kind === "leave" || kind === "help"
    const anchors = personal
      ? kind === "leave" || kind === "help"
        ? [
            ...phrase(source, "request", local.intent?.matches[0]?.reason),
            ...(kind === "leave"
              ? phrase(source, "dates", source.segments.flatMap(s => {
                const span = draftIntent(s.text, true).highlights.find(h => h.role === "choice")
                return span ? [s.text.slice(span.start, span.end)] : []
              })[0])
              : phrase(
                  source,
                  "priority",
                  local.priority?.choice ? local.priority.matches[0]?.reason : undefined,
                )),
          ]
        : []
      : plan.options.flatMap((o) => o.hits)
    const fields = mentions(source, item.media?.page ? [...anchors, ...receiptDetails(source)] : anchors)
    const conflictingSites =
      !wrongSpace &&
      !ambiguous &&
      plan.reason === "conflict" &&
      fields.filter((f) => f.field === "site").length > 1
    const options = wrongSpace ? [] : optionsFor(kind, plan, source)
    const prompt = wrongSpace
      ? personal
        ? "Open Operations to match a payment"
        : "Open My desk to send a request"
      : conflictingSites
        ? "Which site did you mean?"
        : !options.length
          ? "More information needed"
          : kind === "leave"
            ? options.length === 1 ? "Are these dates right?" : "Which weekend did you mean?"
            : kind === "help"
              ? "How urgent is this issue?"
              : options.length === 1
                ? "Is this the right transfer?"
                : "Which transfer was this?"
    const note = wrongSpace
      ? "This draft stays here. Switch spaces to start a new message."
      : conflictingSites
        ? "The message mentions more than one site. Edit it to name one site before proposing a match."
        : ambiguous
          ? "This message contains multiple requests. Edit it to review one at a time."
          : !options.length
            ? kind === "leave"
              ? "Choose your dates in the request."
              : personal
                ? "Search for a request or describe what you need."
                : "No reliable match. Edit the message to add more detail."
            : kind === "transfer" && options.length > 1
              ? "The name and amount match more than one transfer."
              : ""
    const result = outcomes.get(ref)
    const format = documentKind(item.channel)
    const sourceTitle = {
      pdf: "Transfer receipt.pdf",
      image: "Payment screenshot.png",
      audio: "Voice note",
      video: "Recording",
      email: item.title,
      text: personal ? "Your message" : "Original message",
    }[format]
    const presentation = reviewSource({
      title: sourceTitle,
      kind: format,
      segments: segments(source),
      fields: fields.map((f) => ({
        ...f,
        tone: tones[f.field] ?? "neutral",
        dataType: f.field === "name" ? "Person" : f.field === "site" ? "Location" : f.field === "reference" ? "Reference"
          : f.field === "amount" || f.field === "fee" ? (f.quote.startsWith("EGP ") ? "Money" : "Number") : "Text",
        value: f.field === "request" ? (kind === "leave" ? "Time off" : "Sign-in issue") : f.value,
      })),
      sender: ref === "mail" ? { name: mail.from, address: mail.address } : undefined,
      missing: personal || kind !== "transfer" || !fields.length ? [] : ([
        { id: "name", label: "Recipient", dataType: "Person" },
        { id: "amount", label: "Amount", dataType: "Money" },
        { id: "site", label: "Site", dataType: "Location" },
      ] as const).filter((field) => !fields.some((value) => value.field === field.id)),
      boxes: previewBoxes(item.media, source, fields),
      originalPath: mediaPath,
      preview: item.media?.page ? mediaPath + "/page" : "",
      stamp:
        new Date(source.occurredOn).toLocaleString("en-GB", {
          timeZone: "Africa/Cairo",
          day: "numeric",
          month: "short",
          year: "numeric",
          hour: "2-digit",
          minute: "2-digit",
        }) + " · Cairo",
    })
    return {
      source: presentation,
      ref,
      title: item.title,
      channel: item.channel,
      kind,
      revision: plan.revision,
      prompt,
      note,
      choices: reviewChoices(
        (kind === "leave" || kind === "help") && options.length
          ? { kind: "fixed", size: options.length }
          : { kind: "collection" },
        options,
      ),
      personal,
      conflictingSites,
      done: result?.text ?? "",
      selected: result?.choice ?? "",
      receipt: result?.receipt ?? "",
      button: kind === "leave" ? "Send leave request" : kind === "help" ? "Send support request" : "Propose match",
      evidence: source.extractor.includes("tesseract")
        ? "Text read by OCR"
        : source.extractor.includes("pocketsphinx")
          ? "Speech transcription"
          : "Direct text",
      time: source.occurredOn.slice(0, 10),
    }
  }
  async function change(verb: string, ref: string, pin: string, value: string): Promise<string> {
    if (verb === "request") {
      if (ref !== "mine") throw Error("Unavailable space")
      const draft = draftIntent(value, true)
      if (!draft.options.some((option) => option.id === pin)) throw Error("Choose an option")
      const id = await change("compose", ref, "", value)
      const pending = await detail(id)
      if (!pending.personal || pending.kind !== draft.kind || pending.source.original !== value.trim())
        throw Error("Stale")
      return change("confirm", id, pending.revision, pin)
    }
    if (verb === "compose") {
      const text = value.trim()
      if (!text || value.length > maxMessageUnits) throw Error("Message unavailable")
      if (ref !== "ops" && ref !== "mine") throw Error("Unavailable space")
      const id = "note-" + ref + "-" + sha(text).slice(0, 32)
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
      if (verb !== "confirm") throw Error("Unavailable")
      const option = current.choices.items.find((o) => o.id === value)
      if (!option) throw Error("Choose an option")
      const previous = outcomes.get(ref)
      if (previous) {
        if (previous.choice !== value) throw Error("Already submitted")
        return ref
      }
      const inbox = session()
      const plan = await inbox.inspect(ref)
      if (plan.revision !== pin) throw Error("Stale")
      if (current.kind === "transfer" && !current.personal) {
        const review = await inbox.review(ref, pin, value, definitions)
        if (!review.ok) throw Error("Refused")
        outcomes.set(ref, {
          choice: value,
          text: option.title + " proposed for review. No transfer was changed.",
          receipt: review.receipt,
        })
      } else if (current.personal && (current.kind === "help" || current.kind === "leave")) {
        const dates = current.kind === "leave"
          ? datesFor(current.source.original, item.source.occurredOn).find((d) => d.start === value)
          : undefined
        if (current.kind === "leave" && !dates) throw Error("Choose dates")
        const result = await submitRequest(connection.requester, {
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
  const pending = new Map<string, Promise<Advice>>()
  function advice(ref: string, pin: string) {
    const key = JSON.stringify([ref, pin])
    const active = pending.get(key)
    if (active) return active
    const task = classifyItem(ref, pin).finally(() => pending.delete(key))
    pending.set(key, task)
    return task
  }
  async function classifyItem(ref: string, pin: string) {
    const item = await ensure(ref)
    const inbox = session()
    const plan = await inbox.inspect(ref)
    if (plan.revision !== pin) throw Error("Stale")
    const local = suggest(tasks, item.source.segments.map((s) => s.text).join(" "))
    const format = (values: Record<string, { choice: string | null }>, status: string) => {
      const label = (name: string) => choices[values[name]?.choice ?? ""] ?? ""
      return {
        intent: label("intent"),
        priority: label("priority"),
        suggestion: values.priority?.choice ?? "",
        team: label("queue"),
        status,
      }
    }
    if (!item.remote || !run) return format(local, "local")
    const key = ref + "/" + pin
    if (!predictions.has(key)) {
      predictions.set(
        key,
        inbox
          .predict(ref, tasks, run, item.uri)
          .then((result) => {
            if (result.revision !== pin) throw Error("Stale")
            return format(result.decisions, "classified")
          })
          .catch(() => format(local, "fallback")),
      )
    }
    const result = await predictions.get(key)!
    if ((await inbox.inspect(ref)).revision !== pin) throw Error("Stale")
    return result
  }

  async function original(secret: string, ref: string, page: boolean) {
    if (secret !== token || !granted(ref)) throw Error("Unavailable")
    const { media, source } = await ensure(ref)
    if (!media || sha(media.bytes) !== source.digest) throw Error("Unavailable")
    await session().inspect(ref)
    if (page && !media.page) throw Error("Unavailable")
    return { data: page ? media.page! : media.bytes, type: page ? "image/png" : media.contentType }
  }
  return { queue, detail, advice, original, change, search, close: () => db.close() }
}
