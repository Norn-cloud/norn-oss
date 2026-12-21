import { join } from "node:path"
import { runOperationsHost } from "./operations-host.ts"
import { admitWorkPage } from "./work-admission.ts"
import { installedAdapters, workModule } from "./work-sources.ts"
import { load } from "./screen-admission.ts"
import { workSession } from "../exact/work-session.ts"
import { adapters } from "../exact/operations.ts"
import type { Browser, Page } from "playwright-core"
import type { Screen } from "./sweep.ts"
import { studioNavigation, workNavigation } from "../exact/workspace-navigation.ts"
import { enterBuilder, enterWork, leaveSample } from "./sweep-journeys.ts"

const visible = (page:Page,id:string) => page.getByTestId(id).filter({visible:true})

export async function workRoutes(browser:Browser,errors:string[]) {
  const routes:Screen[] = []
  for (const role of ["collector","reviewer","builder"]) {
    const builder = role === "builder"
    const enter = builder ? enterBuilder : (page:Page) => enterWork(page,role === "collector" ? "sam" : "kim")
    const probe = await browser.newPage()
    probe.setDefaultTimeout(12000)
    try {
      await enter(probe)
      const origin = new URL(probe.url()).origin
      const profile = await (await probe.request.get(origin + "/api/me",{headers:{"x-norn-session-projection":"1"}})).json()
      const menu = builder ? studioNavigation((await (await probe.request.get(origin + "/api/studio?app=&section=&item=",{
        headers:{"x-norn-session":profile.sessionPin},
      })).json()).tools) : workNavigation(workSession(profile,adapters).pages.map(({id,title,accent}:{id:string,title:string,accent:string}) =>
        ({id,title,accent,space:"Finance",icon:"list"})),false).workspaces[0]!
      for (const item of menu.pages) {
        const inbox = item.id === "@inbox"
        routes.push({
          role,route:(builder ? "designer/" : "work/")+item.id,state:"default",enter,
          async prepare(page) {
            if (page.viewportSize()!.width < 820) {
              await visible(page,"switch-spaces").click()
              if (inbox) return page.getByRole("button",{name:"My work",exact:true}).filter({visible:true}).first()
              return visible(page,"shortcut-"+item.id)
            }
            const rail = page.locator('[data-testid^="rail-"]:visible').first()
            const active = (await rail.getAttribute("data-testid"))!.slice(5)
            if (inbox) return visible(page,"space-"+active+"-inbox")
            const section = visible(page,"studio-section-"+item.id)
            if (builder && await section.isVisible()) return section
            const toggle = rail.locator('[aria-keyshortcuts="Mod+B"][aria-expanded=false]')
            if (await toggle.isVisible()) await toggle.click()
            const target = visible(page,"page-"+active+"-"+item.id)
            if (!await target.isVisible()) {
              const pin = visible(page,"pin-"+active+"-"+item.owner)
              if (menu.pins.find(p=>p.id===item.owner)?.home === item.id) return pin
              await pin.click()
              if (builder) return section
            }
            return target
          },
          async ready(page) {
            const mobile = page.viewportSize()!.width < 820
            if (mobile) await visible(page,"mobile-"+item.id).and(page.locator('[aria-current="page"]')).waitFor()
            else if (builder) await visible(page,"studio-section-"+item.id).or(visible(page,"page-studio-"+item.id))
              .and(page.locator('[aria-current="page"]')).first().waitFor()
            else await visible(page,inbox ? "rail-inbox" : "work-refresh").waitFor()
            await page.getByTestId("work-loading").first().waitFor({state:"hidden"})
          },
        })
      }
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
      {id:"sam",name:"Sam",workspaceRoles:{practice:["collector","cashier"]}},
      {id:"kim",name:"Kim",workspaceRoles:{practice:["reviewer","supervisor"]}},
      {id:"alex",name:"Alex",workspaceRoles:{}},
    ],
    workspaces:[
      {id:"practice",name:"Beacon Foods",environmentId:"local",practice:true,sourcePaths},
      {id:"team",name:"New company",environmentId:"local",practice:true,sourcePaths:{},
        studio:{members:["sam","kim","alex"],authors:["alex"],publishers:["alex"],managers:["alex"]}},
    ],
  })
}
