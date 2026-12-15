/**
 * Client-side WebCrypto AES-256-GCM envelope encryption (`StateEncryption`,
 * `makePassphraseEncryption`), `StateStore` transparent `Redacted` codec with
 * `storedInOldForm` lazy noop migration when encryption toggles on/off or rotates keys,
 * and stage-aware composable `Secrets` Effect `ConfigProvider` helpers.
 */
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
  type StateStoreShape,
} from "./state.ts"

// ---------------------------------------------------------------------------
// Envelope Formats & Errors
// ---------------------------------------------------------------------------

export const ENCRYPTED_ENVELOPE_MARKER = "@norn/reconcile/EncryptedSecret" as const
export const PLAINTEXT_REDACTED_MARKER = "@norn/reconcile/PlaintextRedacted" as const

const ENVELOPE_AAD = new TextEncoder().encode("@norn/reconcile/v1/redacted")

export interface EncryptedEnvelope {
  readonly __nornEncrypted: typeof ENCRYPTED_ENVELOPE_MARKER
  readonly v: 1
  readonly alg: "AES-256-GCM"
  readonly keyId?: string | undefined
  /** Base64-encoded 12-byte GCM IV. */
  readonly iv: string
  /** Base64-encoded ciphertext + 16-byte GCM auth tag. */
  readonly ct: string
  /** Base64-encoded 16-byte PBKDF2 salt (for passphrase-derived keys). */
  readonly salt?: string | undefined
  /** PBKDF2 iteration count used to derive the key (for forward-compatible verification). */
  readonly iterations?: number | undefined
}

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
  return rec.__nornRedacted === PLAINTEXT_REDACTED_MARKER && "value" in rec
}

// ---------------------------------------------------------------------------
// Portable Base64 Helpers
// ---------------------------------------------------------------------------

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i] ?? 0)
  }
  return btoa(binary)
}

function base64ToBytes(encoded: string): Uint8Array<ArrayBuffer> {
  const binary = atob(encoded)
  const buf = new ArrayBuffer(binary.length)
  const out = new Uint8Array(buf)
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i)
  }
  return out
}

function randomBytes(length: number): Uint8Array<ArrayBuffer> {
  const buf = new ArrayBuffer(length)
  const bytes = new Uint8Array(buf)
  globalThis.crypto.getRandomValues(bytes)
  return bytes
}

// ---------------------------------------------------------------------------
// StateEncryption Effect Service & WebCrypto AES-256-GCM Passphrase Codec
// ---------------------------------------------------------------------------

export type StateEncryptionMode = "encrypt" | "decrypt-only"

export interface StateEncryptionShape {
  /** `"encrypt"` encrypts on write; `"decrypt-only"` decrypts legacy rows and writes plaintext on noop migration. */
  readonly mode: StateEncryptionMode
  readonly keyId?: string | undefined
  readonly encrypt: (plaintext: unknown) => Effect.Effect<EncryptedEnvelope, StateEncryptionError>
  readonly decrypt: (envelope: EncryptedEnvelope) => Effect.Effect<unknown, StateEncryptionError>
}

export class StateEncryption extends Context.Service<StateEncryption, StateEncryptionShape>()(
  "@norn/reconcile/StateEncryption",
) {}

export interface PassphraseEncryptionOptions {
  /** Optional key identifier stamped onto envelopes to trigger lazy re-encryption on key rotation. */
  readonly keyId?: string | undefined
  /** PBKDF2-SHA256 iterations (default: 100_000). */
  readonly iterations?: number | undefined
  /** Set `"decrypt-only"` when toggling encryption off to decrypt legacy rows and lazily migrate to plaintext. */
  readonly mode?: StateEncryptionMode | undefined
  /** Previous passphrases tried during decryption to support zero-downtime key rotation. */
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

/**
 * Construct a WebCrypto AES-256-GCM envelope encryption codec backed by PBKDF2-SHA256.
 * Caches derived `(passphraseIndex, salt, iterations) -> CryptoKey` in memory so repeated
 * reads avoid redundant PBKDF2 derivations.
 */
export function makePassphraseEncryption(
  passphrase: string | Redacted.Redacted<string>,
  options: PassphraseEncryptionOptions = {},
): Effect.Effect<StateEncryptionShape, StateEncryptionError> {
  return Effect.gen(function* () {
    const mode: StateEncryptionMode = options.mode ?? "encrypt"
    const iterations = options.iterations ?? 100_000
    if (!Number.isInteger(iterations) || iterations < 1) {
      return yield* Effect.fail(
        new StateEncryptionError({
          operation: "deriveKey",
          message: `PBKDF2 iterations must be a positive integer (received ${String(iterations)}).`,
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
        return Effect.succeed(cached)
      }
      return deriveAesGcmKey(baseKey, salt, iter).pipe(
        Effect.tap((derived) =>
          Effect.sync(() => {
            derivedKeyCache.set(cacheKey, derived)
          }),
        ),
      )
    }

    const decryptWithKey = (
      aesKey: CryptoKey,
      iv: Uint8Array<ArrayBuffer>,
      ct: Uint8Array<ArrayBuffer>,
    ): Effect.Effect<unknown, StateEncryptionError> =>
      Effect.tryPromise({
        try: async () => {
          const decrypted = await globalThis.crypto.subtle.decrypt(
            { name: "AES-GCM", iv, additionalData: ENVELOPE_AAD },
            aesKey,
            ct,
          )
          const decoded = new TextDecoder().decode(new Uint8Array(decrypted))
          const parsed = JSON.parse(decoded) as { readonly value: unknown }
          return parsed.value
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
    ): Effect.Effect<EncryptedEnvelope, StateEncryptionError> =>
      Effect.gen(function* () {
        const salt = randomBytes(16)
        const saltB64 = bytesToBase64(salt)
        const iv = randomBytes(12)
        const aesKey = yield* getOrDeriveKey(0, primaryBaseKey, salt, saltB64, iterations)
        const serialized = JSON.stringify({ value: plaintext })
        const ciphertext = yield* Effect.tryPromise({
          try: () =>
            globalThis.crypto.subtle.encrypt(
              { name: "AES-GCM", iv, additionalData: ENVELOPE_AAD },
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

    const decrypt = (
      envelope: EncryptedEnvelope,
    ): Effect.Effect<unknown, StateEncryptionError> =>
      Effect.gen(function* () {
        if (envelope.salt === undefined) {
          return yield* Effect.fail(
            new StateEncryptionError({
              operation: "decrypt",
              message: "Encrypted envelope is missing required PBKDF2 salt.",
            }),
          )
        }
        const salt = base64ToBytes(envelope.salt)
        const iv = base64ToBytes(envelope.iv)
        const ct = base64ToBytes(envelope.ct)
        const envIterations = envelope.iterations ?? iterations

        let lastError: StateEncryptionError | undefined = undefined
        for (let i = 0; i < baseKeys.length; i += 1) {
          const bk = baseKeys[i]
          if (bk === undefined) continue
          const aesKey = yield* getOrDeriveKey(i, bk, salt, envelope.salt, envIterations)
          const attempt = yield* Effect.result(decryptWithKey(aesKey, iv, ct))
          if (attempt._tag === "Success") {
            return attempt.success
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

    return {
      mode,
      ...(options.keyId !== undefined ? { keyId: options.keyId } : {}),
      encrypt,
      decrypt,
    }
  })
}

/** Layer providing `StateEncryption` derived from a passphrase. */
export function PassphraseEncryptionLayer(
  passphrase: string | Redacted.Redacted<string>,
  options: PassphraseEncryptionOptions = {},
): Layer.Layer<StateEncryption, StateEncryptionError> {
  return Layer.effect(StateEncryption, makePassphraseEncryption(passphrase, options))
}

// ---------------------------------------------------------------------------
// Recursive Redacted Value & State Row Codec (`storedInOldForm` tracking)
// ---------------------------------------------------------------------------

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

/**
 * Walk `value` and encode every `Redacted` leaf either as an AES-256-GCM
 * `EncryptedEnvelope` (when `encryption.mode === "encrypt"`) or as a JSON-safe
 * `PlaintextRedactedEnvelope` (when encryption is absent or `"decrypt-only"`).
 */
export function encodeSecretsInValue<T>(
  value: T,
  encryption: StateEncryptionShape | undefined,
  ancestors: ReadonlySet<object> = new Set(),
): Effect.Effect<T, StateEncryptionError> {
  if (value === null || value === undefined || typeof value !== "object") {
    return Effect.succeed(value)
  }
  if (Redacted.isRedacted(value)) {
    const raw = Redacted.value(value)
    if (encryption !== undefined && encryption.mode === "encrypt") {
      return encryption.encrypt(raw) as unknown as Effect.Effect<T, StateEncryptionError>
    }
    const plain: PlaintextRedactedEnvelope = {
      __nornRedacted: PLAINTEXT_REDACTED_MARKER,
      value: raw,
    }
    return Effect.succeed(plain as unknown as T)
  }
  if (isOpaqueNonRedacted(value) || ancestors.has(value)) {
    return Effect.succeed(value)
  }
  const next = new Set(ancestors)
  next.add(value)
  if (Array.isArray(value)) {
    return Effect.forEach(value, (item) =>
      encodeSecretsInValue(item, encryption, next),
    ) as unknown as Effect.Effect<T, StateEncryptionError>
  }
  if (!isPlainRecord(value)) {
    return Effect.succeed(value)
  }
  return Effect.gen(function* () {
    const out: Record<string, unknown> = {}
    for (const [k, item] of Object.entries(value)) {
      const encoded = yield* encodeSecretsInValue(item, encryption, next)
      defineOwnProperty(out, k, encoded)
    }
    return out as T
  })
}

/**
 * Walk `value` and restore every `EncryptedEnvelope` or `PlaintextRedactedEnvelope`
 * back into `Redacted.Redacted<unknown>`, tracking `storedInOldForm` when persisted
 * representation differs from the currently active encryption policy.
 */
export function decodeSecretsInValue<T>(
  value: T,
  encryption: StateEncryptionShape | undefined,
  ancestors: ReadonlySet<object> = new Set(),
): Effect.Effect<{ readonly value: T; readonly storedInOldForm: boolean }, StateEncryptionError> {
  if (value === null || value === undefined || typeof value !== "object") {
    return Effect.succeed({ value, storedInOldForm: false })
  }
  if (isEncryptedEnvelope(value)) {
    if (encryption === undefined) {
      return Effect.fail(
        new StateEncryptionError({
          operation: "decrypt",
          message:
            "Persisted state contains encrypted Redacted secrets, but no StateEncryption service is configured.",
        }),
      )
    }
    const oldForm =
      encryption.mode === "decrypt-only" ||
      (encryption.keyId !== undefined && value.keyId !== encryption.keyId)
    return encryption.decrypt(value).pipe(
      Effect.map((plaintext) => ({
        value: Redacted.make(plaintext) as unknown as T,
        storedInOldForm: oldForm,
      })),
    )
  }
  if (isPlaintextRedactedEnvelope(value)) {
    const oldForm = encryption !== undefined && encryption.mode === "encrypt"
    return Effect.succeed({
      value: Redacted.make(value.value) as unknown as T,
      storedInOldForm: oldForm,
    })
  }
  if (Redacted.isRedacted(value)) {
    const oldForm = encryption !== undefined && encryption.mode === "encrypt"
    return Effect.succeed({ value, storedInOldForm: oldForm })
  }
  if (isOpaqueNonRedacted(value) || ancestors.has(value)) {
    return Effect.succeed({ value, storedInOldForm: false })
  }
  const next = new Set(ancestors)
  next.add(value)
  if (Array.isArray(value)) {
    return Effect.forEach(value, (item) => decodeSecretsInValue(item, encryption, next)).pipe(
      Effect.map((entries) => ({
        value: entries.map((e) => e.value) as unknown as T,
        storedInOldForm: entries.some((e) => e.storedInOldForm),
      })),
    )
  }
  if (!isPlainRecord(value)) {
    return Effect.succeed({ value, storedInOldForm: false })
  }
  return Effect.gen(function* () {
    const out: Record<string, unknown> = {}
    let storedInOldForm = false
    for (const [k, item] of Object.entries(value)) {
      const decoded = yield* decodeSecretsInValue(item, encryption, next)
      if (decoded.storedInOldForm) storedInOldForm = true
      defineOwnProperty(out, k, decoded.value)
    }
    return { value: out as T, storedInOldForm }
  })
}

function encodeResourceRow(
  row: ResourceState,
  encryption: StateEncryptionShape | undefined,
): Effect.Effect<ResourceState, StateEncryptionError> {
  return Effect.gen(function* () {
    const props = yield* encodeSecretsInValue(row.props, encryption)
    const bindings = yield* Effect.forEach(row.bindings, (b) =>
      encodeSecretsInValue(b.data, encryption).pipe(Effect.map((data) => ({ ...b, data }))),
    )
    const attr =
      row.attr !== undefined ? yield* encodeSecretsInValue(row.attr, encryption) : undefined
    const { storedInOldForm: _drop, ...cleanBase } = row

    if (cleanBase.status === "updating") {
      const oldProps = yield* encodeSecretsInValue(cleanBase.old.props, encryption)
      const oldBindings = yield* Effect.forEach(cleanBase.old.bindings, (b) =>
        encodeSecretsInValue(b.data, encryption).pipe(Effect.map((data) => ({ ...b, data }))),
      )
      const oldAttr =
        cleanBase.old.attr !== undefined
          ? yield* encodeSecretsInValue(cleanBase.old.attr, encryption)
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
      const encodedOld = yield* encodeResourceRow(cleanBase.old, encryption)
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
): Effect.Effect<{ readonly row: ResourceState; readonly storedInOldForm: boolean }, StateEncryptionError> {
  return Effect.gen(function* () {
    const propsRes = yield* decodeSecretsInValue(row.props, encryption)
    const bindingsRes = yield* Effect.forEach(row.bindings, (b) =>
      decodeSecretsInValue(b.data, encryption).pipe(
        Effect.map((d) => ({ binding: { ...b, data: d.value }, oldForm: d.storedInOldForm })),
      ),
    )
    const attrRes =
      row.attr !== undefined
        ? yield* decodeSecretsInValue(row.attr, encryption)
        : { value: undefined, storedInOldForm: false }

    let storedInOldForm =
      propsRes.storedInOldForm ||
      attrRes.storedInOldForm ||
      bindingsRes.some((b) => b.oldForm)
    const bindings = bindingsRes.map((b) => b.binding)

    const withFlag = <S extends ResourceState>(next: S): S =>
      storedInOldForm ? { ...next, storedInOldForm: true as const } : { ...next, storedInOldForm: undefined }

    if (row.status === "updating") {
      const oldPropsRes = yield* decodeSecretsInValue(row.old.props, encryption)
      const oldBindingsRes = yield* Effect.forEach(row.old.bindings, (b) =>
        decodeSecretsInValue(b.data, encryption).pipe(
          Effect.map((d) => ({ binding: { ...b, data: d.value }, oldForm: d.storedInOldForm })),
        ),
      )
      const oldAttrRes =
        row.old.attr !== undefined
          ? yield* decodeSecretsInValue(row.old.attr, encryption)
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
      const oldRes = yield* decodeResourceRow(row.old, encryption)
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

/** Encode all `Redacted` values inside a `ResourceState` or `ActionState` row before persisting. */
export function encodeStateRow(
  row: StageStateRow,
  encryption: StateEncryptionShape | undefined,
): Effect.Effect<StageStateRow, StateEncryptionError> {
  if (isActionState(row)) {
    return Effect.gen(function* () {
      const input = yield* encodeSecretsInValue(row.input, encryption)
      const { storedInOldForm: _drop, ...clean } = row
      if (clean.status === "ran") {
        const output = yield* encodeSecretsInValue(clean.output, encryption)
        return { ...clean, input, output } satisfies ActionState
      }
      const output =
        clean.output !== undefined
          ? yield* encodeSecretsInValue(clean.output, encryption)
          : undefined
      return { ...clean, input, output } satisfies ActionState
    })
  }
  return encodeResourceRow(row, encryption)
}

/**
 * Decode persisted secrets inside a `ResourceState` or `ActionState` row.
 * Sets `storedInOldForm: true` on the returned row whenever encryption toggled on/off
 * or rotated keys so a subsequent noop apply lazily rewrites the row without touching cloud resources.
 */
export function decodeStateRow(
  row: StageStateRow,
  encryption: StateEncryptionShape | undefined,
): Effect.Effect<{ readonly row: StageStateRow; readonly storedInOldForm: boolean }, StateEncryptionError> {
  if (isActionState(row)) {
    return Effect.gen(function* () {
      const inputRes = yield* decodeSecretsInValue(row.input, encryption)
      if (row.status === "ran") {
        const outputRes = yield* decodeSecretsInValue(row.output, encryption)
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
          ? yield* decodeSecretsInValue(row.output, encryption)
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
  return decodeResourceRow(row, encryption)
}

function mapEncryptionToStoreError(operation: string) {
  return (cause: StateEncryptionError): StateStoreError =>
    new StateStoreError({
      operation,
      cause,
      message: `State encryption failed during '${operation}': ${cause.message}`,
    })
}

/**
 * Wrap any `StateStore` with transparent client-side `Redacted` envelope encryption
 * and `storedInOldForm` lazy migration detection.
 */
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
            : decodeStateRow(row, encryption).pipe(
                Effect.map((decoded) => decoded.row),
                Effect.mapError(mapEncryptionToStoreError(`get(${args.fqn})`)),
              ),
        ),
      ),

    set: (args) =>
      encodeStateRow(args.value, encryption).pipe(
        Effect.mapError(mapEncryptionToStoreError(`set(${args.fqn})`)),
        Effect.flatMap((encoded) => inner.set({ ...args, value: encoded })),
      ),

    getReplacedResources: (scope) =>
      inner.getReplacedResources(scope).pipe(
        Effect.flatMap((rows) =>
          Effect.forEach(rows, (row) =>
            decodeResourceRow(row, encryption).pipe(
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
            : decodeSecretsInValue(raw, encryption).pipe(
                Effect.map((decoded) => decoded.value),
                Effect.mapError(mapEncryptionToStoreError("getOutput")),
              ),
        ),
      ),

    setOutput: (args) =>
      encodeSecretsInValue(args.value, encryption).pipe(
        Effect.mapError(mapEncryptionToStoreError("setOutput")),
        Effect.flatMap((encoded) => inner.setOutput({ ...args, value: encoded })),
      ),
  }
}

/**
 * Layer combinator wrapping a base `StateStore` layer with the ambient `StateEncryption` service.
 */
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

// ---------------------------------------------------------------------------
// Stage-Aware Composable `Secrets` Effect `ConfigProvider`
// ---------------------------------------------------------------------------

export type SecretEntryValue = string | Redacted.Redacted<string> | EncryptedEnvelope

export interface SecretsStageMap {
  readonly defaults?: Readonly<Record<string, SecretEntryValue>> | undefined
  readonly stages?: Readonly<Record<string, Readonly<Record<string, SecretEntryValue>>>> | undefined
}

export interface SecretsProviderOptions {
  readonly stage: string
  readonly secrets: SecretsStageMap
  /** Optional `StateEncryption` codec used to decrypt `EncryptedEnvelope` entries on demand. */
  readonly encryption?: StateEncryptionShape | undefined
  /** Optional fallback `ConfigProvider` consulted when a key is missing in both stage and defaults. */
  readonly fallback?: ConfigProvider.ConfigProvider | undefined
  /** Optional namespace prefix applied via `ConfigProvider.nested`. */
  readonly prefix?: string | undefined
}

function resolveSecretRaw(
  raw: SecretEntryValue,
  keyLabel: string,
  encryption: StateEncryptionShape | undefined,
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
    return encryption.decrypt(raw).pipe(
      Effect.map((plaintext) => (typeof plaintext === "string" ? plaintext : String(plaintext))),
      Effect.mapError(
        (cause) =>
          new ConfigProvider.SourceError({
            cause,
            message: `Failed decrypting secret '${keyLabel}': ${cause.message}`,
          }),
      ),
    )
  }
  return Effect.fail(
    new ConfigProvider.SourceError({
      message: `Unsupported secret value representation for '${keyLabel}'.`,
    }),
  )
}

/**
 * Create a stage-aware Effect `ConfigProvider` resolving keys from
 * `secrets.stages[stage]` -> `secrets.defaults` -> optional `fallback` provider,
 * decrypting any `EncryptedEnvelope` values lazily on read.
 */
export function makeSecretsConfigProvider(
  options: SecretsProviderOptions,
): ConfigProvider.ConfigProvider {
  const merged = new Map<string, SecretEntryValue>()
  if (options.secrets.defaults !== undefined) {
    for (const [k, v] of Object.entries(options.secrets.defaults)) {
      merged.set(k, v)
    }
  }
  const stageBucket = options.secrets.stages?.[options.stage]
  if (stageBucket !== undefined) {
    for (const [k, v] of Object.entries(stageBucket)) {
      merged.set(k, v)
    }
  }

  const lookupByPath = (path: ConfigProvider.Path): { readonly key: string; readonly value: SecretEntryValue } | undefined => {
    const candidates = [
      path.join("."),
      path.join("_"),
      path.join("/"),
      path.map((s) => String(s).toUpperCase()).join("_"),
    ]
    for (const candidate of candidates) {
      const hit = merged.get(candidate)
      if (hit !== undefined) {
        return { key: candidate, value: hit }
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
      return resolveSecretRaw(direct.value, direct.key, options.encryption).pipe(
        Effect.map((v) => ConfigProvider.makeValue(v)),
      )
    }
    // Check if path is a prefix of dot- or underscore-delimited child keys
    const dotPrefix = `${path.join(".")}.`
    const underPrefix = `${path.join("_")}_`
    const children = new Set<string>()
    for (const k of merged.keys()) {
      if (k.startsWith(dotPrefix)) {
        const rest = k.slice(dotPrefix.length).split(".")[0]
        if (rest !== undefined && rest.length > 0) children.add(rest)
      } else if (k.startsWith(underPrefix)) {
        const rest = k.slice(underPrefix.length).split("_")[0]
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

/** Layer installing the stage-aware `Secrets` `ConfigProvider` as the active config source. */
export function makeSecretsLayer(options: SecretsProviderOptions): Layer.Layer<never> {
  return ConfigProvider.layer(makeSecretsConfigProvider(options))
}

/** Layer adding the stage-aware `Secrets` `ConfigProvider` as a fallback behind existing providers. */
export function makeSecretsLayerAdd(options: SecretsProviderOptions): Layer.Layer<never> {
  return ConfigProvider.layerAdd(makeSecretsConfigProvider(options))
}

/** Stage-aware composable `Secrets` namespace helper built on Effect `Config` / `ConfigProvider`. */
export const Secrets = {
  makeProvider: makeSecretsConfigProvider,
  layer: makeSecretsLayer,
  layerAdd: makeSecretsLayerAdd,
  redacted: (name: string) => Config.Redacted(name),
  string: (name: string) => Config.String(name),
  optionalRedacted: (name: string) => Config.option(Config.Redacted(name)),
} as const

/** Type guard re-export helper checking whether a row carries `storedInOldForm`. */
export function isStoredInOldForm(row: StageStateRow | undefined): boolean {
  if (row === undefined) return false
  return isResourceState(row) || isActionState(row) ? row.storedInOldForm === true : false
}
