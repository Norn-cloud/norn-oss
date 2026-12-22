import { afterAll, beforeAll, expect, test } from "bun:test"
import { join } from "node:path"
import { arabicText, outcomeText, panelText, panelWords, refusalText, visitPanel } from "../scripts/studio-text.ts"
import { panelMessages } from "../scripts/studio-text-ar.ts"
import { sampleStudio, walkPanels } from "./studio-walk.ts"

const dir = join(import.meta.dir, "../exact")
const slots = (text: string) => [...text.matchAll(/\{[a-z]+\}/g)].map(match => match[0]).sort()
const code = /^(?:[a-z0-9_]+(?:[.:/ ·→]+[A-Za-z0-9_]+)*|(?:\d+\. )?[a-z_.]+\.[A-Za-z_.]+|\d+\. \d+ ms|[a-zA-Z]+\(…\)|[A-Za-z]+(?:\/[A-Za-z_ +\-0-9]+)+|UTC|Norn|YYYY-MM-DD)$/
let studio: Awaited<ReturnType<typeof sampleStudio>>
beforeAll(async () => { studio = await sampleStudio() }, 60000)
afterAll(() => studio.close())

test("every Model and Workflow panel is Arabic apart from authored names and code", () => {
  const words = panelWords(studio.project(), dir), english = new Set<string>()
  const { panels, refusals } = walkPanels(studio, ["ontology", "model", "workflow", "declarations"])
  const people = new Set(["Alex", "Kim", "Pat", "Sam"])
  const left = (text: string) => text.replace(/[\u2068\u2069]/g, "").split(/ · |\n|, |،| → /).map(part => part.trim()).filter(part => /[A-Za-z]{2}/.test(part) && !/[\u0600-\u06ff]/.test(part) && !words.names.has(part) && !people.has(part) && !code.test(part) && !/[<>=()]/.test(part))
  expect(panels.length).toBeGreaterThan(400)
  for (const panel of panels) visitPanel(panelText(panel, words), text => { for (const part of left(text)) english.add(part); return text })
  for (const message of refusals) for (const part of left(refusalText(message, words))) english.add(part)
  expect([...english]).toEqual([])
}, 60000)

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
  for (const [key, text] of Object.entries(panelMessages)) expect([key, slots(text)]).toEqual([key, slots(key)])
})
