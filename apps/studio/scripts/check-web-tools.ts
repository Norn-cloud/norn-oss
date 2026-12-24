import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { Page } from "playwright-core"
import { agentDefinition } from "./agent-admission.ts"

type BrowserTool = { name:string }
type ModelContext = {
  getTools():Promise<BrowserTool[]>
  executeTool(tool:BrowserTool,input?:Record<string,string|number>):Promise<unknown>
}
type DocumentWithModelContext = Document & { modelContext?:ModelContext }

async function names(page:Page) {
  return page.evaluate(async () => {
    const context = (document as DocumentWithModelContext).modelContext
    if (!context) throw Error("WebMCP modelContext is unavailable")
    return (await context.getTools()).map(tool => tool.name).sort()
  })
}

async function invoke(page:Page,name:string,input:Record<string,string|number> = {}) {
  return page.evaluate(async ({name,input}) => {
    const context = (document as DocumentWithModelContext).modelContext
    if (!context) throw Error("WebMCP modelContext is unavailable")
    const tool = (await context.getTools()).find(candidate => candidate.name === name)
    if (!tool) throw Error("WebMCP tool is unavailable: " + name)
    try { return {ok:true,value:await context.executeTool(tool,input)} }
    catch (error) { return {ok:false,error:String(error)} }
  },{name,input})
}

function valueText(value:unknown) { return JSON.stringify(value) }

export async function checkBrowserTools(page:Page,pack:boolean) {
  const expected = agentDefinition().tools.filter(t => (pack || !t.preview_only) && t.source !== "ontology" && t.source !== "board").map(t => t.name).sort()
  await page.waitForFunction(async names => {
    const context = (document as DocumentWithModelContext).modelContext
    if (!context) return false
    const available = await context.getTools()
    return names.every(name => available.some(tool => tool.name === name))
  },expected)
  assert.deepEqual(await names(page),expected)

  const pages = await invoke(page,"norn_pages")
  assert.equal(pages.ok,true,valueText(pages))
  assert.match(valueText(pages.value),/Ontology \(ontology\)/)
  const metrics = await invoke(page,"norn_order_metrics")
  assert.equal(metrics.ok,true,valueText(metrics))
  assert.match(valueText(metrics.value),/Local sample.*USD.*\$172,100/)
  const before = await page.evaluate(() => location.pathname)
  const denied = await invoke(page,"norn_open_page",{destination:"/api/me"})
  assert.ok(!denied.ok || /unknown page|invalid|failed|refused|not available/i.test(valueText(denied.value)),valueText(denied))
  assert.equal(await page.evaluate(() => location.pathname),before)

  await page.getByRole("button",{name:"Settings",exact:true}).first().click()
  await page.getByRole("dialog",{name:"Settings"}).waitFor()
  await page.waitForFunction(async () => {
    const context = (document as DocumentWithModelContext).modelContext
    return !!context && (await context.getTools()).length === 0
  })
  await page.getByRole("button",{name:"Close settings",exact:true}).click()
  await page.waitForFunction(async names => {
    const context = (document as DocumentWithModelContext).modelContext
    if (!context) return false
    const available = await context.getTools()
    return names.every(name => available.some(tool => tool.name === name))
  },expected)

  const openedOntology = await invoke(page,"norn_open_page",{destination:"Ontology"})
  assert.equal(openedOntology.ok,true)
  await page.waitForFunction(async () => {
    const context = (document as DocumentWithModelContext).modelContext
    return !!context && (await context.getTools()).some(t => t.name === "norn_type_detail")
  })
  const search = await invoke(page,"norn_search_types",{query:"order"})
  assert.match(valueText(search.value),/Order/)
  const detail = await invoke(page,"norn_type_detail",{type:"Order"})
  assert.match(valueText(detail.value),/Order · [0-9]+ fields/)
  const missing = await invoke(page,"norn_type_detail",{type:"absent.Type"})
  assert.match(valueText(missing.value),/Unknown or unavailable type/)
  await invoke(page,"norn_open_page",{destination:"Overview"})
  await page.waitForFunction(async () => {
    const context = (document as DocumentWithModelContext).modelContext
    return !!context && !(await context.getTools()).some(t => t.name === "norn_type_detail")
  })
  if (!pack) return
  const source = readFileSync(join(import.meta.dir,"../exact/orders.screen.ts"),"utf8")
  const proposal = await invoke(page,"norn_preview_page",{source,revision:0})
  assert.equal(proposal.ok,true,valueText(proposal))
  assert.match(valueText(proposal.value),/dashboard-receivables/)
  const destination = "dashboard-receivables"
  await page.getByTestId("page-operations-dashboard-receivables").waitFor()
  const layout = await invoke(page,"norn_dashboard",{destination})
  assert.equal(layout.ok,true,valueText(layout))
  assert.match(valueText(layout.value),/metrics received, due, unpaid/)
  const opened = await invoke(page,"norn_open_page",{destination})
  assert.equal(opened.ok,true,valueText(opened))
  await page.getByTestId("save-page").click()
  await page.getByTestId("save-page").waitFor({state:"detached"})
  await page.reload()
  await page.getByTestId("screen-revision-1").waitFor()
  await page.getByRole("heading",{name:"Receivables",exact:true}).waitFor()
}
