import type { Page } from "playwright-core"
import type { StudioPanel } from "../exact/studio-view.ts"
import type { Screen } from "./sweep.ts"
import { enterBuilder } from "./sweep-journeys.ts"
import { publicTarget } from "./check-studio-rebuild.ts"
import { edit as change, route, valueType, type Controls } from "./rebuild/controls.ts"
import { describe } from "./rebuild/describe.ts"

const visible = (page:Page,id:string) => page.getByTestId(id).filter({visible:true}).first()
const space = "viewtrial"
const report = space+"/report/overview"

async function seed(page:Page) {
  const origin = new URL(page.url()).origin
  const profile = await (await page.request.get(origin+"/api/me")).json()
  const headers = {origin,"sec-fetch-site":"same-origin","x-norn-session":profile.sessionPin}
  const url = (section:string,item:string,app:string) => origin+"/api/studio?"+new URLSearchParams({section,item,app})
  const ui:Controls = {
    async view(app,section,item) {
      const response = await page.request.get(url(section === "model" ? "ontology" : section,item,app),{headers})
      if (!response.ok()) throw Error(await response.text())
      const panel = await response.json() as StudioPanel
      return panel.section === "ontology" ? {...panel,section:"model"} : panel
    },
    async submit(panel,command,changes) {
      const input = {command,digest:panel.review,values:panel.fields.map(f => changes[f.key] ?? f.value)}
      const response = await page.request.post(url(panel.section === "model" ? "ontology" : panel.section,panel.item,panel.app),{headers,data:{stamp:panel.stamp,input}})
      if (!response.ok()) throw Error(await response.text())
      return response.json()
    },
  }
  await seedReport(ui)
  await page.reload()
  await visible(page,"studio-editor").waitFor()
}

const edit = (ui:Controls,item:string,command:string,values:Record<string,string> = {}) =>
  change(ui,item,command,values).catch((error:unknown) => { throw Error(item+" · "+command+" · "+String(error)) })

export async function seedReport(ui:Controls) {
  const outline = (await ui.view("","model","")).rows
  if (outline.some(r => r.id === space) && (await ui.view("","model",space)).starters?.some(s => s.id === report)) return
  const {expected,scenarios} = await publicTarget()
  const brief = describe(expected,scenarios)
  const owner = brief.find(c => c.kind === "view")!.owner
  const object = brief.find(c => c.kind === "object" && c.owner === owner)!
  const {name} = route(owner)
  const ns = space, base = ns+"/object/"+name
  if (!outline.some(r => r.id === ns))
    await edit(ui,"+","save",{namespace:ns,...object.domain})
  await edit(ui,ns+"/object/+","save",{name})
  for (const anchor of object.anchors ?? []) await edit(ui,base+"/implements/+","create",{interface:anchor})
  for (const field of brief.filter(c => c.kind === "field" && c.owner === owner && c.type)) {
    const item = await edit(ui,base+"/field/+","add",{name:field.key,kind:field.type!.kind})
    await valueType(ui,await edit(ui,item,"type"),field.type!)
  }
  const view = brief.find(c => c.kind === "view")!.view!
  const id = await edit(ui,ns+"/view/+","save",{id:"request_totals",from:name,groupBy:view.groupBy.join(", ")})
  for (const column of view.columns) await edit(ui,id+"/column/+","save",{name:column.name,measure:column.measure,field:column.field})
  await edit(ui,id,"save",{orderBy:view.orderBy,limit:view.limit,max:view.max})
  await edit(ui,ns+"/metric/+","save",{id:"spend",measure:"request_totals/total",label:"Spend",unit:"EGP",grain:"none",freshness:"15"})
  const overview = await edit(ui,ns+"/report/+","save",{id:"overview",title:"Requests overview"})
  await edit(ui,overview+"/widget/+","save",{kind:"stat",source:"metric/spend",columns:"total"})
  await edit(ui,overview+"/widget/+","save",{kind:"chart",source:"view/request_totals",label:"currency",value:"total"})
  await edit(ui,overview+"/widget/+","save",{kind:"table",source:"view/request_totals"})
  await edit(ui,report,"preview")
}

export const viewScreen:Screen = {
  role:"builder",route:"designer/model",state:"report",
  async enter(page) {
    await enterBuilder(page)
    await seed(page)
  },
  async prepare(page) {
    if (page.viewportSize()!.width < 820) {
      await visible(page,"switch-spaces").click()
      await visible(page,"shortcut-model").click()
    } else {
      const rail = page.locator('[data-testid^="rail-"]:visible').first()
      const toggle = rail.locator('[aria-keyshortcuts="Mod+B"][aria-expanded=false]')
      if (await toggle.isVisible()) await toggle.click()
      const target = visible(page,"page-studio-model")
      if (!await target.isVisible()) await visible(page,"pin-studio-ontology").click()
      await target.click()
    }
    await visible(page,"studio-item-"+space).click()
    return visible(page,"studio-member-"+report)
  },
  async ready(page) {
    await visible(page,"view-results").waitFor()
  },
}
