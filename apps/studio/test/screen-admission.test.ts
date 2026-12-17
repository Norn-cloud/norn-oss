import { expect, test } from "bun:test"
import { Database } from "bun:sqlite"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { catalog, changes, compileSource, composeSource, previewRoute } from "../scripts/exact-ui.ts"
import { checkBindings, admission } from "../scripts/screen-admission.ts"
import { checkScreenChanges } from "../scripts/check-screen-changes.ts"

const dir = join(import.meta.dir,"../exact")
const original = readFileSync(join(dir,"collections.screen.ts"),"utf8")

test("native action checks consecutive revisions, stale merges, widths, bounds and denial", () => {
  expect(checkScreenChanges(dir)).toEqual({checked:354,accepted:81,refused:273})
},30000)

test("typed inputs and OpenUI reach the same native screen decision facts", () => {
  const rules = admission(dir)
  const code = 'root = Screen("collections","Collections","norn",[Metrics(["due","unpaid"]),Note("Start with open orders and check receipts before following up."),Table("orders","open"),Review()])'
  const facts = rules.check(compileSource(original)).facts
  expect(rules.check(compileSource(code)).facts).toEqual(facts)
  expect(rules.laws.byEnforcement.enforced).toBe(23)
  expect(facts.layout.map(block => block.kind)).toEqual(["row","note","orders","review"])
  expect(facts.collections).toBe(1)
  expect(facts.width).toBe(2)
  expect(() => rules.check(compileSource(code),{base:0,parent:1,revision:2,mode:"merge"})).toThrow("current_or_merged")
  expect(() => rules.check(compileSource(code),{base:1,parent:1,revision:3,mode:"apply"})).toThrow("one_revision")
})

test("the built-in composer produces typed source and native output preserves every choice", () => {
  const title = 'Cairo "Q4", مراجعة'
  const rules = admission(dir)
  for (const open of [false,true]) for (const chart of [false,true]) {
    const code = composeSource(title,open,chart)
    expect(code).toContain("export default Norn.page(")
    const plan = compileSource(code)
    const result = rules.check(plan)
    expect(result.projection).toEqual(plan)
    expect(result.facts.title).toBe(title)
    expect(result.facts.charts).toBe(Number(chart))
    expect(result.facts.layout.find(b => b.kind === "orders")?.filter).toBe(open ? "open" : "all")
  }
})

test("admission preserves column placement and all supported component types", () => {
  const plan = compileSource(`import { screen, row, columns, cashDesk, heading, note, orders, chart, review } from "./screens.ts"
    export default screen("workspace","Desk","emerald",
      cashDesk(), heading("Due"), columns(row("total","due"),note("Check")), chart(), orders("flagged"), review())`)
  const result = admission(dir).check(plan)
  expect(result.projection).toEqual(plan)
  expect(result.facts.layout.map(b => b.place)).toEqual(["single","single","left","right","single","single","single"])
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
    expect(db.list()).toEqual([])
    expect(() => db.verify()).toThrow("source and projection disagree")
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
  for (const path of ["/","/studio","/studio/Ontology","/studio/Objects","/studio/Knowledge%20graph","/operations/Orders","/orders/ORD-123","/dashboards/cash-desk"])
    expect(previewRoute(path)).toBe(true)
  for (const path of ["/studio/../.gen","/dashboards/","/orders/x","/studio/%2F","/operations/example.js","/dashboards/"+"x".repeat(41)])
    expect(previewRoute(path)).toBe(false)
})

test("failed snapshot persistence rolls back the projection and decision, stale decisions fail closed", () => {
  const tmp = mkdtempSync(join(tmpdir(),"screen-rollback-"))
  const file = join(tmp,"catalog.sqlite")
  const db = catalog(file)
  const raw = new Database(file)
  try {
    db.apply(original,0)
    const next = original.replace('"Collections"','"Cash position"')
    raw.exec("CREATE TRIGGER stop BEFORE INSERT ON screen_source BEGIN SELECT RAISE(ABORT,'storage failed'); END")
    expect(() => db.apply(next,1)).toThrow("storage failed")
    expect(db.list()[0]).toMatchObject({title:"Collections",revision:1})
    expect(db.verify()[0]).toMatchObject({recorded:true,policyChanged:false,revision:1})
    raw.exec("DROP TRIGGER stop")
    expect(db.apply(next,1).revision).toBe(2)
    const prior = raw.query("SELECT decision FROM screen_decision").get() as {decision:string}
    const changed = JSON.parse(prior.decision)
    changed.facts.layout[0].keys = ["received"]
    raw.run("UPDATE screen_decision SET decision=?",[JSON.stringify(changed)])
    expect(db.list()).toEqual([])
    expect(() => db.verify()).toThrow("Screen admission changed")
    raw.run("UPDATE screen_decision SET rev=1")
    expect(db.list()).toEqual([])
    expect(() => db.verify()).toThrow("decision revision mismatch")
    raw.run("UPDATE screen_decision SET rev=2,decision='null'")
    expect(db.list()).toEqual([])
    expect(() => db.verify()).toThrow("Invalid screen decision")
  } finally { raw.close(); db.close(); rmSync(tmp,{recursive:true,force:true}) }
})

test("an expired snapshot cannot be made mergeable by restoring its bytes", () => {
  const tmp = mkdtempSync(join(tmpdir(),"screen-history-"))
  const file = join(tmp,"catalog.sqlite")
  const db = catalog(file)
  const raw = new Database(file)
  try {
    const change = (i:number) => original.replace('"Collections"','"Collections '+i+'"')
    db.apply(change(1),0)
    raw.run("CREATE TEMP TABLE first_revision AS SELECT * FROM screen_source")
    for (let i=2;i<=33;i++) db.apply(change(i),i-1)
    expect(raw.query("SELECT min(rev) AS first,count(*) AS total FROM screen_source").get()).toEqual({first:2,total:32})
    raw.run("INSERT INTO screen_source SELECT * FROM first_revision")
    expect(() => db.apply(change(1),1,true)).toThrow("Revision conflict")
    expect(db.apply(change(2).replace('"due"','"received"'),2,true).revision).toBe(34)
    expect(db.list()[0]).toMatchObject({title:"Collections 33",revision:34})
  } finally { raw.close(); db.close(); rmSync(tmp,{recursive:true,force:true}) }
},30000)

test("replacing the active policy invalidates previously rendered catalog entries", () => {
  let active = admission(dir)
  const db = catalog(":memory:",() => active)
  try {
    db.apply(original,0)
    expect(db.list()).toHaveLength(1)
    active = {...active,check:() => { throw Error("Rejected by next generation") }}
    expect(db.list()).toEqual([])
    expect(() => db.verify()).toThrow("Rejected by next generation")
    expect(() => db.apply(original.replace('"Collections"','"Cash position"'),1)).toThrow("Rejected by next generation")
  } finally { db.close() }
})

test("one incompatible screen is quarantined and recovered without blocking its neighbors", () => {
  const tmp = mkdtempSync(join(tmpdir(),"screen-isolation-"))
  const file = join(tmp,"catalog.sqlite")
  const db = catalog(file)
  const raw = new Database(file)
  try {
    const other = original.replace('"collections"','"other"')
    db.apply(original,0)
    db.apply(other,0)
    raw.run("UPDATE screens SET body='invalid' WHERE id='collections'")
    expect(db.list().map(row => row.id)).toEqual(["other"])
    expect(db.report()[0]).toEqual({id:"collections",revision:1,unavailable:true})
    expect(() => db.verify()).toThrow("projection disagree")
    expect(() => db.source("collections")).toThrow()
    expect(() => db.apply(original,1)).toThrow()
    const edited = other.replace("  row(","    row(")
    expect(db.apply(edited,1).revision).toBe(2)
    expect(db.source("other")).toBe(edited)
    expect(db.apply(edited,2).revision).toBe(2)
    expect(() => db.recover(other,2)).toThrow("already available")
    expect(() => db.recover(original,2)).toThrow("current revision")
    expect(() => db.recover(original.replace('"due"','"secret"'),1)).toThrow()
    expect(db.recover(original,1).revision).toBe(2)
    expect(() => db.apply(original,1,true)).toThrow("Revision conflict")
    expect(db.verify().length).toBe(2)
  } finally { raw.close(); db.close(); rmSync(tmp,{recursive:true,force:true}) }
},15000)

test("a second writer cannot take a draft's name or reserved slot and failed saves roll back", () => {
  const tmp = mkdtempSync(join(tmpdir(),"screen-slot-"))
  const file = join(tmp,"catalog.sqlite")
  const preview = catalog(file), writer = catalog(file)
  try {
    preview.reserve("collections","first")
    expect(() => writer.apply(original,0)).toThrow("reserved")
    preview.finish("collections","first")
    preview.reserve("collections","second")
    for (let i=0;i<23;i++) preview.reserve("board-"+i,"slot-"+i)
    expect(() => writer.apply(original.replace('"collections"','"other"'),0)).toThrow("limit reached")
    expect(() => preview.finish("collections","first",original)).toThrow("Page changed")
    expect(() => preview.finish("collections","second",original.replace('"due"','"secret"'))).toThrow()
    expect(() => writer.apply(original,0)).toThrow("reserved")
    preview.finish("collections","second",original)
    expect(writer.source("collections")).toBe(original)
    preview.finish("board-0","slot-0")
    expect(writer.apply(original.replace('"collections"','"other"'),0).revision).toBe(1)
  } finally { writer.close(); preview.close(); rmSync(tmp,{recursive:true,force:true}) }
},15000)
