import { modelScreens } from "./sweep-model.ts"
import { actionScreen } from "./sweep-actions.ts"
import { journeys, leaveSample } from "./sweep-journeys.ts"
import { previewStates } from "./sweep-states.ts"
import { pageTarget, shown, spaceTarget } from "./sweep-shell.ts"
import { workRoutes } from "./sweep-work.ts"
import { workspaceNavigation } from "../exact/navigation.ts"
import { present } from "../exact/screens.ts"
import { shellDefinition } from "./shell-admission.ts"
import type { SweepConfig, Screen } from "./sweep.ts"

export function studio(url:string): SweepConfig {
  return {
    url,
    journeys,
    budget:"sweep-budget.json",
    noise:"sweep-noise.json",
    findingsBudget:"sweep-findings.json",
    chromeBudget:"sweep-chrome.json",
    localeBudget:"sweep-locale.json",
    leave:leaveSample,
    breakpoints:[819,820,1019,1020],
    async configure(page,locale,theme) {
      const main = page.locator('[data-testid^="rail-"]:visible,[data-testid="switch-spaces"]:visible').first()
      await main.waitFor()
      if (locale === "ar" && !await page.locator("[data-sweep-text]").count())
        throw Error("Build Studio with EXACT_SWEEP_BINDINGS=1 before measuring Arabic chrome")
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
            const pin = menu.pins.find(pin => pin.id === item.owner)!
            const start = shown(page,page.viewportSize()!.width < 820 ? "mobile-"+space.id : "rail-"+space.id)
            const there = page.viewportSize()!.width < 820 ? await start.getAttribute("aria-current") === "true" : await start.isVisible()
            if (!there) await (await spaceTarget(page,space.id)).click()
            return pageTarget(page,space.id,item.id,pin)
          },
          async ready(page) {
            await (page.viewportSize()!.width < 820 ? shown(page,"page-title-"+item.id)
              : shown(page,"page-"+space.id+"-"+item.id).and(page.locator('[aria-current="page"]'))).waitFor()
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
