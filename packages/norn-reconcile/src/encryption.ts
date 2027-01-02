import { Config, ConfigProvider, Context, Data, Duration, Effect, Layer, Redacted } from "effect"
import { formatFailureMessage } from "./events.ts"
import {
  isActionState,
  isResourceState,
  StateStore,
  StateStoreError,
  type ActionState,
  type ReplacedResourceState,
  type ReplacingResourceState,
  type ResourceState,
  type StageStateRow,
  type StateScope,
  type StateStoreShape,
} from "./state.ts"

export const ENCRYPTED_ENVELOPE_MARKER = "@norn/reconcile/EncryptedSecret" as const
export const PLAINTEXT_REDACTED_MARKER = "@norn/reconcile/PlaintextRedacted" as const

export const MAX_PBKDF2_ITERATIONS = 2_000_000
export const DERIVED_KEY_CACHE_MAX_ENTRIES = 256

/** Required fields: `kind`. Optional fields: `stack`, `stage`, `fqn`, `key`. */
export interface EncryptionAadContext {
  readonly kind: "row" | "output" | "secret" | "secret-default" | (string & {})
  readonly stack?: string | undefined
  readonly stage?: string | undefined
  readonly fqn?: string | undefined
  readonly key?: string | undefined
}

export type EncryptionContext = string | EncryptionAadContext

export function rowEncryptionContext(
  scope: StateScope & { readonly fqn: string },
): EncryptionAadContext {
  return { kind: "row", stack: scope.stack, stage: scope.stage, fqn: scope.fqn }
}

export function outputEncryptionContext(
  scope: StateScope & { readonly key?: string | undefined },
): EncryptionAadContext {
  return {
    kind: "output",
    stack: scope.stack,
    stage: scope.stage,
    ...(scope.key !== undefined ? { key: scope.key } : {}),
  }
}

export function secretEncryptionContext(scope: {
  readonly stage?: string | undefined
  readonly key: string
}): EncryptionAadContext {
  if (scope.stage !== undefined) {
    return { kind: "secret", stage: scope.stage, key: scope.key }
  }
  return { kind: "secret-default", key: scope.key }
}

function buildEnvelopeAad(
  header: {
    readonly v: number
    readonly alg: string
    readonly keyId?: string | undefined
  },
  context?: EncryptionContext | undefined,
): Uint8Array<ArrayBuffer> {
  const canonicalKeyId =
    header.keyId === undefined ? ["none"] : ["keyId", header.keyId]
  const canonicalContext =
    context === undefined
      ? ["none"]
      : typeof context === "string"
        ? ["string", context]
        : [
            "structured",
            context.kind,
            context.stack === undefined ? null : context.stack,
            context.stage === undefined ? null : context.stage,
            context.fqn === undefined ? null : context.fqn,
            context.key === undefined ? null : context.key,
          ]
  const payload = JSON.stringify([
    "@norn/reconcile/v1/redacted",
    header.v,
    header.alg,
    canonicalKeyId,
    canonicalContext,
  ])
  const encoded = new TextEncoder().encode(payload)
  const buf = new ArrayBuffer(encoded.byteLength)
  const out = new Uint8Array(buf)
  out.set(encoded)
  return out
}

function escapeOutputPathSegment(segment: string): string {
  return segment.replace(/\\/g, "\\\\").replace(/\./g, "\\.").replace(/\[/g, "\\[")
}

function deriveChildContext(
  context: EncryptionContext | undefined,
  segment: string,
  kind: "key" | "index" = "key",
): EncryptionContext | undefined {
  if (
    context === undefined ||
    typeof context === "string" ||
    (context.kind !== "output" && context.kind !== "row")
  ) {
    return context
  }
  const part = kind === "index" ? `[${segment}]` : escapeOutputPathSegment(segment)
  const nextKey = context.key === undefined ? part : `${context.key}.${part}`
  return { ...context, key: nextKey }
}

function deriveSectionContext(
  context: EncryptionContext | undefined,
  ...segments: readonly string[]
): EncryptionContext | undefined {
  let current = context
  for (let i = 0; i < segments.length; i += 1) {
    current = deriveChildContext(current, segments[i]!)
  }
  return current
}

/** Required fields: `__nornEncrypted`, `v`, `alg`, `iv`, `ct`. Optional fields: `keyId`, `salt`, `iterations`. */
export interface EncryptedEnvelope {
  readonly __nornEncrypted: typeof ENCRYPTED_ENVELOPE_MARKER
  readonly v: 1
  readonly alg: "AES-256-GCM"
  readonly keyId?: string | undefined
  readonly iv: string
  readonly ct: string
  readonly salt?: string | undefined
  readonly iterations?: number | undefined
}

/** Required fields: `__nornRedacted`, `value`. */
export interface PlaintextRedactedEnvelope {
  readonly __nornRedacted: typeof PLAINTEXT_REDACTED_MARKER
  readonly value: unknown
}

export class StateEncryptionError extends Data.TaggedError("StateEncryptionError")<{
  readonly operation: "encrypt" | "decrypt" | "deriveKey"
  readonly message: string
  readonly cause?: unknown | undefined
}> {}

export function isEncryptedEnvelope(value: unknown): value is EncryptedEnvelope {
  if (typeof value !== "object" || value === null) return false
  const rec = value as Record<string, unknown>
  return (
    rec.__nornEncrypted === ENCRYPTED_ENVELOPE_MARKER &&
    rec.v === 1 &&
    rec.alg === "AES-256-GCM" &&
    typeof rec.iv === "string" &&
    typeof rec.ct === "string"
  )
}

export function isPlaintextRedactedEnvelope(value: unknown): value is PlaintextRedactedEnvelope {
  if (typeof value !== "object" || value === null) return false
  const rec = value as Record<string, unknown>
  return rec.__nornRedacted === PLAINTEXT_REDACTED_MARKER && Object.hasOwn(rec, "value")
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i] ?? 0)
  }
  return btoa(binary)
}

function base64ToBytesEffect(
  encoded: string,
  field: string,
): Effect.Effect<Uint8Array<ArrayBuffer>, StateEncryptionError> {
  return Effect.try({
    try: () => {
      if (typeof encoded !== "string" || encoded.length === 0) {
        throw new TypeError(`Field '${field}' must be a non-empty base64 string.`)
      }
      const binary = atob(encoded)
      const buf = new ArrayBuffer(binary.length)
      const out = new Uint8Array(buf)
      for (let i = 0; i < binary.length; i += 1) {
        out[i] = binary.charCodeAt(i)
      }
      return out
    },
    catch: (cause) =>
      new StateEncryptionError({
        operation: "decrypt",
        cause,
        message: `Invalid base64 encoding for envelope '${field}': ${formatFailureMessage(cause)}`,
      }),
  })
}

function randomBytes(length: number): Uint8Array<ArrayBuffer> {
  const buf = new ArrayBuffer(length)
  const bytes = new Uint8Array(buf)
  globalThis.crypto.getRandomValues(bytes)
  return bytes
}

function preparePlaintextForJson(
  value: unknown,
  ancestors: Set<object> = new Set(),
  memo: Map<object, unknown> = new Map(),
): unknown {
  if (typeof value === "function" || typeof value === "symbol" || typeof value === "bigint") {
    throw new TypeError(`Plaintext value of type '${typeof value}' is not JSON-serializable.`)
  }
  if (value === null || value === undefined || typeof value !== "object") {
    return value
  }
  if (Redacted.isRedacted(value)) {
    return {
      __nornRedacted: PLAINTEXT_REDACTED_MARKER,
      value: preparePlaintextForJson(Redacted.value(value), ancestors, memo),
    } satisfies PlaintextRedactedEnvelope
  }
  if (ancestors.has(value)) {
    throw new TypeError("Circular structure in encrypted plaintext.")
  }
  if (memo.has(value)) {
    return memo.get(value)
  }
  if (Array.isArray(value)) {
    ancestors.add(value)
    const out: unknown[] = []
    for (let i = 0; i < value.length; i += 1) {
      out.push(preparePlaintextForJson(value[i], ancestors, memo))
    }
    ancestors.delete(value)
    memo.set(value, out)
    return out
  }
  if (!isPlainRecord(value)) {
    return value
  }
  ancestors.add(value)
  const out: Record<string, unknown> = {}
  const keys = Object.keys(value)
  for (let i = 0; i < keys.length; i += 1) {
    const k = keys[i]!
    defineOwnProperty(out, k, preparePlaintextForJson(value[k], ancestors, memo))
  }
  ancestors.delete(value)
  memo.set(value, out)
  return out
}

function restoreNestedRedacted(value: unknown): unknown {
  if (value === null || value === undefined || typeof value !== "object") {
    return value
  }
  if (isPlaintextRedactedEnvelope(value)) {
    return Redacted.make(restoreNestedRedacted(value.value))
  }
  if (Array.isArray(value)) {
    return value.map((item) => restoreNestedRedacted(item))
  }
  if (!isPlainRecord(value)) {
    return value
  }
  const out: Record<string, unknown> = {}
  for (const [k, item] of Object.entries(value)) {
    defineOwnProperty(out, k, restoreNestedRedacted(item))
  }
  return out
}

export type StateEncryptionMode = "encrypt" | "decrypt-only"

/** Required fields: `plaintext`, `usedFallbackKey`, `needsReencryption`. */
export interface DecryptDetailedResult {
  readonly plaintext: unknown
  readonly usedFallbackKey: boolean
  readonly needsReencryption: boolean
}

/** Required fields: `mode`, `encrypt`, `decrypt`. Optional fields: `keyId`, `iterations`, `decryptWithMeta`. */
export interface StateEncryptionShape {
  readonly mode: StateEncryptionMode
  readonly keyId?: string | undefined
  readonly iterations?: number | undefined
  readonly encrypt: (
    plaintext: unknown,
    context?: EncryptionContext,
  ) => Effect.Effect<EncryptedEnvelope, StateEncryptionError>
  readonly decrypt: (
    envelope: EncryptedEnvelope,
    context?: EncryptionContext,
  ) => Effect.Effect<unknown, StateEncryptionError>
  readonly decryptWithMeta?: (
    envelope: EncryptedEnvelope,
    context?: EncryptionContext,
  ) => Effect.Effect<DecryptDetailedResult, StateEncryptionError>
}

export class StateEncryption extends Context.Service<StateEncryption, StateEncryptionShape>()(
  "@norn/reconcile/StateEncryption",
) {}

/** Optional fields: `keyId`, `iterations`, `mode`, `fallbackPassphrases`. */
export interface PassphraseEncryptionOptions {
  readonly keyId?: string | undefined
  readonly iterations?: number | undefined
  readonly mode?: StateEncryptionMode | undefined
  readonly fallbackPassphrases?: readonly (string | Redacted.Redacted<string>)[] | undefined
}

function unwrapPassphrase(input: string | Redacted.Redacted<string>): string {
  return Redacted.isRedacted(input) ? Redacted.value(input) : input
}

function importPbkdf2Key(passphrase: string): Effect.Effect<CryptoKey, StateEncryptionError> {
  return Effect.tryPromise({
    try: () =>
      globalThis.crypto.subtle.importKey(
        "raw",
        new TextEncoder().encode(passphrase),
        "PBKDF2",
        false,
        ["deriveKey"],
      ),
    catch: (cause) =>
      new StateEncryptionError({
        operation: "deriveKey",
        cause,
        message: `Failed importing PBKDF2 key material: ${formatFailureMessage(cause)}`,
      }),
  })
}

function deriveAesGcmKey(
  baseKey: CryptoKey,
  salt: Uint8Array<ArrayBuffer>,
  iterations: number,
): Effect.Effect<CryptoKey, StateEncryptionError> {
  return Effect.tryPromise({
    try: () =>
      globalThis.crypto.subtle.deriveKey(
        {
          name: "PBKDF2",
          salt,
          iterations,
          hash: "SHA-256",
        },
        baseKey,
        { name: "AES-GCM", length: 256 },
        false,
        ["encrypt", "decrypt"],
      ),
    catch: (cause) =>
      new StateEncryptionError({
        operation: "deriveKey",
        cause,
        message: `Failed deriving AES-256-GCM key via PBKDF2: ${formatFailureMessage(cause)}`,
      }),
  })
}

export function makePassphraseEncryption(
  passphrase: string | Redacted.Redacted<string>,
  options: PassphraseEncryptionOptions = {},
): Effect.Effect<StateEncryptionShape, StateEncryptionError> {
  return Effect.gen(function* () {
    const mode: StateEncryptionMode = options.mode ?? "encrypt"
    const iterations = options.iterations ?? 100_000
    if (!Number.isInteger(iterations) || iterations < 1 || iterations > MAX_PBKDF2_ITERATIONS) {
      return yield* Effect.fail(
        new StateEncryptionError({
          operation: "deriveKey",
          message: `PBKDF2 iterations must be an integer between 1 and ${MAX_PBKDF2_ITERATIONS} (received ${String(iterations)}).`,
        }),
      )
    }

    const rawPassphrases = [
      unwrapPassphrase(passphrase),
      ...(options.fallbackPassphrases ?? []).map(unwrapPassphrase),
    ]
    if (rawPassphrases[0] === undefined || rawPassphrases[0].length === 0) {
      return yield* Effect.fail(
        new StateEncryptionError({
          operation: "deriveKey",
          message: "StateEncryption passphrase must be non-empty.",
        }),
      )
    }

    const baseKeys = yield* Effect.forEach(rawPassphrases, (p) => importPbkdf2Key(p))
    const primaryBaseKey = baseKeys[0]
    if (primaryBaseKey === undefined) {
      return yield* Effect.fail(
        new StateEncryptionError({
          operation: "deriveKey",
          message: "Missing primary passphrase key material.",
        }),
      )
    }

    const derivedKeyCache = new Map<string, CryptoKey>()
    const getOrDeriveKey = (
      keyIndex: number,
      baseKey: CryptoKey,
      salt: Uint8Array<ArrayBuffer>,
      saltB64: string,
      iter: number,
    ): Effect.Effect<CryptoKey, StateEncryptionError> => {
      const cacheKey = `${keyIndex}:${iter}:${saltB64}`
      const cached = derivedKeyCache.get(cacheKey)
      if (cached !== undefined) {
        derivedKeyCache.delete(cacheKey)
        derivedKeyCache.set(cacheKey, cached)
        return Effect.succeed(cached)
      }
      return deriveAesGcmKey(baseKey, salt, iter).pipe(
        Effect.tap((derived) =>
          Effect.sync(() => {
            if (derivedKeyCache.has(cacheKey)) {
              derivedKeyCache.delete(cacheKey)
            } else if (derivedKeyCache.size >= DERIVED_KEY_CACHE_MAX_ENTRIES) {
              const oldest = derivedKeyCache.keys().next().value
              if (oldest !== undefined) {
                derivedKeyCache.delete(oldest)
              }
            }
            derivedKeyCache.set(cacheKey, derived)
          }),
        ),
      )
    }

    const decryptWithKey = (
      aesKey: CryptoKey,
      iv: Uint8Array<ArrayBuffer>,
      ct: Uint8Array<ArrayBuffer>,
      aad: Uint8Array<ArrayBuffer>,
    ): Effect.Effect<unknown, StateEncryptionError> =>
      Effect.tryPromise({
        try: async () => {
          const decrypted = await globalThis.crypto.subtle.decrypt(
            { name: "AES-GCM", iv, additionalData: aad },
            aesKey,
            ct,
          )
          const decoded = new TextDecoder().decode(new Uint8Array(decrypted))
          const parsed: unknown = JSON.parse(decoded)
          if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
            throw new TypeError("Decrypted envelope payload is not a JSON object.")
          }
          return restoreNestedRedacted((parsed as { readonly value: unknown }).value)
        },
        catch: (cause) =>
          new StateEncryptionError({
            operation: "decrypt",
            cause,
            message: `AES-256-GCM decryption failed: ${formatFailureMessage(cause)}`,
          }),
      })

    const encrypt = (
      plaintext: unknown,
      context?: EncryptionContext,
    ): Effect.Effect<EncryptedEnvelope, StateEncryptionError> =>
      Effect.gen(function* () {
        const serialized = yield* Effect.try({
          try: () => {
            const prepared = preparePlaintextForJson(plaintext)
            const encoded = JSON.stringify({ value: prepared })
            if (encoded === undefined) {
              throw new TypeError("Plaintext value is not JSON-serializable.")
            }
            return encoded
          },
          catch: (cause) =>
            new StateEncryptionError({
              operation: "encrypt",
              cause,
              message: `Failed serializing plaintext for encryption: ${formatFailureMessage(cause)}`,
            }),
        })
        const salt = randomBytes(16)
        const saltB64 = bytesToBase64(salt)
        const iv = randomBytes(12)
        const aesKey = yield* getOrDeriveKey(0, primaryBaseKey, salt, saltB64, iterations)
        const aad = buildEnvelopeAad(
          { v: 1, alg: "AES-256-GCM", keyId: options.keyId },
          context,
        )
        const ciphertext = yield* Effect.tryPromise({
          try: () =>
            globalThis.crypto.subtle.encrypt(
              { name: "AES-GCM", iv, additionalData: aad },
              aesKey,
              new TextEncoder().encode(serialized),
            ),
          catch: (cause) =>
            new StateEncryptionError({
              operation: "encrypt",
              cause,
              message: `AES-256-GCM encryption failed: ${formatFailureMessage(cause)}`,
            }),
        })
        return {
          __nornEncrypted: ENCRYPTED_ENVELOPE_MARKER,
          v: 1,
          alg: "AES-256-GCM",
          ...(options.keyId !== undefined ? { keyId: options.keyId } : {}),
          iv: bytesToBase64(iv),
          ct: bytesToBase64(new Uint8Array(ciphertext)),
          salt: saltB64,
          iterations,
        }
      })

    const decryptWithMeta = (
      envelope: EncryptedEnvelope,
      context?: EncryptionContext,
    ): Effect.Effect<DecryptDetailedResult, StateEncryptionError> =>
      Effect.gen(function* () {
        if (envelope.keyId !== undefined && typeof envelope.keyId !== "string") {
          return yield* Effect.fail(
            new StateEncryptionError({
              operation: "decrypt",
              message: "Encrypted envelope has non-string keyId.",
            }),
          )
        }
        if (typeof envelope.salt !== "string" || envelope.salt.length === 0) {
          return yield* Effect.fail(
            new StateEncryptionError({
              operation: "decrypt",
              message: "Encrypted envelope is missing required PBKDF2 salt.",
            }),
          )
        }
        const envIterations = envelope.iterations ?? iterations
        if (
          typeof envIterations !== "number" ||
          !Number.isInteger(envIterations) ||
          envIterations < 1 ||
          envIterations > MAX_PBKDF2_ITERATIONS
        ) {
          return yield* Effect.fail(
            new StateEncryptionError({
              operation: "decrypt",
              message: `Encrypted envelope PBKDF2 iterations must be an integer between 1 and ${MAX_PBKDF2_ITERATIONS} (received ${String(envIterations)}).`,
            }),
          )
        }

        const salt = yield* base64ToBytesEffect(envelope.salt, "salt")
        if (salt.length < 16) {
          return yield* Effect.fail(
            new StateEncryptionError({
              operation: "decrypt",
              message: `Invalid PBKDF2 salt length ${salt.length}; expected at least 16 bytes.`,
            }),
          )
        }
        const iv = yield* base64ToBytesEffect(envelope.iv, "iv")
        if (iv.length !== 12) {
          return yield* Effect.fail(
            new StateEncryptionError({
              operation: "decrypt",
              message: `Invalid AES-GCM IV length ${iv.length}; expected 12 bytes.`,
            }),
          )
        }
        const ct = yield* base64ToBytesEffect(envelope.ct, "ct")
        if (ct.length < 16) {
          return yield* Effect.fail(
            new StateEncryptionError({
              operation: "decrypt",
              message: `Invalid AES-GCM ciphertext length ${ct.length}; expected at least 16 bytes.`,
            }),
          )
        }

        const aad = buildEnvelopeAad(
          { v: envelope.v, alg: envelope.alg, keyId: envelope.keyId },
          context,
        )

        let lastError: StateEncryptionError | undefined = undefined
        for (let i = 0; i < baseKeys.length; i += 1) {
          const bk = baseKeys[i]
          if (bk === undefined) continue
          const aesKey = yield* getOrDeriveKey(i, bk, salt, envelope.salt, envIterations)
          const attempt = yield* Effect.result(decryptWithKey(aesKey, iv, ct, aad))
          if (attempt._tag === "Success") {
            const usedFallbackKey = i > 0
            const keyIdChanged = envelope.keyId !== options.keyId
            const iterationsChanged = envelope.iterations !== iterations
            const needsReencryption =
              mode === "decrypt-only" ||
              usedFallbackKey ||
              keyIdChanged ||
              iterationsChanged
            return {
              plaintext: attempt.success,
              usedFallbackKey,
              needsReencryption,
            }
          }
          lastError = attempt.failure
        }
        return yield* Effect.fail(
          lastError ??
            new StateEncryptionError({
              operation: "decrypt",
              message: "Unable to decrypt envelope with configured passphrase(s).",
            }),
        )
      })

    const decrypt = (
      envelope: EncryptedEnvelope,
      context?: EncryptionContext,
    ): Effect.Effect<unknown, StateEncryptionError> =>
      decryptWithMeta(envelope, context).pipe(Effect.map((res) => res.plaintext))

    return {
      mode,
      ...(options.keyId !== undefined ? { keyId: options.keyId } : {}),
      iterations,
      encrypt,
      decrypt,
      decryptWithMeta,
    }
  })
}

export function PassphraseEncryptionLayer(
  passphrase: string | Redacted.Redacted<string>,
  options: PassphraseEncryptionOptions = {},
): Layer.Layer<StateEncryption, StateEncryptionError> {
  return Layer.effect(StateEncryption, makePassphraseEncryption(passphrase, options))
}

function defineOwnProperty(
  target: Record<string, unknown>,
  key: string,
  value: unknown,
): void {
  Object.defineProperty(target, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  })
}

function isOpaqueNonRedacted(value: object): boolean {
  return value instanceof Date || value instanceof Uint8Array || Duration.isDuration(value)
}

function isPlainRecord(value: object): value is Record<string, unknown> {
  const proto: unknown = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function encodeSecretsWalk(
  value: unknown,
  encryption: StateEncryptionShape | undefined,
  context: EncryptionContext | undefined,
  ancestors: Set<object>,
  cleanMemo: Map<object, unknown>,
  state: { hasSecretOrCycle: boolean },
): Effect.Effect<unknown, StateEncryptionError> {
  if (value === null || value === undefined || typeof value !== "object") {
    return Effect.succeed(value)
  }
  if (Redacted.isRedacted(value)) {
    state.hasSecretOrCycle = true
    const raw = Redacted.value(value)
    if (encryption !== undefined && encryption.mode === "encrypt") {
      return encryption.encrypt(raw, context)
    }
    return encodeSecretsWalk(raw, undefined, context, ancestors, cleanMemo, state).pipe(
      Effect.map(
        (encodedInner) =>
          ({
            __nornRedacted: PLAINTEXT_REDACTED_MARKER,
            value: encodedInner,
          }) satisfies PlaintextRedactedEnvelope,
      ),
    )
  }
  if (isOpaqueNonRedacted(value)) {
    return Effect.succeed(value)
  }
  if (ancestors.has(value)) {
    state.hasSecretOrCycle = true
    return Effect.succeed(value)
  }
  if (cleanMemo.has(value)) {
    return Effect.succeed(cleanMemo.get(value))
  }
  if (Array.isArray(value)) {
    return Effect.suspend(() => {
      const prevFlag = state.hasSecretOrCycle
      state.hasSecretOrCycle = false
      ancestors.add(value)
      return Effect.gen(function* () {
        const out: unknown[] = []
        for (let i = 0; i < value.length; i += 1) {
          out.push(
            yield* encodeSecretsWalk(
              value[i],
              encryption,
              deriveChildContext(context, String(i), "index"),
              ancestors,
              cleanMemo,
              state,
            ),
          )
        }
        const subFlag = state.hasSecretOrCycle
        state.hasSecretOrCycle = prevFlag || subFlag
        if (!subFlag) {
          cleanMemo.set(value, out)
        }
        return out
      }).pipe(
        Effect.ensuring(
          Effect.sync(() => {
            ancestors.delete(value)
          }),
        ),
      )
    })
  }
  if (!isPlainRecord(value)) {
    return Effect.succeed(value)
  }
  return Effect.suspend(() => {
    const prevFlag = state.hasSecretOrCycle
    state.hasSecretOrCycle = false
    ancestors.add(value)
    return Effect.gen(function* () {
      const out: Record<string, unknown> = {}
      const keys = Object.keys(value)
      for (let i = 0; i < keys.length; i += 1) {
        const k = keys[i]!
        const encoded = yield* encodeSecretsWalk(
          value[k],
          encryption,
          deriveChildContext(context, k),
          ancestors,
          cleanMemo,
          state,
        )
        defineOwnProperty(out, k, encoded)
      }
      const subFlag = state.hasSecretOrCycle
      state.hasSecretOrCycle = prevFlag || subFlag
      if (!subFlag) {
        cleanMemo.set(value, out)
      }
      return out
    }).pipe(
      Effect.ensuring(
        Effect.sync(() => {
          ancestors.delete(value)
        }),
      ),
    )
  })
}

export function encodeSecretsInValue<T>(
  value: T,
  encryption: StateEncryptionShape | undefined,
  context?: EncryptionContext,
  ancestors: ReadonlySet<object> = new Set(),
): Effect.Effect<T, StateEncryptionError> {
  return Effect.suspend(() =>
    encodeSecretsWalk(
      value,
      encryption,
      context,
      new Set(ancestors),
      new Map(),
      { hasSecretOrCycle: false },
    ),
  ) as Effect.Effect<T, StateEncryptionError>
}

function decodeSecretsWalk(
  value: unknown,
  encryption: StateEncryptionShape | undefined,
  context: EncryptionContext | undefined,
  ancestors: Set<object>,
  cleanMemo: Map<object, unknown>,
  state: { hasSecretOrCycle: boolean },
): Effect.Effect<{ readonly value: unknown; readonly storedInOldForm: boolean }, StateEncryptionError> {
  if (value === null || value === undefined || typeof value !== "object") {
    return Effect.succeed({ value, storedInOldForm: false })
  }
  if (isEncryptedEnvelope(value)) {
    state.hasSecretOrCycle = true
    if (encryption === undefined) {
      return Effect.fail(
        new StateEncryptionError({
          operation: "decrypt",
          message:
            "Persisted state contains encrypted Redacted secrets, but no StateEncryption service is configured.",
        }),
      )
    }
    const headerOldForm =
      encryption.mode === "decrypt-only" ||
      value.keyId !== encryption.keyId ||
      (encryption.iterations !== undefined && value.iterations !== encryption.iterations)

    if (encryption.decryptWithMeta !== undefined) {
      return encryption.decryptWithMeta(value, context).pipe(
        Effect.map((res) => ({
          value: Redacted.make(res.plaintext),
          storedInOldForm: headerOldForm || res.needsReencryption,
        })),
      )
    }
    return encryption.decrypt(value, context).pipe(
      Effect.map((plaintext) => ({
        value: Redacted.make(plaintext),
        storedInOldForm: headerOldForm,
      })),
    )
  }
  if (isPlaintextRedactedEnvelope(value)) {
    state.hasSecretOrCycle = true
    const oldForm = encryption !== undefined && encryption.mode === "encrypt"
    return decodeSecretsWalk(value.value, encryption, context, ancestors, cleanMemo, state).pipe(
      Effect.map((inner) => ({
        value: Redacted.make(inner.value),
        storedInOldForm: oldForm || inner.storedInOldForm,
      })),
    )
  }
  if (Redacted.isRedacted(value)) {
    state.hasSecretOrCycle = true
    const oldForm = encryption !== undefined && encryption.mode === "encrypt"
    return Effect.succeed({ value, storedInOldForm: oldForm })
  }
  if (isOpaqueNonRedacted(value)) {
    return Effect.succeed({ value, storedInOldForm: false })
  }
  if (ancestors.has(value)) {
    state.hasSecretOrCycle = true
    return Effect.succeed({ value, storedInOldForm: false })
  }
  if (cleanMemo.has(value)) {
    return Effect.succeed({ value: cleanMemo.get(value), storedInOldForm: false })
  }
  if (Array.isArray(value)) {
    return Effect.suspend(() => {
      const prevFlag = state.hasSecretOrCycle
      state.hasSecretOrCycle = false
      ancestors.add(value)
      return Effect.gen(function* () {
        const out: unknown[] = []
        let storedInOldForm = false
        for (let i = 0; i < value.length; i += 1) {
          const decoded = yield* decodeSecretsWalk(
            value[i],
            encryption,
            deriveChildContext(context, String(i), "index"),
            ancestors,
            cleanMemo,
            state,
          )
          if (decoded.storedInOldForm) storedInOldForm = true
          out.push(decoded.value)
        }
        const subFlag = state.hasSecretOrCycle
        state.hasSecretOrCycle = prevFlag || subFlag
        if (!subFlag) {
          cleanMemo.set(value, out)
        }
        return { value: out, storedInOldForm }
      }).pipe(
        Effect.ensuring(
          Effect.sync(() => {
            ancestors.delete(value)
          }),
        ),
      )
    })
  }
  if (!isPlainRecord(value)) {
    return Effect.succeed({ value, storedInOldForm: false })
  }
  return Effect.suspend(() => {
    const prevFlag = state.hasSecretOrCycle
    state.hasSecretOrCycle = false
    ancestors.add(value)
    return Effect.gen(function* () {
      const out: Record<string, unknown> = {}
      let storedInOldForm = false
      const keys = Object.keys(value)
      for (let i = 0; i < keys.length; i += 1) {
        const k = keys[i]!
        const decoded = yield* decodeSecretsWalk(
          value[k],
          encryption,
          deriveChildContext(context, k),
          ancestors,
          cleanMemo,
          state,
        )
        if (decoded.storedInOldForm) storedInOldForm = true
        defineOwnProperty(out, k, decoded.value)
      }
      const subFlag = state.hasSecretOrCycle
      state.hasSecretOrCycle = prevFlag || subFlag
      if (!subFlag) {
        cleanMemo.set(value, out)
      }
      return { value: out, storedInOldForm }
    }).pipe(
      Effect.ensuring(
        Effect.sync(() => {
          ancestors.delete(value)
        }),
      ),
    )
  })
}

export function decodeSecretsInValue<T>(
  value: T,
  encryption: StateEncryptionShape | undefined,
  context?: EncryptionContext,
  ancestors: ReadonlySet<object> = new Set(),
): Effect.Effect<{ readonly value: T; readonly storedInOldForm: boolean }, StateEncryptionError> {
  return Effect.suspend(() =>
    decodeSecretsWalk(
      value,
      encryption,
      context,
      new Set(ancestors),
      new Map(),
      { hasSecretOrCycle: false },
    ),
  ) as Effect.Effect<{ readonly value: T; readonly storedInOldForm: boolean }, StateEncryptionError>
}

function encodeResourceRow(
  row: ResourceState,
  encryption: StateEncryptionShape | undefined,
  context?: EncryptionContext,
  rootContext: EncryptionContext | undefined = context,
  gen = 1,
): Effect.Effect<ResourceState, StateEncryptionError> {
  return Effect.gen(function* () {
    const props = yield* encodeSecretsInValue(
      row.props,
      encryption,
      deriveSectionContext(context, "props"),
    )
    const bindings = yield* Effect.forEach(row.bindings, (b) =>
      encodeSecretsInValue(
        b.data,
        encryption,
        deriveSectionContext(context, "bindings", b.sid),
      ).pipe(Effect.map((data) => ({ ...b, data }))),
    )
    const attr =
      row.attr !== undefined
        ? yield* encodeSecretsInValue(row.attr, encryption, deriveSectionContext(context, "attr"))
        : undefined
    const { storedInOldForm: _drop, ...cleanBase } = row

    if (cleanBase.status === "updating") {
      const oldProps = yield* encodeSecretsInValue(
        cleanBase.old.props,
        encryption,
        deriveSectionContext(context, "old", "props"),
      )
      const oldBindings = yield* Effect.forEach(cleanBase.old.bindings, (b) =>
        encodeSecretsInValue(
          b.data,
          encryption,
          deriveSectionContext(context, "old", "bindings", b.sid),
        ).pipe(Effect.map((data) => ({ ...b, data }))),
      )
      const oldAttr =
        cleanBase.old.attr !== undefined
          ? yield* encodeSecretsInValue(
              cleanBase.old.attr,
              encryption,
              deriveSectionContext(context, "old", "attr"),
            )
          : undefined
      return {
        ...cleanBase,
        props,
        bindings,
        attr,
        old: { ...cleanBase.old, props: oldProps, bindings: oldBindings, attr: oldAttr },
      }
    }
    if (cleanBase.status === "replacing" || cleanBase.status === "replaced") {
      const encodedOld = yield* encodeResourceRow(
        cleanBase.old,
        encryption,
        deriveSectionContext(rootContext, "old", String(gen)),
        rootContext,
        gen + 1,
      )
      if (cleanBase.status === "replaced") {
        return {
          ...cleanBase,
          props,
          bindings,
          attr: attr ?? cleanBase.attr,
          old: encodedOld,
        }
      }
      return {
        ...cleanBase,
        props,
        bindings,
        attr,
        old: encodedOld,
      }
    }
    if (cleanBase.status === "created" || cleanBase.status === "updated") {
      return {
        ...cleanBase,
        props,
        bindings,
        attr: attr ?? cleanBase.attr,
      }
    }
    return {
      ...cleanBase,
      props,
      bindings,
      attr,
    }
  })
}

function decodeResourceRow(
  row: ResourceState,
  encryption: StateEncryptionShape | undefined,
  context?: EncryptionContext,
  rootContext: EncryptionContext | undefined = context,
  gen = 1,
): Effect.Effect<{ readonly row: ResourceState; readonly storedInOldForm: boolean }, StateEncryptionError> {
  return Effect.gen(function* () {
    const propsRes = yield* decodeSecretsInValue(
      row.props,
      encryption,
      deriveSectionContext(context, "props"),
    )
    const bindingsRes = yield* Effect.forEach(row.bindings, (b) =>
      decodeSecretsInValue(
        b.data,
        encryption,
        deriveSectionContext(context, "bindings", b.sid),
      ).pipe(
        Effect.map((d) => ({ binding: { ...b, data: d.value }, oldForm: d.storedInOldForm })),
      ),
    )
    const attrRes =
      row.attr !== undefined
        ? yield* decodeSecretsInValue(row.attr, encryption, deriveSectionContext(context, "attr"))
        : { value: undefined, storedInOldForm: false }

    let storedInOldForm =
      propsRes.storedInOldForm ||
      attrRes.storedInOldForm ||
      bindingsRes.some((b) => b.oldForm)
    const bindings = bindingsRes.map((b) => b.binding)

    const withFlag = <S extends ResourceState>(next: S): S =>
      storedInOldForm ? { ...next, storedInOldForm: true as const } : { ...next, storedInOldForm: undefined }

    if (row.status === "updating") {
      const oldPropsRes = yield* decodeSecretsInValue(
        row.old.props,
        encryption,
        deriveSectionContext(context, "old", "props"),
      )
      const oldBindingsRes = yield* Effect.forEach(row.old.bindings, (b) =>
        decodeSecretsInValue(
          b.data,
          encryption,
          deriveSectionContext(context, "old", "bindings", b.sid),
        ).pipe(
          Effect.map((d) => ({ binding: { ...b, data: d.value }, oldForm: d.storedInOldForm })),
        ),
      )
      const oldAttrRes =
        row.old.attr !== undefined
          ? yield* decodeSecretsInValue(
              row.old.attr,
              encryption,
              deriveSectionContext(context, "old", "attr"),
            )
          : { value: undefined, storedInOldForm: false }
      storedInOldForm =
        storedInOldForm ||
        oldPropsRes.storedInOldForm ||
        oldAttrRes.storedInOldForm ||
        oldBindingsRes.some((b) => b.oldForm)
      return {
        row: withFlag({
          ...row,
          props: propsRes.value,
          bindings,
          attr: attrRes.value,
          old: {
            ...row.old,
            props: oldPropsRes.value,
            bindings: oldBindingsRes.map((b) => b.binding),
            attr: oldAttrRes.value,
          },
        }),
        storedInOldForm,
      }
    }

    if (row.status === "replacing" || row.status === "replaced") {
      const oldRes = yield* decodeResourceRow(
        row.old,
        encryption,
        deriveSectionContext(rootContext, "old", String(gen)),
        rootContext,
        gen + 1,
      )
      storedInOldForm = storedInOldForm || oldRes.storedInOldForm
      if (row.status === "replaced") {
        return {
          row: withFlag({
            ...row,
            props: propsRes.value,
            bindings,
            attr: attrRes.value ?? row.attr,
            old: oldRes.row,
          }),
          storedInOldForm,
        }
      }
      return {
        row: withFlag({
          ...row,
          props: propsRes.value,
          bindings,
          attr: attrRes.value,
          old: oldRes.row,
        }),
        storedInOldForm,
      }
    }

    if (row.status === "created" || row.status === "updated") {
      return {
        row: withFlag({
          ...row,
          props: propsRes.value,
          bindings,
          attr: attrRes.value ?? row.attr,
        }),
        storedInOldForm,
      }
    }

    return {
      row: withFlag({
        ...row,
        props: propsRes.value,
        bindings,
        attr: attrRes.value,
      }),
      storedInOldForm,
    }
  })
}

export function encodeStateRow(
  row: StageStateRow,
  encryption: StateEncryptionShape | undefined,
  context?: EncryptionContext,
): Effect.Effect<StageStateRow, StateEncryptionError> {
  if (isActionState(row)) {
    return Effect.gen(function* () {
      const input = yield* encodeSecretsInValue(
        row.input,
        encryption,
        deriveSectionContext(context, "input"),
      )
      const { storedInOldForm: _drop, ...clean } = row
      if (clean.status === "ran") {
        const output = yield* encodeSecretsInValue(
          clean.output,
          encryption,
          deriveSectionContext(context, "output"),
        )
        return { ...clean, input, output } satisfies ActionState
      }
      const output =
        clean.output !== undefined
          ? yield* encodeSecretsInValue(
              clean.output,
              encryption,
              deriveSectionContext(context, "output"),
            )
          : undefined
      return { ...clean, input, output } satisfies ActionState
    })
  }
  return encodeResourceRow(row, encryption, context)
}

export function decodeStateRow(
  row: StageStateRow,
  encryption: StateEncryptionShape | undefined,
  context?: EncryptionContext,
): Effect.Effect<{ readonly row: StageStateRow; readonly storedInOldForm: boolean }, StateEncryptionError> {
  if (isActionState(row)) {
    return Effect.gen(function* () {
      const inputRes = yield* decodeSecretsInValue(
        row.input,
        encryption,
        deriveSectionContext(context, "input"),
      )
      if (row.status === "ran") {
        const outputRes = yield* decodeSecretsInValue(
          row.output,
          encryption,
          deriveSectionContext(context, "output"),
        )
        const storedInOldForm = inputRes.storedInOldForm || outputRes.storedInOldForm
        return {
          row: {
            ...row,
            input: inputRes.value,
            output: outputRes.value,
            ...(storedInOldForm ? { storedInOldForm: true as const } : { storedInOldForm: undefined }),
          },
          storedInOldForm,
        }
      }
      const outputRes =
        row.output !== undefined
          ? yield* decodeSecretsInValue(
              row.output,
              encryption,
              deriveSectionContext(context, "output"),
            )
          : { value: undefined, storedInOldForm: false }
      const storedInOldForm = inputRes.storedInOldForm || outputRes.storedInOldForm
      return {
        row: {
          ...row,
          input: inputRes.value,
          output: outputRes.value,
          ...(storedInOldForm ? { storedInOldForm: true as const } : { storedInOldForm: undefined }),
        },
        storedInOldForm,
      }
    })
  }
  return decodeResourceRow(row, encryption, context)
}

function mapEncryptionToStoreError(operation: string) {
  return (cause: StateEncryptionError): StateStoreError =>
    new StateStoreError({
      operation,
      cause,
      message: `State encryption failed during '${operation}': ${cause.message}`,
    })
}

export function withStateEncryption(
  inner: StateStoreShape,
  encryption: StateEncryptionShape | undefined,
): StateStoreShape {
  return {
    list: inner.list,
    delete: inner.delete,
    deleteStack: inner.deleteStack,

    get: (args) =>
      inner.get(args).pipe(
        Effect.flatMap((row) =>
          row === undefined
            ? Effect.succeed(undefined)
            : decodeStateRow(row, encryption, rowEncryptionContext(args)).pipe(
                Effect.map((decoded) => decoded.row),
                Effect.mapError(mapEncryptionToStoreError(`get(${args.fqn})`)),
              ),
        ),
      ),

    set: (args) =>
      encodeStateRow(args.value, encryption, rowEncryptionContext(args)).pipe(
        Effect.mapError(mapEncryptionToStoreError(`set(${args.fqn})`)),
        Effect.flatMap((encoded) => inner.set({ ...args, value: encoded })),
      ),

    getReplacedResources: (scope) =>
      inner.getReplacedResources(scope).pipe(
        Effect.flatMap((rows) =>
          Effect.forEach(rows, (row) =>
            decodeResourceRow(row, encryption, rowEncryptionContext({ ...scope, fqn: row.fqn })).pipe(
              Effect.map((decoded) => decoded.row as ReplacingResourceState | ReplacedResourceState),
              Effect.mapError(mapEncryptionToStoreError(`getReplacedResources(${row.fqn})`)),
            ),
          ),
        ),
      ),

    getOutput: (scope) =>
      inner.getOutput(scope).pipe(
        Effect.flatMap((raw) =>
          raw === undefined
            ? Effect.succeed(undefined)
            : decodeSecretsInValue(raw, encryption, outputEncryptionContext(scope)).pipe(
                Effect.map((decoded) => decoded.value),
                Effect.mapError(mapEncryptionToStoreError("getOutput")),
              ),
        ),
      ),

    setOutput: (args) =>
      encodeSecretsInValue(args.value, encryption, outputEncryptionContext(args)).pipe(
        Effect.mapError(mapEncryptionToStoreError("setOutput")),
        Effect.flatMap((encoded) => inner.setOutput({ ...args, value: encoded })),
      ),
  }
}

export function withEncryptedStateStoreLayer<E, R>(
  base: Layer.Layer<StateStore, E, R>,
): Layer.Layer<StateStore, E, R | StateEncryption> {
  return Layer.effect(
    StateStore,
    Effect.gen(function* () {
      const store = yield* StateStore
      const encryption = yield* StateEncryption
      return withStateEncryption(store, encryption)
    }),
  ).pipe(Layer.provide(base))
}

export type SecretEntryValue = string | Redacted.Redacted<string> | EncryptedEnvelope

/** Optional fields: `defaults`, `stages`. */
export interface SecretsStageMap {
  readonly defaults?: Readonly<Record<string, SecretEntryValue>> | undefined
  readonly stages?: Readonly<Record<string, Readonly<Record<string, SecretEntryValue>>>> | undefined
}

/** Required fields: `stage`, `secrets`. Optional fields: `encryption`, `fallback`, `prefix`. */
export interface SecretsProviderOptions {
  readonly stage: string
  readonly secrets: SecretsStageMap
  readonly encryption?: StateEncryptionShape | undefined
  readonly fallback?: ConfigProvider.ConfigProvider | undefined
  readonly prefix?: string | undefined
}

function resolveSecretRaw(
  raw: SecretEntryValue,
  keyLabel: string,
  encryption: StateEncryptionShape | undefined,
  context: EncryptionContext,
): Effect.Effect<string, ConfigProvider.SourceError> {
  if (typeof raw === "string") {
    return Effect.succeed(raw)
  }
  if (Redacted.isRedacted(raw)) {
    return Effect.succeed(Redacted.value(raw))
  }
  if (isEncryptedEnvelope(raw)) {
    if (encryption === undefined) {
      return Effect.fail(
        new ConfigProvider.SourceError({
          message: `Secret '${keyLabel}' is encrypted but no StateEncryption codec was provided.`,
        }),
      )
    }
    return encryption.decrypt(raw, context).pipe(
      Effect.mapError(
        (cause) =>
          new ConfigProvider.SourceError({
            cause,
            message: `Failed decrypting secret '${keyLabel}': ${cause.message}`,
          }),
      ),
      Effect.flatMap((plaintext) =>
        typeof plaintext === "string"
          ? Effect.succeed(plaintext)
          : Effect.fail(
              new ConfigProvider.SourceError({
                message: `Decrypted secret '${keyLabel}' must be a string (received ${typeof plaintext}).`,
              }),
            ),
      ),
    )
  }
  return Effect.fail(
    new ConfigProvider.SourceError({
      message: `Unsupported secret value representation for '${keyLabel}'.`,
    }),
  )
}

export function makeSecretsConfigProvider(
  options: SecretsProviderOptions,
): ConfigProvider.ConfigProvider {
  const merged = new Map<string, { readonly value: SecretEntryValue; readonly fromStage: boolean }>()
  if (options.secrets.defaults !== undefined) {
    for (const [k, v] of Object.entries(options.secrets.defaults)) {
      merged.set(k, { value: v, fromStage: false })
    }
  }
  const stageBucket =
    options.secrets.stages !== undefined &&
    Object.hasOwn(options.secrets.stages, options.stage)
      ? options.secrets.stages[options.stage]
      : undefined
  if (stageBucket !== undefined) {
    for (const [k, v] of Object.entries(stageBucket)) {
      merged.set(k, { value: v, fromStage: true })
    }
  }

  const lookupByPath = (
    path: ConfigProvider.Path,
  ): { readonly key: string; readonly value: SecretEntryValue; readonly fromStage: boolean } | undefined => {
    const candidates = [
      path.join("."),
      path.join("_"),
      path.join("/"),
      path.map((s) => String(s).toUpperCase()).join("_"),
    ]
    for (const candidate of candidates) {
      const hit = merged.get(candidate)
      if (hit !== undefined) {
        return { key: candidate, value: hit.value, fromStage: hit.fromStage }
      }
    }
    return undefined
  }

  const primary = ConfigProvider.make((path) => {
    if (path.length === 0) {
      return Effect.succeed(ConfigProvider.makeRecord(new Set(merged.keys())))
    }
    const direct = lookupByPath(path)
    if (direct !== undefined) {
      const ctx = secretEncryptionContext({
        stage: direct.fromStage ? options.stage : undefined,
        key: direct.key,
      })
      return resolveSecretRaw(direct.value, direct.key, options.encryption, ctx).pipe(
        Effect.map((v) => ConfigProvider.makeValue(v)),
      )
    }
    const dotPrefix = `${path.join(".")}.`
    const underPrefix = `${path.join("_")}_`
    const slashPrefix = `${path.join("/")}/`
    const upperUnderPrefix = `${path.map((s) => String(s).toUpperCase()).join("_")}_`
    const children = new Set<string>()
    for (const k of merged.keys()) {
      if (k.startsWith(dotPrefix)) {
        const rest = k.slice(dotPrefix.length).split(".")[0]
        if (rest !== undefined && rest.length > 0) children.add(rest)
      } else if (k.startsWith(underPrefix)) {
        const rest = k.slice(underPrefix.length).split("_")[0]
        if (rest !== undefined && rest.length > 0) children.add(rest)
      } else if (k.startsWith(slashPrefix)) {
        const rest = k.slice(slashPrefix.length).split("/")[0]
        if (rest !== undefined && rest.length > 0) children.add(rest)
      } else if (k.startsWith(upperUnderPrefix)) {
        const rest = k.slice(upperUnderPrefix.length).split("_")[0]
        if (rest !== undefined && rest.length > 0) children.add(rest)
      }
    }
    if (children.size > 0) {
      return Effect.succeed(ConfigProvider.makeRecord(children))
    }
    return Effect.succeed(undefined)
  })

  const prefixed = options.prefix !== undefined ? ConfigProvider.nested(primary, options.prefix) : primary
  return options.fallback !== undefined
    ? ConfigProvider.orElse(prefixed, options.fallback)
    : prefixed
}

export function makeSecretsLayer(options: SecretsProviderOptions): Layer.Layer<never> {
  return ConfigProvider.layer(makeSecretsConfigProvider(options))
}

export function makeSecretsLayerAdd(options: SecretsProviderOptions): Layer.Layer<never> {
  return ConfigProvider.layerAdd(makeSecretsConfigProvider(options))
}

export const Secrets = {
  makeProvider: makeSecretsConfigProvider,
  layer: makeSecretsLayer,
  layerAdd: makeSecretsLayerAdd,
  context: secretEncryptionContext,
  encrypt: (
    encryption: StateEncryptionShape,
    options: { readonly stage?: string | undefined; readonly key: string; readonly value: string },
  ): Effect.Effect<EncryptedEnvelope, StateEncryptionError> =>
    encryption.encrypt(
      options.value,
      secretEncryptionContext({ stage: options.stage, key: options.key }),
    ),
  redacted: (name: string) => Config.Redacted(name),
  string: (name: string) => Config.String(name),
  optionalRedacted: (name: string) => Config.option(Config.Redacted(name)),
} as const

export function isStoredInOldForm(row: StageStateRow | undefined): boolean {
  if (row === undefined) return false
  return isResourceState(row) || isActionState(row) ? row.storedInOldForm === true : false
}
