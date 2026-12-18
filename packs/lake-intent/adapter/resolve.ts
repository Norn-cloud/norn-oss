import { createHash } from "node:crypto"

export type Scope = { org: string; environment: string; tenant: string; actor: string }
export type Observation = {
  source: string
  record: string
  occurredOn: string
  recordedAt: string
  digest: string
  extractor: string
  segments: Segment[]
}
export type Segment = { text: string } & (
  | { kind: "text" }
  | { kind: "image" | "pdf"; page: number; box: [number, number, number, number] }
  | { kind: "audio"; startMs: number; endMs: number }
  | { kind: "video"; sampleMs: number }
)
type Signal = { field: string; values: string[]; exclusive?: boolean; required?: boolean }
export type Target = { id: string; revision: string; label: string; signals: Signal[] }
export type Reader = (
  scope: Readonly<Scope>,
  observation: string,
) =>
  | {
      source: Observation
      targets: readonly Target[]
      complete: boolean
    }
  | undefined

export function scopedReader(
  principal: Scope,
  sources: ReadonlyMap<string, Observation>,
  grants: ReadonlyMap<string, readonly Target[]>,
  complete: boolean,
): Reader {
  const { org, environment, tenant, actor } = principal
  return (scope, ref) => {
    if (
      org !== scope.org ||
      environment !== scope.environment ||
      tenant !== scope.tenant ||
      actor !== scope.actor
    )
      return
    const source = sources.get(ref)
    if (!source) return
    const targets = grants.get(ref)
    if (targets) return { source, targets, complete }
  }
}

export function sha(data: string | Uint8Array) {
  return createHash("sha256").update(data).digest("hex")
}

function key(parts: unknown[]) {
  return sha(JSON.stringify(parts))
}

function required(value: string) {
  if (typeof value !== "string" || !value.trim() || value.length > 512) throw Error("Invalid reference")
  return value
}

const positive = (n: number) => Number.isSafeInteger(n) && n > 0
function validate(segment: Segment) {
  if (typeof segment.text !== "string" || segment.text.length > 65536) throw Error("Invalid segment")
  switch (segment.kind) {
    case "text":
      return
    case "pdf":
    case "image": {
      const [x, y, w, h] = segment.box
      if (
        positive(segment.page) &&
        segment.box.length === 4 &&
        segment.box.every(Number.isFinite) &&
        x >= 0 &&
        y >= 0 &&
        w > 0 &&
        h > 0 &&
        x + w <= 1.000001 &&
        y + h <= 1.000001
      )
        return
      break
    }
    case "video":
      if (Number.isSafeInteger(segment.sampleMs) && segment.sampleMs >= 0) return
      break
    case "audio":
      if (
        Number.isSafeInteger(segment.startMs) &&
        segment.startMs >= 0 &&
        positive(segment.endMs) &&
        segment.endMs > segment.startMs
      )
        return
  }
  throw Error("Invalid evidence anchor")
}

function check(source: Observation) {
  required(source.extractor)
  if (!/^[a-f0-9]{64}$/.test(source.digest) || source.segments.length > 256) throw Error("Invalid evidence")
  for (const date of [source.occurredOn, source.recordedAt]) {
    if (new Date(date).toISOString() !== date) throw Error("Expected UTC timestamp with milliseconds")
  }
  let size = 0
  for (const segment of source.segments) {
    validate(segment)
    size += segment.text.length
    if (size > 262144) throw Error("Split observation into anchored chunks")
  }
}

function normalize(raw: string) {
  const value = raw.normalize("NFKC").toLowerCase()
  if (/^\d{1,12}k$/.test(value)) return value.slice(0, -1) + "000"
  if (/^\d{1,3}(,\d{3})+$/.test(value)) return value.replaceAll(",", "")
  return value
}

function tokens(text: string) {
  return Array.from(
    text.matchAll(/[+−-]?\p{N}+(?:[.,]\p{N}+)+(?:[\p{L}\p{M}]+)?|[+−-]?[\p{L}\p{M}\p{N}]+/gu),
    (m) => ({ word: normalize(m[0]), start: m.index, end: m.index + m[0].length }),
  )
}

type Hit = { field: string; segment: number; start: number; end: number }
type Suggestion = {
  id: string
  revision: string
  label: string
  hits: Hit[]
  conflicts: string[]
  missing: string[]
}
const matcher = "alias-index/1"

function match(source: Observation, targets: readonly Target[]) {
  const index = new Map<string, { words: string[]; field: string; target: Target }[]>()
  let aliases = 0
  const byId = new Map<string, Target>()
  for (const target of targets) {
    if (byId.has(required(target.id)) || target.signals.length > 32) throw Error("Invalid candidate set")
    byId.set(target.id, target)
    required(target.revision)
    required(target.label)
    const fields = new Set<string>()
    for (const signal of target.signals) {
      if (fields.has(required(signal.field)) || signal.values.length > 16) throw Error("Invalid signal")
      fields.add(signal.field)
      for (const value of signal.values) {
        if (++aliases > 32000) throw Error("Narrow candidate window")
        const words = tokens(required(value)).map((t) => t.word)
        if (!words[0] || words.length > 16) throw Error("Invalid alias")
        const bucket = index.get(words[0]) ?? []
        bucket.push({ words, field: signal.field, target })
        index.set(words[0], bucket)
      }
    }
  }
  const matches = new Map<string, Map<string, Hit>>()
  const observed = new Map<string, Set<string>>()
  let budget = 200000
  source.segments.forEach((s, segment) => {
    const row = tokens(s.text)
    row.forEach(({ word, start }, pos) => {
      for (const { words, field, target } of index.get(word) ?? []) {
        if (--budget < 0) throw Error("Narrow candidate window")
        if (!words.every((w, i) => row[pos + i]?.word === w)) continue
        const hits = matches.get(target.id) ?? new Map<string, Hit>()
        const end = row[pos + words.length - 1]!.end
        if (
          !hits.has(field) &&
          ![...hits.values()].some((h) => h.segment === segment && start < h.end && end > h.start)
        )
          hits.set(field, { field, segment, start, end })
        matches.set(target.id, hits)
        const values = observed.get(field) ?? new Set<string>()
        values.add(words.join(" "))
        observed.set(field, values)
      }
    })
  })
  const results: Suggestion[] = []
  for (const [id, fields] of matches) {
    const target = byId.get(id)!
    const conflicts = target.signals
      .filter((s) => {
        if (!s.exclusive) return false
        const allowed = new Set(
          s.values.map((v) =>
            tokens(v)
              .map((t) => t.word)
              .join(" "),
          ),
        )
        return [...(observed.get(s.field) ?? [])].some((value) => !allowed.has(value))
      })
      .map((s) => s.field)
    results.push({
      id,
      revision: target.revision,
      label: target.label,
      hits: [...fields.values()],
      conflicts,
      missing: target.signals.filter((s) => s.required && !fields.has(s.field)).map((s) => s.field),
    })
  }
  return results.sort(
    (a, b) =>
      a.conflicts.length - b.conflicts.length ||
      a.missing.length - b.missing.length ||
      b.hits.length - a.hits.length ||
      (a.id < b.id ? -1 : 1),
  )
}

export function eligible(item: Suggestion) {
  return !item.conflicts.length && !item.missing.length && item.hits.length >= 2
}

function resolution(complete: boolean, options: Suggestion[]) {
  if (complete !== true || options.length > 8) return "narrow"
  const top = options[0]
  if (!top) return "unresolved"
  if (top.conflicts.length) return "conflict"
  if (!eligible(top)) return "insufficient"
  const second = options[1]
  return second && eligible(second) && second.hits.length === top.hits.length ? "ambiguous" : "review"
}

export function resolver(read: Reader, seen = new Map<string, string>()) {
  function inspect(scope: Scope, ref: string) {
    const { org, environment, tenant, actor } = scope
    const principal = Object.freeze({
      org: required(org),
      environment: required(environment),
      tenant: required(tenant),
      actor: required(actor),
    })
    const access = read(principal, required(ref))
    if (!access) throw Error("Unavailable")
    const { source, targets, complete } = access
    check(source)
    const id = key([org, environment, tenant, required(source.source), required(source.record)])
    if (seen.has(id) && seen.get(id) !== source.digest) throw Error("Observation content conflict")
    seen.set(id, source.digest)
    if (targets.length > 1000) throw Error("Narrow candidate window")
    const options = match(source, targets)
    const reason = resolution(complete, options)
    const revision = key([id, actor, ref, matcher, source, options, reason])
    return { id, revision, matcher, reason, options: options.slice(0, 8), source }
  }

  function select(scope: Scope, ref: string, revision: string, targetId: string) {
    const current = inspect(scope, ref)
    if (current.revision !== revision) throw Error("Stale selection")
    const chosen = current.options.find((item) => item.id === targetId)
    if (!chosen || !eligible(chosen) || (current.reason !== "review" && current.reason !== "ambiguous"))
      throw Error("Clarification required")
    const { source, id: observation } = current
    const id = key(["selection/1", observation, scope.actor, revision, chosen.id])
    const claim = (predicate: string, value: string) => ({
      claimId: key([revision, chosen.id, predicate]),
      subjectType: "inbox.Evidence",
      subjectId: id,
      predicate,
      value,
      occurredOn: source.occurredOn,
      recordedAt: source.recordedAt,
      sourceRef: { system: source.source, record: source.record },
      evidenceDigest: source.digest,
      confidenceBps: 0,
    })
    const graph = { claims: [claim("reference", chosen.id), claim("source_digest", source.digest)] }
    return {
      id,
      digest: source.digest,
      graph,
      selection: {
        observation,
        actor: scope.actor,
        matcher,
        extractor: source.extractor,
        revision,
        chosen,
        anchors: chosen.hits.map((hit) => {
          const { text, ...locator } = source.segments[hit.segment]!
          return {
            ...locator,
            segment: hit.segment,
            start: hit.start,
            end: hit.end,
            field: hit.field,
            quote: text.slice(hit.start, hit.end),
          }
        }),
      },
    }
  }
  return { inspect, select }
}
