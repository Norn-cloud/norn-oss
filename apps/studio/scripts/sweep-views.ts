import type { Page } from "playwright-core"
import type { StudioPanel } from "../exact/studio-view.ts"
import type { Screen } from "./sweep.ts"
import { enterBuilder } from "./sweep-journeys.ts"
import { publicTarget } from "./check-studio-rebuild.ts"
import { drive, edit, type Controls } from "./rebuild/controls.ts"
import { describe } from "./rebuild/describe.ts"

const visible = (page:Page,id:string) => page.getByTestId(id).filter({visible:true}).first()
const report = "purchasing/report/overview"

async function seed(page:Page) {
  const origin = new URL(page.url()).origin
  const profile = await (await page.request.get(origin+"/api/me")).json()
  const headers = {origin,"sec-fetch-site":"same-origin","x-norn-session":profile.sessionPin}
  const url = (section:string,item:string,app:string) => origin+"/api/studio?"+new URLSearchParams({section,item,app})
  const ui:Controls = {
    async view(app,section,item) {
      const response = await page.request.get(url(section,item,app),{headers})
      if (!response.ok()) throw Error(await response.text())
      return response.json() as Promise<StudioPanel>
    },
    async submit(panel,command,changes) {
      const input = {command,digest:panel.review,values:panel.fields.map(f => changes[f.key] ?? f.value)}
      const response = await page.request.post(url(panel.section,panel.item,panel.app),{headers,data:{stamp:panel.stamp,input}})
      if (!response.ok()) throw Error(await response.text())
      return response.json()
    },
  }
  if ((await ui.view("","model","purchasing")).starters?.some(s => s.id === report)) return
  const {expected,scenarios} = await publicTarget()
  const kinds = new Set(["object","field","key","numbering","link","view","aggregate"])
  await drive(ui,describe(expected,scenarios).filter(c => kinds.has(c.kind)),true)
  await edit(ui,"purchasing/metric/+","save",{id:"spend",measure:"request_totals/total",label:"Spend",unit:"EGP",grain:"none",freshness:"15"})
  const overview = await edit(ui,"purchasing/report/+","save",{id:"overview",title:"Requests overview"})
  await edit(ui,overview+"/widget/+","save",{kind:"stat",source:"metric/spend",columns:"total"})
  await edit(ui,overview+"/widget/+","save",{kind:"chart",source:"view/request_totals",label:"currency",value:"total"})
  await edit(ui,overview+"/widget/+","save",{kind:"table",source:"view/request_totals"})
  await edit(ui,report,"preview")
  await page.reload()
  await visible(page,"studio-editor").waitFor()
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
    await visible(page,"studio-item-purchasing").click()
    return visible(page,"studio-member-"+report)
  },
  async ready(page) {
    await visible(page,"view-results").waitFor()
  },
}
