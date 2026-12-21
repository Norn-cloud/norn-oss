import type { Page } from "playwright-core"
import type { Journey } from "./sweep-record.ts"

async function signIn(page: Page, actor: "sam" | "kim" | "alex", workspace: "practice" | "team") {
  await page.goto("http://127.0.0.1:8791/")
  await page.getByTestId("sample-" + actor).click()
  await page.getByTestId("choose-" + workspace).click()
}

export async function enterWork(page: Page,actor:"sam"|"kim" = "sam") {
  await signIn(page,actor,"practice")
  await page.locator('[data-testid^="rail-"]:visible,[data-testid="switch-spaces"]:visible').first().waitFor()
}

export async function enterBuilder(page: Page) {
  await signIn(page, "alex", "team")
  await page.getByTestId("studio-editor").waitFor()
  await page.getByTestId("studio-action-create").or(page.getByTestId("studio-app-switch")).first().waitFor()
}

export const journeys: Record<string,Journey> = {
  async work(page,measure) {
    await enterWork(page)
    await page.getByTestId("try-sample").click()
    await page.getByTestId("record-import").click()
    await page.getByTestId("work-finish-import").click()
    await page.getByTestId("work-ORD-1045").click()
    await page.getByTestId("offer-request_evidence").click()
    await page.getByTestId("work-check").click()
    await measure(() => page.getByTestId("work-confirm").click(),
      () => page.getByTestId("work-result").filter({ hasText: "Request evidence · Confirmed" }).waitFor())
    const receipt = await page.getByTestId("work-receipt").getAttribute("title")
    if (!receipt || !/^sha256:[a-f0-9]{64}$/.test(receipt)) throw Error("Missing evidence request receipt")
  },
  async builder(page,measure) {
    await enterBuilder(page)
    await page.getByTestId("studio-field-title").fill("Expenses")
    await page.getByTestId("studio-action-create").click()
    await page.getByTestId("studio-notice").filter({ hasText: "Expenses created in your draft." }).waitFor()
    const inspect = page.getByTestId("studio-inspect-mode")
    if (await inspect.isVisible()) await inspect.click()
    await page.getByTestId("studio-field-size").fill("16")
    await page.getByTestId("studio-action-save").click()
    await page.getByTestId("studio-notice").filter({ hasText: "Saved to your draft." }).waitFor()
    await page.getByTestId("studio-review").click()
    await page.getByTestId("studio-action-review").click()
    await measure(() => page.getByTestId("studio-action-publish").click(),
      () => page.getByTestId("studio-notice").filter({ hasText: "Release 1 is live." }).waitFor())
  },
}
