import type { Page } from "playwright-core"

export type Pin = { id:string; home:string }

const phone = (page:Page) => page.viewportSize()!.width < 820

export const shown = (page:Page,id:string) => page.getByTestId(id).filter({visible:true}).first()

export async function openOverview(page:Page) {
  if (!await shown(page,"mobile-overview").isVisible()) await shown(page,"switch-spaces").click()
  await shown(page,"mobile-overview").waitFor()
}

export async function currentSpace(page:Page) {
  const rail = page.locator('[data-testid^="rail-"]:visible').first()
  return (await rail.getAttribute("data-testid"))!.slice(5)
}

export async function spaceTarget(page:Page,space:string) {
  if (phone(page)) {
    await openOverview(page)
    return shown(page,"space-open-"+space)
  }
  return shown(page,"space-"+await currentSpace(page)+"-"+space)
}

export async function appTarget(page:Page,app:string) {
  if (phone(page)) {
    await openOverview(page)
    return shown(page,"open-app-"+app)
  }
  return shown(page,"app-"+await currentSpace(page)+"-"+app)
}

export async function pageTarget(page:Page,space:string,id:string,pin:Pin) {
  if (phone(page)) await openOverview(page)
  const scope = phone(page) ? "open" : space
  const row = shown(page,"page-"+scope+"-"+id), app = await appTarget(page,pin.id)
  if (await row.isVisible() || !await app.isVisible()) return row
  if (pin.home === id) return app
  await app.click()
  if (phone(page)) {
    await page.getByTestId("mobile-overview").waitFor({state:"hidden"})
    await openOverview(page)
  }
  await row.waitFor()
  return row
}
