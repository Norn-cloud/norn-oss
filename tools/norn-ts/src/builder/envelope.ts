import { Schema } from "effect"
/**
 * The artifact envelope every builder emits (`irVersion` 0.1). Scope and
 * provenance are install-time facts from {@link EnvelopeOptions}, never part
 * of a definition, so a builder-written and a compiler-written definition
 * produce the same bytes.
 */
import { type Json, toJson } from "../canonical.ts"

export const isDottedId = Schema.is(Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+$/)))

export interface EnvelopeOptions {
  /** Envelope scope (`orgId`, `environmentId`, …). */
  readonly scope: Readonly<Record<string, string>>
  /** Repo-relative path of the authoring module (envelope provenance). */
  readonly sourcePath: string
  /** Repo-relative registry package path; when present, emit a registry artifact envelope. */
  readonly registryPackagePath?: string
}

/** Exact artifact dependency pins supported by the typed definition profile. */
export interface DependencyPin {
  readonly artifactId: string
  readonly version: string
  readonly kind?: "entity" | "rule" | "action" | "policy" | "setting"
}
export function pinnedDependencies(pins: ReadonlyArray<DependencyPin> | undefined, kind: "entity" | "rule"): ReadonlyArray<Json> {
  return (pins ?? []).map(pin => ({artifactId:pin.artifactId,version:pin.version,kind:pin.kind ?? kind,required:true}))
}

export interface EnvelopeMeta {
  readonly kind: "entity" | "rule" | "action" | "policy" | "mapping" | "law" | "connector" | "source_schema" | "business_pack" | "labels" | "model" | "derived" | "setting" | "widget"
  readonly artifactId: string
  readonly namespace: string
  /** Human-readable title (the envelope `name`). */
  readonly name: string
  readonly version: string
  readonly dependencies?: ReadonlyArray<Json>
}

export function envelope(meta: EnvelopeMeta, payload: unknown, options: EnvelopeOptions): Json {
  const registry = options.registryPackagePath !== undefined
  const registryRoot = options.registryPackagePath?.replaceAll("\\", "/").replace(/\/+$/, "")
  return toJson({
    irVersion: "0.1",
    artifactId: meta.artifactId,
    kind: meta.kind,
    namespace: meta.namespace,
    name: meta.name,
    version: meta.version,
    lifecycle: registry ? "active" : "draft",
    scope: registry ? {} : { ...options.scope },
    dependencies: meta.dependencies ?? [],
    provenance: {
      source: registry ? "system" : "authoring_sdk",
      sourcePath: registry ? `${registryRoot}/artifacts/${meta.artifactId}.json` : options.sourcePath,
    },
    payload,
  })
}
