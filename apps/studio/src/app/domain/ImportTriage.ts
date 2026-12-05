import { Schema } from "effect"

import { readableTime } from "../../lib/format.ts"

export const NormalizedBox = Schema.Struct({ x: Schema.String, y: Schema.String, w: Schema.String, h: Schema.String })
export type NormalizedBox = typeof NormalizedBox.Type

export const TriageActions = Schema.Struct({
  bindAlias: Schema.String,
  createEntity: Schema.String,
  ignoreAlias: Schema.String,
  promoteRow: Schema.String,
  resolveSupersession: Schema.String,
})
export type TriageActions = typeof TriageActions.Type

export const ReceiptRef = Schema.Struct({ receipt: Schema.Struct({ commitSeq: Schema.Number, receiptHash: Schema.String }) })
export type ReceiptRef = typeof ReceiptRef.Type

export const TargetEntity = Schema.Struct({ id: Schema.String, label: Schema.String, subtitle: Schema.optionalKey(Schema.String) })
export type TargetEntity = typeof TargetEntity.Type

export const AliasResolution = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("bound"), targetId: Schema.String, targetLabel: Schema.String, receipt: ReceiptRef }),
  Schema.Struct({ kind: Schema.Literal("created"), targetId: Schema.String, targetLabel: Schema.String, receipt: ReceiptRef }),
  Schema.Struct({ kind: Schema.Literal("ignored"), note: Schema.optionalKey(Schema.String), receipt: ReceiptRef }),
])
export type AliasResolution = typeof AliasResolution.Type

export const AliasCandidate = Schema.Struct({
  id: Schema.String,
  externalHandle: Schema.String,
  sourceChannel: Schema.String,
  occurrences: Schema.Number,
  sampleExcerpt: Schema.String,
  firstObservedAt: Schema.String,
  suggestedTargetId: Schema.NullOr(Schema.String),
  suggestedTargetLabel: Schema.NullOr(Schema.String),
  suggestionConfidenceBps: Schema.NullOr(Schema.Number),
  resolution: Schema.NullOr(AliasResolution),
})
export type AliasCandidate = typeof AliasCandidate.Type

export const SourceContextMessage = Schema.Struct({
  id: Schema.String,
  senderHandle: Schema.String,
  aliasId: Schema.optionalKey(Schema.NullOr(Schema.String)),
  observedAt: Schema.String,
  body: Schema.String,
  isAnchor: Schema.optionalKey(Schema.Boolean),
  markings: Schema.optionalKey(Schema.Array(Schema.String)),
})
export type SourceContextMessage = typeof SourceContextMessage.Type

export const StagedArtifact = Schema.Struct({
  id: Schema.String,
  label: Schema.String,
  sourceChannel: Schema.String,
  mediaType: Schema.String,
  documentUri: Schema.String,
  blobDigest: Schema.String,
  functionReceiptDigest: Schema.String,
  extractor: Schema.String,
  extractorVersion: Schema.String,
  promptDigest: Schema.optionalKey(Schema.String),
  observedAt: Schema.String,
  windowLabel: Schema.String,
  markings: Schema.Array(Schema.String),
  contextMessages: Schema.Array(SourceContextMessage),
})
export type StagedArtifact = typeof StagedArtifact.Type

export const ExtractedValueField = Schema.Struct({
  kind: Schema.optionalKey(Schema.Literal("value")),
  id: Schema.String,
  name: Schema.String,
  label: Schema.String,
  extractedValue: Schema.String,
  value: Schema.String,
  confidenceBps: Schema.NullOr(Schema.Number),
  box: Schema.NullOr(NormalizedBox),
  findingIds: Schema.Array(Schema.String),
})
export type ExtractedValueField = typeof ExtractedValueField.Type

export const WithheldExtractedField = Schema.Struct({
  kind: Schema.Literal("withheld"),
  id: Schema.String,
  name: Schema.String,
  label: Schema.String,
  masking: Schema.Literals(["redacted", "pseudonym", "refused"]),
  displayMask: Schema.optionalKey(Schema.String),
  markings: Schema.optionalKey(Schema.Array(Schema.String)),
  confidenceBps: Schema.NullOr(Schema.Number),
  box: Schema.NullOr(NormalizedBox),
  findingIds: Schema.Array(Schema.String),
})
export type WithheldExtractedField = typeof WithheldExtractedField.Type

export const ExtractedField = Schema.Union([WithheldExtractedField, ExtractedValueField])
export type ExtractedField = typeof ExtractedField.Type

export const FactStatus = Schema.Literals(["imported_unverified", "quarantined", "withheld", "verified_fact"])
export type FactStatus = typeof FactStatus.Type

export const RowFinding = Schema.Struct({
  id: Schema.String,
  code: Schema.String,
  ruleId: Schema.String,
  severity: Schema.Literals(["warning", "error", "critical"]),
  message: Schema.String,
  fieldName: Schema.NullOr(Schema.String),
  status: Schema.Literals(["open", "acknowledged", "resolved", "superseded"]),
})
export type RowFinding = typeof RowFinding.Type

export const CandidateRow = Schema.Struct({
  id: Schema.String,
  artifactId: Schema.String,
  targetObjectType: Schema.String,
  windowLabel: Schema.String,
  entityAliasId: Schema.NullOr(Schema.String),
  entityRecordId: Schema.NullOr(Schema.String),
  entityLabel: Schema.String,
  status: FactStatus,
  withheld: Schema.optionalKey(Schema.Boolean),
  effectiveAt: Schema.String,
  observedAt: Schema.String,
  recordedAt: Schema.NullOr(Schema.String),
  fields: Schema.Array(ExtractedField),
  findings: Schema.Array(RowFinding),
  ambiguities: Schema.Array(Schema.String),
  receipt: Schema.NullOr(ReceiptRef),
})
export type CandidateRow = typeof CandidateRow.Type

export const SupersessionArtifactRef = Schema.Struct({
  artifactId: Schema.String,
  label: Schema.String,
  blobDigest: Schema.String,
  functionReceiptDigest: Schema.String,
  observedAt: Schema.String,
  sourceChannel: Schema.String,
})
export type SupersessionArtifactRef = typeof SupersessionArtifactRef.Type

export const SupersessionDiffCell = Schema.Struct({
  id: Schema.String,
  rowKey: Schema.String,
  entityLabel: Schema.String,
  fieldName: Schema.String,
  fieldLabel: Schema.String,
  earlierValue: Schema.String,
  newerValue: Schema.String,
  changed: Schema.Boolean,
  newerConfidenceBps: Schema.NullOr(Schema.Number),
  hasFinding: Schema.optionalKey(Schema.Boolean),
})
export type SupersessionDiffCell = typeof SupersessionDiffCell.Type

export const SupersessionChoice = Schema.Literals(["accept_newer", "keep_earlier", "keep_disputed"])
export type SupersessionChoice = typeof SupersessionChoice.Type

export const SupersessionResolution = Schema.Struct({
  choice: SupersessionChoice,
  note: Schema.optionalKey(Schema.String),
  preservedHistoricalArtifactId: Schema.String,
  factStatus: Schema.optionalKey(Schema.NullOr(FactStatus)),
  receipt: ReceiptRef,
})
export type SupersessionResolution = typeof SupersessionResolution.Type

export const SupersessionConflict = Schema.Struct({
  id: Schema.String,
  findingCode: Schema.String,
  windowLabel: Schema.String,
  scopeKey: Schema.String,
  earlier: SupersessionArtifactRef,
  newer: SupersessionArtifactRef,
  cells: Schema.Array(SupersessionDiffCell),
  defaultChoice: SupersessionChoice,
  factStatus: Schema.optionalKey(Schema.NullOr(FactStatus)),
  resolution: Schema.NullOr(SupersessionResolution),
})
export type SupersessionConflict = typeof SupersessionConflict.Type

export const TriageBatch = Schema.Struct({
  batchId: Schema.String,
  title: Schema.String,
  targetObjectType: Schema.String,
  lowConfidenceThresholdBps: Schema.Number,
  actions: TriageActions,
  aliases: Schema.Array(AliasCandidate),
  availableEntities: Schema.Array(TargetEntity),
  artifacts: Schema.Array(StagedArtifact),
  rows: Schema.Array(CandidateRow),
  supersessions: Schema.Array(SupersessionConflict),
})
export type TriageBatch = typeof TriageBatch.Type

export const ImportTriage = Schema.TaggedUnion({
  Served: { batch: TriageBatch },
  NotServed: {},
})
export type ImportTriage = typeof ImportTriage.Type

export const TriageStep = Schema.Literals(["aliases", "review", "supersession"])
export type TriageStep = typeof TriageStep.Type

export const AliasMode = Schema.Literals(["match", "create", "ignore"])
export type AliasMode = typeof AliasMode.Type

export const RowFilter = Schema.Literals(["all", "clean", "low_confidence", "violations", "verified"])
export type RowFilter = typeof RowFilter.Type

export const AliasStatusFilter = Schema.Literals(["all", "unresolved", "resolved"])
export type AliasStatusFilter = typeof AliasStatusFilter.Type

export const NOT_SERVED = "This cell doesn't serve import triage yet."

export const FACT_STATUS: Readonly<Record<FactStatus, { readonly label: string; readonly tone: "warning" | "danger" | "neutral" | "success"; readonly description: string }>> = {
  imported_unverified: { label: "Imported (unverified)", tone: "warning", description: "Staged from an external import or extraction; not yet promoted as a verified fact." },
  quarantined: { label: "Quarantined", tone: "danger", description: "Held out of authoritative reads due to an open finding or conflict; immutable source evidence is preserved." },
  withheld: { label: "Withheld", tone: "neutral", description: "One or more fields or findings are withheld from your role; full verification status is not disclosed." },
  verified_fact: { label: "Verified fact", tone: "success", description: "Admitted through governed cell rules with receipt and lineage." },
}

export const isFieldWithheld = (field: ExtractedField): field is WithheldExtractedField => field.kind === "withheld"

export const isLowConfidence = (confidenceBps: number | null, thresholdBps: number): boolean => confidenceBps !== null && confidenceBps < thresholdBps

export const formatConfidence = (confidenceBps: number | null): string => (confidenceBps === null ? "—" : `${(confidenceBps / 100).toFixed(1)}%`)

export const openFindingsOf = (row: CandidateRow): readonly RowFinding[] => row.findings.filter((finding) => finding.status === "open")

export const hasWithheldContent = (row: CandidateRow): boolean => row.withheld === true || row.status === "withheld" || row.fields.some(isFieldWithheld)

export const effectiveRowStatus = (row: CandidateRow): FactStatus => {
  if (row.status === "quarantined" || openFindingsOf(row).length > 0) return "quarantined"
  if (hasWithheldContent(row)) return "withheld"
  if (row.status === "verified_fact") return "verified_fact"
  return "imported_unverified"
}

export const supersessionFactStatus = (conflict: SupersessionConflict): FactStatus | null => {
  if (conflict.resolution === null || conflict.resolution.choice === "keep_disputed") return "quarantined"
  return conflict.resolution.factStatus ?? conflict.factStatus ?? null
}

export const resolutionsOf = (batch: TriageBatch): ReadonlyMap<string, AliasResolution> =>
  new Map(batch.aliases.flatMap((alias) => (alias.resolution === null ? [] : [[alias.id, alias.resolution] as const])))

export type RowEntity =
  | { readonly kind: "resolved"; readonly targetId: string; readonly label: string }
  | { readonly kind: "ignored"; readonly label: string }
  | { readonly kind: "unresolved"; readonly label: string }

export const resolveRowEntity = (row: CandidateRow, resolved: ReadonlyMap<string, AliasResolution>): RowEntity => {
  if (row.entityAliasId !== null) {
    const resolution = resolved.get(row.entityAliasId)
    if (resolution === undefined) return { kind: "unresolved", label: row.entityLabel }
    return resolution.kind === "ignored" ? { kind: "ignored", label: row.entityLabel } : { kind: "resolved", targetId: resolution.targetId, label: resolution.targetLabel }
  }
  return row.entityRecordId === null ? { kind: "unresolved", label: row.entityLabel } : { kind: "resolved", targetId: row.entityRecordId, label: row.entityLabel }
}

export interface Partition {
  readonly eligible: readonly CandidateRow[]
  readonly quarantined: readonly CandidateRow[]
  readonly withheld: readonly CandidateRow[]
  readonly blockedByAlias: readonly CandidateRow[]
  readonly verified: readonly CandidateRow[]
}

export const partitionRows = (rows: readonly CandidateRow[], resolved: ReadonlyMap<string, AliasResolution>): Partition => {
  const status = (row: CandidateRow) => effectiveRowStatus(row)
  return {
    verified: rows.filter((row) => status(row) === "verified_fact"),
    quarantined: rows.filter((row) => status(row) === "quarantined"),
    withheld: rows.filter((row) => status(row) === "withheld"),
    blockedByAlias: rows.filter((row) => status(row) === "imported_unverified" && resolveRowEntity(row, resolved).kind !== "resolved"),
    eligible: rows.filter((row) => status(row) === "imported_unverified" && resolveRowEntity(row, resolved).kind === "resolved"),
  }
}

export interface TriageSummary {
  readonly unresolvedAliases: number
  readonly unverifiedRows: number
  readonly quarantinedRows: number
  readonly withheldRows: number
  readonly verifiedRows: number
  readonly openConflicts: number
}

export const triageSummary = (batch: TriageBatch): TriageSummary => {
  const statuses = batch.rows.map(effectiveRowStatus)
  const count = (status: FactStatus) => statuses.filter((found) => found === status).length
  return {
    unresolvedAliases: batch.aliases.filter((alias) => alias.resolution === null).length,
    unverifiedRows: count("imported_unverified"),
    quarantinedRows: count("quarantined"),
    withheldRows: count("withheld"),
    verifiedRows: count("verified_fact"),
    openConflicts: batch.supersessions.filter((conflict) => conflict.resolution === null).length,
  }
}

const canonical = (value: unknown): string => {
  if (value === null || typeof value !== "object") return JSON.stringify(value) ?? "null"
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`
  const entries = Object.entries(value).filter(([, entry]) => entry !== undefined).sort(([a], [b]) => a.localeCompare(b))
  return `{${entries.map(([key, entry]) => `${JSON.stringify(key)}:${canonical(entry)}`).join(",")}}`
}

export const rowBasisKey = (row: CandidateRow, artifact: StagedArtifact | undefined): string =>
  canonical({
    artifactId: row.artifactId,
    blobDigest: artifact?.blobDigest ?? null,
    functionReceiptDigest: artifact?.functionReceiptDigest ?? null,
    effectiveAt: row.effectiveAt,
    observedAt: row.observedAt,
    baselineFields: Object.fromEntries(row.fields.flatMap((field) => (isFieldWithheld(field) ? [] : [[field.name, field.value]]))),
  })

export const fieldEditKey = (rowId: string, basisKey: string, fieldName: string): string => `${rowId}\u0000${basisKey}\u0000${fieldName}`

export const editableValues = (row: CandidateRow, edits: Readonly<Record<string, string>>, basisKey: string): Readonly<Record<string, string>> =>
  Object.fromEntries(row.fields.flatMap((field) => (isFieldWithheld(field) ? [] : [[field.name, edits[fieldEditKey(row.id, basisKey, field.name)] ?? field.value]])))

export const promotionInput = (batch: TriageBatch, row: CandidateRow, artifact: StagedArtifact, targetRecordId: string, edits: Readonly<Record<string, string>>) => ({
  batchId: batch.batchId,
  rowId: row.id,
  artifactId: artifact.id,
  blobDigest: artifact.blobDigest,
  functionReceiptDigest: artifact.functionReceiptDigest,
  targetRecordId,
  effectiveAt: row.effectiveAt,
  observedAt: row.observedAt,
  values: editableValues(row, edits, rowBasisKey(row, artifact)),
})

export const formatTemporal = (text: string): string => {
  if (/^\d{4}-\d{2}-\d{2}$/.test(text)) {
    const parsed = new Date(`${text}T00:00:00Z`)
    if (Number.isNaN(parsed.getTime()) || parsed.toISOString().slice(0, 10) !== text) return text
  }
  return readableTime(text)
}

export const timeDeltaLabel = (earlier: string, newer: string): string => {
  const deltaMs = Date.parse(newer) - Date.parse(earlier)
  if (!Number.isFinite(deltaMs) || deltaMs <= 0) return "same timestamp"
  const totalMinutes = Math.round(deltaMs / 60_000)
  if (totalMinutes < 60) return `+${totalMinutes}m later`
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours < 24) return minutes === 0 ? `+${hours}h later` : `+${hours}h ${minutes}m later`
  const days = Math.floor(hours / 24)
  const rest = hours % 24
  return rest === 0 ? `+${days}d later` : `+${days}d ${rest}h later`
}

export type MediaSource =
  | { readonly kind: "data-uri"; readonly url: string }
  | { readonly kind: "cell-media"; readonly path: string }
  | { readonly kind: "cell-scan"; readonly uri: string }
  | { readonly kind: "rejected"; readonly reason: string }

const SAFE_DATA_IMAGE = /^data:image\/(svg\+xml|png|webp|jpeg)(;charset=[^;,]+)?(;base64)?,/i
const OBJECT_STORE_URI = /^(s3|r2|gs|blob|norn-blob):\/\//i
const CELL_MEDIA = /^\/(?:api\/host\/)?(v1\/(?:blobs|uploads)\/[^/].*)$/
const BLOCKED = "External artifact URLs are blocked; media must come from a cell-authorized blob or upload read."

const decodes = (segment: string): string | undefined => {
  try {
    return decodeURIComponent(segment)
  } catch {
    return undefined
  }
}

const traverses = (raw: string): boolean => {
  const path = raw.split(/[?#]/, 1)[0] ?? ""
  if (path.includes("\\") || /%5c/i.test(path) || /%2f/i.test(path)) return true
  return path.split("/").some((segment) => {
    const decoded = decodes(segment)
    return decoded === undefined || decoded === "." || decoded === ".." || decoded.includes("/") || decoded.includes("\\")
  })
}

const urlOf = (path: string): URL | undefined => {
  try {
    return new URL(path, "https://cell.invalid")
  } catch {
    return undefined
  }
}

export const mediaSourceOf = (uri: string): MediaSource => {
  const trimmed = uri.trim()
  if (trimmed === "") return { kind: "rejected", reason: "Artifact carries no media URI." }
  if (SAFE_DATA_IMAGE.test(trimmed)) return { kind: "data-uri", url: trimmed }
  if (trimmed.startsWith("/") && !trimmed.startsWith("//")) {
    if (traverses(trimmed)) return { kind: "rejected", reason: "Artifact media path contains invalid traversal segments." }
    const parsed = urlOf(trimmed)
    if (parsed === undefined) return { kind: "rejected", reason: "Artifact media path is malformed." }
    if (parsed.origin !== "https://cell.invalid") return { kind: "rejected", reason: BLOCKED }
    const match = CELL_MEDIA.exec(parsed.pathname)
    return match === null ? { kind: "rejected", reason: "Artifact media path must target a cell blob or upload endpoint." } : { kind: "cell-media", path: `/${match[1] ?? ""}${parsed.search}` }
  }
  return OBJECT_STORE_URI.test(trimmed) ? { kind: "cell-scan", uri: trimmed } : { kind: "rejected", reason: BLOCKED }
}

export const percentOf = (fraction: string): string => `${Number(fraction) * 100}%`
