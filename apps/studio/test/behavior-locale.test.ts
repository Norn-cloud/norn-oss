import { test, expect } from "bun:test"
import { rmSync } from "node:fs"
import { studioFixture, login } from "../scripts/check-studio-authoring.ts"
import { expressionNotice, formatNotice, localizeBehavior } from "../exact/behavior-locale.ts"

test("Arabic workflow and scenario controls preserve authored names, selection and signed edits", async () => {
  const { start, home } = await studioFixture(false)
  const host = await start()
  try {
    const editor = await login(host, "alex")
    await editor.submit(await editor.get("apps", "+records"), "create", { title: "Expenses" })
    const original = await editor.get("workflow", "submit")
    const view = localizeBehavior(original, "ar-EG")
    const values = (panel: typeof view) => panel.fields.map((f) => [f.key, f.value, f.options.map((o) => o.id)])
    expect(values(view)).toEqual(values(original))
    expect(localizeBehavior(original, "en")).toBe(original)
    expect(view.fields.find((f) => f.key === "role")?.options.map((o) => o.label)).toEqual(["محرّر", "مراجع"])
    expect(view.fields.find((f) => f.key === "task")?.options.map((o) => o.label)).toEqual(["نعم", "لا"])
    expect(view.fields.find((f) => f.key === "to")?.hint).toContain("approved")
    expect(view.graphs[0]?.nodes.map((n) => n.detail)).toContain("سجل جديد")
    expect(view.graphs[0]?.nodes.map((n) => n.title)).toContain("إضافة انتقال")
    await editor.submit(view, "save", { label: "Editor" })
    const changed = localizeBehavior(await editor.get("workflow", "submit"), "ar")
    expect(changed.heading).toBe("Editor")
    const template = "Transition {first} has no assigned duty. Choose an existing role."
    const diagnostic = formatNotice(template, ["Editor"])
    expect(localizeBehavior({ ...original, notes: [diagnostic] }, "ar").notes).toEqual([
      "لم تُعيّن مسؤولية للانتقال Editor. اختر دورًا موجودًا.",
    ])
    expect(expressionNotice("Unknown name Editor", "ar")).toBe("اسم غير معروف Editor")
    expect(expressionNotice("Cannot compare text and int", "ar")).toContain("مع")
    expect(changed.graphs[0]?.nodes.find((n) => n.id === "submit")?.title).toBe("Editor")
    const scenario = localizeBehavior(await editor.get("scenarios", "+create"), "ar")
    expect(scenario.heading).toBe("إضافة إنشاء")
    expect(scenario.fields.find((f) => f.key === "expect")?.options[0]).toEqual({ id: "ok", label: "مسموح" })
    expect(scenario.rows.find((r) => r.id === "+submit")?.label).toBe("+ Editor")
  } finally {
    await host.close()
    rmSync(home, { recursive: true })
  }
}, 30_000)
