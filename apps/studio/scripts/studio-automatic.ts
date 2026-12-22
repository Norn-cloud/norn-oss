import { projectAutomaticSteps, stepStart, stepTitle, type AutomaticStep } from "../exact/automatic-steps.ts"
import type { Selection } from "../exact/studio-view.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import type { Compilation } from "./studio-compile.ts"
import { pageActions } from "./studio-compile.ts"
import { entry, type Context, type Form } from "./studio-form.ts"
import { resolveApps } from "./studio-ontology.ts"

const kinds = { timer: "Timer", connector: "Connector", answer: "Connector result" } as const

export function stepPlace({ dir, project }: Pick<Context, "dir" | "project">, step: AutomaticStep): Selection | undefined {
  const local = step.action.slice(step.domain.length + 1)
  if (project.domains?.some(domain => domain.namespace === step.domain && domain.declarations.some(item => item.kind === "action" && item.id === local)))
    return { app: "", section: "declarations", item: step.domain + "/action/" + local }
  for (const app of resolveApps(project)) {
    if (app.kind === "records" && modelNamespace(app) === step.domain)
      return { app: app.id, section: "workflow", item: app.model.steps.find(item => item.key === local)?.key ?? "@" }
    if (app.kind !== "records" && pageActions(dir, app).some(action => action.action === step.action))
      return { app: app.id, section: "workflow", item: step.action }
  }
}

export function automatic(f: Form, ctx: Context, compile: () => Pick<Compilation, "artifacts">) {
  const steps = projectAutomaticSteps(JSON.parse(compile().artifacts))
  const selected = f.list("Automatic steps", "Everything this workspace does by itself, without anyone pressing a button.", "Steps",
    steps.map(step => entry(step.id, stepTitle(step), step.app + " · " + stepStart(step), kinds[step.kind])))
  const step = steps.find(item => item.id === selected)
  if (!step) { f.heading("Nothing runs by itself", "Add a timer or a connector command to an action, and it appears here."); return }
  f.heading(stepTitle(step), stepStart(step))
  f.note("App · " + step.app)
  if (step.kind === "timer") f.note("The timer is set for each record, so there is no single next run.")
  const place = stepPlace(ctx, step)
  if (place) f.action("open", place.section === "workflow" ? "Open in Workflow" : "Open the action", () => ({ ...place, readOnly: true, message: "" }))
}
