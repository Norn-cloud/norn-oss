import type { Page } from "playwright-core"
import { studioNavigation } from "../exact/studio-navigation.ts"
import { pageTarget, shown } from "./sweep-shell.ts"

export async function builderMenu(page:Page) {
  const origin = new URL(page.url()).origin
  const profile = await (await page.request.get(origin + "/api/me")).json()
  const response = await page.request.get(origin + "/api/studio?app=&section=&item=",{
    headers:{"x-norn-session":profile.sessionPin},
  })
  if (!response.ok()) throw Error("Cannot read Studio navigation: "+response.status())
  return studioNavigation((await response.json()).tools)
}

export function currentSection(page:Page,id:string) {
  return shown(page,"page-title-"+id)
}

export async function sectionTarget(page:Page,id:string,menu:ReturnType<typeof studioNavigation>) {
  const pin = menu.pins.find(item => item.pageIds.includes(id))
  if (!pin) throw Error("No available Studio section "+id)
  return pageTarget(page,"studio",id,pin)
}

export async function openStudioSection(page:Page,id:string) {
  const active = currentSection(page,id)
  if (await active.isVisible()) return
  const target = await sectionTarget(page,id,await builderMenu(page))
  await target.click()
  await active.waitFor()
  await page.getByTestId("studio-loading").waitFor({state:"hidden"})
}
