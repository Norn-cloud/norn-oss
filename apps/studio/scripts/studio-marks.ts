import { appMark, type AppDesign } from "../exact/blueprint.ts"
import { appMarks, type AppMark } from "../exact/navigation.ts"
import { choice, fieldValue, type Form } from "./studio-form.ts"

export const markLabels: Record<AppMark, string> = {
  access: "Access", app: "Generic", approvals: "Approvals", chat: "Chat", collections: "Collections", connections: "Connections", dashboards: "Dashboards", flows: "Automations", history: "History", inventory: "Inventory", lake: "Data", mapper: "Mapping", ontology: "Model", people: "People", plan: "Planning", purchasing: "Purchasing", releases: "Releases", requests: "Requests", rules: "Rules", shifts: "Shifts", stores: "Stores", supply: "Supply", treasury: "Treasury", work: "Tasks"
}
const shown: readonly AppMark[] = ["app", ...appMarks.filter(mark => mark !== "app")]

export function markField(f: Form, app: Pick<AppDesign, "mark" | "kind">) {
  f.select("mark", "App icon", shown.map(mark => choice(mark, markLabels[mark])), appMark(app), "Shown on the app’s tile. Apps in the same space share one tile.")
}

export function saveMark(app: AppDesign, values: Record<string, string>) {
  const picked = shown.find(mark => mark === fieldValue(values, "mark"))
  if (!picked) throw Error("Choose one of the app icons.")
  if (picked !== appMark(app)) app.mark = picked
}
