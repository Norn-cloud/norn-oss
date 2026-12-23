import type { Blueprint } from "../exact/blueprint.ts"
import { refusesAll, type ReleaseStory } from "../exact/release-review.ts"
import type { ReleaseGroup } from "../exact/studio-view.ts"
import type { SourceModule } from "./source-modules.ts"
import { readSourceRules, sourceRuleChanges } from "./source-rules.ts"
import type { Sides } from "./studio-release-changes.ts"
import { sourceObject } from "./studio-source-rules.ts"
import { told } from "./studio-told.ts"

export type Closed = (type: string) => boolean

export function sealedStory(story: ReleaseStory, closed: Closed): ReleaseStory {
  const shut = ({ app }: { app: string }) => { const type = sourceObject(app); return !!type && closed(type) }
  const hidden = Map.groupBy(story.rules.filter(shut), rule => rule.app), effects = story.effects.filter(shut)
  return {
    ...story, rules: story.rules.filter(rule => !shut(rule)), effects: story.effects.filter(effect => !shut(effect)),
    findings: story.findings.map(item => shut(item) ? { ...item, app: "" } : item),
    differs: story.differs.map(item => shut(item) ? { app: "", object: "", refused: [], accepted: [], waiting: [], settled: [] } : item),
    closed: [...hidden].map(([app, [rule]]) => ({ object: rule!.object, arabic: rule!.arabic?.[rule!.object] ?? "",
      stops: effects.some(effect => effect.app === app && (refusesAll(effect) || effect.blocked.length > 0)) })),
  }
}

export function sealedGroups(groups: ReleaseGroup[], { live, project }: Sides, modules: readonly SourceModule[], closed: Closed): ReleaseGroup[] {
  const edits = [...live.sourceRules ?? [], ...project.sourceRules ?? []].filter(rule => closed(rule.object))
  if (!edits.length) return groups
  const installed = readSourceRules(modules), hidden = new Map<string, string>()
  for (const type of new Set(edits.map(rule => rule.object))) {
    const own = (side: Blueprint) => (side.sourceRules ?? []).filter(rule => rule.object === type)
    const line = told("Something changes in {object}. Your roles don’t open these records.", { object: installed.find(object => object.id === type)?.label ?? type.slice(type.indexOf(".") + 1) })
    for (const text of sourceRuleChanges(own(live), own(project), installed)) hidden.set(text, line)
  }
  return groups.map(group => ({ ...group, rows: [...new Set(group.rows.map(row => hidden.get(row.label) ?? row.label))].map((label, index) => ({ id: String(index), label })) }))
}

export function sealedText(text: string, sides: readonly Blueprint[], closed: Closed): string {
  const secret = sides.flatMap(side => side.sourceRules ?? []).filter(rule => closed(rule.object)).flatMap(rule => [rule.label, rule.arabic, rule.key]).some(name => name && text.includes(name))
  return secret ? told("A rule on records your roles don’t open is in the way. Ask someone who can open them to check it.", {}) : text
}

export function closedLabel(modules: readonly SourceModule[], type: string): string {
  const object = readSourceRules(modules).find(item => item.id === type)
  if (!object) throw Error(told("The source of this object is not installed in this workspace.", {}))
  return object.label
}
