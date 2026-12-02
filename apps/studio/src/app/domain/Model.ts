import { Schema } from "effect"

import { catalogOf, type Catalog } from "../../lib/catalog.ts"
import type { Artifact } from "../../lib/wire.ts"
import { Scope } from "./Account.ts"
import { ArtifactEnvelope } from "./Workspace.ts"

export const RecordedDefinitions = Schema.Array(ArtifactEnvelope)
export type RecordedDefinitions = typeof RecordedDefinitions.Type

export const Model = Schema.TaggedUnion({
  Live: { scope: Scope, artifacts: Schema.Array(ArtifactEnvelope) },
  Recorded: { artifacts: Schema.Array(ArtifactEnvelope) },
})
export type Model = typeof Model.Type

export const RECORDED_HINT = "Documents the engine produced, replayed exactly. Not a live connection."

const catalogs = new WeakMap<readonly Artifact[], Catalog>()

export const catalogOfModel = (model: Model): Catalog => {
  const known = catalogs.get(model.artifacts)
  if (known !== undefined) return known
  const made = catalogOf(model.artifacts)
  catalogs.set(model.artifacts, made)
  return made
}

export const liveScopeOf = (model: Model): Scope | undefined => (model._tag === "Live" ? model.scope : undefined)
