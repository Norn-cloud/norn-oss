import { createHash } from "node:crypto"

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | readonly JsonValue[]
  | { readonly [key: string]: JsonValue }

export function canonicalJson(value: unknown): string {
  if (value === null || typeof value === "boolean" || typeof value === "string") {
    return JSON.stringify(value)
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new Error(`non-finite number in canonical JSON: ${String(value)}`)
    }
    return Object.is(value, -0) ? "0" : JSON.stringify(value)
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => canonicalJson(item)).join(",")}]`
  }
  if (typeof value === "object") {
    const record = value as Record<string, unknown>
    const keys = Object.keys(record).filter((k) => record[k] !== undefined).sort()
    return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalJson(record[k])}`).join(",")}}`
  }
  throw new Error(`unsupported canonical JSON value type: ${typeof value}`)
}

export function sha256Hex(text: string): string {
  return `sha256:${createHash("sha256").update(text, "utf8").digest("hex")}`
}

function setOwnProperty(target: Record<string, unknown>, key: string, value: unknown): void {
  Object.defineProperty(target, key, {
    value,
    enumerable: true,
    configurable: true,
    writable: true,
  })
}

export function stripSourcePath(envelope: Record<string, unknown>): Record<string, unknown> {
  const out = Object.create(null) as Record<string, unknown>
  for (const key of Object.keys(envelope)) {
    const val = envelope[key]
    if (key === "provenance" && val !== null && typeof val === "object" && !Array.isArray(val)) {
      const prov = val as Record<string, unknown>
      const cleaned = Object.create(null) as Record<string, unknown>
      for (const pk of Object.keys(prov)) {
        if (pk !== "sourcePath") {
          setOwnProperty(cleaned, pk, prov[pk])
        }
      }
      setOwnProperty(out, key, cleaned)
    } else {
      setOwnProperty(out, key, val)
    }
  }
  return out
}

export function semanticArtifactHash(envelope: Record<string, unknown>): string {
  return sha256Hex(canonicalJson(stripSourcePath(envelope)))
}

function validateAndSortEnvelopes(
  envelopes: readonly Record<string, unknown>[],
): readonly (readonly [string, Record<string, unknown>])[] {
  const seen = new Set<string>()
  return envelopes
    .map((env) => {
      const id = typeof env["artifactId"] === "string" ? env["artifactId"] : ""
      if (id.length === 0) {
        throw new Error("artifact envelope missing string artifactId")
      }
      if (seen.has(id)) {
        throw new Error(`duplicate artifactId in artifact set: '${id}'`)
      }
      seen.add(id)
      return [id, env] as const
    })
    .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
}

export function definitionHashes(envelopes: readonly Record<string, unknown>[]): ReadonlyMap<string, string> {
  const entries = validateAndSortEnvelopes(envelopes).map(([id, env]) => [id, semanticArtifactHash(env)] as const)
  return new Map(entries)
}

export function semanticSetHash(envelopes: readonly Record<string, unknown>[]): string {
  const stripped = validateAndSortEnvelopes(envelopes).map(([, env]) => stripSourcePath(env))
  return sha256Hex(canonicalJson(stripped))
}
