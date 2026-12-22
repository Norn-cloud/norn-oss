import type { Page } from "playwright-core"
import type { Screen } from "./sweep.ts"

const visible = (page:Page,id:string) => page.getByTestId(id).filter({visible:true})

export function previewStates(url:string):Screen[] {
  const role = "preview"
  const enter = async (page:Page) => {
    await page.goto(url)
    await visible(page,"order-ORD-1045").waitFor()
  }
  return [
    {role,route:"workspace",state:"settings",enter,
      async prepare(page) {
        if (page.viewportSize()!.width >= 820) return visible(page,"preferences-operations")
        await visible(page,"switch-spaces").click()
        return visible(page,"compact-settings")
      },
      ready:page => visible(page,"theme").waitFor()},
    {role,route:"workspace",state:"overlay",enter,
      async prepare(page) {
        return page.viewportSize()!.width < 820 ? visible(page,"switch-spaces") : visible(page,"search-shell-operations").getByRole("textbox")
      },
      async ready(page) {
        if (page.viewportSize()!.width < 820) return visible(page,"mobile-overview").waitFor()
        await page.keyboard.insertText("stu")
        await visible(page,"space-operations-studio").waitFor()
      }},
    {role,route:"operations/Overview",state:"empty-long-ar",enter,
      async prepare(page) {
        return visible(page,"order-search")
      },
      async ready(page) {
        await page.keyboard.insertText("مراجعة الحوالات المصرفية المعلقة والتحقق من جميع المستندات المطلوبة قبل اعتمادها")
        await visible(page,"empty-orders").waitFor()
      }},
    ...["pending","refusal","failure","replay"].map((state):Screen => ({
      role,route:"orders/ORD-1045",state,enter,
      async prepare(page) {
        await visible(page,"order-ORD-1045").click()
        await visible(page,"flag").waitFor()
        await page.route(url+"__norn/purchasing",async route => {
          if (route.request().method() !== "POST") return route.continue()
          if (state === "pending") return
          if (state === "failure") return route.abort()
          if (state === "refusal") return route.fulfill({status:403,json:{status:"refused"}})
          const first = await route.fetch()
          const replay = await route.fetch()
          if (first.status() !== 200 || replay.status() !== 409) return route.abort()
          await route.fulfill({response:replay})
        })
        return visible(page,"flag")
      },
      async ready(page) {
        if (state === "pending") await visible(page,"flag-label").filter({hasText:"Saving…"}).waitFor()
        else await page.getByText(state === "failure" ? "Couldn’t confirm the change." : "Change refused.",{exact:false}).first().waitFor()
      },
    })),
  ]
}
