import { afterAll, beforeAll, expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import { isolateSlots, messages } from "../scripts/exact-strings.ts"
import { messages as pageMessages } from "../exact/page-text-ar.ts"
import { messages as pipelineMessages } from "../exact/pipeline-ar.ts"
import { messages as workMessages } from "../exact/work-ar.ts"
import { spokenAnswer } from "../exact/page-text.ts"
import { arabicDate } from "../exact/phrase.ts"
import { arabicText, outcomeText, panelText, panelWords, refusalText, visitPanel } from "../scripts/studio-text.ts"
import { impact } from "../scripts/studio-compile.ts"
import { messages as panelMessages } from "../scripts/studio-text-ar.ts"
import { sampleStudio, walkPanels } from "./studio-walk.ts"

const dir = join(import.meta.dir, "../exact")
const slots = (text: string) => [...text.matchAll(/\{[a-z]+\}/g)].map(match => match[0]).sort()
const code = /^(?:[a-z0-9_]+(?:[.:/ ·→]+[A-Za-z0-9_]+)*|(?:\d+\. )?[a-z_.]+\.[A-Za-z_.]+|\d+\. \d+ ms|[a-zA-Z]+\(…\)|[A-Za-z]+(?:\/[A-Za-z_ +\-0-9]+)+|UTC|Norn|YYYY-MM-DD|\/apps\/[a-z-]+|[a-z_]+(?:,[a-z_]+)+)$/
let studio: Awaited<ReturnType<typeof sampleStudio>>
beforeAll(async () => { studio = await sampleStudio() }, 60000)
afterAll(() => studio.close())

test("every Studio panel is Arabic apart from authored names and code", () => {
  const words = panelWords(studio.project(), dir), english = new Set<string>()
  const { panels, refusals } = walkPanels(studio, ["ontology", "model", "workflow", "declarations", "apps", "transfer", "page", "surfaces", "blocks", "views", "data", "feeds", "rules", "decisions", "vocabulary", "access", "roles", "groups", "scenarios", "test", "releases"])
  const people = new Set(["Alex", "Kim", "Pat", "Sam"])
  const left = (text: string) => [text.replace(/[\u2066-\u2069]/g, ""), ...[...text.matchAll(/\u2068([^\u2068\u2069]*)\u2069/g)].map(slot => slot[1]!)].join("\n").split(/ · |\n|, |،| → /).map(part => part.trim().replace(/^\+ /, "")).filter(part => /[A-Za-z]{2}/.test(part) && !/[\u0600-\u06ff]/.test(part) && !part.split(/ \(|\)$/).filter(Boolean).every(name => words.names.has(name)) && !people.has(part) && !code.test(part) && !/[<>={}]|^\w+\(/.test(part))
  expect(panels.length).toBeGreaterThan(400)
  for (const panel of panels) visitPanel(panelText(panel, words), text => { for (const part of left(text)) english.add(part); return text })
  for (const message of refusals) for (const part of left(refusalText(message, words))) english.add(part)
  expect([...english]).toEqual([])
}, 60000)

test("every release change reads as Arabic in both directions", () => {
  const live = studio.project(), draft = structuredClone(live) as any
  const nothing = { ...structuredClone(live), apps: [], objects: [], domains: [], duties: [], groups: [] }
  for (const object of draft.objects) {
    const { model } = object
    object.name += " two"; object.history = !object.history; model.initial = "fresh"
    if (model.fields.length) {
      model.fields[0].label = "Subject"; model.fields[0].required = !model.fields[0].required
      model.fields.at(-1).kind = model.fields.at(-1).kind === "int" ? "text" : "int"
    }
    model.fields.push({ key: "extra", label: "Extra", kind: "text", required: true })
    if (model.fields.length > 4) model.fields.splice(2, 1)
    if (model.steps[0]) { model.steps[0].label = "Send on"; model.steps[0].task = false; model.steps.pop() }
    if (model.rules[0]) model.rules[0].value = "7"
    if (model.roles[0]) model.roles[0].label = "Lead"
  }
  for (const app of draft.apps) {
    Object.assign(app, { title: app.title + " two", space: "Elsewhere", size: 5, accent: "amber", icon: "list", titleField: "extra", sampleCsv: "x", destinations: {}, vocabulary: [{}], scenario: [{}], examples: [{}], blocks: [{}], views: [{}] })
    if (app.pipeline) { app.pipeline.name = "Second"; app.pipeline.keyColumn = "k"; app.pipeline.fields[0].column = "zz"; app.pipeline.fields.pop() }
  }
  draft.duties[0].label = "Lead team"; draft.duties.pop()
  const words = panelWords(live, dir), changed = panelWords(draft, dir)
  const known = { names: new Set([...words.names, ...changed.names, "Subject"]), labels: words.labels }
  const lines = [[nothing, live], [live, nothing], [live, draft], [draft, live]].flatMap(([before, after]) => impact(before as typeof live, after as typeof live))
  const authoredNames = [...known.names].filter(name => name.includes(" ")).sort((a, b) => b.length - a.length)
  expect(lines.length).toBeGreaterThan(150)
  const english = lines.filter(line => {
    const said = arabicText(line, known).replace(/[\u2066-\u2069]/g, "")
    return !/[\u0600-\u06ff]/.test(said) || / (?:to|from|is|in|for|and|or|keep|records|required|optional|duty|rule|field|role|route|mapping|create|edit|column) /.test(" " + authoredNames.reduce((text, name) => text.replaceAll(name, ""), said.replace(/«[^»]*»/g, "")) + " ")
  })
  expect(english).toEqual([])
})

test("translation keeps ids, values, structure and authored names", () => {
  const words = panelWords(studio.project(), dir)
  const panel = studio.view("ontology", "quality/object/Inspection"), said = panelText(panel, words)
  expect(said.rows.map(row => [row.id, row.tag])).toEqual(panel.rows.map(row => [row.id, row.tag === "Domain" || row.tag === "Object" ? row.tag : expect.any(String)]))
  expect(said.fields.map(field => [field.key, field.value, field.options.map(option => option.id)])).toEqual(panel.fields.map(field => [field.key, field.value, field.options.map(option => option.id)]))
  expect(said.controls.map(control => control.id)).toEqual(panel.controls.map(control => control.id))
  expect(said.stamp).toBe(panel.stamp)
  expect(arabicText("Inspection", words)).toBe("Inspection")
  expect(arabicText("Expected balance, Closed by", words)).toBe("الرصيد المتوقع، أُغلقت بواسطة")
  expect(arabicText("Bank credit", words)).toBe("إيداع بنكي")
})

test("results and refusals are Arabic and keep the marked range", () => {
  const words = panelWords(studio.project(), dir)
  const outcome = { ok: true, outcome: "", stopped: "", observed: "", checks: [], message: "Field saved.", app: "", section: "", item: "", lines: [], samples: [], restart: false }
  expect(outcomeText(outcome, words).message).toBe("حُفظ الحقل.")
  expect(refusalText("Set up ledger before continuing.")).toMatch(/^أعدّ .+ قبل المتابعة\.$/)
  for (const message of ["Saved. Inspection is missing what the kind “Catalog · Canon” needs: Currency, Status and 2 more. Add them, or choose another kind.",
    "Two rules cover the same case. Check your last change, then try again.", "This draft could not be checked. Undo your last change, or ask the person who maintains the model."])
    expect(refusalText(message, words).replace("Inspection", "")).not.toMatch(/[A-Za-z]/)
  expect(refusalText("Must hold [1–4] item · broken")).toMatch(/^[\u0600-\u06ff ]+ \[1–4\] item · broken$/)
})

test("each Arabic text keeps the slots of its English key", () => {
  for (const table of [panelMessages, pageMessages, pipelineMessages, workMessages, messages]) for (const [key, text] of Object.entries(table)) expect([key, slots(text)]).toEqual([key, slots(key)])
})

test("numbers, dates and Latin names stand apart from the Arabic around them", async () => {
  expect(isolateSlots("{count} من {total}")).toBe("⁨{count}⁩ من ⁨{total}⁩")
  expect(arabicText("Row 3")).toBe("الصف ⁨3⁩")
  expect(arabicText("“Order date” is required.")).toBe("الحقل «⁨Order date⁩» مطلوب.")
  expect(arabicDate("6–12 Dec 2026")).toBe("⁧6 ديسمبر 2026⁩ – ⁧12 ديسمبر 2026⁩")
  expect(refusalText("model.steps.approve.from: add a path from the initial stage before this transition")).toBe("⁨model.steps.approve.from⁩: أضف مسارًا من المرحلة الأولى قبل هذا الانتقال")
  const book = { range: "6 Dec 2026", rows: [{ id: "6 Dec 2026", day: "6 Dec 2026", status: "Paid", customer: "Paid" }] }
  expect(await spokenAnswer("orderBook", "ar", book)).toEqual({ range: "⁧6 ديسمبر 2026⁩", rows: [{ id: "6 Dec 2026", day: "⁧6 ديسمبر 2026⁩", status: "Paid", customer: "Paid" }] })
  expect(await spokenAnswer("orderBook", "en", book)).toBe(book)
})

test("translated text follows the reading direction of its language", () => {
  const forced = readdirSync(dir).filter(file => file.endsWith(".contract")).flatMap(file => readFileSync(join(dir, file), "utf8").split("\n")
    .filter(line => /^\s*(?:text|p) (?:\(.*)?.*\bt\("/.test(line.split(/ (?:font|color|class|title|aria-label)=/)[0]!) && line.includes('direction="ltr"') && !line.includes('t("SHA-256")')).map(line => file + line.trim()))
  expect(forced).toEqual([])
})
