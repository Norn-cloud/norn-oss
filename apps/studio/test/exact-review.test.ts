import { expect, test } from "bun:test"
import { uiLimits } from "../exact/cardinality.ts"
import { exploreOntology } from "../exact/ontology.ts"
import { reviewEntry, reviewLookup } from "../exact/lookup.ts"
import { intentRuns, reviewChoices, reviewSource, reviewSummary, type ReviewInput } from "../exact/review.ts"

test("review maps keep cross-page links attached to both authorized types exactly once", () => {
  const ids = ["A","B","C","D","E","F","G"]
  const types = ids.map((id,i) => ({
    id, label:id, namespace:"demo", owner:"", manager:"", description:"", sourceDomain:"",
    fieldCount:0, fields:[], mappings:[], interfaces:[],
    incoming:[{id:"from",label:"Points from",targetType:ids[(i+ids.length-1)%ids.length]!,description:""}],
    outgoing:[ids[(i+1)%ids.length]!, "B", "hidden"].map((targetType,j) =>
      ({id:"link"+j, label:"Points to", targetType, description:""})),
  }))
  for (let n=1; n<=ids.length; n++) {
    const edges = types.flatMap(t => t.outgoing
      .filter(e => e.targetType !== "hidden" && (n > 1 || e.targetType === t.id))
      .map(e => JSON.stringify([t.id,e.id]))).sort()
    const result = exploreOntology(types,uiLimits({NORN_UI_GRAPH_NODES:String(n)}))
    for (const plan of result.layouts) {
      expect(plan.windows.flatMap(w => w.nodes.map(p => p.id)).sort()).toEqual(ids)
      const windows = plan.windows.concat(plan.connections)
      expect(windows.flatMap(w => w.paths.map(p=>p.id)).sort()).toEqual(edges)
      for (const w of windows) {
        const visible = new Set(w.nodes.map(node => node.id))
        if (plan.id === "Links") expect(w.islands.map(z => z.id)).toEqual(["Connected"])
        expect(visible.size).toBe(w.nodes.length)
        expect(visible.size).toBeLessThanOrEqual(n)
        expect(w.nodes.every(p => p.icon === result.items.find(t => t.id === p.id)?.icon)).toBe(true)
        expect(w.paths.every(p=>visible.has(p.start) && visible.has(p.end))).toBe(true)
      }
    }
  }
})

test("map placement and roles depend only on visible types and links", () => {
  const edge = (targetType:string, id = targetType) => ({id, targetType, label:id, description:""})
  const type = (id:string, outgoing:string[] = [], incoming:string[] = []) => ({
    id, label:id, namespace:"demo", owner:"", manager:"", description:"", sourceDomain:"",
    fieldCount:0, fields:[], mappings:[], interfaces:[],
    incoming:incoming.map(t => edge(t)), outgoing:outgoing.map(t => edge(t)),
  })
  const limits = uiLimits({NORN_UI_GRAPH_NODES:"2"})
  const catalog = [type("A",["B"]),type("B",[],["A"])]
  const filtered = [type("A",["B"],["hidden"]),type("B",["hidden"],["A"])]
  expect(exploreOntology(filtered,limits)).toEqual(exploreOntology(catalog,limits))
  expect(() => exploreOntology([type("A"),type("A")],limits)).toThrow("Duplicate ontology type")
  expect(() => exploreOntology([type("A",["A","A"])],limits)).toThrow("Duplicate ontology relationship")

  const hub = [type("A",["B","C","D"]),type("B"),type("C",["A"]),type("D",["A"])]
  for (const plan of exploreOntology(hub,limits).layouts) {
    expect(plan.connections).toHaveLength(2)
    for (const w of plan.connections) {
      expect(w.paths).toHaveLength(2)
      expect(w.paths[0]!.start).toBe(w.paths[1]!.end)
      expect(w.paths[1]!.start).toBe(w.paths[0]!.end)
    }
  }

  const types = Array.from({length:129}, (_,i) => type("Type"+i,i<114?["Type"+(i+1)]:[]))
  const pages = uiLimits({NORN_UI_GRAPH_NODES:"32"})
  const {layouts} = exploreOntology(types,pages)
  expect(exploreOntology([...types].reverse(),pages).layouts).toEqual(layouts)
  for (const plan of layouts) {
    const windows = plan.windows.concat(plan.connections)
    expect(new Set(windows.map(w => w.id)).size).toBe(windows.length)
    expect(plan.windows.flatMap(w => w.nodes)).toHaveLength(129)
    expect(plan.connections.length).toBeGreaterThan(0)
    expect(windows.every(w => w.nodes.length <= 32)).toBe(true)
    const paths = windows.flatMap(w => w.paths)
    expect(paths).toHaveLength(114)
    expect(new Set(paths.map(p => p.id)).size).toBe(114)
  }
})

test("message runs preserve the exact words around a choice, in either order", () => {
  const text = "📆 Next weekend, time off?"
  const intent = { role: "intent", start: text.indexOf("time off"), end: text.indexOf("?") } as const
  const choice = { role: "choice", start: text.indexOf("Next"), end: text.indexOf(",") } as const
  const runs = intentRuns(text, [intent, choice])
  expect(runs.map((r) => r.text).join("")).toBe(text)
  expect(runs.map((r) => (r.role === "choice" ? "Fri–Sat" : r.text)).join("")).toBe("📆 Fri–Sat, time off?")
  expect(runs.find((r) => r.role === "intent")?.text).toBe("time off")
  expect(intentRuns(text, [intent]).at(-1)).toMatchObject({ role: "choice", start: text.length, text: "" })
  expect(() => intentRuns(text, [choice, { ...intent, role: "choice" }])).toThrow("Ambiguous insertion point")
  for (const start of [-1, 1, 1.5, choice.start, intent.end])
    expect(() => intentRuns(text, [choice, { ...intent, start }])).toThrow("Invalid message highlight")
  expect(() => intentRuns(text, [{ ...intent, end: text.length + 1 }])).toThrow("Invalid message highlight")
})

const item = { id: "code", label: "Code", tone: "sky", segment: 0, start: 0, end: 3 } as const
const input: ReviewInput = {
  title: "Message",
  kind: "text",
  segments: [{ text: "A24 costs 15\nA24", locator: "Note" }],
  fields: [item],
}

test("original, displayed and repeated values keep distinct locations and stable colors", () => {
  const view = reviewSource({
    ...input,
    kind: "email",
    sender: { name: "Ada Lin", address: "ada@example.org" },
    fields: [
      { ...item, id: "again", start: 13, end: 16 },
      { ...item, id: "price", start: 10, end: 12, tone: "emerald", value: "15.00" },
      item,
    ],
  })
  expect(view.initials).toBe("AL")
  expect(view.fields.map((f) => [f.id, f.quote, f.value, f.linked])).toEqual([
    ["again", "A24", "A24", true],
    ["price", "15", "15.00", true],
    ["code", "A24", "A24", true],
  ])
  const { paragraphs } = view.lines[0]!
  expect(paragraphs.map((p) => p.chunks.map((c) => c.text).join("")).join("\n")).toBe(view.original)
  expect(paragraphs.flatMap((p) => p.chunks.filter((c) => c.field).map((c) => [c.field, c.tone]))).toEqual([
    ["code", "sky"],
    ["price", "emerald"],
    ["again", "sky"],
  ])
})

test("repeated segments, overlaps and incomplete locations cannot manufacture a second source marker", () => {
  const view = reviewSource({
    ...input,
    segments: [...input.segments, ...input.segments],
    fields: [item, { ...item, id: "overlap", start: 1 }, { ...item, id: "later", segment: 1 }],
  })
  expect(view.lines.length).toBe(2)
  expect(view.fields.map((f) => f.linked)).toEqual([true, false, true])
  expect(view.lines[0]!.highlights.map((h) => h.quote)).toEqual(["A24", "24"])
  for (const field of [
    { ...item, start: -1 },
    { ...item, end: 88 },
    { ...item, end: 0 },
    { ...item, segment: 1 },
    { ...item, quote: "B15" },
  ])
    expect(() => reviewSource({ ...input, fields: [field] })).toThrow()
  expect(() => reviewSource({ ...input, fields: [item, item] })).toThrow(/duplicate/)
  expect(() =>
    reviewSource({ ...input, segments: [{ text: "🌐", locator: "Note" }], fields: [{ ...item, end: 1 }] }),
  ).toThrow(/span/)
})

test("missing fields have no invented source or excerpt and distinct mentions get separate ports", () => {
  const absent = { id: "amount", label: "Amount", dataType: "Money" as const }
  const fields = [item, { ...item, id: "quantity", start: 10, end: 12, quote: "15" }]
  const page = reviewSource({ ...input, fields, missing: [absent] })
  expect(page.fields.map((field) => field.offset)).toEqual([-3.5, 3.5])
  expect(page.missing).toEqual([absent])
  const invalid = { ...absent, dataType: "private" as never }
  expect(() => reviewSource({ ...input, missing: [invalid] })).toThrow(/field type/)
  expect(() => reviewSource({ ...input, fields: [{ ...item, ...invalid }] })).toThrow(/field type/)
  expect(() =>
    reviewSummary({ title: "Record", notice: "No original", fields: [{ ...invalid, tone: "rose", value: "A24" }] }),
  ).toThrow(/field type/)
  expect(page.boxes).toEqual([])
  expect(() => reviewSource({ ...input, missing: [{ ...absent, id: item.id }] })).toThrow(/duplicate/)
  expect(() => reviewSource({ ...input, missing: [absent, absent] })).toThrow(/duplicate/)
})

test("page regions require unique fields, in-bounds coordinates and a local preview", () => {
  const box = { id: item.id, left: 10, top: 15, width: 40, height: 10 }
  const page = { ...input, kind: "pdf" as const, originalPath: "/read/doc", preview: "/read/page" }
  const projected = reviewSource({ ...page, boxes: [box] })
  expect(projected.boxes[0]).toEqual({ ...box, quote: "A24", tone: "sky" })
  expect(reviewSource(page).fields[0]!.linked).toBe(false)
  for (const boxes of [
    [box, box],
    [{ ...box, id: "another" }],
    [{ ...box, width: 91 }],
    [{ ...box, top: NaN }],
    [{ ...box, height: 0 }],
  ])
    expect(() => reviewSource({ ...page, boxes })).toThrow()
  for (const path of [
    "https://example.org/doc",
    "//example.org/doc",
    "/\\example.org/doc",
    "/a\nb",
    "data:text/plain,x",
  ]) {
    expect(() => reviewSource({ ...page, originalPath: path })).toThrow()
    expect(() => reviewSource({ ...page, preview: path })).toThrow()
  }
})

test("summaries cannot carry original links, snippets or unapproved fields", () => {
  const row = { ...item, record: "Recorded", icon: "symbol:document", value: "Shared", internalId: "sensitive" }
  const input = {
    title: "Source",
    notice: "Only shared values are available.",
    readings: [row],
    fields: [row],
    originalPath: "/sensitive",
    original: "sensitive",
    preview: "/sensitive",
  }
  const summary = reviewSummary(input)
  expect(JSON.stringify(summary)).not.toContain("sensitive")
  expect(summary.lines).toEqual([])
  expect(summary.fields[0]!.linked).toBe(false)
  expect(summary.readings[0]!.value).toBe("Shared")
  expect(() => reviewSummary({ ...input, notice: " " })).toThrow()
  expect(() => reviewSummary({ ...input, readings: [{ ...row, icon: "https://example.org/icon" }] })).toThrow()
})

test("only small declared choices become cards, even when a query returns a single item", () => {
  const values = Array.from({ length: 34 }, (_, i) => ({ id: String(i), title: String(i), detail: "" }))
  const limits = uiLimits({ NORN_UI_MAX_KPI_CARDS: "2", NORN_UI_PREVIEW_ROWS: "5" })
  for (let size = 0; size <= 34; size++) {
    const page = values.slice(0, size)
    expect(reviewChoices({ kind: "collection" }, page, limits).cards).toBe(false)
    const fixed = reviewChoices({ kind: "fixed", size }, page, limits)
    expect(fixed.cards).toBe(size > 0 && size <= 2)
    expect(fixed.limit).toBe(5)
    expect(fixed.items.length).toBe(size)
  }
  expect(() => reviewChoices({ kind: "fixed", size: 2 }, values, limits)).toThrow()
  expect(() => reviewChoices({ kind: "collection" }, [values[0]!, values[0]!])).toThrow()
  expect(() =>
    reviewChoices({ kind: "collection" }, [
      { ...values[0]!, week: [{ id: "a", day: "Mon", value: "1", marked: true }] },
    ]),
  ).toThrow()
})

test("Arabic search tolerates an attached article and keeps visible spelling", () => {
  const title = "رَصِيد الذَّهَب"
  const row = reviewEntry({ id: "vault", title, subtitle: "٢٤", tone: "gold", icon: "symbol:box" }, [])
  expect(reviewLookup([row], "ذهب 24").hits[0]?.title).toBe(title)
  expect(reviewLookup([{ ...row, title: "ذهب" }], "للذهب").hits[0]?.title).toBe("ذهب")
  expect(reviewLookup([row], "ذهب 42").hits).toHaveLength(0)
})

test("selected results stay on their own page and use only visible search fields", () => {
  const rows = Array.from({ length: 61 }, (_, i) =>
    reviewEntry({ id: "private-" + i, title: "Silver chain", subtitle: "Ref " + i, tone: "sky", icon: "symbol:link" }, [
      "سِلْسِلَة",
      "EGP 3,570.25",
    ]),
  )
  const { hits, limit } = reviewLookup(rows, "")
  expect(hits.map((item) => item.id)).toEqual(rows.map((item) => item.id))
  expect(hits[limit * 2 + 1]?.pageStart).toBe(limit * 2)
  expect(hits[0]).not.toHaveProperty("terms")
  expect(reviewLookup(rows, "sliver ٥٧").hits).toEqual([{ ...hits[57]!, pageStart: 0 }])
  expect(reviewLookup(rows, "سلسلة ٣٬٥٧٠٫٢٥").hits).toEqual(hits)
  expect(reviewLookup(rows, "private").hits).toHaveLength(0)
  expect(reviewLookup(rows, "3570.52").hits).toHaveLength(0)
  expect(reviewLookup(rows, "?").hits).toHaveLength(0)
  expect(() => reviewLookup([rows[0], rows[0]], "")).toThrow()
  expect(() => reviewLookup([{ ...rows[0], terms: [null] }], "")).toThrow()
})
