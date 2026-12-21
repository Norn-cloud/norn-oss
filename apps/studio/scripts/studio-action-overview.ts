import { domainMembers, readSecurity, securityCatalogs } from "../exact/security-model.ts"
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

export function actionSummary(project: Blueprint, d: DraftDomain, action: Action, id: string, arabic: boolean) {
  const text = (en: string, ar: string) => (arabic ? ar : en)
  const list = (items: readonly string[]) => items.join(text(", ", "، "))
  const security = readSecurity(project)
  const policy = security.policies.find(
    (p) => p.namespace === d.namespace && p.namespace + "." + p.id === d.access,
  )?.spec
  const grants = policy?.grants ?? []
  const actionId = d.namespace + "." + id
  const label = (role: string) => {
    const title = project.duties.find((d) => d.id === role)?.label || names(role)
    const preset = project.objects.some((object) =>
      ["editor", "reviewer"].some((key) => title === names(key) && role === defaultDuty(object.source, key)),
    )
    return arabic && preset ? behaviorText(title, "ar") : title
  }
  const catalog = securityCatalogs(project).find((c) => c.namespace === d.namespace)
  const members = catalog ? domainMembers(project, catalog) : (d.readerRoles ?? [])
  const roles = [
    ...new Set([
      ...members.map(label),
      ...grants
        .filter((g) => g.action === actionId && !members.includes(g.role))
        .map(
          (g) =>
            label(g.role) +
            (g.when?.length
              ? text(" when ", " عندما ") + g.when.map((x) => x.field + " = " + x.equals).join(text(" and ", " و "))
              : ""),
        ),
    ]),
  ]
  const needs = action.inputs.map((i) => names(i.name))
  for (const { spec } of security.separations.filter((rule) => rule.action === actionId)) {
    if (spec.rule === "makerChecker" || spec.rule === "independentActor") {
      const fields = spec.rule === "makerChecker" ? [spec.requesterField] : spec.actorFields
      const binding = spec.rule === "independentActor" ? spec.binding : undefined
      const object = d.objects.find((o) => o.name === action.bindings.find((b) => b.name === binding)?.object)
      const personFields = fields.map((field) => object?.presentation?.[field]?.label || names(field))
      const context = binding ? text(" on ", " في ") + (object?.title || names(binding)) : ""
      needs.push(text("a different person from ", "شخصًا مختلفًا عن ") + list(personFields) + context)
    } else if (spec.rule === "priorApproval")
      needs.push(text("prior approval by ", "موافقة مسبقة من ") + list(spec.approvalActions))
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
  const who = roles.length
    ? text("Available to ", "متاح لـ ") + list(roles)
    : grants.length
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
    ]
      .filter(Boolean)
      .join(". ") + "."
  )
}
