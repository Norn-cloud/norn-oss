import { describe, expect, test } from "bun:test"
import { openScreen } from "../scripts/open-screen.ts"

const layout = (blocks: string) => `root = Screen("workspace", "Workspace", "norn", [${blocks}])`

describe("closed OpenUI screen catalog", () => {
  test("composes registered headings, notes, metrics, tables and one-level columns", () => {
    const result = openScreen(layout('Heading("Receivables"), Columns(Metrics(["due", "unpaid"]), Note("Review overdue items")), Chart(), Table("orders", "open"), Review()'))
    expect(result.blocks).toEqual([
      { kind:"heading", text:"Receivables" },
      { kind:"columns", children:[
        { kind:"row", keys:["due", "unpaid"] },
        { kind:"note", text:"Review overdue items" },
      ] },
      { kind:"chart" },
      { kind:"orders", filter:"open" },
      { kind:"review" },
    ])
  })

  test("keeps existing overview screens stable", () => {
    expect(openScreen(layout('Metrics(["total", "received", "due"]), Chart(), Table("orders", "all")')))
      .toMatchObject({ id:"workspace", title:"Workspace", accent:"norn", blocks:[
        { kind:"row", keys:["total", "received", "due"] }, { kind:"chart" }, { kind:"orders", filter:"all" },
      ] })
  })

  test("rejects unknown, nested, stateful and extra-property components", () => {
    const rejected = [
      'Action("orders.delete")',
      'Drawer()',
      'Columns(Heading("A"), Columns(Note("nested"), Note("nested")))',
      'Heading("safe", "extra")',
      'Metrics(["due"], "extra")',
      'Metrics(["orders"])',
      'Table("customers", "all")',
      'Table("orders", "all", "extra")',
      'Note("\u202ehidden")',
      'Heading(" ")',
    ]
    for (const component of rejected) expect(() => openScreen(layout(component))).toThrow()
  })

  test("rejects dynamic, incomplete and oversized input", () => {
    for (const source of [
      'root = Screen("x", title, "norn", [Note("ok")])',
      'root = Screen("x", "X", "norn", [Unknown("ok")])',
      'root = Screen("x", "X", "norn", [Columns(Heading("only one"))])',
      'root = Screen("x", "X", "norn", [Note("ok")])\nother = Note("orphan")',
      "root = Screen(\"x\", \"" + "x".repeat(17000) + "\", \"norn\", [Note(\"ok\")])",
    ]) expect(() => openScreen(source)).toThrow()
  })
})
