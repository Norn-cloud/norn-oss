import type { Blueprint } from "../exact/studio-schema.ts"
import type { Compilation } from "./studio-compile.ts"
import { entry, type Context, type Form } from "./studio-form.ts"
import { openLines, type Closed } from "./studio-closed.ts"
import { told } from "./studio-told.ts"
import { declarationName } from "./studio-action-overview.ts"
import { actionForm, actionKinds, actionSource } from "./studio-actions.ts"
import { lawForm, lawKinds, lawSource } from "./studio-laws.ts"
import { declarationItem, engineMessage, withInstalled, type SourceDomain } from "./studio-declarations.ts"
import { scenarioForm, scenarioSteps } from "./studio-draft-scenario.ts"

const kinds = ["refusal", "ledger", "action", ...lawKinds, "scenario"]
export function declarationSources(domain: SourceDomain) {
  const sources: string[] = []
  const ids = new Set<string>()
  for (const x of domain.declarations) {
    const id = x.kind + "/" + x.id
    if (ids.has(id)) throw Error("Duplicate declaration " + id)
    ids.add(id)
    if (!kinds.includes(x.kind))
      throw Error(domain.namespace + " · No authoring support for " + x.kind + " " + x.id + ".")
  }
  for (const kind of kinds)
    for (const x of domain.declarations.filter((item) => item.kind === kind)) {
      try {
        if (kind === "scenario") scenarioSteps(x)
        else {
          const statement = actionKinds.includes(kind) ? actionSource(domain, x) : lawSource(domain, x)
          if (statement) sources.push(statement)
        }
      } catch (error) {
        throw Error(
          [domain.namespace, x.kind, x.id, error instanceof Error ? error.message : String(error)].join(" · "),
        )
      }
    }
  return sources
}

export function declarations(f: Form, ctx: Context, compile: (project?: Blueprint) => Compilation, closed: Closed) {
  const domains = ctx.project.domains ?? []
  const selected = f.panel.item || domains[0]!.namespace
  const [ns, kind, id] = selected.split("/")
  const found = domains.find((d) => d.namespace === ns)
  if (!found) throw Error("Choose a domain.")
  const domain = withInstalled({ modules: ctx.project.modules?.map(module => ({ ...module, objects: module.objects.filter(object => !closed.type(module.namespace + "." + object.name)) })) }, found)
  const existing = domain.declarations.filter((d) => kinds.includes(d.kind))
  const rows = domains.flatMap((d) => [
    entry(d.namespace, d.name || d.namespace, d.name && d.name !== d.namespace ? d.namespace : "", "Domain"),
    ...d.declarations
      .filter((x) => kinds.includes(x.kind))
      .sort((a, b) => Number(b.kind === "action") - Number(a.kind === "action"))
      .map((x) => entry(declarationItem(d, x), declarationName(x), "", x.kind)),
  ])
  const count = rows.length
  f.list("Actions and rules", "Choose a declaration or add one to a domain.", "Model", rows)
  f.panel.item = selected
  if (!kind) {
    f.heading(ns!, "Add a declaration")
    f.panel.starters = [
      ...[...actionKinds, "scenario"].map((k) => entry(ns + "/" + k + "/+", "Add " + k, domain.namespace)),
      ...domain.objects.flatMap((o) =>
        lawKinds.map((k) =>
          entry(ns + "/" + k + "/+/" + o.name, "Add " + (k === "noOverlap" ? "no overlap rule" : k), o.name),
        ),
      ),
    ]
  } else {
    const current = existing.find((x) => x.kind === kind && x.id === id)
    if (!kinds.includes(kind) || (!current && id !== "+")) throw Error("Choose an existing declaration.")
    if (current && !openLines([JSON.stringify(current.spec)], closed).length) {
      f.heading(declarationName(current))
      f.note(told("This action uses records your roles don’t open, so its parts aren’t shown.", {}))
      return
    }
    if (actionKinds.includes(kind)) actionForm(f, domain, kind, ctx, compile, current)
    else if (lawKinds.includes(kind)) lawForm(f, domain, kind, current)
    else scenarioForm(f, compile, domain, current)
    f.panel.starters = f.panel.rows.splice(count)
  }
  if (f.panel.terms.some((term) => term.flag)) {
    f.action(
      "validate",
      "Check expression",
      async (values) => {
        const before = structuredClone(domain.declarations)
        try {
          await f.submit({ command: "save", digest: "", values: f.panel.fields.map((field) => values[field.key]) })
          compile()
          return { readOnly: true, message: "Expression admitted. Save to keep the change." }
        } catch (error) {
          throw Error(engineMessage(f, error))
        } finally {
          domain.declarations = before
        }
      },
      "quiet",
    )
  }
  f.action(
    "admit",
    "Check draft",
    () => {
      const result = compile()
      return { readOnly: true, message: "Draft admitted.", lines: [result.receipt] }
    },
    "quiet",
  )
}
