import { fill, isolate } from "../exact/area-text.ts"
import type { Entry, Outcome, StudioPanel } from "../exact/studio-view.ts"
import type { GraphInput } from "../exact/graph.ts"
import type { FlowGraph } from "../exact/flow-graph.ts"
import type { AccessMatrix } from "../exact/access-matrix.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { messages } from "./exact-strings.ts"
import { names } from "./studio-form.ts"
import { projectFile, workModule } from "./work-sources.ts"
import { panelMessages } from "./studio-text-ar.ts"

export type Place = "ours" | "named"
type Visit = (text: string, place: Place) => string

const structural = new Set(["Domain", "Object", "Field", "Properties", "section", "Matched", "Changed"])
const naming = new Set(["label", "name", "title", "plural", "app", "space", "text", "message", "reason", "description", "titles", "objectName"])
const inputKey = /^(?:try\.|in_|id_|expect_|message[./]|bind\/|person\/)/

const entries = (rows: Entry[], visit: Visit) => rows.map(row => ({
  ...row, label: visit(row.label, "named"), detail: row.tag === "Field" ? row.detail : visit(row.detail, "named"),
  tag: structural.has(row.tag) ? row.tag : visit(row.tag, "named"),
}))

const graphs = (graph: GraphInput, visit: Visit): GraphInput => ({
  ...graph,
  cards: graph.cards.map(card => ({
    ...card, title: visit(card.title, "named"), lead: visit(card.lead, "named"), tag: visit(card.tag, "named"),
    foot: visit(card.foot, "ours"), footValue: visit(card.footValue, "named"),
    facts: card.facts.map(fact => ({ ...fact, label: visit(fact.label, "named"), value: visit(fact.value, "named"), note: visit(fact.note, "named") })),
  })),
  links: graph.links.map(link => ({ ...link, label: visit(link.label, "named") })),
})

const flows = (graph: FlowGraph, visit: Visit): FlowGraph => ({
  ...graph, title: visit(graph.title, "named"), caption: visit(graph.caption, "ours"),
  facts: graph.facts.map(fact => ({ label: visit(fact.label, "ours"), value: visit(fact.value, "named") })),
  nodes: graph.nodes.map(node => ({ ...node, title: visit(node.title, "named"), detail: visit(node.detail, "named"), context: visit(node.context, "named") })),
  edges: graph.edges.map(edge => ({ ...edge, label: visit(edge.label, "named") })),
})

const matrix = (grid: AccessMatrix, visit: Visit): AccessMatrix => ({
  ...grid, title: visit(grid.title, "named"), caption: visit(grid.caption, "ours"), scope: visit(grid.scope, "named"), count: visit(grid.count, "ours"),
  actions: grid.actions.map(action => ({ ...action, label: visit(action.label, "named"), detail: visit(action.detail, "named") })),
  rows: grid.rows.map(row => ({
    ...row, label: visit(row.label, "named"), detail: visit(row.detail, "named"), tag: visit(row.tag, "named"),
    cells: row.cells.map(cell => ({ ...cell, label: visit(cell.label, "ours"), detail: visit(cell.detail, "named") })),
  })),
})

export function visitPanel(panel: StudioPanel, visit: Visit): StudioPanel {
  return {
    ...panel,
    title: visit(panel.title, "named"), caption: visit(panel.caption, "ours"), group: visit(panel.group, "ours"),
    rows: entries(panel.rows, visit), heading: visit(panel.heading, "named"), description: visit(panel.description, "ours"),
    fields: panel.fields.map(field => ({
      ...field, label: visit(field.label, inputKey.test(field.key) ? "named" : "ours"), hint: visit(field.hint, "ours"),
      options: field.options.map(option => ({ ...option, label: visit(option.label, option.id === "" ? "ours" : "named") })),
    })),
    controls: panel.controls.map(control => ({ ...control, label: visit(control.label, "ours") })),
    notes: panel.notes.map(line => visit(line, "named")),
    matrices: panel.matrices.map(grid => matrix(grid, visit)),
    graphs: panel.graphs.map(graph => flows(graph, visit)),
    ...(panel.starters ? { starters: entries(panel.starters, visit) } : {}),
    ...(panel.cases ? { cases: entries(panel.cases, visit) } : {}),
    ...(panel.path ? { path: graphs(panel.path, visit) } : {}),
    ...(panel.releaseGroups ? { releaseGroups: panel.releaseGroups.map(group => ({
      ...group, label: visit(group.label, "ours"), rows: group.rows.map(row => ({ ...row, label: visit(row.label, "named") })),
    })) } : {}),
  }
}

export type Words = { names: ReadonlySet<string>; labels: Readonly<Record<string, string>> }
const nothing: Words = { names: new Set(), labels: {} }

export function authored(project: Blueprint) {
  const found = new Set<string>()
  const collect = (value: unknown, key: string, domain: boolean) => {
    if (typeof value === "string") {
      if (naming.has(key)) found.add(value)
      if (domain && /^[A-Za-z][A-Za-z0-9_]*$/.test(value)) found.add(value).add(names(value))
    } else if (Array.isArray(value)) for (const item of value) collect(item, key, domain)
    else if (value && typeof value === "object") for (const [name, item] of Object.entries(value)) collect(item, name, domain)
  }
  collect({ ...project, domains: [] }, "", false)
  collect(project.domains ?? [], "", true)
  return found
}

const lexicon = /(?:objectType: "[A-Za-z.]+\.([A-Za-z]+)"|property: "([a-z_]+)") \}, label: \{ ar: "([^"]+)" \}/g
const packs = new Map<string, Record<string, string>>()
function packLabels(dir: string, kind: string) {
  const known = packs.get(dir + kind)
  if (known) return known
  const labels: Record<string, string> = {}
  for (const [, object, property, label] of projectFile(workModule(dir, kind).domainPath).matchAll(lexicon))
    labels[names((object ?? property!).replace(/([a-z0-9])([A-Z])/g, "$1 $2").toLowerCase())] = label!
  packs.set(dir + kind, labels)
  return labels
}

export const panelWords = (project: Blueprint, dir: string): Words => ({
  names: authored(project),
  labels: Object.assign({}, ...new Set(project.objects.map(object => object.kind).filter(kind => kind !== "records").map(kind => packLabels(dir, kind)))),
})

const table: Readonly<Record<string, string>> = { ...messages, ...panelMessages }
const slot = /\{([a-z]+)\}/g
const patterns = Object.keys(table).filter(key => key.search(slot) >= 0)
  .map(key => ({ key, weight: key.replace(slot, "").length,
    form: RegExp("^" + key.replace(/[.*+?^$()|[\]\\]/g, "\\$&").replace(slot, (_, name: string) => "(?<" + name + ">" + (name === "count" ? "\\d+" : /^(?:kinds|details)$/.test(name) ? ".+?" : /s$/.test(name) ? "[^·\\n]+?" : "[^·,\\n]+?") + ")") + "$") }))
  .sort((a, b) => b.weight - a.weight)

function word(text: string, { names, labels }: Words) {
  return names.has(text) ? undefined : Object.hasOwn(table, text) ? table[text] : Object.hasOwn(labels, text) ? labels[text] : undefined
}

export function arabicText(text: string, words: Words = nothing): string {
  const each = (separator: string, joiner = separator) => text.split(separator).map(part => arabicText(part, words)).join(joiner)
  if (!text || words.names.has(text)) return text
  for (const lead of ["! ", "Saved. "]) if (text.startsWith(lead)) return (table[lead.trim()] ?? lead.trim()) + " " + arabicText(text.slice(lead.length), words)
  const exact = word(text, words)
  if (exact !== undefined) return exact
  if (text.includes("\n")) return each("\n")
  for (const { key, form } of patterns) {
    const slots = form.exec(text)?.groups
    if (slots) return fill(table[key]!, Object.fromEntries(Object.entries(slots).map(([name, value]) => [name, value.split(" · ").map(part => list(part, words)).join(" · ")])), isolate)
  }
  for (const separator of [" · ", " → ", " / "]) if (text.includes(separator)) return each(separator)
  const sentences = text.split(/(?<=\.) (?=[A-Z])/)
  return sentences.length > 1 ? sentences.map(part => arabicText(part, words)).join(" ") : list(text, words)
}

function list(text: string, words: Words) {
  const parts = text.split(/, | and /), said = parts.map(part => word(part, words) ?? (/^\d+ more$/.test(part) ? fill(table["{count} more"]!, { count: part.split(" ")[0]! }) : undefined))
  return said.some(part => part !== undefined) && parts.every((part, index) => said[index] !== undefined || words.names.has(part))
    ? parts.map((part, index) => said[index] ?? part).join("، ") : text
}

const visitor = (words: Words): Visit => (text, place) => arabicText(text, place === "named" ? words : { ...words, names: nothing.names })

export const panelText = (panel: StudioPanel, words: Words) => visitPanel(panel, visitor(words))

export function outcomeText(outcome: Outcome, words: Words): Outcome {
  const visit = visitor(words)
  return {
    ...outcome, message: visit(outcome.message, "ours"), lines: outcome.lines.map(line => visit(line, "named")), checks: entries(outcome.checks, visit),
    ...(outcome.trace ? { trace: outcome.trace.map(step => ({ ...step, rule: visit(step.rule, "named"), role: visit(step.role, "named") })) } : {}),
  }
}

export function refusalText(message: string, words: Words = nothing) {
  const place = / \[\d+–\d+\] /.exec(message)
  return place ? arabicText(message.slice(0, place.index), words) + message.slice(place.index) : arabicText(message, words)
}
