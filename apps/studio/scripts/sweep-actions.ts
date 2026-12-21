import type { Page } from "playwright-core"
import type { StudioPanel } from "../exact/studio-view.ts"
import type { Screen } from "./sweep.ts"
import { enterBuilder } from "./sweep-journeys.ts"
import { buildQualityWorkflow } from "./check-studio-actions.ts"

const visible = (page: Page, id: string) => page.getByTestId(id).filter({ visible: true }).first()
async function seed(page: Page) {
  const origin = new URL(page.url()).origin
  const profile = await (await page.request.get(origin + "/api/me")).json()
  const headers = { origin, "sec-fetch-site": "same-origin", "x-norn-session": profile.sessionPin }
  const url = (section: string, item: string, app: string) =>
    origin + "/api/studio?" + new URLSearchParams({ section, item, app })
  const get = async (section: string, item = "", app = ""): Promise<StudioPanel> => {
    const response = await page.request.get(url(section, item, app), { headers })
    if (!response.ok()) throw Error(await response.text())
    return response.json()
  }
  if ((await get("ontology")).rows.some((r) => r.id === "quality")) return
  await buildQualityWorkflow({
    get,
    async run(section, item, command, fields = {}, app = "") {
      const panel = await get(section, item, app)
      const input = { command, digest: panel.review, values: panel.fields.map((f) => fields[f.key] ?? f.value) }
      const response = await page.request.post(url(panel.section, panel.item, panel.app), {
        headers,
        data: { stamp: panel.stamp, input },
      })
      if (!response.ok()) throw Error(await response.text())
      return response.json()
    },
  })
  await page.reload()
  await visible(page, "studio-editor").waitFor()
}

export async function openDeclarations(page: Page) {
  if (page.viewportSize()!.width < 820) {
    await visible(page, "switch-spaces").click()
    await visible(page, "shortcut-declarations").click()
  } else {
    const section = visible(page, "studio-section-declarations")
    if (!(await section.isVisible())) await visible(page, "pin-studio-flows").click()
    await section.or(visible(page, "studio-item-quality/action/review")).first().waitFor()
    if (await section.isVisible()) await section.click()
  }
}

export const actionScreen: Screen = {
  role: "builder",
  route: "designer/declarations",
  state: "guard",
  async enter(page) {
    await enterBuilder(page)
    await seed(page)
  },
  async prepare(page) {
    await openDeclarations(page)
    await visible(page, "studio-item-quality/action/review").click()
    return visible(page, "studio-member-quality/action/review/guards/0")
  },
  async ready(page) {
    await visible(page, "drawer-condition").waitFor()
  },
}
