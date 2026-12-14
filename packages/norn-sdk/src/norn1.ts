import { Result } from "effect"
const MAX_NUMBER_BYTES = 1_048_576
const MAX_EXPANSION_BYTES = 4 * MAX_NUMBER_BYTES

function nfc(text: string): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (!text.isWellFormed()) return yield* Result.fail(new TypeError("unpaired surrogate in canonical JSON"))
    return text.normalize("NFC")
  }), error => error)
}

// Rust's str::cmp orders Unicode scalar values. JS's default orders UTF-16 code units.
function scalarOrder(left: string, right: string): number {
  let index = 0
  while (index < left.length && index < right.length) {
    const a = left.codePointAt(index)!
    const b = right.codePointAt(index)!
    if (a !== b) return a - b
    index += a > 0xffff ? 2 : 1
  }
  return left.length - right.length
}

/** Norn1 canonical JSON, as used by norn-canonical for the output-manifest commitment. */
export function canonicalJson(value: unknown): string {
  let expansionBytes = 0

  function decimal(token: string): string {
    return Result.getOrThrowWith(Result.gen(function* () {
      // Inputs are finite JS number spellings or validated JSON.rawJSON number tokens.
      const [, sign, integer, fraction = "", exponent = "0"] = /^(-?)(\d+)(?:\.(\d+))?(?:e([+-]?\d+))?$/i.exec(token)!
      const digits = integer! + fraction
      const start = digits.search(/[1-9]/)
      const power = Number(exponent)
      if (!Number.isSafeInteger(power)) {
        // An i64 exponent has at most 19 significant digits. Bound the BigInt conversion, too.
        const digits = exponent.replace(/^[+-]?0*/, "")
        if (digits.length > 19) return yield* Result.fail(new RangeError("decimal exponent exceeds Norn1 limit"))
        const exact = BigInt((exponent.startsWith("-") ? "-" : "") + digits)
        if (exact !== BigInt.asIntN(64, exact)) return yield* Result.fail(new RangeError("decimal exponent exceeds Norn1 limit"))
      }
      if (start < 0) return "0"
      let end = digits.length
      while (digits[end - 1] === "0") end--
      const significant = digits.slice(start, end)
      const point = integer!.length + power - start
      const magnitudeLength = point <= 0 ? 2 - point + significant.length
        : point < significant.length ? significant.length + 1 : point
      const length = sign!.length + magnitudeLength
      expansionBytes += Math.max(0, length - token.length)
      if (length > MAX_NUMBER_BYTES || expansionBytes > MAX_EXPANSION_BYTES) return yield* Result.fail(new RangeError("canonical number exceeds Norn1 limit"))
      if (point <= 0) return sign + "0." + "0".repeat(-point) + significant
      if (point >= significant.length) return sign + significant.padEnd(point, "0")
      return sign + significant.slice(0, point) + "." + significant.slice(point)
    }), error => error)
  }

  function encode(item: unknown, depth: number): string {
    return Result.getOrThrowWith(Result.gen(function* () {
      if (depth > 256) return yield* Result.fail(new RangeError("canonical JSON exceeds Norn1 nesting limit"))
      if (item === null || typeof item === "boolean") return String(item)
      if (typeof item === "number") {
        if (!Number.isFinite(item)) return yield* Result.fail(new TypeError("non-finite number in canonical JSON"))
        return decimal(String(item))
      }
      if (typeof item === "string") return JSON.stringify(nfc(item))
      if (typeof item !== "object") return yield* Result.fail(new TypeError(`unsupported value in canonical JSON: ${typeof item}`))
      if (JSON.isRawJSON?.(item)) {
        const token = item.rawJSON
        return /^[-0-9]/.test(token) ? decimal(token) : encode(JSON.parse(token), depth)
      }
      if (Array.isArray(item)) return `[${Array.from(item, member => encode(member, depth + 1)).join(",")}]`
      const entries = new Map<string, unknown>()
      for (const [key, member] of Object.entries(item)) {
        if (member === undefined) continue
        const normalized = nfc(key)
        if (entries.has(normalized)) return yield* Result.fail(new TypeError("duplicate canonical JSON key after NFC"))
        entries.set(normalized, member)
      }
      const keys = [...entries.keys()].sort(scalarOrder)
      return `{${keys.map(key => `${JSON.stringify(key)}:${encode(entries.get(key), depth + 1)}`).join(",")}}`
    }), error => error)
  }
  return encode(value, 0)
}
