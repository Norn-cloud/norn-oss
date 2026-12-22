import { isArabic } from "./area-text.ts"
import { arabicDate, phraseBook } from "./phrase.ts"

type Ours = true | "value" | { readonly [key: string]: Ours }

const labelled = { label: true } as const
const report = { title: true, notice: true, readings: { label: true, value: true, record: true }, fields: labelled } as const
const datasets: Ours = { type: true, fields: { type: true, rule: true, from: true }, mappings: { label: true, rule: true, from: true } }
const explorer: Ours = {
  items: {
    incoming: { label: true, statement: true }, outgoing: { label: true, statement: true },
    fields: { marking: true }, mappings: { rule: true, from: true, type: true },
    neighborhood: { label: true, links: labelled, edges: labelled },
    governance: { markedFields: { marking: true, ownerAccess: true, reviewerAccess: true, operatorAccess: true, auditorAccess: true },
      roles: { label: true, summary: true, readLevel: true, writeLevel: true, revealLabel: true }, laws: { title: true, enforcement: true },
      actions: { title: true, transition: true, guard: true, actorRole: true } },
  },
  layouts: { windows: true, connections: true },
}
const run = { state: true, steps: { kind: true, status: true, waiting: true, started: true, ended: true } } as const
const steps = { kind: true } as const
const page: Ours = {
  choices: { title: true, subtitle: true }, domains: { views: { title: true, subtitle: true } }, heading: true,
  rows: { heading: true, detail: true, subtitle: true, metrics: { label: true, value: "value" }, evidence: report, fields: { display: "value" } },
}
const change = { message: true, checks: labelled } as const
const block = { value: true, detail: true, location: true } as const
const reply = { message: true, review: report } as const

export const pageTexts: Readonly<Record<string, Ours>> = {
  orderBook: { range: true, rows: { day: true }, chart: { points: labelled } },
  ontology: explorer,
  studioAccess: { index: explorer, datasets },
  workspaceMaps: datasets,
  connectorCatalog: { scope: true, apps: { account: true } },
  connectorRequirements: { status: true, sync: true, permissions: true },
  objects: { details: { note: true, tabs: { values: { value: "value" } } } },
  evidence: { id: true, value: true },
  objectTimeline: { events: { recordedAt: true, writer: true, source: true, document: true, mapping: true } },
  fieldLineage: { recordedAt: true, observedAt: true },
  automationCatalog: { flows: { steps } },
  startAutomationRun: { message: true, run },
  readAutomationRun: { run, ...run },
  installedViews: page,
  checkReport: change,
  saveReport: change,
  saved: { tiles: { status: true } },
  studioLayout: { blocks: block },
  studioEdit: { message: true },
  provenanceWeave: { roleLabel: true, matchedLabel: true, roles: labelled, fields: { evidence: true, revealLabel: true, taint: true, marking: true, value: true },
    stats: labelled, gates: { status: true, detail: true }, notice: { title: true, detail: true } },
  workQueue: { blocks: block, empty: true, offers: { consequence: true }, detail: { reason: true, evidence: report, history: { label: true, value: true, at: true } }, rows: { reason: true } },
  checkStep: reply,
  submitStep: reply,
  showProtected: reply,
}

export const takesLocale = (name: string) => Object.hasOwn(pageTexts, name) && !["studioEdit", "workQueue", "checkStep", "submitStep", "showProtected"].includes(name)

export function pageLocale(name: string, args: readonly unknown[]) {
  if (!Object.hasOwn(pageTexts, name)) return "en"
  const last = name === "workQueue" ? args[3] : name === "checkStep" || name === "submitStep" ? args[4] : args.at(-1)
  const locale = last && typeof last === "object" && "locale" in last ? last.locale : last
  return typeof locale === "string" ? locale : "en"
}

export function visitOurs(value: unknown, ours: Ours, visit: (text: string, place: true | "value") => string): unknown {
  if (Array.isArray(value)) return value.map(item => visitOurs(item, ours, visit))
  if (typeof value === "string") return typeof ours === "object" ? value : visit(value, ours)
  if (!value || typeof value !== "object") return value
  return Object.fromEntries(Object.entries(value).map(([key, item]) =>
    [key, typeof ours !== "object" ? key === "id" ? item : visitOurs(item, ours, visit) : Object.hasOwn(ours, key) ? visitOurs(item, ours[key]!, visit) : item]))
}

export async function spokenAnswer(name: string, locale: string, answer: unknown) {
  if (!isArabic(locale)) return answer
  const [value, area] = await Promise.all([answer, import("./page-text-ar.ts").catch(() => undefined)])
  if (!area) return value
  const say = phraseBook(area.messages), whole: Record<string, string> = { Yes: "نعم", No: "لا" }
  return visitOurs(value, pageTexts[name]!, (text, place) => place === true || text.endsWith(" (minor units)") ? say(text) : arabicDate(text) ?? whole[text] ?? text)
}
