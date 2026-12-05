import type { Artifact } from "../../lib/wire.ts"

export interface MarkingDecl {
  readonly id: string
  readonly label: string
  readonly category: string | undefined
  readonly severity: string | undefined
  readonly mask: string | undefined
  readonly subject: string | undefined
}

export interface RevealRule {
  readonly policyId: string
  readonly ruleId: string
  readonly roles: readonly string[]
  readonly markings: readonly string[]
}

export interface MarkingCatalog {
  readonly declared: ReadonlyMap<string, MarkingDecl>
  readonly reveal: readonly RevealRule[]
}

type Json = Readonly<Record<string, unknown>>

const isRecord = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value)
const text = (value: unknown): string | undefined => (typeof value === "string" ? value : undefined)
const strings = (value: unknown): readonly string[] => (Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [])
const records = (value: unknown): readonly Json[] => (Array.isArray(value) ? value.filter(isRecord) : [])

const named = (condition: unknown, key: "role" | "marking"): readonly string[] => {
  if (Array.isArray(condition)) return condition.flatMap((item) => named(item, key))
  if (!isRecord(condition)) return []
  const clause = condition[key]
  const equals = isRecord(clause) ? text(clause["equals"]) : undefined
  const own = isRecord(clause) ? [...strings(clause["anyOf"]), ...(equals === undefined ? [] : [equals])] : []
  return [...own, ...named(condition["allOf"], key), ...named(condition["anyOf"], key)]
}

export const markingCatalog = (artifacts: readonly Artifact[]): MarkingCatalog => {
  const declared = new Map<string, MarkingDecl>()
  const reveal: RevealRule[] = []
  for (const artifact of artifacts) {
    const payload: unknown = artifact.payload
    if (!isRecord(payload)) continue
    if (artifact.kind === "entity") {
      for (const marking of records(payload["markings"])) {
        const id = text(marking["id"])
        if (id === undefined) continue
        const mask = isRecord(marking["mask"]) ? marking["mask"] : {}
        declared.set(id, { id, label: text(marking["label"]) ?? id, category: text(marking["category"]), severity: text(marking["severity"]), mask: text(mask["kind"]), subject: text(mask["subject"]) })
      }
    }
    if (artifact.kind === "policy") {
      for (const rule of records(payload["rules"])) {
        if (!strings(rule["actions"]).includes("norn.reveal")) continue
        reveal.push({ policyId: text(payload["policyId"]) ?? artifact.artifactId, ruleId: text(rule["ruleId"]) ?? "", roles: [...new Set(named(rule, "role"))], markings: [...new Set(named(rule, "marking"))] })
      }
    }
  }
  return { declared, reveal }
}

const catalogs = new WeakMap<readonly Artifact[], MarkingCatalog>()

export const markingsOf = (artifacts: readonly Artifact[]): MarkingCatalog => {
  const known = catalogs.get(artifacts)
  if (known !== undefined) return known
  const made = markingCatalog(artifacts)
  catalogs.set(artifacts, made)
  return made
}

export const markingLabel = (catalog: MarkingCatalog | undefined, id: string): string => catalog?.declared.get(id)?.label ?? id

export const projectionWords = (decl: MarkingDecl | undefined): string => {
  switch (decl?.mask) {
    case "pseudonym":
      return decl.subject === undefined ? "Shown as a stable pseudonym" : `Shown as a stable pseudonym ("${decl.subject} #…")`
    case "refuse":
      return "Never shown; the server withholds it"
    case "redact":
    case "redacted":
      return "Shown as •••"
    case "last-n":
    case "last_n":
      return "Only the last characters are shown"
    case undefined:
      return "Not declared in this workspace's marking catalog"
    default:
      return `Projected as ${decl?.mask ?? ""}`
  }
}

export const revealRoles = (catalog: MarkingCatalog | undefined, marking: string): readonly string[] => [
  ...new Set((catalog?.reveal ?? []).filter(({ markings }) => markings.length === 0 || markings.includes(marking)).flatMap(({ roles }) => roles)),
]

export interface MarkedFact {
  readonly type: string
  readonly typeTitle: string
  readonly field: string
  readonly label: string
}

export const carriersOf = (concepts: readonly { readonly name: string; readonly title: string; readonly fields: readonly { readonly id: string; readonly label?: string; readonly markings?: readonly string[] }[] }[]): ReadonlyMap<string, readonly MarkedFact[]> => {
  const carriers = new Map<string, MarkedFact[]>()
  for (const concept of concepts) {
    for (const field of concept.fields) {
      for (const marking of field.markings ?? []) {
        carriers.set(marking, [...(carriers.get(marking) ?? []), { type: concept.name, typeTitle: concept.title, field: field.id, label: field.label ?? field.id.replaceAll("_", " ") }])
      }
    }
  }
  return carriers
}
