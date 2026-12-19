export { ranker, words } from "../../../apps/studio/exact/lookup.ts"

export type Term = { title: string; words: string[] }
export type Field = { term: Term; options: Map<string, Term> }
export type Concept = {
  name: string
  term: Term
  fields: Map<string, Field>
  parent: string
  restricted: boolean
}

export function dictionary(x: unknown): x is Record<string, unknown> {
  return typeof x === "object" && x !== null && !Array.isArray(x)
}

export function readable(x: unknown): x is string {
  return typeof x === "string" && x.trim().length > 0 && !/[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/u.test(x)
}

function natural(raw: string) {
  const title = raw.replace(/(\p{Ll})(\p{Lu})/gu, "$1 $2").replace(/[_-]+/g, " ")
  return title.charAt(0).toUpperCase() + title.slice(1)
}

function marked(o: Record<string, unknown>) {
  return o.markings !== undefined && (!Array.isArray(o.markings) || o.markings.length > 0)
}

type Vocabulary = Map<string, Term>
const termId = (name: string, field = "", value = "") => JSON.stringify([name, field, value])

function vocabulary(payloads: Record<string, unknown>[], locale: string) {
  const labels: Vocabulary = new Map()
  for (const layer of ["base", "industry", "tenant"]) {
    for (const obj of payloads) {
      if (!obj.labelsVersion || !Array.isArray(obj.entries)) continue
      const meta = dictionary(obj.extensions) && obj.extensions["norn.v2/1.0.0"]
      if (!dictionary(meta) || meta.layer !== layer) continue
      for (const entry of obj.entries) {
        if (!dictionary(entry) || !dictionary(entry.target) || !dictionary(entry.label)) continue
        const { kind, objectType, property, value } = entry.target
        if (!readable(objectType) || !["objectType", "property", "enumValue"].includes(String(kind))) continue
        if (kind !== "objectType" && !readable(property)) continue
        if (kind === "enumValue" && !readable(value)) continue
        const id = termId(objectType, String(property ?? ""), String(value ?? ""))
        const titles = Object.values(entry.label).filter(readable)
        const title = [entry.label[locale], entry.label[locale.split("-")[0]!], entry.label.en, ...titles].find(
          readable,
        )
        if (!title) continue
        const aliases = dictionary(entry.aliases)
          ? Object.values(entry.aliases).flatMap((v) => (Array.isArray(v) ? v.filter(readable) : []))
          : []
        labels.set(id, { title, words: [...titles, ...aliases] })
      }
    }
  }
  return labels
}

export function concepts(artifacts: unknown[], locale = "en") {
  const payloads = artifacts.flatMap((a) => {
    const item = dictionary(a) && dictionary(a.artifact) ? a.artifact : a
    return dictionary(item) && dictionary(item.payload) ? [item.payload] : []
  })
  const labels = vocabulary(payloads, locale)
  function label(name: string, field = "", value = "") {
    const key = value || field || name.split(".").at(-1)!
    const entry = labels.get(termId(name, field, value))
    return { title: entry?.title ?? natural(key), words: [key, ...(entry?.words ?? [])] }
  }
  const specs = new Map<string, Record<string, unknown>>()
  for (const payload of payloads) {
    const ext = dictionary(payload.extensions) && payload.extensions["norn.v2/1.0.0"]
    if (dictionary(ext) && ext.synthesizedStub) continue
    const spec = dictionary(ext) && dictionary(ext.object) ? ext.object : payload.objectType
    if (!dictionary(spec) || !readable(spec.name) || !/^[a-zA-Z_][\w.-]*$/.test(spec.name)) continue
    if (specs.has(spec.name)) throw Error("Duplicate object definition")
    specs.set(spec.name, spec)
  }
  const all = new Map<string, Concept>()
  function visit(name: string, path: Set<string>): Concept {
    const known = all.get(name)
    if (known) return known
    const spec = specs.get(name)
    if (!spec || path.has(name)) throw Error("Incomplete object definition")
    const parent = readable(spec.extends) ? visit(spec.extends, new Set(path).add(name)) : null
    const fields = new Map(parent?.fields)
    const restricted = Boolean(parent?.restricted) || marked(spec)
    const props = spec.properties
    const members = Array.isArray(props)
      ? props.flatMap((p) => (dictionary(p) && readable(p.id) ? [[p.id, p] as const] : []))
      : dictionary(props)
        ? Object.entries(props)
        : []
    for (const [id, p] of members) {
      if (restricted || !dictionary(p) || marked(p)) {
        fields.delete(id)
        continue
      }
      const options = new Map<string, Term>()
      if (dictionary(p.type) && p.type.kind === "enum" && Array.isArray(p.type.values)) {
        for (const choice of p.type.values) {
          const value = dictionary(choice) ? choice.value : choice
          if (readable(value)) options.set(value, label(name, id, value))
        }
      }
      fields.set(id, { term: label(name, id), options })
    }
    const term = label(name)
    term.words.push(name)
    const concept = { name, term, parent: parent?.name ?? "", fields, restricted }
    all.set(name, concept)
    return concept
  }
  for (const name of specs.keys()) visit(name, new Set())
  return all
}
