import { existsSync, readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import ts from "typescript"
import type { StudioPanel } from "../exact/studio-view.ts"
import { noWords } from "../exact/phrase.ts"
import { localizeModel, projectModel } from "../exact/generated-model.ts"
import { spokenAnswer } from "../exact/page-text.ts"
import { messages as pageMessages } from "../exact/page-text-ar.ts"
import { messages as pipelineMessages } from "../exact/pipeline-ar.ts"
import { messages as workMessages } from "../exact/work-ar.ts"
import { figure } from "../exact/generated-detail.ts"
import { studioLayout } from "../exact/layout-preview.ts"
import { displayText } from "../exact/record-surface.ts"
import { viewSurfaces } from "../exact/view-surfaces.ts"
import { cellText } from "../exact/work-generated.ts"
import { money, timestamp, type WorkAdapter, type WorkItem } from "../exact/work-items.ts"
import { spoken as inWords } from "../exact/work-words.ts"
import { sampleStudio, walkPanels } from "../test/studio-walk.ts"
import { messages } from "./exact-strings.ts"
import { sourceLabels } from "./source-rules.ts"
import { impact } from "./studio-compile.ts"
import { messages as panelMessages } from "./studio-text-ar.ts"
import { arabicText, panelText, panelWords, refusalText, typedValues, visitPanel } from "./studio-text.ts"

const dir = join(import.meta.dir, "../exact")
const slots = (text: string) => [...text.matchAll(/\{[a-z]+\}/g)].map(match => match[0]).sort()
const code = /^(?:[a-z0-9_]+(?:[.:/ ·→]+[A-Za-z0-9_]+)*|(?:\d+\. )?[a-z_.]+\.[A-Za-z_.]+|\d+\. \d+ ms|[a-zA-Z]+\(…\)|[A-Za-z]+(?:\/[A-Za-z_ +\-0-9]+)+|UTC|Norn|YYYY-MM-DD|\/apps\/[a-z-]+|[a-z_]+(?:,[a-z_]+)+)$/
const none = (rule: string, found: readonly string[]) => {
  if (found.length) throw Error(rule + "\n" + found.slice(0, 40).join("\n") + (found.length > 40 ? "\n" + (found.length - 40) + " more" : ""))
}
const kept = (panel: StudioPanel) => JSON.stringify([panel.stamp, panel.review, panel.item, panel.rows.map(row => row.id), panel.controls.map(control => control.id),
  panel.fields.map(field => [field.key, field.value, field.options.map(option => option.id)])])

  const forced = readdirSync(dir).filter(file => file.endsWith(".contract")).flatMap(file => readFileSync(join(dir, file), "utf8").split("\n")
    .filter(line => /^\s*(?:text|p) (?:\(.*)?.*\bt\("/.test(line.split(/ (?:font|color|class|title|aria-label)=/)[0]!) && line.includes('direction="ltr"') && !line.includes('t("SHA-256")')).map(line => file + line.trim()))
none("Arabic interface text is forced to read from the left.", forced)
none("An Arabic message is empty or does not keep the slots of its English text.", [panelMessages, pageMessages, pipelineMessages, workMessages, messages].flatMap(table =>
  Object.entries(table).filter(([key, text]) => !text.trim() || slots(text).join() !== slots(key).join()).map(([key]) => key)))

const moment = timestamp("2026-12-22T22:26:34.714Z")
const timed = { saved: [{ tiles: [{ status: "Out of date · as of " + moment }] }],
  readAutomationRun: { run: { steps: [{ started: moment, ended: moment }] } }, connectorRequirements: [{ sync: moment }],
  installedViews: [{ rows: [{ fields: [{ display: moment }] }] }], objectTimeline: [{ events: [{ recordedAt: moment }] }], fieldLineage: [{ recordedAt: moment, observedAt: moment }] }
const spoken = await Promise.all(Object.entries(timed).map(async ([name, answer]) => [name, JSON.stringify(await spokenAnswer(name, "ar", answer))] as const))
none("A time keeps its English month in Arabic.", spoken.filter(([, text]) => text.includes("Dec")).map(([name]) => name))
const fits = (text: string) => !/(?:^|\s)(?!في )[وف]?(?:ي[\u0600-\u06ff]*|أُ[\u0600-\u06ff]*|كان) «?\{(?:name|field|label|first|second)\}/.test(text) &&
  !/(?:^|[.،:] |(?:عندما|إذا|أن|لأن) )«?\{(?:name|field|label|first|second)\}»? (?:لا |ليس |غير )?(?:ي[\u0600-\u06ff]*|له|لديه|أنشأ|فارغ|موجود|مطابق|مطلوب)(?![\u0600-\u06ff])/.test(text)
none("An Arabic sentence fits only a masculine name. Make a word such as «قيمة» its subject.", [panelMessages, pageMessages, pipelineMessages, workMessages, messages].flatMap(table =>
  Object.entries(table).filter(([key, text]) => /\{(?:name|field|label|first|second)\}”? (?:must|is|are|has|would|can|equals|does|matches|above|below|at (?:least|most)|(?:greater|less) than|stays|now|created)\b|(?:when|if|unless|only) \{/i.test(key) && !fits(text)).map(([key, text]) => key + " → " + text)))

const pack = readFileSync(join(import.meta.dir, "../packs/app-receivables/src/receivables.norn.ts"), "utf8")
const labels = [pack, pack.replace(/Norn\.lexicon\(\w+, /, "Norn.lexicon(")].map((source, at) => sourceLabels([{ path: at + ".norn.ts", source }]))
none("A pack's Arabic names are not read from both ways to write its word list.", Object.keys(labels[0]!).length < 20 ? ["No names"] : Object.keys({ ...labels[0], ...labels[1] }).filter(name => labels[0]![name] !== labels[1]![name]))

const packs = join(import.meta.dir, "../packs")
none("A starter offered in Studio has no Arabic name or summary.", readdirSync(packs).filter(pack => existsSync(join(packs, pack, "studio.json"))).flatMap(pack => {
  const { summary, apps } = JSON.parse(readFileSync(join(packs, pack, "studio.json"), "utf8")) as { summary: string; apps: { title: string }[] }
  return [summary, ...apps.map(app => app.title)].filter(text => arabicText(text, noWords) === text || !/^[^A-Za-z]*$/.test(arabicText(text, noWords)))
}))

none("A heading of the release review has no Arabic.", readdirSync(import.meta.dir).filter(file => file.endsWith(".ts")).flatMap(file =>
  [...readFileSync(join(import.meta.dir, file), "utf8").matchAll(/\breleaseGroup\("([^"]+)"/g)].map(match => match[1]!).filter(text => /[A-Za-z]/.test(arabicText(text, noWords)))))

const model = readFileSync(join(dir, "generated-model.ts"), "utf8")
const said = (code: string) => code.split(/"([^"]*)"/).map((part, at) => at % 2 ? part : part.trim() === "" || part.trim() === "+" ? "" : "shop.order").join("")
const needs = [...model.matchAll(/\bbroken\(("[^"]+")\)/g)].map(match => "The plan shop.order needs " + said(match[1]!))
const reasons = [...[...model.matchAll(/refuse\(Error\((".*?)\)\)/g)].map(match => said(match[1]!)), ...needs]
none("A reason for leaving out part of a page has no Arabic.", reasons.length < 14 ? ["Only " + reasons.length + " reasons found"] : reasons.flatMap(reason => [reason, reason.replace(/^The applet /, "The page file ")]).flatMap(reason => [
  reason,
  "This change would leave part of a page without what it shows. " + reason + ". Undo your last change, or ask the person who maintains the model.",
]).filter(text => /[A-Za-z]/.test(arabicText(text, noWords).replaceAll("shop.order", ""))))

const notice = Object.keys(panelMessages).filter(key => /^[^.]*“\{[a-z]+\}”[^.]*\.?$/.test(key))
none("A sentence loses its Arabic when a quoted name or message has more than one sentence.", notice.filter(key =>
  arabicText(key.replace(/“\{[a-z]+\}”/g, "“Too much. Ask first.”").replace(/\{count\}/g, "2").replace(/\{[a-z]+\}/g, "order"), noWords).startsWith(key.split(/[“{]/)[0] || "“")))

type Field = NonNullable<Parameters<typeof cellText>[0]>
const cellOf = (type: unknown, value: unknown, locale: string, priced = false) =>
  cellText({ key: "amount", label: "Amount", type, values: {}, ...priced ? { money: { currency: "currency" } } : {} } as unknown as Field, value, { currency: "EGP" }, locale)
const column = (id: string, value: string, display: string, currency?: string) => ({ id, label: id, type: "decimal", value, display, missing: false, technical: false, source: { kind: "sum", field: id }, ...currency ? { currency } : {} })
const totalOf = (value: string, locale: string, currency?: string) => viewSurfaces([1, 2].map(key => ({ key: String(key), fields: [column("due", key === 1 ? value : "0", value, currency)] })),
  [{ page: "Totals", widget: { kind: "metrics", view: "shop.due", columns: ["due"] } }], false, locale)[0]!.metrics[0]!.value
const adapted = async (text: string, locale: string) => {
  const fact = { id: "variance", label: "Variance", value: text }
  const row = { id: "1", version: 1, title: "", amount: text, status: "", tone: "neutral", owner: "", reason: "", attention: false, contributions: { variance: text }, facts: [fact], highlights: [fact],
    history: [{ label: "", value: text, amount: text }], offers: [] } as WorkItem
  const list = await inWords({ load: async () => ({ rows: [row], metrics: [fact], empty: "", offers: [] }) } as unknown as WorkAdapter, said => said, locale).load({} as Parameters<WorkAdapter["load"]>[0])
  const shown = list.rows[0]!
  return [shown.amount, shown.contributions.variance!, shown.facts[0]!.value, shown.highlights![0]!.value, shown.history[0]!.value, shown.history[0]!.amount!, list.metrics[0]!.value]
}
const amounts = [-123456789, -100000, -500, -1, 0, 1, 500, 100000, 123456789]
const signedAs = async (minor: number, locale: string) => [
  cellOf({ kind: "int" }, minor, locale), cellOf({ kind: "int" }, minor, locale, true), cellOf({ kind: "decimal" }, String(minor), locale), cellOf({ kind: "decimal" }, String(minor), locale, true),
  cellOf({ kind: "quantity", unit: { code: "kg" } }, { amount: String(minor) }, locale), displayText("number", minor, [], locale), displayText("money", { amount: String(minor), currency: "EGP" }, [], locale),
  ...["", "USD", "EGP", "KWD"].map(currency => figure(0, "int", currency, locale).show(minor)), totalOf(String(minor), locale), totalOf(String(minor), locale, "EGP"),
  ...(await Promise.all(["USD", "EGP"].map(currency => adapted(money(minor, currency, true), locale)))).flat()]
none("A signed number does not keep its sign in front on an Arabic page, or its text changes.", (await Promise.all(amounts.map(async minor => {
  const [english, arabic] = await Promise.all([signedAs(minor, "en"), signedAs(minor, "ar")])
  return arabic.flatMap((text, at) => text.replace(/[\u2066\u2069]/g, "") !== english[at] || /[\u2066-\u2069]/.test(english[at]!) || /^[+\u2212]/.test(english[at]!) !== /^\u2066[+\u2212][^\u2069]*\d\u2069/.test(text) ? [at + ": " + JSON.stringify([english[at], text])] : [])
}))).flat())

const table: Readonly<Record<string, string>> = { ...pageMessages, ...pipelineMessages, ...messages, ...panelMessages }
const written = readdirSync(import.meta.dir).filter(file => /^(?:studio|source)-/.test(file) && !/test|studio-(?:text|told|tools)/.test(file) && file.endsWith(".ts")).flatMap(file => {
  const texts: string[] = [], read = (node: ts.Node) => {
    if (ts.isStringLiteralLike(node) && !ts.isBinaryExpression(node.parent) && /^[A-Z+][^<>{}=;]* /.test(node.text)) texts.push(node.text)
    ts.forEachChild(node, read)
  }
  read(ts.createSourceFile(file, readFileSync(join(import.meta.dir, file), "utf8"), ts.ScriptTarget.Latest, true))
  return texts
})
none("A fixed Studio text is put together by a pattern. Give it its own Arabic.", written.length < 500 ? ["Only " + written.length + " texts found"] : [...new Set(written)].filter(text =>
  !Object.hasOwn(table, text) && /\u2068[^\u2069]*[A-Za-z\u0600-\u06ff]/.test(arabicText(text, noWords))))

const stages = ["draft", "pending", "approved"]
const kind = (name: string, fields: Record<string, unknown>, links = {}) => ({ kind: "entity", payload: { extensions: { "norn.v2/1.0.0": { object: { name: "shop." + name, properties: fields, links, unique: [["ref"]] } } } } })
const staged = [kind("Order", { ref: { type: { kind: "text" } }, stage: { type: { kind: "enum", values: stages } } }),
  kind("StepEvent", { ref: { type: { kind: "text" } }, from_stage: { type: { kind: "text" } }, to_stage: { type: { kind: "text" } } }, { record: { target: "shop.Order", cardinality: { to: "one" } } })]
const steps = localizeModel(projectModel(staged), Object.fromEntries(stages.map((stage, at) => ["enumValue:shop.Order.stage=" + stage, "مرحلة " + at])))
  .objects.find(object => object.type === "shop.StepEvent")
none("A step does not use its record's Arabic stage names.", steps ? ["from_stage", "to_stage"].flatMap(key => stages.filter((stage, at) => steps.fields.find(field => field.key === key)?.values[stage] !== "مرحلة " + at).map(stage => key + "=" + stage)) : ["No steps"])

const script = (file: string) => readFileSync(join(import.meta.dir, file), "utf8")
const answers = [...script("studio-form-errors.ts").matchAll(/^  \w+: "(Not published\. [^"]+)",$/gm), ...script("studio-store.ts").matchAll(/new Outdated\("([^"]+)"\)/g)].map(match => match[1]!)
none("An answer to publishing or checking has no Arabic.", answers.length < 6 ? ["Only " + answers.length + " answers found"] : answers.filter(text => /[A-Za-z]/.test(arabicText(text, noWords))))

const studio = await sampleStudio()
try {
  const words = panelWords(studio.project(), dir), english = new Set<string>(), moved = new Set<string>(), untold = new Set<string>()
  const { panels, refusals } = walkPanels(studio, ["ontology", "model", "workflow", "declarations", "apps", "transfer", "page", "surfaces", "blocks", "views", "data", "feeds", "rules", "decisions", "vocabulary", "access", "roles", "groups", "scenarios", "test", "releases"])
  const people = new Set(["Alex", "Kim", "Pat", "Sam"])
  const left = (text: string) => [text.replace(/[\u2066-\u2069]/g, ""), ...[...text.matchAll(/\u2068([^\u2068\u2069]*)\u2069/g)].map(slot => slot[1]!)].join("\n").split(/ · |\n|, |،| → /).map(part => part.trim().replace(/^\+ /, "")).filter(part => /[A-Za-z]{2}/.test(part) && !/[\u0600-\u06ff]/.test(part) && !part.split(/ \(|\)$/).filter(Boolean).every(name => words.names.has(name)) && !people.has(part) && !code.test(part) && !/[<>={}]|^\w+\(/.test(part))
  for (const panel of panels) {
    const said = panelText(panel, words)
    const sent = typedValues(panel, said.fields.map(field => field.value), words)
    if (kept({ ...said, fields: said.fields.map((field, at) => ({ ...field, value: sent[at]! })) }) !== kept(panel)) moved.add(panel.section + "/" + panel.item)
    visitPanel(said, text => { for (const part of left(text)) english.add(part); return text })
    const blank = visitPanel(panel, () => "")
    for (const text of [...(blank.path?.cards ?? []).flatMap(card => card.facts).flatMap(fact => [fact.label, fact.value, fact.next, fact.note]),
      ...(blank.access ?? []).flatMap(page => page.groups).filter(group => !group.source).flatMap(group => group.rows).flatMap(row => [row.label, row.detail])]) if (text) untold.add(panel.section + ": " + text)
    for (const layout of said.layouts) for (const row of layout.rows) {
      const { rows, facts, highlights, progress, actions } = studioLayout(layout, [], row.id)
      for (const text of [...rows.flatMap(item => [item.title, item.status, item.amountLabel]), ...[...facts, ...highlights].flatMap(item => [item.label, item.value]), ...[...progress, ...actions].map(item => item.label)])
        for (const part of left(text)) english.add(part)
    }
  }
  for (const message of refusals) for (const part of left(refusalText(message, words))) english.add(part)
  none("A Studio panel or refusal has no Arabic text.", [...english])
  none("A text in a workflow card or under Access is never translated.", [...untold])
  none("Translation changed an id, a value or a stamp.", [...moved])

  const live = studio.project(), draft = structuredClone(live) as any
  const nothing = { ...structuredClone(live), apps: [], objects: [], domains: [], duties: [], groups: [] }
  for (const object of draft.objects) {
    const { model } = object
    object.name += " two"; object.history = !object.history; model.initial = "fresh"
    if (model.fields.length) {
      model.fields[0].label = "Subject"; model.fields[0].required = !model.fields[0].required
      model.fields.at(-1).kind = model.fields.at(-1).kind === "int" ? "text" : "int"
    }
    model.fields.push({ key: "extra", label: "Extra", kind: "text", required: true })
    if (model.fields.length > 4) model.fields.splice(2, 1)
    if (model.steps[0]) { model.steps[0].label = "Send on"; model.steps[0].task = false; model.steps.pop() }
    if (model.rules[0]) model.rules[0].value = "7"
    if (model.roles[0]) model.roles[0].label = "Lead"
  }
  for (const app of draft.apps) {
    Object.assign(app, { title: app.title + " two", space: "Elsewhere", size: 5, accent: "amber", icon: "list", titleField: "extra", sampleCsv: "x", destinations: {}, vocabulary: [{}], scenario: [{}], examples: [{}], blocks: [{}], views: [{}] })
    if (app.pipeline) { app.pipeline.name = "Second"; app.pipeline.keyColumn = "k"; app.pipeline.fields[0].column = "zz"; app.pipeline.fields.pop() }
  }
  draft.duties[0].label = "Lead team"; draft.duties.pop()
  const changed = panelWords(draft, dir)
  const known = { names: new Set([...words.names, ...changed.names, "Subject"]), labels: words.labels }
  const lines = [[nothing, live], [live, nothing], [live, draft], [draft, live]].flatMap(([before, after]) => impact(before as typeof live, after as typeof live))
  const authoredNames = [...known.names].filter(name => name.includes(" ")).sort((a, b) => b.length - a.length)
  const foreign = lines.filter(line => {
    const said = arabicText(line, known).replace(/[\u2066-\u2069]/g, "")
    return !/[\u0600-\u06ff]/.test(said) || / (?:to|from|is|in|for|and|or|keep|records|required|optional|duty|rule|field|role|route|mapping|create|edit|column) /.test(" " + authoredNames.reduce((text, name) => text.replaceAll(name, ""), said.replace(/«[^»]*»/g, "")) + " ")
  })
  none("A release change has no Arabic text.", foreign)
  if (panels.length < 400 || lines.length < 150) throw Error("The walk reached only " + panels.length + " panels and " + lines.length + " release changes.")
  console.log("Studio reads in Arabic: " + panels.length + " panels, " + refusals.size + " refusals and " + lines.length + " release changes.")
} finally { studio.close() }
