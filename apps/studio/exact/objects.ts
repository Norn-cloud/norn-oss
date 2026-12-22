import { recordMark, typeIdentities, typeIdentity, type IdentityChoice, type TypeIdentity } from "./identity.ts"
import { responseSupport, workspace } from "./dashboard.ts"
import { readDocument, member } from "../src/lib/exact.ts"

type Field = { id: string; value: string }
type RecordView = {
  id: string; key?: string; objectType?: string; name: string; state: string; version?: number
  detail: { fields: Field[]; history: Field[]; lineage: Field[]; rules: Field[]; note: string }
}
const dict = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const valid = (v: unknown): v is string => typeof v === "string" && !!v.trim() && !/[\x00-\x1f\x7f]/.test(v)
function pair(id: string, value: string): Field { return { id, value } }

export function recordReads(api: unknown) {
  const supported = responseSupport(api)
  const prefix = "/v1/objects/{type}/{id}/"
  const changes = supported(prefix + "lineage", "get", ["objectType","id","versions","truncated"], "200", {
    versions:["version","commit","logicalTime","definitionsVersion","changedProperties","reportedSource"],
  })
  return {
    changes,
    links: supported(prefix + "links", "get", ["objectType", "id", "items"]),
    history: changes || supported(prefix + "history", "get", ["objectType", "id", "versions", "truncated"]),
    lineage: changes || supported(prefix + "lineage", "get", ["sourceRecordRef", "documentRef", "mappingPin"]),
    fieldSources: changes || supported(prefix + "lineage", "get", ["fieldProvenance"]),
  }
}

export function requireRecordRead(reads: ReturnType<typeof recordReads>, name: string, section: unknown) {
  if ((name === "objectLinks" && !reads.links) || (name === "objectTimeline" && !reads.history) ||
      (name === "evidence" && !(section === "Lineage" ? reads.lineage : section === "History" && reads.history)) ||
      (name === "fieldLineage" && !reads.fieldSources)) throw Error("Record read unavailable")
}

export const objectPageLimit = 200
const defaultSections = ["Overview","Lineage","History","Rules"] as const
type Section = typeof defaultSections[number]

export function collection(type: string, items: RecordView[], stages: string[], types: string[], pin: string, next: string, after = "", last = "", total = 0, eager = false, sections:readonly Section[] = defaultSections, known?: ReadonlyMap<string, TypeIdentity>) {
  const ids = new Set<string>()
  const counts = new Map<string, number>()
  for (const stage of stages) counts.set(stage, 0)
  const details: { tabs: { id: string; values: Field[] }[]; note: string }[] = []
  const indices = new Map<RecordView["detail"], number>()
  const usual = new Map<string, TypeIdentity>()
  const looks = (id: string) => {
    const found = known?.get(id) ?? usual.get(id) ?? typeIdentity({ type: id })
    usual.set(id, found)
    return found
  }
  const rows = items.map((item, index) => {
    const key = item.key ?? item.id
    if (ids.has(key)) throw Error("Duplicate record")
    ids.add(key)
    counts.set(item.state, (counts.get(item.state) ?? 0) + 1)
    const detail = item.detail
    let detailIndex = indices.get(detail)
    if (detailIndex === undefined) {
      detailIndex = details.length
      indices.set(detail, detailIndex)
      const data = {Overview:detail.fields,Lineage:detail.lineage,History:detail.history,Rules:detail.rules}
      details.push({note:detail.note,tabs:sections.map(id => ({id,values:data[id]}))})
    }
    return Object.freeze({
      id: item.id, key, objectType:item.objectType ?? type, name: item.name, state: item.state, version: item.version ?? 0, detailIndex, index,
      search: (item.name + " " + item.id).toLowerCase(),
      mark: recordMark(looks(item.objectType ?? type), { id: item.id, name: item.name }),
    })
  })
  const states = Array.from(counts, ([id, count]) => ({
    id, count, share: Math.round(count * 100 / Math.max(1, items.length)),
  }))
  const offset = total ? Number(after) : 0
  const previous = total && offset > items.length ? String(offset - items.length) : ""
  return { id: type, tone: looks(type).tone, offset, previous, rows, details, states, types: types.map(id => ({ id })), pin, sample: !pin, next, after, last, total, eager, incomplete:false }
}

export function admittedCatalog(value: unknown, org: string, env: string) {
  if (!dict(value) || value.admitted !== true ||
      typeof value.version !== "number" || !Number.isSafeInteger(value.version) || value.version < 1 ||
      typeof value.receiptSha256 !== "string" || !/^[a-f0-9]{64}$/.test(value.receiptSha256))
    throw Error("Invalid Studio catalog")
  return {version:String(value.version),receipt:value.receiptSha256,artifacts:scopedArtifacts(value,org,env)}
}

function scopedArtifacts(catalog:Record<string,unknown>, org:string, env:string) {
  const within = (value:unknown) => value === undefined || (dict(value) &&
    (value.orgId === undefined || value.orgId === org) && (value.environmentId === undefined || value.environmentId === env))
  if (!within(catalog.scope) || !Array.isArray(catalog.artifacts)) throw Error("Invalid Studio catalog scope")
  return catalog.artifacts.map((row:unknown) => {
    if (!dict(row)) throw Error("Invalid Studio definition")
    const artifact = dict(row.artifact) ? row.artifact : row
    if (!within(row.scope) || !within(artifact.scope)) throw Error("Invalid Studio scope")
    return row
  })
}

function unpack(raw: unknown) {
  if (!dict(raw)) return []
  const envelope = dict(raw.artifact) ? raw.artifact : raw
  const obj = dict(envelope.payload) ? envelope.payload.objectType : null
  return dict(obj) && valid(obj.name) && /^[a-zA-Z_][\w.-]*$/.test(obj.name) ? [{ id: obj.name, obj }] : []
}

function inputProperty(expression:unknown): string | undefined {
  if (!dict(expression) || !dict(expression.body) || !Array.isArray(expression.params) || expression.params.length) return
  const {lets, result} = expression.body
  if (!Array.isArray(lets) || lets.length !== 1 || !dict(lets[0]) || !Number.isSafeInteger(result) || lets[0].id !== result) return
  const op = lets[0].op
  if (!dict(op) || op.kind !== "read" || !dict(op.path) || op.path.alias !== "input") return
  return typeof op.path.property === "string" && op.path.property.length ? op.path.property : undefined
}

type Send = Parameters<typeof workspace>[0]

type Workspace = Awaited<ReturnType<typeof workspace>>
const served = new Map<string, Promise<Record<string, IdentityChoice>>>()
const shownLooks = new Map<string, ReadonlyMap<string, TypeIdentity>>()

export const ontologyLooks = (types: readonly string[], stored: Readonly<Record<string, IdentityChoice>> = {}) =>
  typeIdentities(types.map(type => ({ type, label: humanizeType(type), identity: Object.hasOwn(stored, type) ? stored[type] : undefined })))

export const shownTone = (pin: string, type: string) => (shownLooks.get(pin)?.get(type) ?? typeIdentity({ type })).tone

export async function storedLooks(send: Send, { release }: Pick<Workspace, "release">): Promise<Record<string, IdentityChoice>> {
  if (!release) return {}
  const key = JSON.stringify([release.session, release.revision])
  let pending = served.get(key)
  if (!pending) {
    pending = send("/api/work/looks", { credentials: "same-origin", redirect: "error", cache: "no-store",
      headers: { "x-norn-session": release.session, "x-norn-revision": release.revision } }).then(async response => {
      if (response.status === 403 || response.status === 404) return {}
      const body: unknown = response.ok ? await response.json() : null
      if (!dict(body) || body.format !== "norn-member-looks/1" || body.revision !== release.revision || !dict(body.looks) ||
          !Object.values(body.looks).every(look => dict(look) && valid(look.icon) && valid(look.tone))) throw Error("Object icons unavailable")
      return body.looks as Record<string, IdentityChoice>
    })
    if (served.size > 8) served.clear()
    served.set(key, pending)
    pending.catch(() => served.delete(key))
  }
  return pending
}

async function installedSources(send:Send, expected:string) {
  if (!expected) throw Error("Missing workspace scope")
  const scope = await workspace(send,expected)
  const {document} = readDocument<unknown>(await scope.request("/api/host/v1/definitions?" + scope.query),"live")
  const {artifacts} = admittedCatalog(document,scope.active.org,scope.active.env)
  const looks = ontologyLooks(artifacts.flatMap(unpack).map(def => def.id),await storedLooks(send,scope))
  if (shownLooks.size > 8) shownLooks.clear()
  shownLooks.set(scope.pin,looks)
  return {...scope,artifacts,looks,counts:dict(document) && dict(document.objectCounts) ? document.objectCounts : {}}
}

async function installedProjection<T>(send:Send, expected:string, project:(artifacts:unknown[])=>T) {
  const {artifacts,confirm} = await installedSources(send,expected)
  const result = project(artifacts)
  await confirm()
  return result
}

export function installedMaps(send:Send, expected:string) {
  return installedProjection(send,expected,projectMaps)
}

export function projectMaps(artifacts: unknown[]) {
  return mappedDatasets(artifacts).map(entry => entry.dataset)
}

function mappedDatasets(artifacts: unknown[]) {
  const name = (v:unknown) => {
    if (!valid(v) || v.length > 256) throw Error("Invalid mapping identity")
    return v
  }
  const members = (v:unknown) => {
    if (v === undefined) return []
    if (!Array.isArray(v) || !v.every(dict)) throw Error("Invalid mapping members")
    return v as Record<string,unknown>[]
  }
  const seen = new Set<string>()
  const datasets = []
  for (const raw of artifacts) {
    if (!dict(raw)) throw Error("Invalid definition")
    const artifact = dict(raw.artifact) ? raw.artifact : raw
    const spec = artifact.payload
    if (!dict(spec) || spec.format !== "norn.mapping/1") continue
    if (!dict(spec.source) || !Array.isArray(spec.maps)) throw Error("Invalid mapping")
    const schema = name(spec.source.schemaId), version = name(spec.source.version)
    for (const map of members(spec.maps)) {
      if (!dict(map.source) || !dict(map.target)) throw Error("Invalid mapping source")
      const file = name(map.source.dataset), target = name(map.target.entity)
      const id = name(map.id) + " · " + name(artifact.artifactId)
      if (seen.has(id)) throw Error("Ambiguous mapping")
      seen.add(id)
      const fields: {id:string; label:string; from:string; to:string; type:string; rule:string; sources:{
        id:string; label:string; record:string; icon:string; tone:string; value:string
      }[]}[] = []
      const add = (kind:string, key:string, expression:unknown) => {
        const to = target.replace(/\.entity$/, "") + "." + key
        const direct = inputProperty(expression)
        const from = direct ?? (kind === "Gap" ? "Unmapped" : "Computed")
        const rule = kind === "Gap" ? "Declared gap in the mapping." :
          direct ? "Read " + from + " from " + file + "." : "The installed mapping evaluates a " + kind.toLowerCase() + " rule."
        fields.push({id:String(fields.length),label:key === "id" ? "ID" : key.replace(/_/g," ").replace(/^./, c => c.toUpperCase()),from,to,type:kind,rule,
          sources:[{id:"schema",label:file,record:schema + " · " + version,icon:"symbol:layers",tone:"indigo",value:from}]})
      }
      add("Identity","id",map.subject)
      for (const p of members(map.properties)) add("Property",name(p.property),p.value)
      for (const l of members(map.links)) add("Link",name(l.link),l.key)
      for (const l of members(map.lifecycles)) add("Lifecycle",name(l.property),l.state ?? l.transition)
      for (const g of members(map.gaps)) add("Gap",name(g.member),undefined)
      const mappings = fields.map(f=>({id:f.id,from:f.from,to:f.to,zen:f.type,label:f.type,tone:f.type==="Gap"?"amber":"indigo"}))
      const words = (value:string) => value.replace(/_/g," ").replace(/\b[a-z]/g, c => c.toUpperCase())
      const title = words(name(map.id))
      const owner = schema.split(".")[0]!.toUpperCase()
      datasets.push({schema, dataset:{id,title,caption:owner+" · "+file,file,target,kind:"definition",summary:title,explanation:"",count:0,columns:fields.length,
        fields,mappings,marks:[],records:[]}})
    }
  }
  return datasets
}

export function systemName(domain:string) {
  switch (domain.toLowerCase()) {
    case "erpnext": return "ERPNext"
    case "shopify": return "Shopify"
    case "odoo": return "Odoo"
    default: return domain.replace(/[_-]/g," ").replace(/^./, c => c.toUpperCase())
  }
}

export type OntologyField = { id: string; label: string; type: string }
export type OntologyRelation = { id: string; label: string; targetType: string; description: string }
export type OntologyMapping = { system?: string; gap?: boolean; id: string; source: string; from: string; to: string; rule: string }
export type OntologyType = {
  id: string
  label: string
  description: string
  namespace: string
  sourceDomain: string
  owner: string
  manager: string
  fieldCount: number
  fields: OntologyField[]
  interfaces: string[]
  incoming: OntologyRelation[]
  outgoing: OntologyRelation[]
  mappings: OntologyMapping[]
}

const humanizeType = (name: string) => name.split(".").at(-1)!.replace(/([a-z0-9])([A-Z])/g, "$1 $2")
  .replace(/^./, c => c.toUpperCase())
const ontologyName = (value: unknown): value is string => valid(value) && value.length <= 256

export type OntologyCatalog = { types: OntologyType[] }

export function projectOntology(artifacts: unknown[]): OntologyCatalog {
  const definitions = new Map<string, Record<string, unknown>>()
  const objectTypes = new Map<string, { artifact: Record<string, unknown>; spec: Record<string, unknown> }>()
  for (const raw of artifacts) {
    if (!dict(raw)) throw Error("Invalid definition")
    const artifact = dict(raw.artifact) ? raw.artifact : raw
    if (artifact.kind !== "entity" || !dict(artifact.payload)) continue
    const payload = artifact.payload
    if (dict(payload.interface)) {
      const contract = payload.interface
      if (!ontologyName(contract.name) || !Array.isArray(contract.properties ?? []) ||
          !Array.isArray(contract.links ?? [])) throw Error("Invalid ontology interface")
      if (definitions.has(contract.name)) throw Error("Duplicate ontology interface")
      definitions.set(contract.name, contract)
    }
    if (dict(payload.objectType)) {
      const spec = payload.objectType
      if (!ontologyName(spec.name) || !Array.isArray(spec.properties ?? []) ||
          !Array.isArray(spec.links ?? []) || !Array.isArray(spec.implements ?? [])) throw Error("Invalid object type")
      if (objectTypes.has(spec.name)) throw Error("Duplicate object type")
      objectTypes.set(spec.name, { artifact, spec })
    }
  }

  const interfaceMemo = new Map<string, Record<string, unknown>[]>()
  const interfaceParts = (id: string, seen = new Set<string>()): Record<string, unknown>[] => {
    if (seen.has(id)) throw Error("Circular ontology interface")
    const cached = interfaceMemo.get(id)
    if (cached) return cached
    const contract = definitions.get(id)
    if (!contract) throw Error("Missing ontology interface")
    const next = new Set(seen).add(id)
    const parents = contract.extends === undefined ? [] : Array.isArray(contract.extends) ? contract.extends : [contract.extends]
    if (!parents.every(ontologyName)) throw Error("Invalid ontology inheritance")
    const parts = new Map<string, Record<string, unknown>>()
    for (const parent of parents) for (const part of interfaceParts(parent, next)) parts.set(String(part.name), part)
    parts.set(id, contract)
    const result = [...parts.values()]
    interfaceMemo.set(id, result)
    return result
  }
  const interfaceClosure = (ids: string[]) => {
    const parts = new Map<string, Record<string, unknown>>()
    for (const id of ids) for (const part of interfaceParts(id)) parts.set(String(part.name), part)
    return [...parts.values()]
  }
  const objectAncestors = (id: string, seen = new Set<string>()): string[] => {
    if (seen.has(id)) throw Error("Circular ontology object inheritance")
    const current = objectTypes.get(id)
    if (!current) throw Error("Missing ontology object type")
    const parent = current.spec.extends
    if (parent === undefined) return []
    if (!ontologyName(parent)) throw Error("Invalid object inheritance")
    return [parent, ...objectAncestors(parent, new Set(seen).add(id))]
  }
  const propertyFields = (spec: Record<string, unknown>, implemented: string[]): OntologyField[] => {
    const ancestors = objectAncestors(String(spec.name))
    const allInterfaces = [...new Set([...ancestors.flatMap(parent => (objectTypes.get(parent)?.spec.implements ?? []) as string[]), ...implemented])]
    const inherited = [...ancestors.flatMap(parent => (objectTypes.get(parent)?.spec.properties ?? []) as unknown[]),
      ...interfaceClosure(allInterfaces).flatMap(part => (part.properties ?? []) as unknown[])]
    const own = (spec.properties ?? []) as unknown[]
    const fields = new Map<string, OntologyField>()
    for (const raw of [...inherited, ...own]) {
      if (!dict(raw) || !ontologyName(raw.id) || !dict(raw.type) || !ontologyName(raw.type.kind))
        throw Error("Invalid ontology property")
      const type = raw.type.kind === "ref" && ontologyName(raw.type.name) ? raw.type.name : raw.type.kind
      fields.set(raw.id, { id: raw.id, label: humanizeType(raw.id), type })
    }
    return [...fields.values()].sort((a, b) => a.label.localeCompare(b.label))
  }
  const linkRows = (spec: Record<string, unknown>, implemented: string[]) => {
    const ancestors = objectAncestors(String(spec.name))
    const allInterfaces = [...new Set([...ancestors.flatMap(parent => (objectTypes.get(parent)?.spec.implements ?? []) as string[]), ...implemented])]
    const inherited = [...ancestors.flatMap(parent => (objectTypes.get(parent)?.spec.links ?? []) as unknown[]),
      ...interfaceClosure(allInterfaces).flatMap(part => (part.links ?? []) as unknown[])]
    const own = (spec.links ?? []) as unknown[]
    const links = new Map<string, { id: string; target: string; description: string }>()
    for (const raw of [...inherited, ...own]) {
      if (!dict(raw) || !ontologyName(raw.id) || !ontologyName(raw.target)) throw Error("Invalid ontology link")
      const description = typeof raw.description === "string" && raw.description.length <= 2048 ? raw.description : ""
      links.set(raw.id, { id: raw.id, target: raw.target, description })
    }
    return [...links.values()]
  }
  const relationships = new Map<string, ReturnType<typeof linkRows>>()
  for (const [id, { spec }] of objectTypes) {
    const implemented = (spec.implements ?? []) as string[]
    if (!implemented.every(ontologyName)) throw Error("Invalid implemented interface")
    relationships.set(id, linkRows(spec, implemented))
  }

  const mapped = new Map<string, OntologyMapping[]>()
  const domains = new Map<string, Set<string>>()
  for (const {schema,dataset} of mappedDatasets(artifacts)) {
    const target = dataset.target.replace(/\.entity$/, "")
    if (!objectTypes.has(target)) continue
    const mappings = mapped.get(target) ?? []
    const domain = schema.split(".")[0] ?? ""
    for (const field of dataset.fields) mappings.push({
      id: dataset.id + ":" + field.id,
      system: domain,
      gap: field.type === "Gap",
      source: dataset.file,
      from: field.from,
      to: field.to,
      rule: field.rule,
    })
    mapped.set(target, mappings)
    if (domain) {
      const sources = domains.get(target) ?? new Set<string>()
      sources.add(domain)
      domains.set(target, sources)
    }
  }

  const types = [...objectTypes.entries()].map(([id, { spec }]): OntologyType => {
    const implemented = [...new Set([...objectAncestors(id).reverse().flatMap(parent => (objectTypes.get(parent)?.spec.implements ?? []) as string[]), ...(spec.implements ?? []) as string[]])]
    const parts = interfaceClosure(implemented)
    const effectiveInterfaces = parts.map(part => String(part.name))
    const description = typeof spec.description === "string" ? spec.description :
      parts.map(part => typeof part.description === "string" ? part.description : "").filter(Boolean).join(" ")
    const links = (relationships.get(id) ?? []).filter(link => objectTypes.has(link.target))
    const toRelation = (link: (typeof links)[number], targetType: string): OntologyRelation => ({
      id: link.id, label: humanizeType(link.id), targetType, description: link.description,
    })
    const fields = propertyFields(spec, implemented)
    const domainNames = [...(domains.get(id) ?? [])].sort().map(systemName)
    const ownerLink = links.find(link => ["owner", "owned_by", "ownedby"].includes(link.id.toLowerCase()))
    const managerLink = links.find(link => ["manager", "managed_by", "managedby"].includes(link.id.toLowerCase()))
    return {
      id, label: humanizeType(id), description, namespace: id.split(".")[0]!,
      sourceDomain: domainNames.join(", "), owner: ownerLink?.target ?? "", manager: managerLink?.target ?? "",
      fieldCount: fields.length, fields, interfaces: effectiveInterfaces,
      incoming: [],
      outgoing: links.map(link => toRelation(link, link.target)).sort((a, b) => a.label.localeCompare(b.label)),
      mappings: mapped.get(id) ?? [],
    }
  }).sort((a, b) => a.label.localeCompare(b.label) || a.id.localeCompare(b.id))
  const byId = new Map(types.map(type => [type.id, type]))
  for (const source of types) {
    for (const link of source.outgoing) {
      const target = byId.get(link.targetType)
      if (!target) continue
      target.incoming.push({ ...link, id: source.id + ":" + link.id, targetType: source.id })
    }
  }
  for (const type of types) type.incoming.sort((a, b) => a.label.localeCompare(b.label) || a.targetType.localeCompare(b.targetType))
  return { types }
}

export async function installedOntology(send:Send, expected:string) {
  const {artifacts,looks,confirm} = await installedSources(send,expected)
  const catalog = projectOntology(artifacts)
  await confirm()
  return {...catalog,looks}
}

function display(value: unknown) {
  if (valid(value)) return value
  if (typeof value === "boolean" || (typeof value === "number" && Number.isSafeInteger(value))) return String(value)
  return ""
}

export async function installedObjects(send: (path: string, init: RequestInit) => Promise<Response>, name: string, expected: string, after = "", focus = "", sections:readonly Section[] = defaultSections) {
  if (!expected) throw Error("Missing workspace scope")
  if (after && (!name || !valid(after))) throw Error("Missing cursor scope")
  if (focus && (!name || !valid(focus) || focus === "." || focus === ".." || after)) throw Error("Missing record scope")
  const { request, active, pin, query, confirm, artifacts, looks, counts } = await installedSources(send, expected)
  const defs = artifacts.flatMap(unpack)
  const ontologyTypes = projectOntology(artifacts).types
  const ontologyById = new Map(ontologyTypes.map(type => [type.id, type]))
  const specs = new Map(defs.map(def => [def.id, def.obj]))
  const isSubtype = (candidate: string, base: string, seen = new Set<string>()): boolean => {
    if (candidate === base) return true
    if (seen.has(candidate)) throw Error("Circular ontology object inheritance")
    const spec = specs.get(candidate)
    if (!spec) return false
    const parent = spec.extends
    if (parent === undefined) return false
    if (!valid(parent)) throw Error("Invalid object inheritance")
    return isSubtype(parent, base, new Set(seen).add(candidate))
  }
  const lifecycleFor = (type: string): unknown => {
    const spec = specs.get(type)
    if (!spec) return null
    const own = spec.lifecycle ?? (Array.isArray(spec.lifecycles) ? spec.lifecycles[0] : null)
    if (own) return own
    return valid(spec.extends) ? lifecycleFor(spec.extends) : null
  }
  const definition = name ? defs.find(d => d.id === name) : defs.find(d => {
    const total = counts[d.id]
    return dict(total) && typeof total.count === "number" && total.count > 0
  }) ?? defs[0]
  if (!definition) {
    if (name) throw Error("Definition unavailable")
    await confirm()
    return {...collection("", [], [], [], pin, ""),assistant:active.assistant}
  }
  const { id } = definition
  const lc = lifecycleFor(id)
  const stages = dict(lc) && Array.isArray(lc.states) ? lc.states.flatMap(s => {
    const key = dict(s) ? s.name ?? s.id : s
    return valid(key) ? [key] : []
  }) : []
  if (dict(lc) && Array.isArray(lc.initial)) stages.push(...lc.initial.filter(valid))
  const rules = dict(lc) && Array.isArray(lc.transitions) ? lc.transitions.flatMap((t, i) => {
    if (!dict(t) || !valid(t.to)) return []
    const from = Array.isArray(t.from) ? t.from.filter(valid).join(", ") : t.from
    if (!valid(from)) return []
    stages.push(...(Array.isArray(t.from) ? t.from.filter(valid) : [from]), t.to)
    return [pair("Transition " + (i + 1), from + " → " + t.to)]
  }) : []
  const objectPath = "/api/host/v1/objects/" + encodeURIComponent(id)
  const readPath = focus ? objectPath + "/" + encodeURIComponent(focus) + "?" + query
    : objectPath + "?limit=" + objectPageLimit + "&" + (after ? "after=" + encodeURIComponent(after) + "&" : "") + query
  const { document: body, numbers } = readDocument<unknown>(await request(readPath), "live")
  if (!dict(body) || (focus ? typeof body.objectType !== "string" || !isSubtype(body.objectType, id) : body.objectType !== id)) throw Error("Invalid page")
  const records = focus ? (body.id === focus ? [body] : null) : body.records ?? body.items
  if (!Array.isArray(records) || records.length > objectPageLimit) throw Error("Invalid rows")
  const items = records.flatMap((row, index) => {
    if (!dict(row) || row.scope !== active.org + "/" + active.env) throw Error("Record outside workspace")
    if (row.withheld || row.suppressed || row.hidden || row.quarantined) return []
    if (typeof row.version !== "number" || !Number.isSafeInteger(row.version) || row.version < 1) throw Error("Invalid record version")
    const actualType = row.objectType
    if (!valid(actualType) || !ontologyById.has(actualType) || !isSubtype(actualType, id)) return []
    if (row.masked !== undefined && !dict(row.masked)) return []
    const key = row.id ?? row.objectId ?? row.key
    const values = row.values ?? row.properties
    const hidden = row.withheldProperties ?? []
    if (!valid(key) || !dict(values) || !Array.isArray(hidden) || !hidden.every(valid)) return []
    const keys = ontologyById.get(actualType)!.fields.map(field => field.id)
    const keySet = new Set(keys)
    const blocked = new Set([...hidden, ...Object.keys(row.masked ?? {})])
    const prefix = focus ? "/" + (row.values ? "values" : "properties") + "/"
      : "/" + (body.records ? "records" : "items") + "/" + index + "/" + (row.values ? "values" : "properties") + "/"
    const read = (field: string) => {
      if (!keySet.has(field) || blocked.has(field) || !Object.hasOwn(values, field)) return ""
      const value = values[field]
      if (Array.isArray(value)) return value.length + (value.length === 1 ? " item" : " items")
      return numbers.get(prefix + member(field)) ?? display(value)
    }
    const rowLifecycle = lifecycleFor(actualType)
    const property = dict(rowLifecycle) && valid(rowLifecycle.property) ? rowLifecycle.property : "status"
    const state = blocked.has(property) || blocked.has("state") ? "" : display(row.state) || read(property)
    const code = read("resource_code") || read("code")
    const reference = read("case_ref") || read("reference")
    const revision = read("revision")
    const name = read("display_name") || read("name") || read("title") || read("label") || read("customer")
      || (reference && revision ? reference + " · Revision " + revision : reference)
      || (code && read("location") ? code + " · " + read("location") : code) || key
    const rowRules = dict(rowLifecycle) && Array.isArray(rowLifecycle.transitions) ? rowLifecycle.transitions.flatMap((t, i) => {
      if (!dict(t) || !valid(t.to)) return []
      const from = Array.isArray(t.from) ? t.from.filter(valid).join(", ") : t.from
      return valid(from) ? [pair("Transition " + (i + 1), from + " → " + t.to)] : []
    }) : rules
    return [{ id: key, key: JSON.stringify([actualType,key]), objectType: actualType, version: row.version, name, state: state || "Unknown", detail: {
      rules: rowRules, note: actualType, history: [], lineage: [],
      fields: keys.flatMap(k => { const value = read(k); return value ? [pair(k, value)] : [] }),
    } }]
  })
  await confirm()
  if (focus && items.length !== 1) throw Error("Record unavailable")
  const next = focus ? "" : body.next ?? body.scannedThrough
  const page = collection(id,items,stages,defs.map(d => d.id),pin,valid(next) && next !== after ? next : "",after,"",focus ? 1 : 0,false,sections,looks)
  return {...page,assistant:active.assistant,incomplete:items.length !== records.length || (typeof body.quarantineCount === "number" && body.quarantineCount > 0)}
}

export type ObjectLink = { direction: "Incoming" | "Outgoing" | "Related"; type: string; relation: string; id: string; version: number }

export async function objectLinks(send: (path: string, init: RequestInit) => Promise<Response>, type: string, id: string, pin: string) {
  const validSegment = (s: string) => valid(s) && s !== "." && s !== ".." && !/[\\/]/.test(s)
  if (!pin || !validSegment(type) || !valid(id) || id === "." || id === "..") throw Error("Invalid record")
  const { request, query, confirm } = await workspace(send, pin)
  const path = "/api/host/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(id) + "/links?" + query
  const doc: unknown = JSON.parse(await request(path))
  await confirm()
  if (!dict(doc) || doc.objectType !== type || doc.id !== id || !Array.isArray(doc.items) || doc.items.length > objectPageLimit) throw Error("Invalid links")
  const links = doc.items.map((link): ObjectLink => {
    if (!dict(link) || !valid(link.sourceType) || !valid(link.link) || !valid(link.source) ||
        !valid(link.targetType) || !valid(link.target) || typeof link.version !== "number" || !Number.isSafeInteger(link.version) || link.version < 0) throw Error("Invalid link")
    const outgoing = link.sourceType === type && link.source === id
    const incoming = link.targetType === type && link.target === id
    if (!outgoing && !incoming) throw Error("Unrelated link")
    return { direction: outgoing && incoming ? "Related" : outgoing ? "Outgoing" : "Incoming",
      type: outgoing && incoming ? type : outgoing ? link.targetType : link.sourceType,
      relation: link.link, id: outgoing && incoming ? id : outgoing ? link.target : link.source, version: link.version }
  })
  return { items: links, more: doc.next !== undefined && doc.next !== null && doc.next !== "" }
}

export async function evidence(send: (path: string, init: RequestInit) => Promise<Response>, type: string, id: string, pin: string, section: string) {
  const validSegment = (s: string) => valid(s) && s !== "." && s !== ".." && !/[\\/]/.test(s)
  if (!pin || !validSegment(type) || !valid(id) || id === "." || id === ".." || !["Lineage", "History"].includes(section))
    throw Error("Invalid record")
  const { request, query, confirm } = await workspace(send, pin)
  const path = "/api/host/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(id) + "/"
  const doc: unknown = JSON.parse(await request(path + section.toLowerCase() + "?" + query))
  await confirm()
  if (!dict(doc)) throw Error("Invalid evidence")
  if (section === "Lineage") {
    const source = doc.sourceRecordRef
    const document = doc.documentRef
    const mapping = doc.mappingPin
    if (!dict(source) || !dict(document) || !dict(mapping) ||
        !valid(source.system) || !valid(source.record) || !valid(document.system) || !valid(document.record) ||
        !valid(mapping.artifactId) || !valid(mapping.version)) throw Error("Incomplete lineage")
    return [pair("Source", source.system + " · " + source.record), pair("Document", document.system + " · " + document.record),
      pair("Mapping", mapping.artifactId + " · " + mapping.version)]
  }
  if (doc.id !== id || doc.objectType !== type || !Array.isArray(doc.versions)) throw Error("Invalid history")
  const entries = doc.versions.map(v => {
    if (!dict(v) || !Number.isSafeInteger(v.version) || !Number.isSafeInteger(v.commit) || !dict(v.writer))
      throw Error("Invalid version")
    const writer = v.writer.kind === "mapping" ? "Mapping" : v.writer.kind === "action" && valid(v.writer.actionId) ? v.writer.actionId : "Update"
    return pair("Version " + v.version, writer + " · Commit " + v.commit)
  })
  if (doc.truncated === true) entries.push(pair("History", "Earlier versions omitted"))
  return entries
}

export type TimelineEvent = {
  id: string
  version: number
  commit: number
  recordedAt: string
  writer: string
  source: string
  document: string
  mapping: string
}

export async function objectTimeline(send: (path: string, init: RequestInit) => Promise<Response>, type: string, id: string, pin: string) {
  const validSegment = (s: string) => valid(s) && s !== "." && s !== ".." && !/[\\/]/.test(s)
  if (!pin || !validSegment(type) || !valid(id) || id === "." || id === "..") throw Error("Invalid record")
  const { request, query, confirm } = await workspace(send, pin)
  const path = "/api/host/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(id) + "/history?" + query
  const doc: unknown = JSON.parse(await request(path))
  if (!dict(doc) || doc.id !== id || doc.objectType !== type || !Array.isArray(doc.versions) ||
      doc.versions.length > 64 || typeof doc.truncated !== "boolean") throw Error("Invalid history")
  const events = doc.versions.map((version): TimelineEvent => {
    if (!dict(version) || typeof version.version !== "number" || typeof version.commit !== "number" ||
        typeof version.logicalTime !== "number" || !Number.isSafeInteger(version.version) || version.version < 1 ||
        !Number.isSafeInteger(version.commit) || version.commit < 0 || !Number.isSafeInteger(version.logicalTime) ||
        version.logicalTime < 0 || version.logicalTime > 8640000000000000 || !dict(version.writer)) throw Error("Invalid history")
    const writer = version.writer
    let kind = "Other update"
    let source = "Source details unavailable"
    let document = "Document details unavailable"
    let mapping = "Mapping details unavailable"
    if (writer.kind === "mapping" && dict(writer.lineage)) {
      kind = "Mapped from source"
      const lineage = writer.lineage
      const sourceRef = lineage.sourceRecordRef
      const documentRef = lineage.documentRef
      const mappingPin = lineage.mappingPin
      if (dict(sourceRef) && valid(sourceRef.system) && valid(sourceRef.record)) source = sourceRef.system + " · " + sourceRef.record
      if (dict(documentRef) && valid(documentRef.system) && valid(documentRef.record)) document = documentRef.system + " · " + documentRef.record
      if (dict(mappingPin) && valid(mappingPin.artifactId) && valid(mappingPin.version)) mapping = mappingPin.artifactId + " · " + mappingPin.version
    } else if (writer.kind === "action" && valid(writer.actionId)) {
      kind = "Action · " + writer.actionId
    }
    return { id: String(version.version), version: version.version, commit: version.commit,
      recordedAt: new Date(version.logicalTime).toISOString(), writer: kind, source, document, mapping }
  }).reverse()
  await confirm()
  return { events, truncated: doc.truncated }
}

export type FieldLineage = { field: string; source: string; mapping: string; transform: string; observedAt: string; recordedAt: string; sourceFields: string[]; upstream: string[] }

export async function fieldLineage(send: (path: string, init: RequestInit) => Promise<Response>, type: string, id: string, pin: string, field: string): Promise<FieldLineage | null> {
  const validSegment = (s: string) => valid(s) && s !== "." && s !== ".." && !/[\\/]/.test(s)
  if (!valid(field)) return null
  if (!pin || !validSegment(type) || !valid(id) || id === "." || id === ".." || !validSegment(field)) throw Error("Invalid field")
  const { request, query, confirm } = await workspace(send, pin)
  const path = "/api/host/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(id) + "/lineage?" + query
  const doc: unknown = JSON.parse(await request(path))
  if (!dict(doc) || !dict(doc.fieldProvenance)) throw Error("Invalid lineage")
  const raw: unknown = doc.fieldProvenance[field]
  await confirm()
  if (raw === undefined) return null
  if (!dict(raw) || !dict(raw.source) || !valid(raw.source.system) || !valid(raw.source.record) ||
      !valid(raw.mappingVersion) || !valid(raw.recordedAt) || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,9})?Z$/.test(raw.recordedAt) ||
      (raw.observedAt !== undefined && (!valid(raw.observedAt) || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,9})?Z$/.test(raw.observedAt))) ||
      (raw.transform !== undefined && !valid(raw.transform)) ||
      (raw.sourceFields !== undefined && (!Array.isArray(raw.sourceFields) || raw.sourceFields.length > 128 || !raw.sourceFields.every(valid))) ||
      (raw.upstream !== undefined && (!Array.isArray(raw.upstream) || raw.upstream.length > 128 || !raw.upstream.every(value => dict(value) && valid(value.objectType) && valid(value.id) && Number.isSafeInteger(value.version)))))
    throw Error("Invalid field lineage")
  return { field, source: raw.source.system + " · " + raw.source.record, mapping: raw.mappingVersion,
    transform: valid(raw.transform) ? raw.transform : "", observedAt: valid(raw.observedAt) ? raw.observedAt : "",
    recordedAt: raw.recordedAt, sourceFields: Array.isArray(raw.sourceFields) ? raw.sourceFields : [],
    upstream: Array.isArray(raw.upstream) ? raw.upstream.map(value => String(value.objectType) + " · " + String(value.id) + " · v" + String(value.version)) : [] }
}

export async function reply(send: (path: string, init: RequestInit) => Promise<Response>, question: string) {
  const q = question.trim().toLowerCase()
  const view = /\b(?:status|state)\s+counts?\b|\bcounts?\s+by\s+(?:status|state)\b/.test(q) ? "status"
    : /source|lineage|where|why|paid|receipt|payment|deposit|balance/.test(q) ? "lineage"
    : /how many|status|compare|breakdown|distribution/.test(q) ? "status"
    : /histor|when|version/.test(q) ? "history" : /rule|transition/.test(q) ? "rules"
    : /summar|overview|detail|field|show|tell me/.test(q) ? "overview" : ""
  if (!view) return []
  const res = await send("/api/agent/record-cards?view=" + view, { credentials: "same-origin", redirect: "error", cache: "no-store" })
  if (!res.ok) throw Error("Cards unavailable")
  const blocks: unknown = await res.json()
  if (!Array.isArray(blocks) || !blocks.length || blocks.length > 8) throw Error("Invalid cards")
  return blocks.map((block, i) => {
    if (!dict(block) || !valid(block.kind) || typeof block.target !== "string" ||
        !["Summary", "Distribution", "Fields", "Sources", "Link"].includes(block.kind) ||
        !["", "Overview", "Lineage", "History", "Rules"].includes(block.target)) throw Error("Invalid card")
    return { id: String(i), kind: block.kind, target: block.target }
  })
}

export async function recordReply(send: Parameters<typeof workspace>[0], question: string, pin: string) {
  if (!pin) throw Error("Missing workspace")
  const { active, confirm } = await workspace(send,pin)
  if (!active.assistant) throw Error("Assistant unavailable")
  const cards = await reply((path,init) => send(path,{
    ...init, headers:{"x-norn-expected-org":active.org,"x-norn-expected-env":active.env},
  }),question)
  await confirm()
  return cards
}

export async function proposeDashboard(send: (path: string, init: RequestInit) => Promise<Response>, prompt: string, pin: string) {
  if (!pin || !prompt.trim() || prompt.length > 2000) throw Error("Invalid request")
  const { active, confirm } = await workspace(send, pin)
  if (active.assistant !== "drafts") throw Error("Dashboard drafts unavailable")
  const response = await send("/api/agent/dashboards?view=openui", {
    method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
    headers: { "content-type": "application/json", "x-norn-expected-org": active.org, "x-norn-expected-env": active.env },
    body: JSON.stringify({ request: prompt.trim() }),
  })
  if (!response.ok) throw Error("Assistant unavailable")
  const proposal: unknown = await response.json()
  await confirm()
  if (!dict(proposal) || !valid(proposal.title) || typeof proposal.admitted !== "boolean" ||
      !valid(proposal.id) || !Array.isArray(proposal.tiles)) throw Error("Missing proposal")
  const tiles = proposal.tiles.map((tile, index) => {
    if (!dict(tile) || !valid(tile.title) || !valid(tile.kind) || !["Metric", "Table", "Chart"].includes(tile.kind))
      throw Error("Invalid preview")
    return { id: String(index), title: tile.title, kind: tile.kind }
  })
  return { id: proposal.id, title: proposal.title, admitted: proposal.admitted, tiles }
}
