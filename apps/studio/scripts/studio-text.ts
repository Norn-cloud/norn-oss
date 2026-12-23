import { noWords as nothing, phraseBook, type Words } from "../exact/phrase.ts"
import { isolate } from "../exact/area-text.ts"
import type { Entry, MappingSample, Outcome, StudioPanel } from "../exact/studio-view.ts"
import type { AccessGain, AccessPage } from "../exact/access-matrix.ts"
import type { LayoutPreview } from "../exact/layout-preview.ts"
import type { GraphInput } from "../exact/graph.ts"
import type { ReleaseStory } from "../exact/release-review.ts"
import type { FlowGraph } from "../exact/flow-graph.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { messages } from "./exact-strings.ts"
import { stageLabel } from "../exact/record-model.ts"
import { names } from "./studio-form.ts"
import { plainName } from "../exact/model-graph.ts"
import { starterModel } from "./model-source.ts"
import { projectFile, workModule } from "./work-sources.ts"
import type { SourceModule } from "./source-modules.ts"
import { sourceLabels } from "./source-rules.ts"
import { messages as pageMessages } from "../exact/page-text-ar.ts"
import { messages as pipelineMessages } from "../exact/pipeline-ar.ts"
import { messages as panelMessages } from "./studio-text-ar.ts"
import { toldArabic } from "./studio-told.ts"

export type Place = "ours" | "named"
type Visit = (text: string, place: Place) => string

const structural = new Set(["Domain", "Object", "Field", "Properties", "section", "Matched", "Changed"])
const naming = new Set(["label", "name", "title", "plural", "app", "space", "key", "column", "keyColumn", "field", "text", "message", "reason", "description", "titles", "objectName"])
const fixed = new Set(["status", "op", "kind"])
const staged = new Set(["from", "to", "initial", "stage"])
const inputKey = /^(?:try\.|in_|id_|out_|column\d|expect_|message[./]|bind\/|person\/)/

const entries = (rows: Entry[], visit: Visit, detail: Place = "named") => rows.map(row => ({
  ...row, label: visit(row.label, "named"), detail: row.tag === "Field" ? row.detail : visit(row.detail, detail),
  tag: structural.has(row.tag) ? row.tag : visit(row.tag, "named"),
}))

const graphs = (graph: GraphInput, visit: Visit): GraphInput => ({
  ...graph,
  cards: graph.cards.map(card => ({
    ...card, title: visit(card.title, "named"), lead: visit(card.lead, "named"), tag: visit(card.tag, "named"),
    foot: visit(card.foot, "ours"), footValue: visit(card.footValue, "named"),
    facts: card.facts.map(fact => ({ ...fact, label: visit(fact.label, "named"), value: visit(fact.value, "named"), next: visit(fact.next, "named"), note: visit(fact.note, "named") })),
  })),
  links: graph.links.map(link => ({ ...link, label: visit(link.label, "named"), insertLabel: visit(link.insertLabel, "named") })),
  forks: graph.forks.map(fork => ({ ...fork, label: visit(fork.label, "named"), insertLabel: visit(fork.insertLabel, "named") })),
})

const flows = (graph: FlowGraph, visit: Visit): FlowGraph => ({
  ...graph, title: visit(graph.title, "named"), caption: visit(graph.caption, "ours"),
  facts: graph.facts.map(fact => ({ label: visit(fact.label, "ours"), value: visit(fact.value, "named") })),
  nodes: graph.nodes.map(node => ({ ...node, title: visit(node.title, "named"), detail: visit(node.detail, "named"), context: visit(node.context, "named") })),
  edges: graph.edges.map(edge => ({ ...edge, label: visit(edge.label, "named") })),
})

const operator = / (?:equals|does not equal|is above|is at least|is below|is at most) | (?:has a value|must contain text)$/
function clauses(text: string, visit: Visit) {
  const parts = text.split(/ (and|or) /), whole: string[] = [], joins: string[] = []
  if (!operator.test(text)) return visit(text, "named")
  let held = ""
  for (let index = 0; index < parts.length; index += 2) {
    held += parts[index]
    const join = parts[index + 1]
    if (join && (!operator.test(held) || !operator.test(parts.slice(index + 2).join(" ")))) held += " " + join + " "
    else { whole.push(visit(held, "named")); if (join) joins.push(join); held = "" }
  }
  return whole.map((part, index) => index ? visit(joins[index - 1]!, "ours") + " " + part : part).join(" ")
}

const preview = (layout: LayoutPreview, visit: Visit): LayoutPreview => ({
  ...layout, subtitle: visit(layout.subtitle, "ours"),
  blocks: layout.blocks.map(block => ({ ...block, label: visit(block.label, "named"), detail: visit(block.detail, "ours"), text: visit(block.text, "named"), location: visit(block.location, "ours") })),
  quickAdds: layout.quickAdds.map(item => ({ ...item, label: visit(item.label, "ours") })),
  words: layout.words.map(word => ({ ...word, value: visit(word.value, "named") })),
})
const mapped = (samples: MappingSample[], visit: Visit) => samples.map(sample => ({ ...sample, line: visit(sample.line, "ours"), error: visit(sample.error, "ours") }))

const spoken = (text: string, visit: Visit) => visit(text, "named").replace(/^[\u2066-\u2068]([^\u2066-\u2069]*)\u2069$/, "$1")

const story = (told: ReleaseStory, visit: Visit): ReleaseStory => {
  const all = (texts: string[]) => texts.map(text => visit(text, "named"))
  return { ...told, access: told.access.map(line => ({ ...line, values: Object.fromEntries(Object.entries(line.values).map(([key, text]) => [key, visit(text, "named")])) })),
    unknown: all(told.unknown), changes: all(told.changes), gains: all(told.gains), losses: all(told.losses), concerns: all(told.concerns),
    findings: told.findings.map(item => ({ ...item, action: visit(item.action, "named"), object: visit(item.object, "named") })) }
}

const access = (page: AccessPage, visit: Visit): AccessPage => {
  const say = (text: string) => visit(text, "named"), gain = (item: AccessGain) => ({ action: say(item.action), object: say(item.object) })
  return {
    ...page, columns: page.columns.map(column => ({ ...column, label: say(column.label) })),
    groups: page.groups.map(group => group.source ? group : { ...group, label: say(group.label), rows: group.rows.map(row => ({ ...row, label: say(row.label), detail: say(row.detail) })) }),
    risks: page.risks.map(risk => ({ ...risk, action: say(risk.action), object: say(risk.object) })),
    people: page.people.map(person => ({ ...person, roles: person.roles.map(say) })),
    person: page.person.map(person => ({ ...person, roles: person.roles.map(role => ({ ...role, label: say(role.label) })),
      objects: person.objects.map(object => ({ ...object, label: say(object.label), actions: object.actions.map(action => ({ ...action, label: say(action.label),
        sources: action.sources.map(source => ({ ...source, label: say(source.label) })), givers: action.givers.map(say) })) })) })),
    changes: page.changes.map(change => ({ ...change, gains: change.gains.map(gain), loses: change.loses.map(gain) })),
  }
}

const area = "Finance"
const example = "Sample"
const tried = (key: string | undefined) => key?.startsWith("try.value.") === true
const named = (panel: StudioPanel, field: { key: string }) => field.key === "label" ? panel.section === "roles" || panel.section === "workflow" : field.key === "space" || field.key === "firstField"
const filled = (panel: StudioPanel, values: string[], visit: Visit) => values.map((value, at) => value === example && tried(panel.fields[at]?.key) ? visit(value, "named") : value)

export function visitPanel(panel: StudioPanel, visit: Visit): StudioPanel {
  return {
    ...panel,
    title: visit(panel.title, "named"), caption: visit(panel.caption, "ours"), group: visit(panel.group, "ours"),
    rows: entries(panel.rows, visit, panel.section === "source" ? "ours" : "named"), heading: visit(panel.heading, "named"), description: visit(panel.description, "ours"),
    fields: panel.fields.map(field => ({
      ...field, ...(named(panel, field) || field.value === example && tried(field.key) ? { value: visit(field.value, "named") } : {}), label: visit(field.label, inputKey.test(field.key) ? "named" : "ours"), hint: visit(field.hint, "ours"),
      options: field.options.map(option => ({ ...option, label: visit(option.label, option.id === "" ? "ours" : "named") })),
    })),
    controls: panel.controls.map(control => ({ ...control, label: visit(control.label, "ours") })),
    notes: panel.notes.map(line => visit(line, "named")),
    ...(panel.update ? { update: visit(panel.update, "named") } : {}),
    ...(panel.leftOut ? { leftOut: panel.leftOut.map(line => visit(line, "named")) } : {}),
    ...(panel.story ? { story: story(panel.story, visit) } : {}),
    ...(panel.leftOut ? { leftOut: panel.leftOut.map(line => visit(line, "named")) } : {}),
    graphs: panel.graphs.map(graph => flows(graph, visit)),
    layouts: panel.layouts.map(layout => preview(layout, visit)),
    ...(panel.samples ? { samples: mapped(panel.samples, visit) } : {}),
    ...(panel.decisions ? { decisions: panel.decisions.map(row => ({ ...row, action: visit(row.action, "named"), scope: visit(row.scope, "ours"),
      when: clauses(row.when, visit), requirement: clauses(row.requirement, visit), reason: visit(row.reason, "named") })) } : {}),
    ...(panel.starters ? { starters: entries(panel.starters, visit) } : {}),
    ...(panel.members ? { members: panel.members.map(row => ({ ...row, detail: visit(row.detail, "ours") })) } : {}),
    ...(panel.access ? { access: panel.access.map(page => access(page, visit)) } : {}),
    ...(panel.cases ? { cases: entries(panel.cases, visit) } : {}),
    ...(panel.sheet ? { sheet: { ...panel.sheet,
      samples: panel.sheet.samples.map(row => ({ ...row, refused: filled(panel, row.refused, visit), passed: filled(panel, row.passed, visit) })),
      rows: panel.sheet.rows.map(row => ({ ...row, label: panel.sheet!.messages.find(message => message.row === row.key)?.arabic || spoken(row.label, visit) })), locked: panel.sheet.locked.map(row => ({ ...row, label: spoken(row.label, visit), actions: row.actions.map(action => visit(action, "named")) })), unruled: panel.sheet.unruled.map(action => visit(action, "named")),
      fields: panel.sheet.fields.map(field => ({ ...field, label: visit(field.label, "named") })),
      measures: panel.sheet.measures.map(field => ({ ...field, label: field.formula ? field.label.split(/( [+−×] |[()])/).map(part => /[A-Za-z]/.test(part) ? visit(part, "named") : part).join("") : visit(field.label, "named") })),
      actions: panel.sheet.actions.map(action => ({ ...action, label: visit(action.label, "named") })) } } : {}),
    ...(panel.home ? { home: panel.home.map(home => ({ ...home,
      models: home.models.map(model => ({ ...model, label: visit(model.label, "named") })),
      types: !home.drafted ? home.types : home.types.map(type => ({ ...type, label: visit(type.label, "named"),
        fields: type.fields.map(field => ({ ...field, label: visit(field.label, "named"), note: visit(field.note, "named") })),
        actions: type.actions.map(action => ({ ...action, label: visit(action.label, "named"), people: visit(action.people, "named") })),
        rules: type.rules.map(rule => ({ ...rule, label: visit(rule.label, "named") })) })) })) } : {}),
    ...(panel.path ? { path: graphs(panel.path, visit) } : {}),
    ...(panel.releaseGroups ? { releaseGroups: panel.releaseGroups.map(group => ({
      ...group, label: visit(group.label, "ours"), rows: group.rows.map(row => ({ ...row, label: visit(row.label, "named") })),
    })) } : {}),
  }
}


const given = [starterModel(), starterModel(undefined, false)].flatMap(({ fields, roles, steps, initial }) =>
  [...[...fields, ...roles, ...steps].map(item => item.label), ...[initial, ...steps.flatMap(step => [step.from, step.to])].map(stageLabel)]).concat(area)

export function authored(project: Blueprint) {
  const found = new Set<string>()
  const collect = (value: unknown, key: string, domain: boolean) => {
    if (typeof value === "string") {
      if (naming.has(key)) found.add(value)
      if (staged.has(key)) found.add(value).add(stageLabel(value))
      if (domain && !fixed.has(key) && /^[A-Za-z][A-Za-z0-9_]*$/.test(value)) found.add(value).add(names(value))
    } else if (Array.isArray(value)) for (const item of value) collect(item, key, domain)
    else if (value && typeof value === "object") for (const [name, item] of Object.entries(value)) collect(item, name, domain)
  }
  collect({ ...project, domains: [] }, "", false)
  collect(project.domains ?? [], "", true)
  for (const name of given) found.delete(name)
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

export function panelWords(project: Blueprint, dir: string, modules: readonly SourceModule[] = [], object = "", roles: Readonly<Record<string, string>> = {}): Words {
  const named = project.duties.filter(duty => Object.hasOwn(roles, duty.id) && duty.label === plainName(duty.id))
  const said = sourceLabels(modules, object), { sourceRules = [], ...rest } = project
  return {
    names: authored({ ...rest, duties: rest.duties.filter(duty => !named.includes(duty)), sourceRules: sourceRules.filter(rule => !Object.hasOwn(said, rule.label)) }),
    labels: Object.assign({}, ...new Set(project.objects.map(item => item.kind).filter(kind => kind !== "records").map(kind => packLabels(dir, kind))), said, Object.fromEntries(named.map(duty => [duty.label, roles[duty.id]!]))),
  }
}

const { "{name} is {value}.": _reading, "{field} is {value}": _test, ...ownMessages } = messages
const table: Readonly<Record<string, string>> = { ...pageMessages, ...pipelineMessages, ...ownMessages, ...panelMessages }
export const arabicText = phraseBook(table, toldArabic)

const edged = /^(?!.*[\n\u0590-\u08ff\u2066-\u2069])(?=.*[A-Za-z0-9])(?:[^\w\s].*|.*[^\w\s])$/
const visitor = (words: Words): Visit => (text, place) => {
  const said = arabicText(text, { ...words, ours: place === "ours" })
  return edged.test(said) ? isolate(said) : said
}

export const panelText = (panel: StudioPanel, words: Words) => visitPanel(panel, visitor(words))

export const typedValues = (panel: StudioPanel, values: readonly string[], words: Words) => {
  const visit = visitor(words)
  return values.map((value, index) => {
    const field = panel.fields[index]
    if (field && tried(field.key) && value === visit(example, "named")) return example
    if (!field || !named(panel, field)) return value
    return value === visit(field.value, "named") ? field.value : field.key === "space" && value === visit(area, "named") ? area : value
  })
}

export function outcomeText(outcome: Outcome, words: Words): Outcome {
  const visit = visitor(words)
  return {
    ...outcome, message: visit(outcome.message, "ours"), lines: outcome.lines.map(line => visit(line, "named")), checks: entries(outcome.checks, visit), samples: mapped(outcome.samples, visit),
    ...(outcome.trace ? { trace: outcome.trace.map(step => ({ ...step, rule: visit(step.rule, "named"), role: visit(step.role, "named") })) } : {}),
  }
}

export function refusalText(message: string, words: Words = nothing) {
  const path = /^[a-z]+(?:\[\d+\]|\.\w+)+: /.exec(message)
  if (path) return isolate(path[0].slice(0, -2)) + ": " + arabicText(message.slice(path[0].length), words)
  const place = / \[\d+–\d+\] /.exec(message)
  return place ? arabicText(message.slice(0, place.index), words) + message.slice(place.index) : arabicText(message, words)
}
