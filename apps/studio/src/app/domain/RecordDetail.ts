import { Schema } from "effect"

import { conceptTitle, systemName, type Concept, type Field, type Lifecycle } from "../../lib/catalog.ts"
import { ObjectRecord, type MaskedProperty } from "./Records.ts"

export const SourceRecordRef = Schema.Struct({ system: Schema.String, record: Schema.String })
export type SourceRecordRef = typeof SourceRecordRef.Type

export const FactRef = Schema.Struct({ objectType: Schema.String, key: Schema.String, version: Schema.NumberFromString })
export type FactRef = typeof FactRef.Type

export const InstanceProvenance = Schema.Struct({
  source: SourceRecordRef,
  recordedAt: Schema.String,
  sourceFields: Schema.optionalKey(Schema.Array(Schema.String)),
  transform: Schema.optionalKey(Schema.String),
  upstream: Schema.optionalKey(Schema.Array(FactRef)),
})
export type InstanceProvenance = typeof InstanceProvenance.Type

export const SourceLineage = Schema.Struct({
  documentRef: SourceRecordRef,
  sourceRecordRef: SourceRecordRef,
  fieldProvenance: Schema.Record(Schema.String, InstanceProvenance),
  mappingPin: Schema.Struct({ artifactId: Schema.String, sha256: Schema.String, version: Schema.String }),
  bundleDigest: Schema.optionalKey(Schema.NullOr(Schema.String)),
  documentDigest: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
export type SourceLineage = typeof SourceLineage.Type

export const LinkEdge = Schema.Struct({ link: Schema.String, source: Schema.String, sourceType: Schema.String, target: Schema.String, targetType: Schema.String })
export type LinkEdge = typeof LinkEdge.Type

export const LinkDirection = Schema.Literals(["out", "in"])
export type LinkDirection = typeof LinkDirection.Type

export const LinkCount = Schema.Struct({ sourceType: Schema.String, link: Schema.String, targetType: Schema.String, direction: LinkDirection, count: Schema.NumberFromString })

export const LinkCounts = Schema.Struct({ bound: Schema.NumberFromString, complete: Schema.Boolean, groups: Schema.Array(LinkCount) })
export type LinkCounts = typeof LinkCounts.Type

export const LinkPage = Schema.Struct({
  id: Schema.String,
  objectType: Schema.String,
  items: Schema.Array(LinkEdge),
  hasMore: Schema.optionalKey(Schema.Boolean),
  next: Schema.optionalKey(Schema.NullOr(Schema.String)),
  counts: Schema.optionalKey(Schema.NullOr(LinkCounts)),
})
export type LinkPage = typeof LinkPage.Type

export const Origin = Schema.Literals(["live", "recorded"])
export type Origin = typeof Origin.Type

export const RecordReads = Schema.Struct({ origin: Origin, object: ObjectRecord, links: LinkPage, source: Schema.NullOr(SourceLineage) })
export type RecordReads = typeof RecordReads.Type

export const RecordRead = Schema.TaggedUnion({
  Found: { reads: RecordReads },
  Absent: {},
})
export type RecordRead = typeof RecordRead.Type

export const FindingRuleRef = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("law"), artifactId: Schema.String, lawId: Schema.String, version: Schema.String }),
  Schema.Struct({ kind: Schema.Literal("invariant"), invariantId: Schema.String, version: Schema.String }),
  Schema.Struct({ kind: Schema.Literal("builtin"), id: Schema.String, version: Schema.String }),
])
export type FindingRuleRef = typeof FindingRuleRef.Type

export const Finding = Schema.Struct({
  id: Schema.String,
  message: Schema.String,
  status: Schema.Literals(["open", "acknowledged", "resolved", "superseded"]),
  severity: Schema.Literals(["info", "warning", "error", "critical"]),
  ruleRef: FindingRuleRef,
  values: Schema.optionalKey(Schema.Record(Schema.String, Schema.Unknown)),
})
export type Finding = typeof Finding.Type

export const ObjectFindings = Schema.Struct({
  quarantined: Schema.Boolean,
  findings: Schema.Array(Finding),
  evidence: Schema.Array(Schema.Struct({ objectType: Schema.String, id: Schema.String })),
})
export type ObjectFindings = typeof ObjectFindings.Type

export const VersionWriter = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("mapping"), lineage: SourceLineage }),
  Schema.Struct({ kind: Schema.Literal("action"), actionId: Schema.String, actor: Schema.String }),
  Schema.Struct({ kind: Schema.Literal("other") }),
])
export type VersionWriter = typeof VersionWriter.Type

export const ObjectVersion = Schema.Struct({
  version: Schema.NumberFromString,
  commit: Schema.NumberFromString,
  logicalTime: Schema.NumberFromString,
  values: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown))),
  writer: VersionWriter,
})
export type ObjectVersion = typeof ObjectVersion.Type

export const ObjectHistory = Schema.Struct({ truncated: Schema.Boolean, versions: Schema.Array(ObjectVersion) })
export type ObjectHistory = typeof ObjectHistory.Type

export const UpstreamLineages = Schema.Record(Schema.String, Schema.NullOr(SourceLineage))
export type UpstreamLineages = typeof UpstreamLineages.Type

export const words = (id: string): string => id.replaceAll("_", " ")

export const openFindings = (findings: ObjectFindings | undefined): readonly Finding[] => findings?.findings.filter(({ status }) => status === "open") ?? []

export const maskedWords = (masked: Readonly<Record<string, MaskedProperty>>): string => {
  const modes = Object.values(masked).map(({ mode }) => mode)
  const count = modes.length
  const refused = modes.filter((mode) => mode === "refuse").length
  const verb = refused === 0 ? "masked" : refused === count ? "withheld" : "masked or withheld"
  return `${count.toLocaleString("en-US")} ${count === 1 ? "value" : "values"} ${verb}`
}

export interface LinkGroup {
  readonly key: string
  readonly direction: LinkDirection
  readonly link: string
  readonly otherType: string
  readonly label: string
  readonly count: number | null
  readonly atLeast: boolean
  readonly ids: readonly string[]
}

export const incomingOf = (concept: Concept, concepts: readonly Concept[]) =>
  concepts.flatMap((other) => other.relationships.filter(({ target }) => target === concept.name).map((relationship) => ({ from: other, relationship })))

export const linkGroups = (concept: Concept, concepts: readonly Concept[], id: string, page: LinkPage): readonly LinkGroup[] => {
  const ids = (direction: LinkDirection, link: string, sourceType: string, targetType: string) =>
    page.items
      .filter((edge) => edge.link === link && edge.sourceType === sourceType && edge.targetType === targetType && (direction === "out" ? edge.source === id : edge.target === id))
      .map((edge) => (direction === "out" ? edge.target : edge.source))
  const counts = page.counts
  if (counts !== undefined && counts !== null) {
    return counts.groups.map(({ sourceType, link, targetType, direction, count }) => ({
      key: `${direction}/${sourceType}/${link}/${targetType}`,
      direction,
      link,
      otherType: direction === "out" ? targetType : sourceType,
      label: direction === "out" ? `${words(link)} → ${conceptTitle(targetType)}` : `${conceptTitle(sourceType)} records (${words(link)})`,
      count,
      atLeast: !counts.complete,
      ids: ids(direction, link, sourceType, targetType),
    }))
  }
  return [
    ...concept.relationships.map(({ id: link, target }): LinkGroup => ({ key: `out/${concept.name}/${link}/${target}`, direction: "out", link, otherType: target, label: `${words(link)} → ${conceptTitle(target)}`, count: null, atLeast: false, ids: ids("out", link, concept.name, target) })),
    ...incomingOf(concept, concepts).map(({ from, relationship }): LinkGroup => ({ key: `in/${from.name}/${relationship.id}/${concept.name}`, direction: "in", link: relationship.id, otherType: from.name, label: `${from.title} records (${words(relationship.id)})`, count: null, atLeast: false, ids: ids("in", relationship.id, from.name, concept.name) })),
  ]
}

export const countText = ({ count, atLeast }: Pick<LinkGroup, "count" | "atLeast">): string => (count === null ? "" : `${count.toLocaleString("en-US")}${atLeast ? "+" : ""}`)

export const moreLinks = (page: LinkPage): boolean => page.hasMore === true || (typeof page.next === "string" && page.next !== "")

export const lifecycleStates = (lifecycle: Lifecycle, field: Field | undefined, state: string | undefined): readonly string[] => {
  const transitions = lifecycle.transitions ?? []
  const declared = field?.scalar.kind === "enum" ? field.scalar.values : [...new Set([...lifecycle.initial, ...(lifecycle.terminal ?? []), ...transitions.flatMap(({ from, to }) => [...from, to])])]
  const distance = new Map<string, number>(lifecycle.initial.map((initial) => [initial, 0]))
  const queue = [...lifecycle.initial]
  for (let at = queue.shift(); at !== undefined; at = queue.shift()) {
    const here = distance.get(at) ?? 0
    for (const { from, to } of transitions) {
      if (from.includes(at) && !distance.has(to)) {
        distance.set(to, here + 1)
        queue.push(to)
      }
    }
  }
  const ordered = declared
    .map((name, index) => ({ name, index, rank: distance.get(name) ?? Number.POSITIVE_INFINITY }))
    .sort((a, b) => a.rank - b.rank || a.index - b.index)
    .map(({ name }) => name)
  return state !== undefined && !ordered.includes(state) ? [...ordered, state] : ordered
}

export const nextSteps = (lifecycle: Lifecycle, state: string | undefined): readonly string[] =>
  state === undefined ? [] : (lifecycle.transitions ?? []).filter(({ from }) => from.includes(state)).map(({ to }) => to)

export const changedProperties = (history: ObjectHistory, index: number): readonly string[] => {
  const now = history.versions[index]?.values ?? {}
  const before = history.versions[index + 1]?.values ?? {}
  return [...new Set([...Object.keys(now), ...Object.keys(before)])].filter((key) => JSON.stringify(now[key]) !== JSON.stringify(before[key]))
}

export const factKey = ({ objectType, key, version }: FactRef): string => `fact:${objectType}/${key}@${version}`

export interface LineageNode {
  readonly id: string
  readonly kind: "record" | "fact" | "source" | "document"
  readonly title: string
  readonly detail: string
  readonly hop: number
  readonly ref?: FactRef
}

export interface LineageEdge {
  readonly from: string
  readonly to: string
  readonly rules: readonly string[]
  readonly facts: readonly string[]
}

export interface LineageGraph {
  readonly nodes: readonly LineageNode[]
  readonly edges: readonly LineageEdge[]
  readonly further: boolean
  readonly unread: readonly FactRef[]
}

export const NODE_CAP = 60

export const lineageGraph = (root: FactRef, lineage: SourceLineage, lineages: Readonly<Record<string, SourceLineage | null>>, hops: number): LineageGraph => {
  const nodes = new Map<string, LineageNode>()
  const edges = new Map<string, { readonly from: string; readonly to: string; readonly rules: string[]; readonly facts: string[] }>()
  const unread: FactRef[] = []
  let further = false
  const node = (entry: LineageNode): boolean => {
    if (!nodes.has(entry.id) && nodes.size < NODE_CAP) nodes.set(entry.id, entry)
    return nodes.has(entry.id)
  }
  const edge = (from: string, to: string, rule: string | undefined, fact: string | undefined) => {
    const key = `${from}→${to}`
    const current = edges.get(key) ?? { from, to, rules: [], facts: [] }
    if (rule !== undefined && !current.rules.includes(rule)) current.rules.push(rule)
    if (fact !== undefined && !current.facts.includes(fact)) current.facts.push(fact)
    edges.set(key, current)
  }
  const visit = (target: string, document: SourceLineage, hop: number, seen: ReadonlySet<string>): void => {
    if (hop > hops) {
      further = true
      return
    }
    for (const [fact, field] of Object.entries(document.fieldProvenance)) {
      const source = `source:${field.source.system}/${field.source.record}`
      if (node({ id: source, kind: "source", title: systemName(field.source.system), detail: field.source.record, hop })) edge(source, target, field.transform, fact)
      for (const upstream of field.upstream ?? []) {
        const id = factKey(upstream)
        if (seen.has(id)) continue
        if (hop + 1 > hops) {
          further = true
          continue
        }
        if (!node({ id, kind: "fact", title: upstream.key, detail: `${upstream.objectType} · version ${upstream.version}`, hop: hop + 1, ref: upstream })) continue
        edge(id, target, field.transform, fact)
        const read = lineages[id]
        if (read === undefined) {
          if (hop + 2 <= hops) unread.push(upstream)
          else further = true
          continue
        }
        if (read !== null) visit(id, read, hop + 2, new Set([...seen, id]))
      }
    }
    const { system, record } = document.documentRef
    const sources = [...nodes.values()].filter((entry) => entry.kind === "source" && entry.hop === hop && edges.has(`${entry.id}→${target}`))
    if (hop + 1 > hops) {
      if (sources.length > 0) further = true
      return
    }
    const doc = `document:${system}/${record}`
    if (sources.length > 0 && node({ id: doc, kind: "document", title: `${systemName(system)} document`, detail: record, hop: hop + 1 })) {
      for (const found of sources) edge(doc, found.id, undefined, undefined)
    }
  }
  node({ id: factKey(root), kind: "record", title: root.key, detail: `${root.objectType} · version ${root.version}`, hop: 0, ref: root })
  visit(factKey(root), lineage, 1, new Set([factKey(root)]))
  return { nodes: [...nodes.values()], edges: [...edges.values()].filter(({ from, to }) => nodes.has(from) && nodes.has(to)), further: further || nodes.size >= NODE_CAP, unread }
}

export const recordedFile = (objectType: string, id: string, read: "object" | "links" | "source"): string => `${objectType}/${id.replaceAll("/", "~")}.${read}.json`
