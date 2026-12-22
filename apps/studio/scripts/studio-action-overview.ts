import { dutyName, readSecurity } from "../exact/security-model.ts"
import { claimLabels, claimWording, sealedBy, settled, type Condition, type Grant } from "../exact/access-relation.ts"
import { draftRelation } from "./studio-compile.ts"
import type { Blueprint, DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import type { Expression } from "../exact/expression.ts"
import { formatExpression } from "../exact/expression.ts"
import type { actionSpec } from "./studio-actions.ts"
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

const operators: Record<string, [string, string]> = {
  lt: ["is below", "أقل من"],
  le: ["is at most", "لا يتجاوز"],
  gt: ["is above", "أكبر من"],
  ge: ["is at least", "لا يقل عن"],
  eq: ["is", "يساوي"],
  ne: ["is not", "لا يساوي"],
  and: ["and", "و"],
  or: ["or", "أو"],
}

function describe(expr: Expression, arabic: boolean): string {
  const operator = operators[expr.op]
  if (Array.isArray(operator))
    return expr.args.map((arg) => describe(arg as Expression, arabic)).join(" " + operator[arabic ? 1 : 0] + " ")
  if (expr.op === "ref" && !arabic)
    return String(expr.args[0])
      .replace(/^input\./, "")
      .replace(/[._]/g, " ")
  return formatExpression(expr)
}

function compiledRelation(dir: string, project: Blueprint) {
  try {
    return draftRelation(dir, project)
  } catch {
    return undefined
  }
}

const canonicalCondition = (c: Condition) => JSON.stringify("raw" in c ? [c.raw] : "marking" in c ? [c.marking, c.field, c.binding] : [c.field, c.op, c.value, c.principal, c.binding])

export function actionSummary(project: Blueprint, dir: string, d: DraftDomain, action: Action, id: string, arabic: boolean) {
  const text = (en: string, ar: string) => (arabic ? ar : en)
  const list = (items: readonly string[]) => items.join(text(", ", "، "))
  const security = readSecurity(project)
  const actionId = d.namespace + "." + id
  const label = (role: string) => {
    const title = project.duties.find((d) => d.id === role)?.label || names(role)
    const preset = project.objects.some((object) =>
      ["editor", "reviewer"].some((key) => title === names(key) && role === defaultDuty(object.source, key)),
    )
    const suffix = project.duties.some((d) => d.id === role) ? dutyName(project, role).slice(title.length) : ""
    return (arabic && preset ? behaviorText(title, "ar") : title) + suffix
  }
  const markingName = (id: string) => security.markings.find((m) => m.marking === id)?.spec.label ?? names(id)
  const relation = compiledRelation(dir, project)
  const grants = (relation ? settled(relation) : []).filter((g) => g.capability === "run" && g.target === actionId)
  const requester = (c: Condition) => !("raw" in c || "marking" in c) && c.principal && c.op === "ne" && c.value === "subject_id"
  const hoisted = (c: Condition) => requester(c) && grants.every((g) => g.conditions.some((x) => canonicalCondition(x) === canonicalCondition(c)))
  const condition = (c: Condition) => {
    if ("raw" in c) return text("a native condition", "شرط أصلي")
    if ("marking" in c) return text("you may see ", "يمكنك رؤية ") + markingName(c.marking)
    if (requester(c)) return (c.binding === undefined ? "" : c.binding + ".") + c.field + text(" is not you", " ليس أنت")
    const value = c.principal ? text("your ", "") + c.value : c.value
    return c.field + (c.op === "eq" ? " = " : " " + (operators[c.op]?.[arabic ? 1 : 0] ?? c.op) + " ") + value
  }
  const grantee = (g: Grant) => {
    const when = g.conditions.filter((c) => !hoisted(c)).map(condition)
    return label(g.role) + (g.member ? text(" (member)", " (عضو)") : "") +
      (when.length ? text(" when ", " عندما ") + when.join(text(" and ", " و ")) : "")
  }
  const roles = [...new Set([...grants.filter((g) => g.member), ...grants.filter((g) => !g.member)].map(grantee))]
  const actionLabel = (target: string) => {
    const decl = d.declarations.find((x) => x.kind === "action" && d.namespace + "." + x.id === target)
    return decl ? declarationName(decl) : names(target.slice(target.lastIndexOf(".") + 1))
  }
  const claims: string[] = []
  const needs = action.inputs.map((i) => names(i.name))
  for (const { spec } of security.separations.filter((rule) => rule.action === actionId)) {
    if (spec.rule === "makerChecker" || spec.rule === "independentActor") {
      const fields = spec.rule === "makerChecker" ? [spec.requesterField] : spec.actorFields
      const binding = spec.rule === "independentActor" ? spec.binding : undefined
      const object = d.objects.find((o) => o.name === action.bindings.find((b) => b.name === binding)?.object)
      const personFields = fields.map((field) => object?.presentation?.[field]?.label || names(field))
      const context = binding ? text(" on ", " في ") + (object?.title || names(binding)) : ""
      needs.push(text("a different person from ", "شخصًا مختلفًا عن ") + list(personFields) + context)
    } else {
      const title = arabic ? behaviorText(claimLabels[spec.rule], "ar") : claimLabels[spec.rule]
      claims.push(title + (spec.rule === "priorApproval" ? text(" by ", " من ") + list(spec.approvalActions.map(actionLabel)) : ""))
    }
  }
  const changes: string[] = []
  const refusals: string[] = []
  for (const binding of action.bindings) {
    const object = d.objects.find((o) => o.name === binding.object)
    const name = object?.title || binding.object
    const machine = transitionsFor(d, binding.object, id)
    if (binding.mode === "produce")
      changes.push(text("creates ", "ينشئ ") + name + (machine ? text(" in ", " في ") + machine.initial : ""))
    else {
      const t = machine?.transition
      needs.push(name + (t ? text(" in ", " في ") + t.from : ""))
      if (binding.mode === "consume") changes.push(text("consumes ", "يستهلك ") + name)
      if (t) {
        changes.push(text("moves " + name + " to ", "ينقل " + name + " إلى ") + t.to)
        if (t.when) refusals.push(text("unless ", "ما لم يتحقق ") + describe(t.when as Expression, arabic))
      }
    }
  }
  for (const w of action.writes) {
    const target = describe({ op: "ref", args: [w.binding + "." + w.property] }, arabic)
    const source = describe(w.expression as Expression, arabic)
    changes.push(text("sets " + target + " to " + source, "يضبط " + target + " على " + source))
  }
  for (const w of action.links)
    changes.push(
      text("links ", "يربط ") +
        w.binding +
        "." +
        w.property +
        text(" to ", " بـ ") +
        ("target" in w ? w.target : describe(w.expression as Expression, arabic)),
    )
  for (const w of action.ownedRows) changes.push(text("updates ", "يحدّث ") + w.binding + "." + w.collection)
  for (const t of action.timers)
    changes.push(text("schedules ", "يجدول ") + t.action + text(" after ", " بعد ") + t.after)
  for (const t of action.transfers)
    changes.push(
      text("transfers ", "يحوّل ") +
        describe(t.amount as Expression, arabic) +
        text(" from ", " من ") +
        t.from +
        text(" to ", " إلى ") +
        t.to,
    )
  for (const c of action.commands)
    changes.push(text("sends ", "يرسل ") + c.operation + " " + c.doctype + text(" to ", " إلى ") + c.connector)
  for (const guard of action.guards)
    refusals.push(
      text("when ", "عندما ") +
        describe(guard.expression as Expression, arabic) +
        " (" +
        refusalName(d, guard.refusal) +
        ")",
    )
  const sealed = relation?.grants.filter((g) => g.capability === "run" && g.target === actionId).map((g) => sealedBy(g.conditions)).find(Boolean)
  const who = sealed
    ? text("The cell refuses everyone, because the separation rule reads ", "ترفض الخلية الجميع لأن قاعدة الفصل تقرأ ") + names(sealed.field) +
      text(", marked ", " المميز بعلامة ") + markingName(sealed.marking) + text(", and the action writes unmarked fields", " والإجراء يكتب حقولًا بلا علامة")
    : roles.length
    ? text("Available to ", "متاح لـ ") + list(roles)
    : relation?.actions.some((a) => a.id === actionId)
      ? text("No role has this action", "لم تُمنح صلاحية هذا الإجراء لأي دور")
      : d.access
        ? text("Access follows ", "تُحدّد الصلاحية وفق ") + d.access
        : text("Choose an access policy", "اختر سياسة الوصول")
  const effects = list(changes)
  return (
    [
      who,
      needs.length ? text("Requires ", "يتطلب ") + list(needs) : "",
      effects.charAt(0).toUpperCase() + effects.slice(1),
      refusals.length ? text("Refuses ", "يرفض ") + list(refusals) : "",
      claims.length ? (arabic ? behaviorText(claimWording, "ar") : claimWording) + ": " + list(claims) : "",
    ]
      .filter(Boolean)
      .join(". ") + "."
  )
}
