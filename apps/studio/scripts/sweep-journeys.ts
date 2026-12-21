import type { Page } from "playwright-core"
import type { Journey } from "./sweep-record.ts"

const sample = "http://127.0.0.1:8791"

export async function leaveSample(page:Page) {
  if (new URL(page.url()).origin !== sample) return
  const profile = await page.request.get(sample+"/api/me")
  if (profile.status() === 401) return
  const response = await page.request.post(sample+"/api/auth/sign-out",{
    headers:{origin:sample,"x-norn-session":(await profile.json()).sessionPin},
  })
  if (!response.ok()) throw Error("Sample sign-out failed: "+response.status())
}

async function signIn(page: Page, actor: "sam" | "kim" | "alex", workspace: "practice" | "team") {
  await page.goto(sample+"/")
  const [response] = await Promise.all([
    page.waitForResponse(r => r.url() === sample+"/api/demo/actors/"+actor && r.request().method() === "POST"),
    page.getByTestId("sample-" + actor).click(),
  ])
  if (!response.ok()) throw Error("Sample sign-in failed: "+response.status())
  await page.getByTestId("choose-" + workspace).filter({visible:true}).click({timeout:15000})
}

export async function enterWork(page: Page,actor:"sam"|"kim" = "sam") {
  await signIn(page,actor,"practice")
  await page.getByTestId("inbox-refresh").or(page.getByTestId("work-refresh")).filter({visible:true}).first().waitFor()
}

export async function queueTarget(page:Page,id:string) {
  const visible = (key:string) => page.getByTestId(key).filter({visible:true})
  const inbox = visible("inbox-refresh")
  if (await inbox.isVisible()) {
    if (id === "@inbox") return inbox
    const profile = await (await page.request.get(sample+"/api/me",{headers:{"x-norn-session-projection":"1"}})).json()
    const app = profile.operationPages.find((item:{id:string}) => item.id === id)
    if (!app) throw Error("No assigned app "+id)
    return page.getByRole("button",{name:"Open "+app.title+" queue",exact:true})
  }
  const link = visible("app-link-"+id).or(visible("mobile-"+id))
  if (await link.isVisible()) {
    if (await link.getAttribute("aria-current") === "page") return visible("work-refresh")
    return link
  }
  const rail = page.locator('[data-testid^="rail-"]:visible').first()
  if (await rail.isVisible()) {
    const active = (await rail.getAttribute("data-testid"))!.slice(5)
    if (id === "@inbox") return visible("space-"+active+"-inbox")
    const pin = visible("pin-"+active+"-work-"+id)
    if (await pin.getAttribute("aria-current") === "true") return visible("work-refresh")
    return pin
  }
  if (!await visible("mobile-overview").isVisible()) await visible("switch-spaces").click()
  if (id === "@inbox") return page.getByRole("button",{name:"My work",exact:true}).filter({visible:true}).first()
  return visible("shortcut-"+id)
}

export async function enterBuilder(page: Page) {
  await signIn(page, "alex", "team")
  await page.getByTestId("studio-editor").waitFor()
  await page.getByTestId("studio-action-create").or(page.getByTestId("studio-app-switch")).first().waitFor()
}

export const journeys: Record<string,Journey> = {
  async work(page,measure) {
    await enterWork(page)
    if (!await page.getByTestId("try-sample").isVisible()) await (await queueTarget(page,"receivables")).click()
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
    await page.getByTestId("studio-action-publish").waitFor()
    const access = page.getByTestId("studio-choice-widening")
    if (await access.isVisible()) await access.click()
    const confirm = page.getByRole("radio", {name:"I confirm these people gain access",exact:true})
    if (await confirm.isVisible()) await confirm.click()
    await measure(() => page.getByTestId("studio-action-publish").click(),
      () => page.getByTestId("studio-notice").filter({ hasText: "Release 1 is live." }).waitFor())
  },
}
