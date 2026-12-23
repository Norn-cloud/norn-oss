import type { Blueprint, SourceRule } from "../exact/studio-schema.ts"
import { refusesAll, type PageChange, type ReleaseStory, type RightChange } from "../exact/release-review.ts"
import type { ReleaseGroup } from "../exact/studio-view.ts"
import { rootOf, type SourceModule } from "./source-modules.ts"
import { readSourceRules, ruleTypeOf, sameTest, sourceRuleChanges } from "./source-rules.ts"
import type { Sides } from "./studio-release-changes.ts"
import { sourceObject } from "./studio-source-rules.ts"
import { told } from "./studio-told.ts"

export type Closed = { type: (type: string) => boolean; action: (action: string) => boolean; opens: (roles: readonly string[]) => boolean }
export type Unseen = { type: string; label: string }

export const nothingOpen = (modules: readonly string[]): Closed => {
  const own = (id: string) => modules.includes(rootOf(id))
  return { type: own, action: own, opens: () => modules.length > 0 }
}

const mentions = (text: string, closed: Closed) => [...text.matchAll(/\b[a-z][a-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+/g)].some(([id]) => {
  const [namespace, name = ""] = id.split("."), full = namespace + "." + name
  return /^[A-Z]/.test(name) ? closed.type(full) : closed.action(full)
})

export const openLines = (lines: readonly string[], closed: Closed) => lines.filter(line => !mentions(line, closed))

const protects = ({ kind, type }: RightChange, closed: Closed) => (kind === "show" || kind === "share") && closed.type(type)

export function sealedPages(pages: readonly PageChange[], closed: Closed): PageChange[] {
  const sealed = (rights: RightChange[]) => [...new Map(rights.map(right => protects(right, closed) ? { ...right, name: "fields", arabic: { ...right.arabic, name: "الحقول" } } : right)
    .map(right => [JSON.stringify([right.kind, right.limit, right.name, right.object]), right])).values()]
  return pages.map(page => ({ ...page, rights: { gains: sealed(page.rights.gains), losses: sealed(page.rights.losses) } }))
}

export function unseenIn(pages: readonly PageChange[], { live, project }: Sides, modules: readonly SourceModule[], closed: Closed): Unseen[] {
  const found = new Map(pages.flatMap(({ rights }) => [...rights.gains, ...rights.losses]).filter(right => protects(right, closed)).map(right => [right.type, right.object]))
  const edits = changedEdits([live, project], closed), objects = edits.length ? readSourceRules(modules) : []
  for (const { object } of edits) found.set(object, labelOf(objects, object))
  return [...found].map(([type, label]) => ({ type, label }))
}

const labelOf = (objects: readonly { id: string; label: string }[], type: string) => objects.find(object => object.id === type)?.label ?? type.slice(type.indexOf(".") + 1).replace(/([a-z0-9])([A-Z])/g, "$1 $2")

function changedEdits(sides: readonly Blueprint[], closed: Closed): SourceRule[] {
  const lists = sides.map(side => (side.sourceRules ?? []).filter(rule => closed.type(rule.object)))
  const same = (left: SourceRule, right: SourceRule) => left.object === right.object && left.key === right.key && left.label === right.label && (left.arabic ?? "") === (right.arabic ?? "") && sameTest(left, right)
  return lists.flatMap(list => list.filter(rule => lists.some(other => !other.some(item => same(item, rule)))))
}

export function sealedStory(story: ReleaseStory, closed: Closed): ReleaseStory {
  const shut = ({ app }: { app: string }) => { const type = sourceObject(app); return !!type && closed.type(type) }
  const hidden = Map.groupBy(story.rules.filter(shut), rule => rule.app), effects = story.effects.filter(shut)
  return {
    ...story, rules: story.rules.filter(rule => !shut(rule)), effects: story.effects.filter(effect => !shut(effect)), pages: sealedPages(story.pages, closed),
    findings: story.findings.map(item => shut(item) ? { ...item, app: "" } : item),
    differs: story.differs.map(item => shut(item) ? { app: "", object: "", refused: [], accepted: [], waiting: [], settled: [] } : item),
    closed: [...hidden].map(([app, [rule]]) => ({ object: rule!.object, arabic: rule!.arabic?.[rule!.object] ?? "",
      stops: effects.some(effect => effect.app === app && (refusesAll(effect) || effect.blocked.length > 0)) })),
  }
}

const technical = new Set(["Access and object lineage", "Advisories"])

export function sealedGroups(groups: ReleaseGroup[], { live, project }: Sides, modules: readonly SourceModule[], closed: Closed): ReleaseGroup[] {
  const edits = [...live.sourceRules ?? [], ...project.sourceRules ?? []].filter(rule => closed.type(rule.object))
  const hidden = new Map<string, string>(), installed = edits.length ? readSourceRules(modules) : []
  for (const type of new Set(edits.map(rule => rule.object))) {
    const own = (side: Blueprint) => (side.sourceRules ?? []).filter(rule => rule.object === type)
    const line = told("Something changes in {object}. Your roles don’t open these records.", { object: labelOf(installed, type) })
    for (const text of sourceRuleChanges(own(live), own(project), installed)) hidden.set(text, line)
  }
  return groups.map(group => {
    const lines = group.rows.map(row => row.label), open = technical.has(group.label) ? openLines(lines, closed) : lines, left = lines.length - open.length
    const shown = [...new Set(open.map(line => hidden.get(line) ?? line)), ...(left ? [told("Lines about records your roles don’t open: {count}", { count: String(left) })] : [])]
    return { ...group, rows: shown.map((label, index) => ({ id: String(index), label })) }
  })
}

export function sealedText(text: string, sides: readonly Blueprint[], closed: Closed, about = ""): string {
  const edits = sides.flatMap(side => side.sourceRules ?? []).filter(rule => closed.type(rule.object))
  const parts = changedEdits(sides, closed).flatMap(rule => rule.conditions.flatMap(({ field, value }) => [field, value])).filter(part => part.length > 2)
  const names = [...edits.flatMap(rule => [rule.label, rule.arabic, rule.key]), ...parts, ...parts.map(part => part.replaceAll("_", " "))]
  const lower = text.toLowerCase()
  return about && closed.type(about) || names.some(name => name && lower.includes(name.toLowerCase())) ? told("A rule on records your roles don’t open is in the way. Ask someone who can open them to check it.", {}) : text
}

export function sealedError(error: Error, sides: readonly Blueprint[], closed: Closed): void {
  error.message = sealedText(error.message, sides, closed, ruleTypeOf(error))
}

export function closedLabel(modules: readonly SourceModule[], type: string): string {
  const object = readSourceRules(modules).find(item => item.id === type)
  if (!object) throw Error(told("The source of this object is not installed in this workspace.", {}))
  return object.label
}
