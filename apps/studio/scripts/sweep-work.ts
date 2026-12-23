import { join } from "node:path"
import { runOperationsHost } from "./operations-host.ts"
import { admitWorkPage } from "./work-admission.ts"
import { installedAdapters, workModule } from "./work-sources.ts"
import { load } from "./screen-admission.ts"
import { withGenerated, workSession } from "../exact/work-session.ts"
import { adapters } from "../exact/operations.ts"
import type { Browser, Page } from "playwright-core"
import type { Screen } from "./sweep.ts"
import { builderMenu, currentSection, sectionTarget } from "./sweep-builder.ts"
import { workNavigation } from "../exact/workspace-navigation.ts"
import { checkAccess, checkOpenTabs, checkPersonSwitch, checkReturn, enterBuilder, enterWork, leaveSample, queueTarget } from "./sweep-journeys.ts"

const visible = (page:Page,id:string) => page.getByTestId(id).filter({visible:true})

export async function workRoutes(browser:Browser,errors:string[]) {
  const routes:Screen[] = []
  const people = await browser.newPage()
  people.setDefaultTimeout(12000)
  try { await checkPersonSwitch(people) }
  catch (error) { errors.push("Switching person failed: " + error) }
  finally {
    try { await leaveSample(people) }
    finally { await people.close() }
  }
  const tabs = await browser.newContext()
  try { await checkOpenTabs(tabs) }
  catch (error) { errors.push("Signing out left another tab open: " + error) }
  finally { await tabs.close() }
  const access = await browser.newContext()
  try { await checkAccess(access) }
  catch (error) { errors.push("Stopped access left the page open: " + error) }
  finally { await access.close() }
  const back = await browser.newContext()
  try { await checkReturn(back) }
  catch (error) { errors.push("The page was not checked after a return: " + error) }
  finally { await back.close() }
  for (const role of ["collector","reviewer","builder"]) {
    const builder = role === "builder"
    const enter = builder ? enterBuilder : (page:Page) => enterWork(page,role === "collector" ? "sam" : "kim")
    const probe = await browser.newPage()
    probe.setDefaultTimeout(12000)
    try {
      await enter(probe)
      const origin = new URL(probe.url()).origin
      const profile = await (await probe.request.get(origin + "/api/me",{headers:{"x-norn-session-projection":"1"}})).json()
      const active = builder ? undefined : await withGenerated(async (path,init) => {
        const response = await probe.request.fetch(origin+path,{method:init.method,headers:init.headers as Record<string,string>})
        return new Response(await response.body(),{status:response.status(),headers:response.headers()})
      },workSession(profile,adapters))
      const generated = new Map(active?.generatedApps?.map(app => [app.id,app]))
      const menu = !active ? await builderMenu(probe) : workNavigation(active.pages.map(({id,title,accent}) =>
        ({id,title,accent,app:generated.get(id)?.app ?? "desk-finance",icon:generated.get(id)?.icon ?? "list"})),
        {spaces:[],apps:[...active.apps,{id:"desk-finance",label:"Finance",icon:"" as const,space:""}].map(app => ({...app,space:"work"}))},false).workspaces[0]!
      const cold:Screen[] = []
      for (const item of menu.pages) {
        const inbox = item.id === "@inbox"
        const screen:Screen = {
          role,route:(builder ? "designer/" : "work/")+item.id,state:"default",enter,
          async prepare(page) {
            return builder ? sectionTarget(page,item.id,menu) : queueTarget(page,item.id)
          },
          async ready(page) {
            if (builder) {
              await currentSection(page,item.id).waitFor()
              await page.getByTestId("studio-loading").waitFor({state:"hidden"})
            } else await visible(page,inbox ? "inbox-refresh" : "work-more").waitFor()
            await page.getByTestId("work-loading").first().waitFor({state:"hidden"})
          },
        }
        routes.push(screen)
        if (!builder && !inbox) cold.push({...screen,state:"cold",cold:true})
      }
      routes.push(...cold)
    } catch (error) {
      console.error(role, "discovery failed",error, (await probe.locator("body").innerText()).slice(0,480))
      errors.push(role + " route discovery failed: " + error)
    } finally {
      try { await leaveSample(probe) }
      finally { await probe.close() }
    }
  }
  return routes
}

export async function startDemo(home:string) {
  const definitions = join(import.meta.dir,"../exact")
  const installed = installedAdapters(definitions)
  const pages = installed.map(app => admitWorkPage(definitions,app).projection)
  const sourcePaths = Object.fromEntries(installed.map(app =>
    [app.namespace,workModule(definitions,app.id,app).domainPath]))
  const revision = load(definitions,"pack").receipt
  return runOperationsHost({
    home,definitions,assets:join(process.env.EXACT_PREVIEW_HOME!,"sweep-work"),
    pages:() => pages,revision:() => revision,identity:{kind:"sample"},
    users:[
      {id:"sam",name:"Sam",note:"record",workspaceRoles:{practice:["collector","cashier"]}},
      {id:"kim",name:"Kim",note:"review",workspaceRoles:{practice:["reviewer","supervisor"]}},
      {id:"alex",name:"Alex",note:"build",workspaceRoles:{}},
    ],
    workspaces:[
      {id:"practice",name:"Juniper Foods",environmentId:"local",practice:true,sourcePaths},
      {id:"team",name:"New company",environmentId:"local",practice:true,sourcePaths:{},
        studio:{members:["sam","kim","alex"],authors:["alex"],publishers:["alex"],managers:["alex"]}},
    ],
  })
}
