import { Schema } from "effect"
import type { Json } from "../canonical.ts"
import type { BuildDiagnostic, SourceLocation } from "./diagnostics.ts"
import { envelope, type EnvelopeOptions } from "./envelope.ts"

export const PACK_ARTIFACT_KINDS = [
  "entity", "relation", "action", "rule", "connector", "widget", "customization", "setting",
  "business_pack", "policy", "source_schema", "mapping", "law", "defined_concept", "labels", "model", "derived",
] as const
export type PackArtifactKind = (typeof PACK_ARTIFACT_KINDS)[number]

export interface PackPin {
  readonly artifactId: string
  readonly version: string
  readonly kind: PackArtifactKind
}
export interface PackSpec {
  readonly id: string
  readonly title: string
  readonly version: string
  readonly provides?: ReadonlyArray<string>
  readonly artifacts: ReadonlyArray<PackPin>
}
export interface PackDef extends PackSpec { readonly _tag: "Pack"; readonly at?: SourceLocation }

const numeric = Schema.is(Schema.String.check(Schema.isPattern(/^(?:0|[1-9]\d*)$/)))
const identifier = Schema.is(Schema.String.check(Schema.isPattern(/^[\da-z-]+$/i)))

export function isExactVersion(version: string): boolean {
  const plus = version.indexOf("+")
  const rest = plus < 0 ? version : version.slice(0, plus)
  const build = plus < 0 ? undefined : version.slice(plus + 1)
  const dash = rest.indexOf("-")
  const core = dash < 0 ? rest : rest.slice(0, dash)
  const pre = dash < 0 ? undefined : rest.slice(dash + 1)
  const parts = core.split(".")
  return parts.length === 3 && parts.every(part => numeric(part))
    && (pre === undefined || pre.split(".").every(id => identifier(id) && (!/^\d+$/.test(id) || numeric(id))))
    && (build === undefined || build.split(".").every(id => identifier(id)))
}

export function pack(meta: PackSpec & { readonly at?: SourceLocation }): PackDef { return { _tag: "Pack", ...meta } }

export function pinOf(artifact: Json): PackPin {
  const { artifactId, version, kind } = artifact as { artifactId: string; version: string; kind: PackArtifactKind }
  return { artifactId, version, kind }
}

function check(def: PackDef): BuildDiagnostic | undefined {
  if (!isExactVersion(def.version)) {
    return { code: "NORN-PACK-VERSION", message: `pack version ${JSON.stringify(def.version)} is not an exact MAJOR.MINOR.PATCH version` }
  }
  if (def.artifacts.length === 0) return { code: "NORN-PACK-MEMBER", message: "a pack pins at least one artifact" }
  for (const pin of def.artifacts) {
    const unknown = Object.keys(pin).find(key => key !== "artifactId" && key !== "version" && key !== "kind")
    if (unknown !== undefined) {
      return { code: "NORN-PACK-MEMBER", message: `unknown pack pin member ${unknown}; a pin is { artifactId, version, kind }` }
    }
    if (pin.artifactId.trim() === "") return { code: "NORN-PACK-MEMBER", message: "a pack pin needs a non-blank artifactId" }
    if (!isExactVersion(pin.version)) {
      return { code: "NORN-PACK-VERSION", message: `pin ${pin.artifactId} names version ${JSON.stringify(pin.version)}; a pack pins one exact MAJOR.MINOR.PATCH version` }
    }
    if (!(PACK_ARTIFACT_KINDS as ReadonlyArray<string>).includes(pin.kind)) {
      return { code: "NORN-PACK-MEMBER", message: `pin ${pin.artifactId} names kind ${JSON.stringify(pin.kind)}; a pack pins one of ${PACK_ARTIFACT_KINDS.join(", ")}` }
    }
  }
  const seen = new Set<string>()
  for (const pin of def.artifacts) {
    if (pin.artifactId === def.id) {
      return { code: "NORN-PACK-CYCLE", message: `pack ${def.id} cannot contain itself: it would have no installation order` }
    }
    if (seen.has(pin.artifactId)) {
      return { code: "NORN-PACK-DUPLICATE", message: `artifact ${pin.artifactId} is pinned more than once; a pack pins exactly one version of each artifact` }
    }
    seen.add(pin.artifactId)
  }
  return undefined
}

export function lowerPack(
  def: PackDef,
  options: EnvelopeOptions,
): { readonly ok: true; readonly artifact: Json } | { readonly ok: false; readonly diagnostics: ReadonlyArray<BuildDiagnostic> } {
  const refused = check(def)
  if (refused) return { ok: false, diagnostics: [def.at ? { ...refused, at: def.at } : refused] }
  return { ok: true, artifact: envelope({ kind: "business_pack", artifactId: def.id, namespace: def.id.split(".")[0] ?? "", name: def.title, version: def.version }, {
    packId: def.id, packVersion: def.version, packKind: "composition",
    ...(def.provides?.length ? { provides: def.provides } : {}),
    artifacts: def.artifacts.map(pin => ({ artifactId: pin.artifactId, kind: pin.kind, version: pin.version })),
  }, options) }
}
