import { Option, Schema } from "effect"

import { Finding } from "./Answer.ts"

export const DefinitionKind = Schema.Literals(["dashboard", "view", "question"])
export type DefinitionKind = typeof DefinitionKind.Type

export const DefinitionSummary = Schema.Struct({
  id: Schema.String,
  title: Schema.String,
  version: Schema.Number,
  lifecycle: Schema.String,
  updatedAtMs: Schema.Number,
})
export type DefinitionSummary = typeof DefinitionSummary.Type

export const DefinitionPage = Schema.Struct({ items: Schema.Array(DefinitionSummary), cursor: Schema.NullOr(Schema.String) })
export type DefinitionPage = typeof DefinitionPage.Type

export const Signoff = Schema.Struct({ signer: Schema.String, displayName: Schema.optionalKey(Schema.String), signedAtMs: Schema.Number, restatementSha256: Schema.String })
export type Signoff = typeof Signoff.Type

export const StoredDefinition = Schema.Struct({
  id: Schema.String,
  kind: Schema.String,
  version: Schema.Number,
  lifecycle: Schema.String,
  updatedAtMs: Schema.optionalKey(Schema.Number),
  payload: Schema.Unknown,
  restatement: Schema.optionalKey(Schema.String),
  restatementSha256: Schema.optionalKey(Schema.String),
  signoff: Schema.optionalKey(Schema.NullOr(Signoff)),
})
export type StoredDefinition = typeof StoredDefinition.Type

export const Admission = Schema.TaggedUnion({
  Admitted: { restatement: Schema.NullOr(Schema.String), restatementSha256: Schema.NullOr(Schema.String) },
  Rejected: { findings: Schema.Array(Finding) },
})
export type Admission = typeof Admission.Type

export const Installed = Schema.TaggedUnion({
  Saved: { id: Schema.String, version: Schema.Number },
  Rejected: { findings: Schema.Array(Finding) },
  Conflict: {},
})
export type Installed = typeof Installed.Type

const Diagnostic = Schema.Struct({
  code: Schema.optionalKey(Schema.String),
  message: Schema.optionalKey(Schema.String),
  span: Schema.optionalKey(Schema.NullOr(Schema.Struct({ pointer: Schema.optionalKey(Schema.NullOr(Schema.String)) }))),
})
const Diagnostics = Schema.Struct({ diagnostics: Schema.Array(Diagnostic) })

export const findingsOf = (body: unknown): readonly Finding[] =>
  Option.match(Schema.decodeUnknownOption(Diagnostics)(body), {
    onNone: () => [],
    onSome: ({ diagnostics }) => diagnostics.map((diagnostic) => ({ code: diagnostic.code ?? "", message: diagnostic.message ?? "", pointer: diagnostic.span?.pointer ?? null })),
  })

export const payloadField = (pointer: string | null): readonly string[] => {
  const parts = (pointer ?? "").split("/").slice(1)
  return parts[0] === "payload" ? parts.slice(1) : parts
}

export const failureWords = (findings: readonly Finding[], fallback: string): string => findings.map(({ message }) => message).join(" ") || fallback
