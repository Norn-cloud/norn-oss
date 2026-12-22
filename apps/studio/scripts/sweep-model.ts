import { openStudioSection } from "./sweep-builder.ts"
import type { Page } from "playwright-core"
import type { Screen } from "./sweep.ts"
import { actionScreen } from "./sweep-actions.ts"
import { enterBuilder } from "./sweep-journeys.ts"

const visible = (page: Page, id: string) => page.getByTestId(id).filter({ visible: true }).first()

async function openModel(page: Page) {
  await openStudioSection(page,"model")
  const list = visible(page, "model-view-list")
  await list.or(visible(page, "studio-item-+")).first().waitFor()
  if (await list.isVisible()) await list.click()
  await visible(page, "studio-item-+").waitFor()
}

export const modelScreens: Screen[] = [
  {
    role: "builder",
    route: "designer/model",
    state: "diagram",
    enter: actionScreen.enter,
    async prepare(page) {
      await openStudioSection(page,"model")
      return visible(page, "graph-node-quality/object/Inspection")
    },
    async ready(page) {
      await visible(page, "studio-member-quality/object/Inspection/field/0").waitFor()
    },
  },
  {
    role: "builder",
    route: "designer/model",
    state: "new domain",
    enter: enterBuilder,
    async prepare(page) {
      await openModel(page)
      return visible(page, "studio-item-+")
    },
    async ready(page) {
      await visible(page, "studio-field-name").waitFor()
      await visible(page, "studio-chips-scope").waitFor()
    },
  },
  {
    role: "builder",
    route: "designer/model",
    state: "field",
    enter: actionScreen.enter,
    async prepare(page) {
      await openModel(page)
      await visible(page, "studio-item-quality/object/Inspection").click()
      return visible(page, "studio-member-quality/object/Inspection/field/0")
    },
    async ready(page) {
      await visible(page, "studio-toggle-hidden").waitFor()
      await visible(page, "studio-action-type").waitFor()
    },
  },
]
