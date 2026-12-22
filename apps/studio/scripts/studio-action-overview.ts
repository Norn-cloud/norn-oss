import { accessPolicyId, domainCatalog, readSecurity } from "../exact/security-model.ts"
import type { Condition } from "../exact/access-relation.ts"
import { draftRelation } from "./studio-compile.ts"
import type { Blueprint, DraftDeclaration, DraftDomain, DraftType } from "../exact/studio-schema.ts"
import type { Expression } from "../exact/expression.ts"
import type { ActionCheck, ActionOverview, ActionPart, Said } from "../exact/studio-view.ts"
import { describeRule } from "../exact/rule-sentence.ts"
import type { actionScope, actionSpec } from "./studio-actions.ts"
import { fieldName, objectScope, objectTitle, ruleScope } from "./studio-declarations.ts"
import { transitionsFor } from "./studio-laws.ts"
import { names } from "./studio-form.ts"
import { behaviorText } from "../exact/behavior-locale.ts"
import { defaultDuty } from "./studio-ontology.ts"

type Action = ReturnType<typeof actionSpec>
export function declarationName(decl: DraftDeclaration) {
  const title = decl.spec.label
  return typeof title === "string" && title.trim() ? title : names(decl.id)
}

export function refusalName(d: DraftDomain, code: string) {
  const r = d.declarations.find((x) => x.kind === "refusal" && x.id === code)
  return r ? declarationName(r) : names(code)
}

const said = (en: string, ar: string): Said => ({ en, ar })
const both = (text: string) => said(text, behaviorText(text, "ar"))
const listed = (items: readonly Said[]) => said(items.map((i) => i.en).join(", "), items.map((i) => i.ar).join("، "))
const lead = (en: string, ar: string, rest: Said) => said(en + rest.en, ar + rest.ar)

export function roleLabels(project: Blueprint): Record<string, string> {
  return Object.fromEntries(project.duties.map((duty) => [duty.id, duty.label || names(duty.id)]))
}

function compiledRelation(dir: string, project: Blueprint) {
  try {
    return draftRelation(dir, project)
  } catch {
    return undefined
  }
}

const runGrants = (relation: ReturnType<typeof compiledRelation>, id: string) =>
  relation?.grants.filter((g) => g.capability === "run" && g.target === id) ?? []
export const grantedRoles = (project: Blueprint, dir: string, id: string) =>
  [...new Set(runGrants(compiledRelation(dir, project), id).map((g) => g.role))]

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

export function separationsFor(project: Blueprint, id: string) {
  return readSecurity(project).separations.filter((rule) => rule.action === id)
}

export function actionOverview(
  project: Blueprint, dir: string, d: DraftDomain, action: Action, decl: DraftDeclaration, scope: ReturnType<typeof actionScope>,
): ActionOverview {
  const id = d.namespace + "." + decl.id
  const base = d.namespace + "/action/" + decl.id
  const checks: ActionCheck[] = []
  const parts: ActionPart[] = []
  const meta = ruleScope(scope, { kind: "bool" })
  const speak = (tree: object, over = meta): Said => said(describeRule(tree as Expression, over, "en"), describeRule(tree as Expression, over, "ar"))
  const soft = (text: string) => (/^.[A-Z\d]/.test(text) ? text : text.charAt(0).toLowerCase() + text.slice(1))
  const full = { ...meta, names: Object.fromEntries(Object.entries(meta.names ?? {}).map(([key, name]) =>
    [key, name.system || key.startsWith("input.") ? name : { ...name, label: name.group + " " + soft(name.label) }])) }
  const lower = (text: Said) => said(soft(text.en), text.ar)
  const objectOf = (name: string) => d.objects.find((o) => o.name === name)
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
  const access = (section: string, item: string) => ({ app: "domain/" + d.namespace, section, item })
  const here = (item: string) => ({ app: "", section: "declarations", item })
  const check = (key: string, kind: string, name: Said, requirement: Said, reason: Said, target: { app: string; section: string; item: string }) =>
    checks.push({ id: key, kind, name, requirement, reason, ...target })

  const relation = compiledRelation(dir, project)
  const grants = runGrants(relation, id)
  const requester = (c: Condition) => !("raw" in c) && c.principal && c.op === "ne" && c.value === "subject_id"
  const label = (role: string) => {
    const text = project.duties.find((duty) => duty.id === role)?.label || names(role)
    const preset = project.objects.some((object) => ["editor", "reviewer"].some((key) => text === names(key) && role === defaultDuty(object.source, key)))
    return preset ? both(text) : said(text, text)
  }
  const roles = [...grants.filter((g) => g.member), ...grants.filter((g) => !g.member)].map((g) => {
    const when = g.conditions.filter((c) => !requester(c)).map((c) =>
      "raw" in c ? said("a native condition holds", "يتحقق شرط أصلي") : said(soft(names(c.field)) + " is " + names(c.value), names(c.field) + " يساوي " + names(c.value)))
    const role = label(g.role)
    return when.length ? said(role.en + " when " + when.map((w) => w.en).join(" and "), role.ar + " عندما " + when.map((w) => w.ar).join(" و")) : role
  })
  const distinct = [...new Map(roles.map((role) => [role.en, role])).values()]
  check("who", "person", said("Who may act", "من يحق له التنفيذ"),
    distinct.length ? listed(distinct) : relation?.actions.some((a) => a.id === id) ? said("No role can run this yet", "لا يوجد دور يمكنه التنفيذ بعد") :
      said("Members of the access policy", "أعضاء سياسة الوصول"),
    said("Not allowed", "غير مسموح"), access("security", d.access ? "policy:" + accessPolicyId(domainCatalog(d)) : ""))
  for (const rule of separationsFor(project, id)) {
    const { spec } = rule
    const place = access("separation", "rule:" + rule.id)
    const primary = action.bindings.find((b) => b.mode === "consume") ?? action.bindings.find((b) => b.mode === "pin") ?? action.bindings[0]
    if (spec.rule === "makerChecker" || spec.rule === "independentActor") {
      const binding = spec.rule === "independentActor" ? spec.binding ?? primary?.name : primary?.name
      const fields = spec.rule === "makerChecker" ? [spec.requesterField] : spec.actorFields
      const people = listed(fields.map((field) => lower(property(binding ?? "", field))))
      check("separation:" + rule.id, "people", said("Separate people", "فصل الأشخاص"),
        said("A different person from " + people.en, "شخص مختلف عن " + people.ar), said("Not allowed", "غير مسموح"), place)
    } else if (spec.rule === "priorApproval") {
      const actions = listed(spec.approvalActions.map((name) => {
        const target = d.declarations.find((x) => x.kind === "action" && d.namespace + "." + x.id === name)
        const text = target ? declarationName(target) : names(name.split(".").at(-1)!)
        return said(text, text)
      }))
      check("separation:" + rule.id, "people", said("Approval first", "الموافقة أولًا"), lead("After ", "بعد ", actions), said("Not allowed", "غير مسموح"), place)
    } else check("separation:" + rule.id, "people", said("Emergency stop", "إيقاف طارئ"),
      said("No emergency stop is active", "لا يوجد إيقاف طارئ نشط"), said("Not allowed", "غير مسموح"), place)
  }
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
  return { item: base, label: declarationName(decl), checks, parts }
}
