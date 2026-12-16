import { expect, test } from "bun:test"
import { Database } from "bun:sqlite"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { catalog, changes, compileSource, previewRoute } from "../scripts/exact-ui.ts"
import { checkBindings, admission } from "../scripts/screen-admission.ts"
import { checkScreenChanges } from "../scripts/check-screen-changes.ts"

const dir = join(import.meta.dir,"../exact")
const original = readFileSync(join(dir,"collections.screen.ts"),"utf8")

test("native action checks consecutive revisions, stale merges, widths, bounds and denial", () => {
  expect(checkScreenChanges(dir)).toEqual({checked:216,accepted:39,refused:177})
},30000)

test("typed inputs and OpenUI reach the same native screen decision facts", () => {
  const rules = admission(dir)
  const code = 'root = Screen("collections","Collections","norn",[Metrics(["due","unpaid"]),Note("Start with open orders and check receipts before following up."),Table("orders","open"),Review()])'
  const facts = rules.check(compileSource(original)).facts
  expect(rules.check(compileSource(code)).facts).toEqual(facts)
  expect(facts.collections).toBe(1)
  expect(facts.width).toBe(2)
  expect(() => rules.check(compileSource(code),{base:0,parent:1,revision:2,mode:"merge"})).toThrow("current_or_merged")
  expect(() => rules.check(compileSource(code),{base:1,parent:1,revision:3,mode:"apply"})).toThrow("one_revision")
})

test("missing, mismatched and marked bindings fail closed against native output", () => {
  const run = Bun.spawnSync(["norn","compile",join(dir,"purchasing.norn.ts"),"--org","local","--env","dev"])
  expect(run.exitCode).toBe(0)
  const catalog = JSON.parse(run.stdout.toString())
  expect(() => checkBindings(catalog,false)).not.toThrow()
  expect(() => checkBindings(catalog,true)).toThrow("treasury.open_drawer")
  expect(() => checkBindings([...catalog,...catalog],false)).toThrow("purchasing.Order")
  const order = catalog.find((a:{artifactId:string}) => a.artifactId === "purchasing.Order.entity").payload.extensions["norn.v2/1.0.0"]
  const filter = order.views.find((v:{viewId:string}) => v.viewId === "purchasing.outstanding").filter.program.body
  const predicate = filter.lets.find((step:{id:number}) => step.id === filter.result).op
  predicate.fun = "gt"
  expect(() => checkBindings(catalog,false)).toThrow("outstanding.filter")
  predicate.fun = "lt"
  order.object.scope.pop()
  expect(() => checkBindings(catalog,false)).toThrow("purchasing.Order")
  order.object.scope.push("environment")
  order.object.properties.amount.markings = ["restricted"]
  expect(() => checkBindings(catalog,false)).toThrow("amount")
  delete order.object.properties.amount.markings
  order.views.find((v:{viewId:string}) => v.viewId === "purchasing.balances").select[0].value.fun = "count"
  expect(() => checkBindings(catalog,false)).toThrow("balances.total")
})

test("catalog checks the merged source, saves atomically and refuses altered projections on reopen", () => {
  const tmp = mkdtempSync(join(tmpdir(),"screen-db-"))
  const file = join(tmp,"catalog.sqlite")
  let db = catalog(file)
  try {
    expect(db.apply(original,0).revision).toBe(1)
    expect(db.apply(original,1).revision).toBe(1)
    expect(() => db.apply(original,0)).toThrow("Revision conflict")
    expect(() => db.apply(original,Number.MAX_SAFE_INTEGER+1)).toThrow("Invalid expected revision")
    expect(db.apply(original.replace('"Collections"','"Cash position"'),1).revision).toBe(2)
    expect(db.apply(original.replace('"due"','"received"'),1,true).revision).toBe(3)
    const result = db.verify()[0]
    expect(result.recorded).toBe(true)
    expect(result.admission.facts).toMatchObject({base:1,parent:2,revision:3,mode:"merge"})
    expect(result.admission.receipt).toMatch(/^sha256:[a-f0-9]{64}$/)
    expect(db.source("collections")).toContain("Cash position")
    expect(() => db.apply(original.replace('review()','fetch("https://example.org")'),3)).toThrow()
    db.close()
    db = catalog(file)
    expect(db.list()[0]).toMatchObject({title:"Cash position",revision:3})
    expect(db.list()[0].blocks[0].keys).toEqual(["received","unpaid"])
    const raw = new Database(file)
    try { raw.run("UPDATE screens SET body=replace(body,'Cash position','Forged')") } finally { raw.close() }
    expect(() => db.list()).toThrow("source and projection disagree")
  } finally { db.close(); rmSync(tmp,{recursive:true,force:true}) }
})

test("a second writer updates the open stream and a refused edit keeps the prior revision", async () => {
  const tmp = mkdtempSync(join(tmpdir(),"screen-stream-"))
  const file = join(tmp,"catalog.sqlite")
  const browser = catalog(file)
  const writer = catalog(file)
  const reader = changes(file,browser.list,new EventTarget()).getReader()
  const read = async () => {
    const data = new TextDecoder().decode((await reader.read()).value)
    expect(data.startsWith("data: ")).toBe(true)
    return JSON.parse(data.slice(6))
  }
  try {
    expect(await read()).toEqual([])
    writer.apply(original,0)
    expect((await read())[0]).toMatchObject({id:"collections",revision:1})
    expect(() => writer.apply(original.replace('"due"','"orders"'),1)).toThrow()
    expect(browser.list()[0].revision).toBe(1)
    writer.apply(original.replace('"Collections"','"Receivables"'),1)
    expect((await read())[0]).toMatchObject({title:"Receivables",revision:2})
  } finally {
    await reader.cancel()
    writer.close()
    browser.close()
    rmSync(tmp,{recursive:true,force:true})
  }
},10000)

test("only bounded, single-segment deep links receive the application shell", () => {
  for (const path of ["/","/studio","/studio/Knowledge%20graph","/operations/Orders","/orders/ORD-123","/dashboards/cash-desk"])
    expect(previewRoute(path)).toBe(true)
  for (const path of ["/studio/../.gen","/dashboards/","/orders/x","/studio/%2F","/operations/example.js","/dashboards/"+"x".repeat(41)])
    expect(previewRoute(path)).toBe(false)
})
