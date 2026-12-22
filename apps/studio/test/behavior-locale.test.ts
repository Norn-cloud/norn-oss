import { test, expect } from "bun:test"
import { rmSync } from "node:fs"
import { studioFixture, login } from "../scripts/check-studio-authoring.ts"
import { accountProfile } from "../exact/dashboard.ts"
import { assertHostBinding } from "../exact/bindings.ts"
import { hostOperations } from "../scripts/binding-admission.ts"
import { studioView, studioEdit } from "../exact/studio-client.ts"
import { expressionNotice, formatNotice, localizeBehavior } from "../exact/behavior-locale.ts"

test("Arabic workflow and scenario controls preserve authored names, selection and signed edits", async () => {
  const { start, home } = await studioFixture(false)
  const host = await start()
  try {
    const editor = await login(host, "alex")
    await editor.submit(await editor.get("apps", "+records"), "create", { title: "Expenses" })
    const original = await editor.get("workflow", "submit")
    const { pin } = await accountProfile(editor.send)
    const route = [pin, original.app, original.section, original.item] as const
    const read = [...route, "ar-EG"] as const
    assertHostBinding(hostOperations, "studioView", read, false, "web")
    const view = await studioView(editor.send, ...read)
    const values = (panel: typeof original) => panel.fields.map((f) => [f.key, f.value, f.options.map((o) => o.id)])
    expect(values(view)).toEqual(values(original))
    expect(localizeBehavior(original, "en")).toBe(original)
    expect(view.fields.find((f) => f.key === "role")?.options.map((o) => o.label)).toEqual(["محرّر", "مراجع"])
    expect(view.fields.find((f) => f.key === "task")?.options.map((o) => o.label)).toEqual(["نعم", "لا"])
    expect(view.fields.find((f) => f.key === "to")?.hint).toContain("approved")
    expect(view.graphs[0]?.nodes.map((n) => n.detail)).toContain("سجل جديد")
    expect(view.graphs[0]?.nodes.map((n) => n.title)).toContain("إضافة انتقال")
    const edit = [
      ...route,
      view.stamp,
      {
        command: "save",
        locale: "ar",
        digest: view.review,
        values: view.fields.map((f) => (f.key === "label" ? "Editor" : f.value)),
      },
    ] as const
    assertHostBinding(hostOperations, "studioEdit", edit, false, "web")
    expect((await studioEdit(editor.send, ...edit)).ok).toBe(true)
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

test("Arabic access matrices translate their counts and states and keep authored names", () => {
  const cell = (id: string, state: "granted" | "constrained" | "none", label: string) => ({ id, state, label, detail: "" })
  const matrix = { title: "Who can do what", caption: "", scope: "Requests · company_requests", count: "3 roles", selected: "", empty: false, claims: [],
    actions: [{ id: "read:r", label: "Read Requests", detail: "" }, { id: "company_requests.share", label: "Share report", detail: "" }, { id: "reveal:m", label: "See Private name", detail: "" }],
    rows: [{ id: "role:a", label: "Group", detail: "a", tag: "2 abilities", cells: [cell("read:r", "granted", "Granted"), cell("company_requests.share", "constrained", "Granted · checked"), cell("reveal:m", "none", "—")] }] }
  for (const section of ["security", "people", "roles"]) {
    const panel = { section, item: "@", matrices: [matrix] } as unknown as Parameters<typeof localizeBehavior>[0]
    expect(localizeBehavior(panel, "en")).toBe(panel)
    const shown = localizeBehavior(panel, "ar").matrices[0]!
    expect([shown.title, shown.count, shown.scope]).toEqual(["من يستطيع فعل ماذا", "الأدوار: 3", matrix.scope])
    expect(shown.actions.map(action => action.label)).toEqual(["قراءة Requests", "Share report", "رؤية Private name"])
    expect(shown.rows[0]).toMatchObject({ label: "Group", tag: "الصلاحيات: 2", cells: [{ label: "ممنوح" }, { label: "ممنوح · بشرط" }, { label: "—" }] })
  }
})
