import { Data } from "effect"
export type Json = null | boolean | number | RawJSON | string | ReadonlyArray<Json> | { readonly [key: string]: Json }

/** Preserve the original spelling whenever a JS number would change the wire bytes. */
export function parseArtifactJson(text: string, onNonSafeIntegerToken?: (source: string) => void): unknown {
  return JSON.parse(text, (_key: string, value: unknown, context: { source?: string }) => {
    if (typeof value !== "number") return value
    const source = context.source
    if (source === undefined) throw new Error("artifact import requires JSON number source tokens")
    if (!Number.isSafeInteger(value) || /[.e]/i.test(source)) onNonSafeIntegerToken?.(source)
    return Number.isFinite(value) && String(value) === source ? value : JSON.rawJSON(source)
  })
}

export class NonJsonValue extends Data.TaggedError("NonJsonValue")<{ message: string }> {
  constructor(
    readonly path: string,
    readonly reason: string,
  ) {
    super({ message: `${path}: ${reason}` })
  }
}

function isPlainObject(value: object): boolean {
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

/** A sorted-key copy of `value`, or {@link NonJsonValue} at the first non-JSON member. */
export function toJson(value: unknown, path = "$", seen: Set<object> = new Set()): Json {
  switch (typeof value) {
    case "string":
    case "boolean":
      return value
    case "number":
      if (!Number.isFinite(value)) throw new NonJsonValue(path, `non-finite number ${value}`)
      return Object.is(value, -0) ? 0 : value
    case "object": {
      if (value === null || JSON.isRawJSON?.(value)) return value
      if (seen.has(value)) throw new NonJsonValue(path, "cycle")
      seen.add(value)
      try {
        if (Array.isArray(value)) return value.map((item, index) => toJson(item, `${path}[${index}]`, seen))
        if (!isPlainObject(value)) {
          throw new NonJsonValue(path, `instance of ${value.constructor?.name ?? "an unknown class"} is not plain data`)
        }
        const out: Record<string, Json> = {}
        for (const key of Object.keys(value).sort()) {
          // Assigning it would write the copy's prototype and silently drop the member.
          if (key === "__proto__") throw new NonJsonValue(`${path}.${key}`, "__proto__ is not a portable JSON member name")
          const member = (value as Record<string, unknown>)[key]
          if (member === undefined) continue
          out[key] = toJson(member, `${path}.${key}`, seen)
        }
        return out
      } finally {
        seen.delete(value)
      }
    }
    default:
      throw new NonJsonValue(path, `${typeof value} is not JSON`)
  }
}

/** Canonical golden-file text: sorted keys, two-space indent, trailing newline. */
export function canonicalJson(value: unknown): string {
  return `${JSON.stringify(toJson(value), null, 2)}\n`
}
