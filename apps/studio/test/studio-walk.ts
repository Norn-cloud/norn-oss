import type { StudioPanel } from "../exact/studio-view.ts"
import { buildQualityWorkflow } from "../scripts/check-studio-actions.ts"
import { ruleHarness } from "./rule-harness.ts"

type Studio = ReturnType<typeof ruleHarness>

export async function sampleStudio() {
  const studio = ruleHarness()
  await buildQualityWorkflow({ run: (s, i, c, v, a) => studio.run(s, i, c, v, a), get: async (s, i, a) => studio.view(s, i, a) } as Parameters<typeof buildQualityWorkflow>[0])
  for (const [kind, values] of [
    ["+records", { title: "Cases", workflow: "approval" }],
    ["+leave", {}], ["+receivables", {}], ["+cash-count", {}],
  ] as const) {
    const fields = studio.view("apps", kind).fields.map(field => field.key)
    const roles = Object.fromEntries(fields.filter(key => key.startsWith("person/")).map((key, index) => [key, ["alex", "kim"][index % 2]!]))
    await studio.run("apps", kind, "create", { ...values, ...roles })
  }
  return studio
}

export function walkPanels(studio: Studio, sections: readonly string[], limit = 4000) {
  const panels: StudioPanel[] = [], refusals = new Set<string>()
  for (const app of ["", ...studio.view("apps").apps.map(entry => entry.id)]) for (const section of sections) {
    const seen = new Set<string>(), next = [""]
    while (next.length && panels.length < limit) {
      const item = next.shift()!
      if (seen.has(item)) continue
      seen.add(item)
      let panel: StudioPanel
      try { panel = studio.view(section, item, app) }
      catch (error) { refusals.add((error as Error).message); continue }
      if (panel.section !== section) break
      panels.push(panel)
      seen.add(panel.item)
      const cards = panel.path?.cards ?? []
      next.push(...panel.rows.map(row => row.id), ...(panel.starters ?? []).map(row => row.id), ...panel.graphs.flatMap(graph => graph.nodes.map(node => node.id)),
        ...cards.flatMap(card => [card.press, card.footPress, ...card.facts.map(fact => fact.press)]), ...(panel.path?.links ?? []).map(link => link.insert), ...(panel.path?.forks ?? []).map(fork => fork.insert))
    }
  }
  return { panels, refusals }
}
