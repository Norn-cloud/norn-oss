import { isDeepStrictEqual } from "node:util"

export type ArtifactDifference = {
  kind: string
  id: string
  version: string
  target?: unknown
  actual?: unknown
}

export type ArtifactComparison = {
  equal: boolean
  missing: ArtifactDifference[]
  extra: ArtifactDifference[]
  changed: ArtifactDifference[]
}

export type ArtifactComparisonOptions = {
  equivalentTestScope?: { target: unknown; actual: unknown }
}

type Envelope = Record<string, unknown> & { artifactId: string; irVersion: string; kind: string }
const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const json = (value: unknown): string => JSON.stringify(value)
const cmp = (a: string, b: string): number => a < b ? -1 : a > b ? 1 : 0

function envelope(value: unknown): value is Envelope {
  return isRecord(value) && typeof value.artifactId === "string" && typeof value.irVersion === "string" && typeof value.kind === "string"
}

export function canonical(value: Record<string, unknown>, pair?: ArtifactComparisonOptions["equivalentTestScope"]) {
  const out = { ...value }
  if (isRecord(value.provenance)) {
    const provenance = { ...value.provenance }
    delete provenance.sourcePath
    out.provenance = provenance
  }
  if (pair) for (const key of ["scope", "testScope"]) {
    if (Object.hasOwn(value, key) && isDeepStrictEqual(value[key], pair.actual)) out[key] = pair.target
  }
  return out
}

function index(values: readonly unknown[]): Map<string, { artifact: Envelope; kind: string; id: string; version: string }> {
  const out = new Map<string, { artifact: Envelope; kind: string; id: string; version: string }>()
  for (const value of values) {
    if (!envelope(value)) throw new TypeError("compiled model contains a value without an artifact envelope")
    const version = typeof value.version === "string" ? value.version : json(value.version ?? value.irVersion)
    const key = json([value.artifactId, value.version ?? value.irVersion])
    if (out.has(key)) throw new TypeError(`compiled model contains duplicate artifact key ${value.artifactId}@${version}`)
    out.set(key, { artifact: value, kind: value.kind, id: value.artifactId, version })
  }
  return out
}

export function compareArtifacts(target: readonly unknown[], actual: readonly unknown[], options: ArtifactComparisonOptions = {}): ArtifactComparison {
  const expected = index(target)
  const observed = index(actual)
  const missing: ArtifactDifference[] = []
  const extra: ArtifactDifference[] = []
  const changed: ArtifactDifference[] = []
  for (const [key, left] of expected) {
    const right = observed.get(key)
    if (!right) missing.push({ kind: left.kind, id: left.id, version: left.version, target: left.artifact })
    else if (!isDeepStrictEqual(canonical(left.artifact), canonical(right.artifact, options.equivalentTestScope))) {
      changed.push({ kind: left.kind, id: left.id, version: left.version, target: left.artifact, actual: right.artifact })
    }
  }
  for (const [key, right] of observed) if (!expected.has(key)) extra.push({ kind: right.kind, id: right.id, version: right.version, actual: right.artifact })
  const sort = (items: ArtifactDifference[]) => items.sort((a, b) => cmp(a.kind, b.kind) || cmp(a.id, b.id) || cmp(a.version, b.version))
  sort(missing); sort(extra); sort(changed)
  return { equal: missing.length === 0 && extra.length === 0 && changed.length === 0, missing, extra, changed }
}
