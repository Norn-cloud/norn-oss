import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { present } from "../exact/screens.ts"
import receivables from "../exact/receivables.screen.ts"
import { catalog, compileSource, pageReview } from "../scripts/exact-ui.ts"
import { admission } from "../scripts/screen-admission.ts"
import { webTools } from "../scripts/web-tools.ts"

const dir = join(import.meta.dir,"../exact")
const input = readFileSync(join(dir,"receivables.screen.ts"),"utf8")

test("typed pages lower without executing user code and reproduce the registered plan", () => {
  const page = compileSource(input,true)
  expect(receivables.source).toBe("purchasing.Order")
  expect(page.blocks).toEqual([...receivables.view])
  expect(page).toEqual(compileSource('root = Screen("receivables","Receivables","norn",[Metrics(["received","due","unpaid"]),Chart(),Table("orders","open"),Review()])'))
  for (const bad of [
    input.replace("Order,","Invoice,"),input.replace("./purchasing.norn.ts","./other.ts"),
    input.replace("UI.chart()","fetch(\"/\")"),input.replace("UI.chart()","UI.chart(() => 1)"),
    input.replace("UI.chart()","UI.cashDesk()"),input.replace("UI.chart()","...[]"),
    input.replace("UI.chart()","UI.orders(\"all\")"),input.replace("UI.chart()","UI?.chart()"),
    input.replace("source:","source: Order, source:"),input.replace("due","profit"),input+"throw Error()",
    readFileSync(join(dir,"collections.screen.ts"),"utf8"),
  ]) expect(() => compileSource(bad,true)).toThrow()
})

test("only the preview pack exposes dashboard inspection and proposals", () => {
  expect(Object.keys(webTools(false))).toEqual(["norn_pages","norn_open_page","norn_order_metrics"])
  expect(Object.keys(webTools(true))).toEqual([...Object.keys(webTools(false)),"norn_dashboard","norn_preview_page"])
  for (const tool of Object.values(webTools(true))) expect(tool.doors).toEqual(["web"])
})

test("proposals need an exact revision and current ticket, with no writes before acceptance", () => {
  const rules = admission(dir)
  const db = catalog(":memory:",()=>rules)
  const queue = pageReview(db,()=>rules,new EventTarget())
  const current = () => present(queue.list())[0]!
  const edited = input.replace("Receivables","Morning review")
  try {
    expect(queue.preview(input,0).revision).toBe(1)
    expect(db.ids()).toEqual([])
    queue.decide("receivables",current().ticket,true)
    expect(() => queue.preview(input,1)).toThrow("unchanged")
    db.apply(input.replace('"receivables"','"other"'),0)
    for (const base of [0,2,-1,1.5,NaN]) expect(() => queue.preview(edited,base)).toThrow()
    expect(queue.preview(edited,1).revision).toBe(2)
    const old = current().ticket
    expect(queue.list().map(item => item.id)).toEqual(["receivables","other"])
    expect(current().title).toBe("Morning review")
    expect(db.source("receivables")).toBe(input)
    expect(() => db.apply(edited,1)).toThrow("reserved")
    queue.decide("receivables",old,false)
    expect(current().title).toBe("Receivables")
    queue.preview(edited,1)
    expect(() => queue.decide("receivables",old,true)).toThrow("Page changed")
    queue.decide("receivables",current().ticket,true)
    expect(current().ticket).toBe("")
    expect(current().revision).toBe(2)
    expect(db.source("receivables")).toBe(edited)
    expect(() => queue.preview(input,1)).toThrow()
  } finally { db.close() }
},15000)
