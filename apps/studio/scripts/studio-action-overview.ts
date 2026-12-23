import type { Blueprint, DraftDeclaration, DraftDomain, DraftType } from "../exact/studio-schema.ts"
import type { Expression } from "../exact/expression.ts"
import type { ActionCheck, ActionOverview, ActionPart, Said } from "../exact/studio-view.ts"
import { describeRule } from "../exact/rule-sentence.ts"
import type { actionScope, actionSpec } from "./studio-actions.ts"
import { fieldName, findObject, objectScope, objectTitle, ruleScope, type SourceDomain } from "./studio-declarations.ts"
import { transitionsFor } from "./studio-laws.ts"
import { names } from "./studio-form.ts"
import { behaviorText, readyWords } from "../exact/behavior-locale.ts"
import { defaultDuty } from "./studio-ontology.ts"

await readyWords("ar")

type Action = ReturnType<typeof actionSpec>
export function declarationName(decl: DraftDeclaration) {
  const title = decl.spec.label
  return typeof title === "string" && title.trim() ? title : names(decl.id)
}

export function refusalName(d: DraftDomain, code: string) {
  const r = d.declarations.find((x) => x.kind === "refusal" && x.id === code)
  return r ? declarationName(r) : names(code)
}

export const said = (en: string, ar: string): Said => ({ en, ar })
const both = (text: string) => said(text, behaviorText(text, "ar"))
export const listed = (items: readonly Said[]) => said(items.map((i) => i.en).join(", "), items.map((i) => i.ar).join("، "))
const lead = (en: string, ar: string, rest: Said) => said(en + rest.en, ar + rest.ar)

export function roleLabels(project: Blueprint): Record<string, string> {
  return Object.fromEntries(project.duties.map((duty) => [duty.id, duty.label || names(duty.id)]))
}

export function roleName(project: Blueprint, role: string): Said {
  const text = roleLabels(project)[role] ?? names(role)
  const preset = project.objects.some((object) => ["editor", "reviewer"].some((key) => text === names(key) && role === defaultDuty(object.source, key)))
  return preset ? both(text) : said(text, text)
}

const kinds: Partial<Record<DraftType["kind"], string>> = {
  int: "Whole number", decimal: "Decimal number", text: "Text", bool: "Yes or no", date: "Date", instant: "Date and time",
  duration: "Length of time", currency: "Currency", enum: "One of a list", list: "List", record: "Group of values",
}
function kindName(type: DraftType): Said {
  if (type.kind === "named") return kindName(type.inner)
  if (type.kind === "option") {
    const inner = kindName(type.inner)
    return said(inner.en + ", optional", inner.ar + "، اختياري")
  }
  return both(kinds[type.kind] ?? type.kind)
}

const spans: Record<string, [string, string, string]> = {
  Y: ["year", "years", "سنة"], M: ["month", "months", "شهر"], W: ["week", "weeks", "أسبوع"], D: ["day", "days", "يوم"],
  TH: ["hour", "hours", "ساعة"], TM: ["minute", "minutes", "دقيقة"], TS: ["second", "seconds", "ثانية"],
}
function duration(text: string): Said {
  const [date = "", time = ""] = text.slice(1).split("T")
  const units = [[date, ""], [time, "T"]].flatMap(([part, prefix]) => [...part!.matchAll(/(\d+)([A-Z])/g)].map((m) => [m[1]!, spans[prefix + m[2]!]] as const))
  if (!text.startsWith("P") || !units.length || units.some(([, unit]) => !unit)) return said(text, text)
  return said(units.map(([n, unit]) => n + " " + unit![n === "1" ? 0 : 1]).join(" "), units.map(([n, unit]) => n + " " + unit![2]).join(" و"))
}

export function actionOverview(
  project: Blueprint, d: SourceDomain, action: Action, decl: DraftDeclaration, scope: ReturnType<typeof actionScope>,
): ActionOverview {
  const base = d.namespace + "/action/" + decl.id
  const checks: ActionCheck[] = []
  const parts: ActionPart[] = []
  const meta = ruleScope(scope, { kind: "bool" })
  const speak = (tree: object, over = meta): Said => said(describeRule(tree as Expression, over, "en"), describeRule(tree as Expression, over, "ar"))
  const soft = (text: string) => (/^.[A-Z\d]/.test(text) ? text : text.charAt(0).toLowerCase() + text.slice(1))
  const full = { ...meta, names: Object.fromEntries(Object.entries(meta.names ?? {}).map(([key, name]) =>
    [key, name.system || key.startsWith("input.") ? name : { ...name, label: name.group + " " + soft(name.label) }])) }
  const lower = (text: Said) => said(soft(text.en), text.ar)
  const objectOf = (name: string) => findObject(d, name)
  const bound = (name: string) => objectOf(action.bindings.find((b) => b.name === name)?.object ?? "")
  const property = (binding: string, field: string) => {
    const object = bound(binding)
    const shown = object ? fieldName(object, field, "") : { label: names(field) }
    return "system" in shown && shown.system ? both(shown.label) : said(shown.label, shown.label)
  }
  const title = (name: string) => {
    const object = objectOf(name)
    return object ? objectTitle(object) : names(name)
  }
  const here = (item: string) => ({ app: "", section: "declarations", item })
  const check = (key: string, kind: string, name: Said, requirement: Said, reason: Said, target: { app: string; section: string; item: string }) =>
    checks.push({ id: key, kind, name, requirement, reason, ...target })

  check("who", "person", said("Who may act", "من يحق له التنفيذ"),
    d.readerRoles?.length ? listed(d.readerRoles.map((role) => roleName(project, role))) : said("Members of the access policy", "أعضاء سياسة الوصول"),
    said("Not allowed", "غير مسموح"), { app: "", section: "ontology", item: d.namespace })
  const early: (() => void)[] = []
  const late: (() => void)[] = []
  for (const binding of action.bindings) {
    const object = title(binding.object)
    const machine = transitionsFor(d, binding.object, decl.id)
    const stage = (value: string) => {
      const owner = objectOf(binding.object)
      const text = (owner && fieldName(owner, "status", "").values[value]) || names(value)
      return said(text, text)
    }
    const mode = { pin: said("Must already exist", "يجب أن يكون موجودًا"), produce: said("Created by this action", "ينشئه هذا الإجراء"), consume: said("Used up by this action", "يستهلكه هذا الإجراء") }[binding.mode]
    const start = binding.mode === "produce" && machine ? said(" in " + stage(machine.initial).en, " في " + stage(machine.initial).ar) : said("", "")
    parts.push({ id: base + "/bindings/" + action.bindings.indexOf(binding), group: "bindings", label: said(object, object), detail: said(mode.en + start.en, mode.ar + start.ar) })
    const transition = binding.mode === "produce" ? undefined : machine?.transition
    if (!transition) continue
    const owner = d.declarations.find((x) => x.kind === "lifecycle" && x.owner === binding.object)!
    const index = (owner.spec.transitions as { action: string }[]).findIndex((t) => t.action === decl.id)
    const place = here(d.namespace + "/lifecycle/" + owner.id + "/transition/" + index)
    const reason = refusalName(d, transition.refusal)
    ;(transition.guardOrder === "before" ? early : late).push(() => {
      check("stage:" + binding.name, "stage", said("Stage", "المرحلة"), said(object + " is in " + stage(transition.from).en, object + " في " + stage(transition.from).ar), said(reason, reason), place)
      if (transition.when) check("when:" + binding.name, "stage", said("Stage condition", "شرط المرحلة"),
        speak(transition.when, ruleScope(objectScope(d, binding.object, "item", "ctx." + binding.name), { kind: "bool" })), said(reason, reason), place)
    })
    parts.push({ id: place.item, group: "writes", label: said(object + " · Stage", object + " · المرحلة"), detail: said("Moves to " + stage(transition.to).en, "ينتقل إلى " + stage(transition.to).ar) })
  }
  early.forEach((add) => add())
  action.guards.forEach((guard, i) => {
    const reason = refusalName(d, guard.refusal)
    check("guard:" + i, "rule", said("Rule", "قاعدة"), lead("Refused when ", "يُرفض عندما ", lower(speak(guard.expression))), said(reason, reason), here(base + "/guards/" + i))
  })
  late.forEach((add) => add())
  for (const name of new Set(action.bindings.filter((b) => b.mode !== "consume").map((b) => b.object)))
    for (const law of d.declarations.filter((x) => x.kind === "invariant" && x.owner === name))
      check("law:" + name + ":" + law.id, "always", said("Always true", "صحيح دائمًا"),
        lead(title(name) + ": ", title(name) + ": ", lower(speak(law.spec.expression as object, ruleScope(objectScope(d, name, "item", "item"), { kind: "bool" })))),
        said("Not saved", "لا يُحفظ"), here(d.namespace + "/invariant/" + law.id))

  const part = (group: string, i: number, name: Said, detail: Said) => parts.push({ id: base + "/" + group + "/" + i, group, label: name, detail })
  const place = (binding: string, field: string) => {
    const shown = property(binding, field), object = bound(binding) ? objectTitle(bound(binding)!) : names(binding)
    return said(object + " · " + shown.en, object + " · " + shown.ar)
  }
  action.inputs.forEach((input, i) => part("inputs", i, said(names(input.name), names(input.name)), kindName(input.type)))
  action.writes.forEach((write, i) => part("writes", i, place(write.binding, write.property), lead("Set to ", "يُضبط على ", lower(speak(write.expression, full)))))
  action.links.forEach((link, i) => part("links", i, place(link.binding, link.property),
    "target" in link ? said("Linked to " + (bound(link.target) ? objectTitle(bound(link.target)!) : names(link.target)), "مرتبط بـ " + (bound(link.target) ? objectTitle(bound(link.target)!) : names(link.target))) :
      lead("Linked by ", "مرتبط عبر ", lower(speak(link.expression)))))
  action.ownedRows.forEach((row, i) => part("ownedRows", i, place(row.binding, row.collection), said("Filled from " + names(row.input), "تُملأ من " + names(row.input))))
  action.timers.forEach((timer, i) => {
    const target = d.declarations.find((x) => x.kind === "action" && x.id === timer.action)
    const name = target ? declarationName(target) : names(timer.action)
    part("timers", i, said(names(timer.id), names(timer.id)), said("Runs " + name + " after " + duration(timer.after).en, "يشغّل " + name + " بعد " + duration(timer.after).ar))
  })
  action.transfers.forEach((transfer, i) => {
    const amount = lower(speak(transfer.amount)), from = names(transfer.from), to = names(transfer.to)
    part("transfers", i, said(names(transfer.ledger), names(transfer.ledger)), said("Moves " + amount.en + " from " + from + " to " + to, "ينقل " + amount.ar + " من " + from + " إلى " + to))
  })
  action.commands.forEach((command, i) => part("commands", i, said(command.doctype, command.doctype),
    said(names(command.operation) + " in " + names(command.connector), behaviorText(command.operation, "ar") + " في " + names(command.connector))))
  return { item: base, label: declarationName(decl), people: [], checks, parts }
}
