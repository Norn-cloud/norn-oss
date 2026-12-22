import { expect, test } from "bun:test"
import { FormRefusal } from "../scripts/studio-form-errors.ts"
import { refusalText } from "../scripts/studio-text.ts"
import { ruleHarness } from "./rule-harness.ts"

const passive = ["publish", "review", "discard", "start", "stop", "export", "undo", "rebase", "restore", "try", "keep", "past"]
const sections = ["apps", "transfer", "model", "page", "surfaces", "blocks", "views", "data", "rules", "vocabulary", "roles", "groups"]
const raw = /RegExp|Expected |Missing key|JSON Parse|\["|\[\d+\]|is not a function|^[a-z]+\.[a-z]|Enter a [aeiou]/

async function setup() {
  const studio = ruleHarness()
  await studio.run("apps", "+records", "create", { title: "Site requests", workflow: "approval" })
  await studio.run("model", "+", "save", { label: "Amount", kind: "int" }, "site-requests")
  return studio
}

test("no Studio form shows a raw schema or pattern error", async () => {
  const studio = await setup()
  const raws: string[] = [], english = new Set<string>()
  let refused = 0
  try {
    for (const section of sections) for (const item of ["", "+", "+records", "+object"]) {
      if (item.startsWith("+") && item.length > 1 && section !== "apps") continue
      const panel = studio.view(section, item, "site-requests")
      const typed = panel.fields.filter((field) => !field.options.length)
      for (const control of panel.controls) for (const value of ["", "9 Bad@Key", "x".repeat(300)]) for (const target of [typed, ...typed.map((field) => [field])]) {
        if (passive.includes(control.id) || control.tone === "danger" || !typed.length) continue
        const before = studio.project()
        try {
          await studio.run(section, item, control.id, Object.fromEntries(target.map((field) => [field.key, value])), "site-requests")
          if (JSON.stringify(before) !== JSON.stringify(studio.project())) studio.restore(before)
        } catch (error) {
          refused++
          const { message } = error as Error
          const said = refusalText(message).replace(/[\u2066-\u2069]|9 Bad@Key|x{4,}|site_visit|Site requests|Amount|\b(?:Name|a|z|CSV|Work|Studio|YAML|JSON)\b/g, "")
          if (/[A-Za-z]{2}/.test(said)) english.add(message)
          if (raw.test(message)) raws.push(section + "/" + item + " " + control.id + ": " + message)
          if (error instanceof FormRefusal && error.field) expect(panel.fields.some((field) => field.key === error.field)).toBe(true)
        }
      }
    }
    expect(raws).toEqual([])
    expect([...english]).toEqual([])
    expect(refused).toBeGreaterThan(200)
  } finally { studio.close() }
}, 60_000)

test("an empty name or message is refused on its own field", async () => {
  const studio = await setup()
  const refusal = (section: string, item: string, command: string, changes: Record<string, string>) =>
    studio.run(section, item, command, changes, "site-requests").then(() => undefined, (error) => [error.field, error.message])
  try {
    expect(await refusal("rules", "", "add", { "edit.row": "create", "edit.column": "amount", "edit.operator": "gt", "edit.value": "5", "edit.label": "" })).toEqual(["edit.label", "Write the message people will see."])
    expect(await refusal("apps", "+records", "create", { title: "" })).toEqual(["title", "Write the app name."])
    expect(await refusal("apps", "+records", "create", { title: "Visits", space: "" })).toEqual(["space", "Write the space."])
  } finally { studio.close() }
})

test("names in any script get a working key", async () => {
  const studio = await setup()
  try {
    await studio.run("rules", "", "add", { "edit.row": "create", "edit.column": "amount", "edit.operator": "le", "edit.value": "0", "edit.label": "اكتب مبلغًا موجبًا" }, "site-requests")
    await studio.run("model", "+", "save", { label: "٢ الموقع" }, "site-requests")
    await studio.run("apps", "+records", "create", { title: "طلبات المواقع" })
    expect(studio.project().objects.map((object) => object.name)).toContain("طلبات المواقع")
  } finally { studio.close() }
})
