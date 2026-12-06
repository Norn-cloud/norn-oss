import { Schema } from "effect"

import { RuleRef } from "./Inbox.ts"

const Count = Schema.NumberFromString
const Values = Schema.Record(Schema.String, Schema.Unknown)

export const VersionWriter = Schema.Union([
  Schema.Struct({
    kind: Schema.Literal("mapping"),
    lineage: Schema.Struct({
      sourceRecordRef: Schema.Struct({ system: Schema.String, record: Schema.String }),
      mappingPin: Schema.Struct({ artifactId: Schema.String }),
      documentDigest: Schema.optionalKey(Schema.NullOr(Schema.String)),
    }),
  }),
  Schema.Struct({ kind: Schema.Literal("action"), actionId: Schema.String, actor: Schema.String }),
  Schema.Struct({ kind: Schema.Literal("other") }),
])
export type VersionWriter = typeof VersionWriter.Type

export const ObjectVersion = Schema.Struct({
  version: Count,
  commit: Count,
  logicalTime: Count,
  values: Schema.optionalKey(Schema.NullOr(Values)),
  writer: VersionWriter,
})
export type ObjectVersion = typeof ObjectVersion.Type

export const ObjectHistory = Schema.Struct({
  objectType: Schema.String,
  id: Schema.String,
  versions: Schema.Array(ObjectVersion),
  truncated: Schema.Boolean,
})
export type ObjectHistory = typeof ObjectHistory.Type

export const FindingStatus = Schema.Literals(["open", "acknowledged", "resolved", "superseded"])
export type FindingStatus = typeof FindingStatus.Type

export const QualityFinding = Schema.Struct({
  id: Schema.String,
  ruleRef: RuleRef,
  severity: Schema.String,
  message: Schema.String,
  status: FindingStatus,
  firstSeen: Schema.String,
  lastSeen: Schema.String,
  values: Schema.optionalKey(Values),
})
export type QualityFinding = typeof QualityFinding.Type

export const ObjectFindings = Schema.Struct({
  objectType: Schema.String,
  id: Schema.String,
  quarantined: Schema.Boolean,
  findings: Schema.Array(QualityFinding),
  evidence: Schema.Array(Schema.Struct({ objectType: Schema.String, id: Schema.String })),
})
export type ObjectFindings = typeof ObjectFindings.Type

export type WriterKind = VersionWriter["kind"]

export const valueText = (value: unknown): string => {
  if (value === undefined || value === null) return "—"
  return typeof value === "string" ? value : JSON.stringify(value)
}

export const versionValue = (history: ObjectHistory, index: number, property: string): string => valueText(history.versions[index]?.values?.[property])

export const changedProperties = (history: ObjectHistory, index: number): readonly string[] => {
  const values = history.versions[index]?.values ?? null
  const before = history.versions[index + 1]?.values ?? null
  if (values === null) return []
  if (before === null) return Object.keys(values)
  return Object.keys(values).filter((property) => versionValue(history, index, property) !== versionValue(history, index + 1, property))
}

export const byCommit = (history: ObjectHistory): readonly ObjectVersion[] => [...history.versions].sort((a, b) => a.commit - b.commit)

export const resolveAsOf = (versions: readonly ObjectVersion[], asOf: number | null): { readonly chosen: ObjectVersion; readonly latest: boolean; readonly dropped: number | null } | null => {
  const last = versions.at(-1)
  if (last === undefined) return null
  if (asOf === null) return { chosen: last, latest: true, dropped: null }
  const found = versions.find((version) => version.commit === asOf)
  return found === undefined ? { chosen: last, latest: true, dropped: asOf } : { chosen: found, latest: found === last, dropped: null }
}

export const utcWhen = (ms: number): string =>
  `${new Date(ms).toLocaleString("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit", timeZone: "UTC" })} UTC`
