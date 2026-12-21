import { modelScreens } from "./sweep-model.ts"
import { actionScreen } from "./sweep-actions.ts"
import { journeys, leaveSample } from "./sweep-journeys.ts"
import { previewStates } from "./sweep-states.ts"
import { sampleOrders } from "../exact/samples.ts"
import { provenanceWeave } from "../exact/provenance-weave.ts"
import { sampleNames, workRoutes } from "./sweep-work.ts"
import { workspaceNavigation } from "../exact/navigation.ts"
import { present } from "../exact/screens.ts"
import { shellDefinition } from "./shell-admission.ts"
import type { SweepConfig, Screen } from "./sweep.ts"

export function studio(url:string): SweepConfig {
  const names = [...Object.values(sampleNames),...sampleOrders.map(order => order.customer)]
  const initials = names.map(name => name.split(" ").map(part => part[0]).join("").toUpperCase())
  return {
    url,
    journeys,
    budget:"sweep-budget.json",
    findingsBudget:"sweep-findings.json",
    chromeBudget:"sweep-chrome.json",
    fixtureText:[...names,...initials,"GN","GS","CURR","EN","AR","ES","FR","F",
      ...provenanceWeave("","","").fields.filter(field => field.matched).map(field => field.value)],
    leave:leaveSample,
    breakpoints:[819,820,1019,1020],
    async configure(page,locale,theme) {
      const main = page.locator('[data-testid^="rail-"]:visible,[data-testid="switch-spaces"]:visible').first()
      await main.waitFor()
      const expected = locale === "ar" ? "rtl" : "ltr"
      const appearance = () => main.evaluate(el => [getComputedStyle(el).direction,getComputedStyle(el).colorScheme])
      const [dir,color] = await appearance()
      if (dir !== expected || color !== theme) {
        const mobile = page.viewportSize()!.width < 820
        if (mobile) await page.getByTestId("switch-spaces").click()
        await page.locator(mobile ? '[data-testid="compact-settings"]:visible' : '[data-testid^="preferences-"]:visible').click()
        await page.getByTestId("theme-"+theme).click()
        await page.getByTestId("language-"+locale).click()
        await page.keyboard.press("Escape")
        if (await page.getByTestId("close-spaces").isVisible()) await page.getByTestId("close-spaces").click()
        const actual = await appearance()
        if (actual[0] !== expected || actual[1] !== theme) throw Error("Unexpected presentation: "+actual.join(" "))
      }
    },
    async routes(browser,errors) {
      const {spaces} = shellDefinition()
      const drafts = present(await (await fetch(url + "__norn/screens")).json()).map(item => item.page)
      const preview = spaces.flatMap(space => {
        const menu = workspaceNavigation(spaces,space.id,true,{})
        const pages = menu.pages.flatMap(item => item.owner === "dashboards" && drafts.length ? drafts : [item])
        return pages.map((item): Screen => ({
          role:"preview", route:space.id + "/" + item.id, state:"default",
          async enter(page) {
            await page.goto(url,{waitUntil:"domcontentloaded"})
            await page.getByTestId("order-ORD-1045").filter({visible:true}).waitFor({timeout:30000})
          },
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
            await page.getByTestId("loading-rows").filter({visible:true}).first().waitFor({state:"hidden"})
          },
        }))
      })
      const dashboards = preview.find(screen => screen.route.endsWith("/Dashboards"))
      if (dashboards) preview.push({
        ...dashboards,state:"loading",
        async enter(page) {
          await page.emulateMedia({reducedMotion:"reduce"})
          await page.route(url+"__norn/screens?stream=1",() => {})
          await page.goto(url,{waitUntil:"domcontentloaded"})
        },
        ready:page => page.getByTestId("loading-rows").filter({visible:true}).first().waitFor(),
      })
      return [...preview,...previewStates(url),...await workRoutes(browser,errors),...modelScreens,actionScreen]
    },
  }
}
