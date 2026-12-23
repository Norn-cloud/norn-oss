import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { renderedKinds } from "../exact/installed-views.ts"
import { viewSurfaceCoverage } from "../exact/view-coverage.ts"
import { pageWidgets, viewShape, viewSurfaces } from "../exact/view-surfaces.ts"
import { ViewWidgetSchema, type ViewWidget } from "../exact/view-widgets.ts"
import { viewPage } from "../exact/view-present.ts"
import { workspaceScope } from "../exact/dashboard.ts"
import { shown } from "../exact/kept-reads.ts"
import { contractShapes } from "../scripts/contract-shapes.ts"

type Spec = [id: string, type: string, value: string | null, source?: string]
const row = (key: string, ...specs: Spec[]) => ({ key, fields: specs.map(([id, type, value, source = "field"]) => ({
  id, label: id[0]!.toUpperCase() + id.slice(1), type, value: value ?? "", display: value ?? "", missing: value === null,
  technical: false, source: { kind: source, field: source === "count" ? "" : id } })) })
const page = (widget: ViewWidget) => [{ page: "Team", widget }]

const contracts = ["views.contract", "view-chart.contract"]
  .map(name => readFileSync(join(import.meta.dir, "../exact", name), "utf8")).join("\n")

test("every widget kind and rendered column kind is declared by a surface the contracts define", () => {
  const covered = new Set(viewSurfaceCoverage.flatMap(entry => entry.covers))
  const widgets = ViewWidgetSchema.members.map(member => "widget:" + member.fields.kind.literal)
  expect(widgets).toHaveLength(6)
  for (const id of [...widgets, ...renderedKinds.map(kind => "column:" + kind),
    "view:default-metrics", "view:default-table", "view:default-chart"]) expect(covered).toContain(id)
  for (const { surface } of viewSurfaceCoverage) expect(contracts).toContain("\ncomponent " + surface + "\n")
  expect(contracts).not.toMatch(/Definition only|Sample data|Unknown report/)
})

test("views without widgets get a metrics strip, a table, or a bar chart with a table", () => {
  const totals = [row("a", ["orders", "int", "3", "count"], ["total", "decimal", "40.5", "sum"])]
  expect(viewShape(totals)).toBe("aggregate")
  const [strip] = viewSurfaces(totals, [], false)
  expect(strip).toMatchObject({ kind: "metrics", metrics: [{ id: "orders", value: "3" }, { id: "total", value: "40.5" }] })

  const grouped = [row("a", ["customer", "text", "Acme"], ["total", "decimal", "30", "sum"]),
    row("b", ["customer", "text", "Bolt"], ["total", "decimal", "-60", "sum"])]
  const [chart, table] = viewSurfaces(grouped, [], true)
  expect(chart).toMatchObject({ kind: "chart", chartKind: "bar", title: "Total", axis: "Customer", partial: true,
    points: [{ id: "a", label: "Acme", value: 30, share: 50 }, { id: "b", label: "Bolt", value: -60, share: 100 }] })
  expect(table).toMatchObject({ kind: "table", columns: [{ id: "customer", numeric: false }, { id: "total", numeric: true }] })

  const listed = [row("a", ["name", "text", "Ada"], ["memo", "text", null])]
  const surfaces = viewSurfaces(listed, [], false)
  expect(surfaces.map(s => s.kind)).toEqual(["table"])
  expect(surfaces[0]!.records[0]!.cells[1]).toMatchObject({ missing: true, display: "" })
  expect(viewSurfaces([], [], false).map(s => [s.kind, s.records.length])).toEqual([["table", 0]])
})

test("installed widgets render every kind with their own rows and fall back to a table for records", () => {
  const rows = [
    row("r1", ["person", "text", "Ada"], ["shift", "text", "Early"], ["starts", "date", "2026-12-02"], ["ends", "date", "2026-12-03"], ["photo", "text", "https://example.test/a.png"], ["hours", "decimal", "7.5"]),
    row("r2", ["person", "text", "Bo"], ["shift", "text", "Late"], ["starts", "date", "2026-12-01"], ["ends", "date", null], ["photo", "text", "javascript:alert(1)"], ["hours", "decimal", "2.25"]),
  ]
  const view = "team.shifts"
  const [metrics, table] = viewSurfaces(rows, page({ kind: "metrics", view, columns: ["hours"] }), false)
  expect(metrics).toMatchObject({ kind: "metrics", title: "Team", metrics: [{ id: "hours", value: "9.75" }] })
  expect(table!.kind).toBe("table")
  const [waterfall] = viewSurfaces(rows, page({ kind: "chart", view, label: "person", value: "hours", chartKind: "waterfall" }), false)
  expect(waterfall).toMatchObject({ chartKind: "waterfall", valueLabel: "Hours", points: [{ tone: "emerald", share: 100 }, { share: 30 }] })
  const schedule = { view, title: "shift", start: "starts", end: "ends", group: "person" } as const
  const [calendar] = viewSurfaces(rows, page({ kind: "calendar", ...schedule }), false)
  expect(calendar!.groups.map(g => [g.id, g.label, g.entries.map(e => e.key)])).toEqual([
    ["2026-12-01", "1 Dec 2026", ["r2"]], ["2026-12-02", "2 Dec 2026", ["r1"]]])
  const [roster] = viewSurfaces(rows, page({ kind: "roster", ...schedule }), false)
  expect(roster!.groups.map(g => g.label)).toEqual(["Bo", "Ada"])
  const [timeline] = viewSurfaces(rows, page({ kind: "timeline", ...schedule }), false)
  const entries = timeline!.groups.flatMap(g => g.entries)
  expect(entries.map(e => [e.key, e.offset, e.span])).toEqual([["r2", 0, 50], ["r1", 50, 50]])
  expect(entries[1]!.when).toBe("2026-12-02 – 2026-12-03")
  const [gallery] = viewSurfaces(rows, page({ kind: "gallery", view, title: "person", image: "photo", subtitle: "shift" }), false)
  expect(gallery!.groups[0]!.entries.map(e => [e.title, e.image, e.subtitle])).toEqual([
    ["Ada", "https://example.test/a.png", "Early"], ["Bo", "", "Late"]])
  for (const kind of ["calendar", "roster", "timeline"] as const)
    expect(viewSurfaces([], page({ kind, ...schedule }), false)[0]!.groups).toEqual([])
  expect(viewSurfaces([], page({ kind: "chart", view, label: "person", value: "hours" }), false)[0]!.points).toEqual([])
})

test("page widgets come from the member's report pages for the selected view only", () => {
  const widget = { kind: "metrics", view: "team.shifts", columns: ["hours"] }
  const other = { kind: "chart", view: "team.other", label: "person", value: "hours" }
  expect(pageWidgets({ viewPages: [{ title: "Team", widgets: [widget, other] }] }, "team.shifts")).toEqual([{ page: "Team", widget }])
  expect(pageWidgets({}, "team.shifts")).toEqual([])
  expect(pageWidgets(null, "team.shifts")).toEqual([])
  for (const viewPages of [{}, [{ title: "", widgets: [] }], [{ title: "Team", widgets: [{ ...widget, kind: "table" }] }]])
    expect(() => pageWidgets({ viewPages }, "team.shifts")).toThrow()
})

test("view pages name views from the model, group them by domain and render installed widgets without extra reads", async () => {
  const chart = { kind: "chart", view: "sales.by_customer", label: "customer", value: "total" }
  const me = { user: { id: "reader" }, organization: { id: "org", role: "member" }, environmentId: "dev",
    viewPages: [{ id: "sales", title: "Sales", source: "sales.Order", accent: "indigo", definition: "a".repeat(64), widgets: [chart] }] }
  const query = "?orgId=org&environmentId=dev"
  const view = { viewId: "sales.by_customer", from: "sales.Order", defaultLimit: 5, maxLimit: 5,
    presentation: { title: "Revenue by customer", fields: { total: { label: "Revenue" } } }, select: [
      { name: "customer", ty: { kind: "text" }, value: { kind: "field", path: { property: "customer" } } },
      { name: "total", ty: { kind: "decimal" }, value: { kind: "aggregate", fun: "sum", path: { property: "amount" } } }] }
  const stock = { viewId: "inventory.levels", from: "inventory.Item", defaultLimit: 5, maxLimit: 5,
    select: [{ name: "sku", ty: { kind: "text" } }] }
  const artifact = (from: string, views: unknown[]) => ({ lifecycle: "draft", scope: { orgId: "org", environmentId: "dev" },
    payload: { objectType: { name: from }, extensions: { "norn.v2/1.0.0": { object: { name: from }, views } } } })
  const catalog = { version: 1, receiptSha256: "b".repeat(64), admitted: true,
    artifacts: [artifact("sales.Order", [view]), artifact("inventory.Item", [stock])] }
  const answer = { viewId: view.viewId, snapshotVersion: 4, limit: 5, rows: [{ customer: "Acme", total: "30.00" }, { customer: "Bolt", total: "10.00" }] }
  const paths: string[] = []
  const send = async (url: string) => {
    paths.push(url)
    if (url === "/api/me") return Response.json(me)
    if (url.startsWith("/api/host/v1/definitions")) return Response.json(catalog)
    if (url === "/api/host/v1/views/" + view.viewId + query + "&limit=5") return Response.json(answer)
    throw Error("Unexpected request " + url)
  }
  const scope = JSON.stringify(workspaceScope(me))
  const [index] = await viewPage(send, "", "", scope)
  expect(index!.domains.map(d => [d.title, d.views.map(v => v.title)])).toEqual([["Inventory", ["Levels"]], ["Sales", ["Revenue by customer"]]])
  const [opened] = await viewPage(send, view.viewId, index!.pin, scope)
  expect(paths.filter(p => p === "/api/me")).toHaveLength(4)
  expect(paths).toHaveLength(8)
  expect(opened!.heading).toBe("Revenue by customer")
  expect(opened!.surfaces.map(s => s.kind)).toEqual(["chart", "table"])
  expect(opened!.surfaces[0]).toMatchObject({ title: "Sales", chartKind: "bar", valueLabel: "Revenue",
    points: [{ label: "Acme", value: 30, share: 100 }, { label: "Bolt", value: 10, share: 33 }] })
  expect(opened!.surfaces[1]!.columns.map(c => c.label)).toEqual(["Customer", "Revenue"])
})

test("a money total never mixes currencies", async () => {
  const money = (key: string, currency: string, value: string) => ({ key, fields: row(key, ["currency", "currency", currency], ["due_minor", "int", value]).fields
    .map(field => field.id === "due_minor" ? { ...field, currency } : field) })
  const rows = [money("a", "USD", "100"), money("b", "EUR", "50"), money("c", "USD", "25")]
  const widget = page({ kind: "metrics", view: "sales.due", columns: ["due_minor"] })
  expect(viewSurfaces(rows, widget, false)[0]!.metrics.map(m => [m.id, m.label, m.value])).toEqual([
    ["due_minor-EUR", "Due_minor · EUR", "50"], ["due_minor-USD", "Due_minor · USD", "125"]])
  expect(viewSurfaces([rows[0]!, rows[2]!], widget, false)[0]!.metrics.map(m => m.value)).toEqual(["125"])
  const [chart] = viewSurfaces(rows, page({ kind: "chart", view: "sales.due", label: "currency", value: "due_minor" }), false)
  expect(chart!.points.map(p => p.share)).toEqual([100, 100, 25])

  const me = { user: { id: "reader" }, organization: { id: "org", role: "member" }, environmentId: "dev" }
  const property = (id: string) => ({ name: id, value: { kind: "field", path: { property: id } } })
  const total = { name: "due_minor", ty: { kind: "int" }, value: { kind: "aggregate", fun: "sum", path: { property: "due_minor" } } }
  const open = async (select: unknown[], rows: unknown[]) => {
    const view = { viewId: "sales.due", from: "sales.Order", defaultLimit: 5, maxLimit: 5, select }
    const catalog = { version: 1, receiptSha256: "b".repeat(64), admitted: true, artifacts: [{ lifecycle: "draft", scope: { orgId: "org", environmentId: "dev" },
      payload: { objectType: { name: "sales.Order", properties: [{ id: "due_minor", type: { kind: "integer" } }, { id: "currency", type: { kind: "enum" } }] },
        extensions: { "norn.v2/1.0.0": { object: { name: "sales.Order" }, views: [view] } } } }] }
    const send = async (url: string) => url === "/api/me" ? Response.json(me) : url.startsWith("/api/host/v1/definitions") ? Response.json(catalog)
      : Response.json({ viewId: "sales.due", snapshotVersion: 1, limit: 5, rows })
    return (await viewPage(send, "sales.due", "", JSON.stringify(workspaceScope(me))))[0]!
  }
  expect((await open([total], [{ due_minor: "175" }])).surfaces[0]!.metrics.map(m => m.value)).toEqual(["Not split by currency"])
  const split = await open([{ ...property("currency"), ty: { kind: "currency" } }, total], [{ currency: "USD", due_minor: "125" }, { currency: "EUR", due_minor: "50" }])
  const declared = contractShapes({ "views.contract": contracts })
  const keys = (name: string) => Object.keys(declared.get(name)![0]!.fields).sort()
  expect(Object.keys(split.rows[0]!.fields[1]!).sort()).toEqual(keys("InstalledField"))
  expect(Object.keys(split.rows[0]!).sort()).toEqual(keys("InstalledRow"))
  expect(Object.keys(shown(split, false, false, 0)).sort()).toEqual(keys("InstalledPage"))
  expect(split.surfaces[0]!.points.map(p => [p.label, p.value, p.share])).toEqual([["USD", 125, 100], ["EUR", 50, 100]])
})
