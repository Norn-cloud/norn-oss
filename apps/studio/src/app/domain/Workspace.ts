import { Schema } from "effect"

import type { Artifact } from "../../lib/wire.ts"
import { Scope } from "./Account.ts"

const isRecord = (value: unknown): value is Readonly<Record<string, unknown>> => typeof value === "object" && value !== null && !Array.isArray(value)

const isEnvelope = (value: unknown): value is Artifact =>
  isRecord(value)
  && typeof value["artifactId"] === "string"
  && typeof value["kind"] === "string"
  && typeof value["name"] === "string"
  && typeof value["version"] === "string"
  && isRecord(value["payload"])

export const ArtifactEnvelope = Schema.declare(isEnvelope)

export const Workspace = Schema.TaggedUnion({
  Live: { scope: Scope, artifacts: Schema.Array(ArtifactEnvelope) },
  Recorded: {},
})
export type Workspace = typeof Workspace.Type

export const DefinitionsDocument = Schema.Struct({ artifacts: Schema.Array(ArtifactEnvelope) })

export const isEmptyWorkspace = (artifacts: readonly { readonly artifactId: string }[]): boolean =>
  artifacts.every(({ artifactId }) => artifactId.startsWith("core.") || artifactId.startsWith("std."))
