import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { Page } from "playwright-core"
import { webTools } from "./web-tools.ts"

type WebTool = {
  name:string
  execute(input:Record<string,string|number>):Promise<{outcome:string; value:string|null}>
}
declare global { interface Window { studioTools:Map<string,WebTool> } }

export async function registerBrowserProbe(page:Page) {
  await page.addInitScript(() => {
    const tools = new Map<string,WebTool>()
    Object.defineProperty(window,"studioTools",{value:tools})
    Object.defineProperty(document,"modelContext",{value:{
      registerTool(tool:WebTool,{signal}:{signal:AbortSignal}) {
        if (tools.has(tool.name)) throw Error("Duplicate WebMCP tool")
        tools.set(tool.name,tool)
        signal.addEventListener("abort",() => tools.delete(tool.name),{once:true})
      },
    }})
  })
}

export async function checkBrowserTools(page:Page,pack:boolean) {
  const expected = Object.keys(webTools(pack)).sort()
  await page.waitForFunction(names => names.every(name => window.studioTools.has(name)),expected)
  const names = await page.evaluate(() => Array.from(window.studioTools.keys()).sort())
  assert.deepEqual(names,expected)
  const call = (name:string,input:Record<string,string|number> = {}) => page.evaluate(
    ({name,input}) => window.studioTools.get(name)!.execute(input),{name,input})
  const pages = await call("norn_pages")
  assert.equal(pages.outcome,"ok")
  assert.match(pages.value ?? "",/Objects \(ontology\)/)
  const metrics = await call("norn_order_metrics")
  assert.equal(metrics.outcome,"ok")
  assert.match(metrics.value ?? "",/Local sample.*USD.*\$172,100/)
  assert.equal((await call("norn_open_page",{destination:"/api/me"})).outcome,"failed")
  if (!pack) return
  const source = readFileSync(join(import.meta.dir,"../exact/receivables.screen.ts"),"utf8")
  const proposal = await call("norn_preview_page",{source,revision:0})
  assert.equal(proposal.outcome,"ok")
  assert.equal(proposal.value,"dashboard-receivables")
  const destination = proposal.value
  await page.getByTestId("page-operations-dashboard-receivables").waitFor()
  const layout = await call("norn_dashboard",{destination})
  assert.match(layout.value ?? "",/metrics received, due, unpaid/)
  assert.equal((await call("norn_open_page",{destination})).outcome,"ok")
  await page.getByTestId("save-page").click()
  await page.getByTestId("save-page").waitFor({state:"detached"})
  await page.reload()
  await page.getByTestId("screen-revision-1").waitFor()
  await page.getByRole("heading",{name:"Receivables",exact:true}).waitFor()
}
