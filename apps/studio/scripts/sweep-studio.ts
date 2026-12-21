import { workspaceNavigation } from "../exact/navigation.ts"
import { present } from "../exact/screens.ts"
import { shellDefinition } from "./shell-admission.ts"
import type { SweepConfig, Screen } from "./sweep.ts"

export function studio(url:string): SweepConfig {
  return {
    url,
    async routes() {
      const {spaces} = shellDefinition()
      const drafts = present(await (await fetch(url + "__norn/screens")).json()).map(item => item.page)
      return spaces.flatMap(space => {
        const menu = workspaceNavigation(spaces,space.id,true,{})
        const pages = menu.pages.flatMap(item => item.owner === "dashboards" && drafts.length ? drafts : [item])
        return pages.map((item): Screen => ({
          role:"preview", route:space.id + "/" + item.id, state:"default",
          async prepare(page) {
            const mobile = page.viewportSize()!.width < 820
            const visible = (id:string) => page.getByTestId(id).filter({visible:true})
            if (mobile) {
              await visible("switch-spaces").click()
              const tab = visible("tab-" + space.id)
              if (await tab.getAttribute("aria-selected") !== "true") {
                await tab.click()
                await visible("switch-spaces").click()
              }
              return visible("shortcut-" + item.id)
            }
            const rail = page.locator('[data-testid^="rail-"]:visible').first()
            const active = (await rail.getAttribute("data-testid"))!.slice(5)
            if (active !== space.id) await visible("space-" + active + "-" + space.id).click()
            const target = visible("page-" + space.id + "-" + item.id)
            if (!await target.isVisible()) return visible("pin-" + space.id + "-" + item.owner)
            return target
          },
          async ready(page) {
            const id = page.viewportSize()!.width < 820 ? "mobile-" + item.id : "page-" + space.id + "-" + item.id
            await page.getByTestId(id).and(page.locator('[aria-current="page"]:visible')).waitFor()
          },
        }))
      })
    },
  }
}
