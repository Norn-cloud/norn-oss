/**
 * Transient provider error retry policy compatible with `@distilled.cloud/error`
 * metadata (`categories` and `retryable`) without requiring a runtime dependency
 * on any provider SDK.
 */
import { Duration, Effect, Random } from "effect"

const CATEGORIES_KEY = "@distilled.cloud/error/categories"
const RETRYABLE_KEY = "@distilled.cloud/error/retryable"

const RETRYABLE_CATEGORIES: ReadonlySet<string> = new Set([
  "ThrottlingError",
  "ServerError",
  "NetworkError",
  "TimeoutError",
  "LockedError",
  "RetryableError",
])

export interface DeployRetryOptions {
  /** Base exponential delay in milliseconds (default: 250ms). */
  readonly baseDelayMs?: number | undefined
  /** Maximum exponential delay before Retry-After override (default: 5000ms). */
  readonly maxDelayMs?: number | undefined
  /** Minimum delay floor for throttled errors (default: 500ms). */
  readonly throttleFloorMs?: number | undefined
  /** Upper bound for uniform jitter in milliseconds (default: 50ms). */
  readonly jitterMs?: number | undefined
  /** Maximum retry attempts after the initial call (default: 8). */
  readonly maxRetries?: number | undefined
  /** Cap for explicit `Retry-After` hints in milliseconds (default: 60000ms). */
  readonly maxRetryAfterMs?: number | undefined
  /** Optional hook invoked right before sleeping for a retry attempt. */
  readonly onRetry?: ((info: RetryNotice) => Effect.Effect<void>) | undefined
}

export interface RetryNotice {
  readonly attempt: number
  readonly delayMs: number
  readonly throttled: boolean
  readonly error: unknown
}

export interface RetryClassification {
  readonly retryable: boolean
  readonly throttled: boolean
  readonly retryAfterMs: number | undefined
}

function readRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null
    ? (value as Record<string, unknown>)
    : undefined
}

function readCategories(value: unknown): readonly string[] {
  if (Array.isArray(value)) {
    return value.filter((item): item is string => typeof item === "string")
  }
  if (value instanceof Set) {
    const out: string[] = []
    for (const item of value) {
      if (typeof item === "string") out.push(item)
    }
    return out
  }
  // Real `@distilled.cloud/*` SDK errors store categories as a plain boolean map:
  // `{ ThrottlingError: true, RetryableError: true }`.
  const map = readRecord(value)
  if (map !== undefined) {
    const out: string[] = []
    for (const [k, v] of Object.entries(map)) {
      if (v === true) out.push(k)
    }
    return out
  }
  return []
}

function parseRetryAfter(raw: unknown): number | undefined {
  if (typeof raw === "number" && Number.isFinite(raw) && raw >= 0) {
    // Numeric hints in provider errors are seconds unless > 1000ms already encoded as ms;
    // follow standard HTTP Retry-After semantics (seconds -> ms).
    return Math.round(raw * 1000)
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim()
    if (trimmed.length === 0) return undefined
    const seconds = Number(trimmed)
    if (Number.isFinite(seconds) && seconds >= 0) {
      return Math.round(seconds * 1000)
    }
  }
  if (Duration.isDuration(raw)) {
    return Math.max(0, Math.round(Duration.toMillis(raw)))
  }
  return undefined
}

function extractRetryAfterFromHeaders(
  rec: Record<string, unknown>,
  visited: Set<object> = new Set(),
  depth = 0,
): number | undefined {
  if (depth > 8 || visited.has(rec)) return undefined
  visited.add(rec)
  const direct = parseRetryAfter(rec.retryAfter ?? rec.retryAfterSeconds)
  if (direct !== undefined) return direct
  const headers = readRecord(rec.headers)
  if (headers !== undefined) {
    for (const [k, v] of Object.entries(headers)) {
      if (k.toLowerCase() === "retry-after") {
        const parsed = parseRetryAfter(v)
        if (parsed !== undefined) return parsed
      }
    }
  }
  const response = readRecord(rec.response)
  if (response !== undefined) {
    return extractRetryAfterFromHeaders(response, visited, depth + 1)
  }
  return undefined
}

function isRetryableHttpStatus(status: unknown): { readonly retryable: boolean; readonly throttled: boolean } {
  if (typeof status !== "number") return { retryable: false, throttled: false }
  if (status === 429) return { retryable: true, throttled: true }
  if (status === 408 || status === 423 || status === 425 || (status >= 500 && status <= 599)) {
    return { retryable: true, throttled: false }
  }
  return { retryable: false, throttled: false }
}

function classifyWalk(
  error: unknown,
  visited: Set<object>,
  depth: number,
): RetryClassification {
  const rec = readRecord(error)
  if (rec === undefined || depth > 8 || visited.has(rec)) {
    return { retryable: false, throttled: false, retryAfterMs: undefined }
  }
  visited.add(rec)

  // Inspect categories & HTTP status upfront so throttling is never lost when retryable metadata is set
  const categories = [
    ...readCategories(rec[CATEGORIES_KEY]),
    ...readCategories(readRecord(rec.constructor)?.[CATEGORIES_KEY]),
  ]
  const categoryThrottled = categories.includes("ThrottlingError")
  const categoryRetryable = categories.some((c) => RETRYABLE_CATEGORIES.has(c))
  const http = isRetryableHttpStatus(rec.status ?? rec.statusCode)

  // 1. Explicit `@distilled.cloud/error/retryable` descriptor
  const retryableMeta = rec[RETRYABLE_KEY]
  const metaRecord = readRecord(retryableMeta)
  const retryAfterFromMeta =
    metaRecord !== undefined ? parseRetryAfter(metaRecord.retryAfter) : undefined
  const headerRetryAfter = extractRetryAfterFromHeaders(rec)
  const retryAfterMs = retryAfterFromMeta ?? headerRetryAfter

  if (typeof retryableMeta === "boolean") {
    return {
      retryable: retryableMeta,
      throttled: retryableMeta && (categoryThrottled || http.throttled),
      retryAfterMs,
    }
  }
  if (metaRecord !== undefined) {
    const explicit = metaRecord.retryable ?? metaRecord.isRetryable
    const throttled =
      metaRecord.throttling === true ||
      metaRecord.throttled === true ||
      categoryThrottled ||
      http.throttled
    if (explicit === false) {
      return { retryable: false, throttled: false, retryAfterMs: undefined }
    }
    // Presence of an object marker (`{}` or `{ retryAfter: 5 }`) indicates retryable
    return { retryable: true, throttled, retryAfterMs }
  }

  // 2. `@distilled.cloud/error/categories` array/set on instance or prototype/constructor
  if (categoryRetryable) {
    return {
      retryable: true,
      throttled: categoryThrottled || http.throttled,
      retryAfterMs,
    }
  }

  // 3. Transport / HTTP errors (`_tag === "TransportError"`, Effect `HttpClientError` `.reason`, `status`)
  const tag = rec._tag
  if (tag === "TransportError" || tag === "NetworkError" || tag === "TimeoutError") {
    const status = rec.status ?? rec.statusCode
    if (status === undefined) {
      return { retryable: true, throttled: false, retryAfterMs }
    }
    return { retryable: http.retryable, throttled: http.throttled, retryAfterMs }
  }

  if (http.retryable) {
    return { retryable: true, throttled: http.throttled, retryAfterMs }
  }

  // 4. Nested `reason` (Effect HttpClientError) and `cause` inspection (bounded depth + cycle set)
  for (const nested of [rec.reason, rec.cause]) {
    if (nested !== undefined && nested !== error) {
      const inner = classifyWalk(nested, visited, depth + 1)
      if (inner.retryable) {
        return {
          retryable: true,
          throttled: inner.throttled,
          retryAfterMs: retryAfterMs ?? inner.retryAfterMs,
        }
      }
    }
  }

  return { retryable: false, throttled: false, retryAfterMs: undefined }
}

/**
 * Inspect an error for `@distilled.cloud/error/categories`, `@distilled.cloud/error/retryable`,
 * or standard HTTP/transport status codes to determine retryability and backoff hints.
 */
export function classifyRetryableError(error: unknown): RetryClassification {
  return classifyWalk(error, new Set(), 0)
}

/**
 * Compute deterministic-given-jitter retry delay in milliseconds for 0-based `attempt`.
 */
export function computeRetryDelayMs(
  attempt: number,
  classification: RetryClassification,
  jitterFraction: number,
  options?: DeployRetryOptions,
): number {
  const base = options?.baseDelayMs ?? 250
  const cap = options?.maxDelayMs ?? 5000
  const throttleFloor = options?.throttleFloorMs ?? 500
  const jitterMax = options?.jitterMs ?? 50
  const maxRetryAfter = options?.maxRetryAfterMs ?? 60_000

  const expDelay = Math.min(cap, base * Math.pow(2, attempt))
  const floored = classification.throttled ? Math.max(throttleFloor, expDelay) : expDelay
  const withHint =
    classification.retryAfterMs !== undefined
      ? Math.min(maxRetryAfter, Math.max(floored, classification.retryAfterMs))
      : floored
  const clampedFraction = Math.max(0, Math.min(1, jitterFraction))
  return Math.round(withHint + clampedFraction * jitterMax)
}

/**
 * Wrap a provider lifecycle Effect with transient retry + exponential backoff + Retry-After support.
 * Uses Effect's `Random` and `Effect.sleep` (TestClock & `Random.withSeed` friendly).
 */
export function withDeployRetry<A, E, R>(
  effect: Effect.Effect<A, E, R>,
  options?: DeployRetryOptions,
): Effect.Effect<A, E, R> {
  const maxRetries = options?.maxRetries ?? 8
  const loop = (attempt: number): Effect.Effect<A, E, R> =>
    Effect.catch(effect, (error) => {
      if (attempt >= maxRetries) {
        return Effect.fail(error)
      }
      const classification = classifyRetryableError(error)
      if (!classification.retryable) {
        return Effect.fail(error)
      }
      return Effect.gen(function* () {
        const jitterFraction = yield* Random.next
        const delayMs = computeRetryDelayMs(attempt, classification, jitterFraction, options)
        if (options?.onRetry !== undefined) {
          yield* options.onRetry({
            attempt: attempt + 1,
            delayMs,
            throttled: classification.throttled,
            error,
          })
        }
        yield* Effect.sleep(Duration.millis(delayMs))
        return yield* loop(attempt + 1)
      })
    })
  return loop(0)
}
