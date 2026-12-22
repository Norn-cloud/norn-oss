import type { Page } from "playwright-core"
import { studioNavigation } from "../exact/studio-navigation.ts"

const visible = (page:Page,id:string) => page.getByTestId(id).filter({visible:true}).first()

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
  const active = page.locator('[aria-current="page"]:visible,[aria-selected="true"]:visible')
  return page.getByTestId("studio-section-"+id).or(page.getByTestId("mobile-"+id))
    .or(page.getByTestId("page-studio-"+id)).and(active).first()
}

export async function sectionTarget(page:Page,id:string,menu:ReturnType<typeof studioNavigation>) {
  const pin = menu.pins.find(item => item.pageIds.includes(id))
  if (!pin) throw Error("No available Studio section "+id)
  if (page.viewportSize()!.width < 820) {
    if (!await visible(page,"mobile-overview").isVisible()) await visible(page,"switch-spaces").click()
    return visible(page,"shortcut-"+id)
  }
  const section = page.getByTestId("studio-section-"+id).or(page.getByTestId("page-studio-"+id)).filter({visible:true}).first()
  if (await section.isVisible()) return section
  const home = visible(page,"pin-studio-"+pin.id)
  if (pin.home === id) return home
  if (await home.getAttribute("aria-current") === "false") await home.click()
  return section
}

export async function openStudioSection(page:Page,id:string) {
  const active = currentSection(page,id)
  if (await active.isVisible()) return
  const target = await sectionTarget(page,id,await builderMenu(page))
  await target.click()
  await active.waitFor()
  await page.getByTestId("studio-loading").waitFor({state:"hidden"})
}
