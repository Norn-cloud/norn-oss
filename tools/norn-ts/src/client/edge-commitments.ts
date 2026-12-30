import type { CapabilityToken, LocalActionMsg, LocalCell, LocalPreflight } from "./local-cell.ts"

export const EDGE_COMMITMENT_DOMAIN = "norn.edge.commitment/1"
export const EDGE_CHAIN_STEP_DOMAIN = "norn.edge.chain_step/1"
export const EDGE_STORAGE_ENVELOPE_DOMAIN = "norn.edge.storage_envelope/1"

const HEX_64_RE = /^[0-9a-f]{64}$/
const ALLOWED_CELL_DELTA_KEYS = new Set(["scopeKey", "baseVersion", "version", "rows", "consumed", "nowMs"])
const textEncoder = new TextEncoder()

export type EdgeSyncErrorCode =
  | "edge_sync.unpinned"
  | "edge_sync.already_pinned"
  | "edge_sync.invalid_field"
  | "edge_sync.invalid_digest"
  | "edge_sync.commitment_digest_mismatch"
  | "edge_sync.duplicate_intent"
  | "edge_sync.preflight_refused"
  | "edge_sync.cell_mismatch"
  | "edge_sync.scope_mismatch"
  | "edge_sync.recipient_mismatch"
  | "edge_sync.rollback"
  | "edge_sync.epoch_regression"
  | "edge_sync.suffix_length_mismatch"
  | "edge_sync.broken_chain_link"
  | "edge_sync.head_mismatch"
  | "edge_sync.invalid_delta"
  | "edge_sync.session_switched"
  | "edge_sync.corrupt_storage"
  | "edge_sync.storage_conflict"

export class EdgeSyncError extends Error {
  readonly code: EdgeSyncErrorCode

  constructor(code: EdgeSyncErrorCode, message: string) {
    super(`${code}: ${message}`)
    this.name = "EdgeSyncError"
    this.code = code
  }
}

/** Required fields: `cellId`, `scopeKey`, `recipient`. */
export interface EdgeCommitmentIdentity {
  readonly cellId: string
  readonly scopeKey: string
  readonly recipient: string
}

/** Required fields: `epoch`, `commitSeq`, `chainRoot`, `stateRoot`, `policyHash`. */
export interface EdgeCommitmentHeader extends EdgeCommitmentIdentity {
  readonly epoch: number
  readonly commitSeq: number
  readonly chainRoot: string
  readonly stateRoot: string
  readonly policyHash: string
}

/** Required fields: `commitmentDigest`. */
export interface EdgeCommitment extends EdgeCommitmentHeader {
  readonly commitmentDigest: string
}

/** Required fields: `commitSeq`, `epoch`, `prevChainRoot`, `nextChainRoot`, `nextStateRoot`. Optional fields: `ackedIntentId`. */
export interface SyncSuffixStep {
  readonly commitSeq: number
  readonly epoch: number
  readonly prevChainRoot: string
  readonly nextChainRoot: string
  readonly nextStateRoot: string
  readonly ackedIntentId?: string | null
}

/** Required fields: `intentId`, `actionId`, `payloadDigest`. Optional fields: `actionMsg`, `token`, `nowMs`, `optimisticPreview`. */
export interface StageOptimisticIntentRequest {
  readonly intentId: string
  readonly actionId: string
  readonly payloadDigest: string
  readonly actionMsg?: LocalActionMsg
  readonly token?: CapabilityToken | null
  readonly nowMs?: number
  readonly optimisticPreview?: unknown
}

/** Required fields: `intentId`, `actionId`, `payloadDigest`, `baseCommitSeq`, `baseEpoch`, `basePolicyHash`, `rebaseRequired`. Optional fields: `optimisticPreview`, `preflight`. */
export interface OptimisticIntent {
  readonly intentId: string
  readonly actionId: string
  readonly payloadDigest: string
  readonly baseCommitSeq: number
  readonly baseEpoch: number
  readonly basePolicyHash: string
  readonly rebaseRequired: boolean
  readonly optimisticPreview?: unknown
  readonly preflight?: LocalPreflight
}

/** Required fields: `scopeKey`, `baseVersion`, `version`. Optional fields: `rows`, `consumed`, `nowMs`. */
export interface LocalCellDelta {
  readonly scopeKey: string
  readonly baseVersion: number
  readonly version: number
  readonly rows?: ReadonlyArray<unknown>
  readonly consumed?: ReadonlyArray<unknown>
  readonly nowMs?: number | null
}

/** Required fields: `commitSeq`, `cellDelta`. Optional fields: `stateRoot`. */
export interface EdgeSyncDelta {
  readonly commitSeq: number
  readonly stateRoot?: string
  readonly cellDelta: LocalCellDelta
}

/** Required fields: `suffix`, `serverHead`. Optional fields: `delta`. */
export interface SyncAdvanceRequest {
  readonly suffix: ReadonlyArray<SyncSuffixStep>
  readonly serverHead: EdgeCommitment
  readonly delta?: EdgeSyncDelta | null
}

/** Required fields: `anchor`, `retiredIntentIds`, `rebaseRequiredIntentIds`, `carryForwardIntentIds`, `pending`. */
export interface SyncAdvanceReport {
  readonly anchor: EdgeCommitment
  readonly retiredIntentIds: ReadonlyArray<string>
  readonly rebaseRequiredIntentIds: ReadonlyArray<string>
  readonly carryForwardIntentIds: ReadonlyArray<string>
  readonly pending: ReadonlyArray<OptimisticIntent>
}

/** Required fields: `load`, `save`, `remove`. */
export interface EdgeCommitmentStorage {
  readonly load: (key: string) => Promise<string | null> | string | null
  readonly save: (key: string, value: string, expectedRevision?: number) => Promise<void> | void
  readonly remove: (key: string) => Promise<void> | void
}

/** Required fields: `sign`, `verify`. */
export interface EdgeStorageAuthenticator {
  readonly sign: (canonicalPayload: string) => Promise<string> | string
  readonly verify: (canonicalPayload: string, tag: string) => Promise<boolean> | boolean
}

/** Required fields: `getItem`, `setItem`, `removeItem`. */
export interface WebStorageLike {
  readonly getItem: (key: string) => string | null
  readonly setItem: (key: string, value: string) => void
  readonly removeItem: (key: string) => void
}

type IdbEventHandler = ((this: never, event: never) => unknown) | null

type IdbRequestLike<T> = {
  readonly result: T
  readonly error?: { readonly message?: string } | null
  onsuccess: IdbEventHandler
  onerror: IdbEventHandler
}

type IdbStoreLike = {
  get: (key: string) => IdbRequestLike<unknown>
  put: (value: string, key: string) => IdbRequestLike<unknown>
  delete: (key: string) => IdbRequestLike<unknown>
}

type IdbTransactionLike = {
  objectStore: (name: string) => IdbStoreLike
  abort?: () => void
  oncomplete: IdbEventHandler
  onabort: IdbEventHandler
  onerror: IdbEventHandler
  readonly error?: { readonly message?: string } | null
}

type IdbDatabaseLike = {
  readonly objectStoreNames: { readonly contains: (name: string) => boolean }
  createObjectStore: (name: string) => IdbStoreLike
  transaction: (name: string, mode: "readonly" | "readwrite") => IdbTransactionLike
  close: () => void
}

/** Required fields: `open`. */
export interface EdgeCommitmentIndexedDbFactory {
  readonly open: (
    name: string,
    version?: number,
  ) => IdbRequestLike<IdbDatabaseLike> & { onupgradeneeded: IdbEventHandler }
}

/** Optional fields: `storage`, `storageKey`, `identity`, `localCell`, `storageAuthenticator`. */
export interface EdgeCellCommitmentClientOptions {
  readonly storage?: EdgeCommitmentStorage
  readonly storageKey?: string
  readonly identity?: EdgeCommitmentIdentity
  readonly localCell?: LocalCell
  readonly storageAuthenticator?: EdgeStorageAuthenticator
}

interface PersistedPayload {
  readonly version: 1
  readonly storageRevision: number
  readonly anchor: EdgeCommitment | null
  readonly pending: ReadonlyArray<OptimisticIntent>
}

interface PersistedEnvelope {
  readonly version: 1
  readonly payload: PersistedPayload
  readonly integrityDigest: string
  readonly authTag?: string
}

interface AppliedDeltaMarker {
  readonly commitmentDigest: string
  readonly version: number
  readonly deltaDigest: string
}

interface PreparedEnvelope {
  readonly storageRevision: number
  readonly integrityDigest: string
  readonly serialized: string
}

interface SnapshottedSuffixStep {
  readonly commitSeq: number
  readonly epoch: number
  readonly prevChainRoot: string
  readonly nextChainRoot: string
  readonly nextStateRoot: string
  readonly ackedIntentId: string | null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function deepClone<T>(value: T): T {
  if (typeof structuredClone === "function") {
    return structuredClone(value)
  }
  return JSON.parse(JSON.stringify(value)) as T
}

function assertNoProtoKeys(value: unknown, errorCode: EdgeSyncErrorCode): void {
  if (Array.isArray(value)) {
    for (const item of value) {
      assertNoProtoKeys(item, errorCode)
    }
    return
  }
  if (isRecord(value)) {
    for (const key of Object.keys(value)) {
      if (key === "__proto__") {
        throw new EdgeSyncError(errorCode, 'forbidden "__proto__" property encountered')
      }
      assertNoProtoKeys(value[key], errorCode)
    }
  }
}

function normalizeJsonValue(field: string, value: unknown): unknown {
  if (value === undefined) {
    return undefined
  }
  let serialized: string | undefined
  try {
    serialized = JSON.stringify(value)
  } catch {
    throw new EdgeSyncError("edge_sync.invalid_field", `${field} must be JSON-serializable`)
  }
  if (serialized === undefined) {
    throw new EdgeSyncError("edge_sync.invalid_field", `${field} must be JSON-serializable`)
  }
  const parsed = JSON.parse(serialized) as unknown
  assertNoProtoKeys(parsed, "edge_sync.invalid_field")
  return parsed
}

function canonicalJsonValue(value: unknown, errorCode: EdgeSyncErrorCode = "edge_sync.invalid_field"): unknown {
  if (Array.isArray(value)) {
    return value.map((item) => canonicalJsonValue(item, errorCode))
  }
  if (isRecord(value)) {
    const out = Object.create(null) as Record<string, unknown>
    for (const key of Object.keys(value).sort()) {
      if (key === "__proto__") {
        throw new EdgeSyncError(errorCode, 'forbidden "__proto__" property encountered')
      }
      const entry = value[key]
      if (entry !== undefined) {
        out[key] = canonicalJsonValue(entry, errorCode)
      }
    }
    return out
  }
  return value
}

function canonicalJsonString(value: unknown, errorCode: EdgeSyncErrorCode = "edge_sync.invalid_field"): string {
  return JSON.stringify(canonicalJsonValue(value, errorCode))
}

function bytesToHex(bytes: ArrayBuffer | Uint8Array): string {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes)
  let out = ""
  for (const byte of view) {
    out += byte.toString(16).padStart(2, "0")
  }
  return out
}

function hexToBytes(field: string, hex: string): Uint8Array {
  if (typeof hex !== "string" || !HEX_64_RE.test(hex)) {
    throw new EdgeSyncError("edge_sync.invalid_digest", `${field} must be 64 lowercase hex chars`)
  }
  const out = new Uint8Array(32)
  for (let i = 0; i < 32; i += 1) {
    const hi = hex.slice(i * 2, i * 2 + 2)
    out[i] = Number.parseInt(hi, 16)
  }
  return out
}

function requireNonEmpty(field: string, value: unknown): string {
  if (typeof value !== "string" || value.length === 0) {
    throw new EdgeSyncError("edge_sync.invalid_field", `${field} must be a non-empty string`)
  }
  return value
}

function requireNonNegativeInt(field: string, value: unknown): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new EdgeSyncError("edge_sync.invalid_field", `${field} must be a non-negative safe integer`)
  }
  return value
}

function encodeU64Be(value: number): Uint8Array {
  requireNonNegativeInt("u64", value)
  const buf = new Uint8Array(8)
  new DataView(buf.buffer).setBigUint64(0, BigInt(value), false)
  return buf
}

function encodeLpString(value: string): Uint8Array {
  const bytes = textEncoder.encode(value)
  const len = encodeU64Be(bytes.length)
  const out = new Uint8Array(8 + bytes.length)
  out.set(len, 0)
  out.set(bytes, 8)
  return out
}

function encodeDomain(domain: string): Uint8Array {
  const bytes = textEncoder.encode(domain)
  const out = new Uint8Array(bytes.length + 1)
  out.set(bytes, 0)
  out[bytes.length] = 0
  return out
}

function encodeOptString(value: string | null | undefined): Uint8Array {
  if (value === undefined || value === null) {
    return new Uint8Array([0])
  }
  const lp = encodeLpString(value)
  const out = new Uint8Array(1 + lp.length)
  out[0] = 1
  out.set(lp, 1)
  return out
}

function concatBytes(chunks: ReadonlyArray<Uint8Array>): Uint8Array {
  let total = 0
  for (const chunk of chunks) {
    total += chunk.length
  }
  const out = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    out.set(chunk, offset)
    offset += chunk.length
  }
  return out
}

export function edgeCommitmentStorageKey(identity: EdgeCommitmentIdentity): string {
  const cellId = requireNonEmpty("cellId", identity.cellId)
  const scopeKey = requireNonEmpty("scopeKey", identity.scopeKey)
  const recipient = requireNonEmpty("recipient", identity.recipient)
  return `norn.edge.commitment.v1:${encodeURIComponent(cellId)}:${encodeURIComponent(scopeKey)}:${encodeURIComponent(recipient)}`
}

export async function sha256Hex(input: string | Uint8Array): Promise<string> {
  const bytes = typeof input === "string" ? textEncoder.encode(input) : input
  const copy = new Uint8Array(bytes.byteLength)
  copy.set(bytes)
  const digest = await crypto.subtle.digest("SHA-256", copy)
  return bytesToHex(digest)
}

export async function deriveChainRootHex(
  prevChainRoot: string,
  commitSeq: number,
  epoch: number,
  nextStateRoot: string,
  ackedIntentId?: string | null,
): Promise<string> {
  requireNonNegativeInt("commitSeq", commitSeq)
  requireNonNegativeInt("epoch", epoch)
  if (ackedIntentId !== undefined && ackedIntentId !== null) {
    requireNonEmpty("ackedIntentId", ackedIntentId)
  }
  const payload = concatBytes([
    encodeDomain(EDGE_CHAIN_STEP_DOMAIN),
    hexToBytes("prevChainRoot", prevChainRoot),
    encodeU64Be(commitSeq),
    encodeU64Be(epoch),
    hexToBytes("nextStateRoot", nextStateRoot),
    encodeOptString(ackedIntentId),
  ])
  return sha256Hex(payload)
}

export async function deriveCommitmentDigestHex(header: EdgeCommitmentHeader): Promise<string> {
  requireNonEmpty("cellId", header.cellId)
  requireNonEmpty("scopeKey", header.scopeKey)
  requireNonEmpty("recipient", header.recipient)
  requireNonNegativeInt("epoch", header.epoch)
  requireNonNegativeInt("commitSeq", header.commitSeq)
  const payload = concatBytes([
    encodeDomain(EDGE_COMMITMENT_DOMAIN),
    encodeLpString(header.cellId),
    encodeLpString(header.scopeKey),
    encodeLpString(header.recipient),
    encodeU64Be(header.epoch),
    encodeU64Be(header.commitSeq),
    hexToBytes("chainRoot", header.chainRoot),
    hexToBytes("stateRoot", header.stateRoot),
    hexToBytes("policyHash", header.policyHash),
  ])
  return sha256Hex(payload)
}

async function computeEnvelopeDigest(canonicalPayload: string): Promise<string> {
  const bytes = concatBytes([encodeDomain(EDGE_STORAGE_ENVELOPE_DOMAIN), textEncoder.encode(canonicalPayload)])
  return sha256Hex(bytes)
}

function snapshotCommitmentInput(value: unknown, corruptOnShape = false): EdgeCommitment {
  if (!isRecord(value)) {
    throw new EdgeSyncError(
      corruptOnShape ? "edge_sync.corrupt_storage" : "edge_sync.invalid_field",
      "edge commitment must be an object",
    )
  }
  const cellId = requireNonEmpty("cellId", value.cellId)
  const scopeKey = requireNonEmpty("scopeKey", value.scopeKey)
  const recipient = requireNonEmpty("recipient", value.recipient)
  const epoch = requireNonNegativeInt("epoch", value.epoch)
  const commitSeq = requireNonNegativeInt("commitSeq", value.commitSeq)
  const chainRoot = requireNonEmpty("chainRoot", value.chainRoot)
  const stateRoot = requireNonEmpty("stateRoot", value.stateRoot)
  const policyHash = requireNonEmpty("policyHash", value.policyHash)
  const commitmentDigest = requireNonEmpty("commitmentDigest", value.commitmentDigest)
  hexToBytes("chainRoot", chainRoot)
  hexToBytes("stateRoot", stateRoot)
  hexToBytes("policyHash", policyHash)
  hexToBytes("commitmentDigest", commitmentDigest)
  return {
    cellId,
    scopeKey,
    recipient,
    epoch,
    commitSeq,
    chainRoot,
    stateRoot,
    policyHash,
    commitmentDigest,
  }
}

async function verifyCommitmentWire(value: unknown, corruptOnShape = false): Promise<EdgeCommitment> {
  const snapshot = snapshotCommitmentInput(value, corruptOnShape)
  const expected = await deriveCommitmentDigestHex(snapshot)
  if (expected !== snapshot.commitmentDigest) {
    throw new EdgeSyncError("edge_sync.commitment_digest_mismatch", "commitment digest does not match header fields")
  }
  return snapshot
}

function snapshotSuffixSteps(rawSuffix: ReadonlyArray<SyncSuffixStep>): ReadonlyArray<SnapshottedSuffixStep> {
  if (!Array.isArray(rawSuffix)) {
    throw new EdgeSyncError("edge_sync.invalid_field", "suffix must be an array")
  }
  const len = rawSuffix.length
  const steps: Array<SnapshottedSuffixStep> = []
  for (let i = 0; i < len; i += 1) {
    const raw = rawSuffix[i]
    if (!isRecord(raw)) {
      throw new EdgeSyncError("edge_sync.broken_chain_link", `suffix step at index ${i} must be an object`)
    }
    const commitSeq = requireNonNegativeInt("commitSeq", raw.commitSeq)
    const epoch = requireNonNegativeInt("epoch", raw.epoch)
    const prevChainRoot = requireNonEmpty("prevChainRoot", raw.prevChainRoot)
    const nextChainRoot = requireNonEmpty("nextChainRoot", raw.nextChainRoot)
    const nextStateRoot = requireNonEmpty("nextStateRoot", raw.nextStateRoot)
    hexToBytes("prevChainRoot", prevChainRoot)
    hexToBytes("nextChainRoot", nextChainRoot)
    hexToBytes("nextStateRoot", nextStateRoot)
    const rawAck = raw.ackedIntentId
    let ackedIntentId: string | null = null
    if (rawAck !== undefined && rawAck !== null) {
      ackedIntentId = requireNonEmpty("ackedIntentId", rawAck)
    }
    steps.push({
      commitSeq,
      epoch,
      prevChainRoot,
      nextChainRoot,
      nextStateRoot,
      ackedIntentId,
    })
  }
  return steps
}

function snapshotAndValidateDelta(
  rawDelta: EdgeSyncDelta,
  suffixLen: number,
  head: EdgeCommitment,
): EdgeSyncDelta {
  if (suffixLen === 0) {
    throw new EdgeSyncError("edge_sync.invalid_delta", "cannot apply a delta on an empty sync suffix")
  }
  if (!isRecord(rawDelta)) {
    throw new EdgeSyncError("edge_sync.invalid_delta", "delta wrapper must be an object")
  }
  const commitSeq = rawDelta.commitSeq
  if (typeof commitSeq !== "number" || !Number.isSafeInteger(commitSeq) || commitSeq < 0) {
    throw new EdgeSyncError("edge_sync.invalid_delta", "delta.commitSeq must be a non-negative safe integer")
  }
  if (commitSeq !== head.commitSeq) {
    throw new EdgeSyncError(
      "edge_sync.invalid_delta",
      `delta.commitSeq ${commitSeq} does not match verified serverHead.commitSeq ${head.commitSeq}`,
    )
  }
  const stateRoot = rawDelta.stateRoot
  if (stateRoot !== undefined) {
    if (typeof stateRoot !== "string" || stateRoot !== head.stateRoot) {
      throw new EdgeSyncError("edge_sync.invalid_delta", "delta.stateRoot does not match verified serverHead.stateRoot")
    }
  }
  const rawCellDelta = rawDelta.cellDelta
  if (!isRecord(rawCellDelta)) {
    throw new EdgeSyncError("edge_sync.invalid_delta", "delta.cellDelta must be an object matching LocalCell Delta")
  }
  for (const key of Object.keys(rawCellDelta)) {
    if (!ALLOWED_CELL_DELTA_KEYS.has(key)) {
      throw new EdgeSyncError("edge_sync.invalid_delta", `delta.cellDelta contains unsupported field ${key}`)
    }
  }
  const scopeKey = rawCellDelta.scopeKey
  if (typeof scopeKey !== "string" || scopeKey !== head.scopeKey) {
    throw new EdgeSyncError("edge_sync.invalid_delta", "delta.cellDelta.scopeKey does not match verified serverHead.scopeKey")
  }
  const baseVersion = rawCellDelta.baseVersion
  const version = rawCellDelta.version
  if (
    typeof baseVersion !== "number" ||
    !Number.isSafeInteger(baseVersion) ||
    baseVersion < 0 ||
    typeof version !== "number" ||
    !Number.isSafeInteger(version) ||
    version <= baseVersion
  ) {
    throw new EdgeSyncError("edge_sync.invalid_delta", "delta.cellDelta versions must be valid advancing integers")
  }
  const cellDelta: LocalCellDelta = {
    scopeKey,
    baseVersion,
    version,
    ...(rawCellDelta.rows !== undefined ? { rows: deepClone(rawCellDelta.rows as ReadonlyArray<unknown>) } : {}),
    ...(rawCellDelta.consumed !== undefined
      ? { consumed: deepClone(rawCellDelta.consumed as ReadonlyArray<unknown>) }
      : {}),
    ...(rawCellDelta.nowMs !== undefined ? { nowMs: rawCellDelta.nowMs as number | null } : {}),
  }
  return {
    commitSeq,
    ...(stateRoot !== undefined ? { stateRoot } : {}),
    cellDelta,
  }
}

function commitmentsEqual(a: EdgeCommitment, b: EdgeCommitment): boolean {
  return (
    a.cellId === b.cellId &&
    a.scopeKey === b.scopeKey &&
    a.recipient === b.recipient &&
    a.epoch === b.epoch &&
    a.commitSeq === b.commitSeq &&
    a.chainRoot === b.chainRoot &&
    a.stateRoot === b.stateRoot &&
    a.policyHash === b.policyHash &&
    a.commitmentDigest === b.commitmentDigest
  )
}

function verifyIdentityMatch(expected: EdgeCommitmentIdentity, actual: EdgeCommitmentIdentity): void {
  if (actual.cellId !== expected.cellId) {
    throw new EdgeSyncError("edge_sync.cell_mismatch", `expected cell ${expected.cellId}, got ${actual.cellId}`)
  }
  if (actual.scopeKey !== expected.scopeKey) {
    throw new EdgeSyncError("edge_sync.scope_mismatch", `expected scope ${expected.scopeKey}, got ${actual.scopeKey}`)
  }
  if (actual.recipient !== expected.recipient) {
    throw new EdgeSyncError(
      "edge_sync.recipient_mismatch",
      `expected recipient ${expected.recipient}, got ${actual.recipient}`,
    )
  }
}

function validatePersistedIntent(item: unknown, anchor: EdgeCommitment): OptimisticIntent {
  if (!isRecord(item)) {
    throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted pending intent must be an object")
  }
  let intentId: string
  let actionId: string
  let payloadDigest: string
  let baseCommitSeq: number
  let baseEpoch: number
  let basePolicyHash: string
  try {
    intentId = requireNonEmpty("intentId", item.intentId)
    actionId = requireNonEmpty("actionId", item.actionId)
    payloadDigest = requireNonEmpty("payloadDigest", item.payloadDigest)
    hexToBytes("payloadDigest", payloadDigest)
    baseCommitSeq = requireNonNegativeInt("baseCommitSeq", item.baseCommitSeq)
    baseEpoch = requireNonNegativeInt("baseEpoch", item.baseEpoch)
    basePolicyHash = requireNonEmpty("basePolicyHash", item.basePolicyHash)
    hexToBytes("basePolicyHash", basePolicyHash)
  } catch (error) {
    const detail = error instanceof Error ? error.message : "invalid intent field"
    throw new EdgeSyncError("edge_sync.corrupt_storage", detail)
  }
  if (typeof item.rebaseRequired !== "boolean") {
    throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted rebaseRequired must be a boolean")
  }
  const rebaseRequired =
    item.rebaseRequired || anchor.policyHash !== basePolicyHash || anchor.epoch !== baseEpoch
  return {
    intentId,
    actionId,
    payloadDigest,
    baseCommitSeq,
    baseEpoch,
    basePolicyHash,
    rebaseRequired,
    ...(item.optimisticPreview !== undefined ? { optimisticPreview: deepClone(item.optimisticPreview) } : {}),
    ...(item.preflight !== undefined ? { preflight: deepClone(item.preflight as LocalPreflight) } : {}),
  }
}

function extractStoredRevision(raw: string | null): number | null {
  if (raw === null) {
    return 0
  }
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch {
    return null
  }
  if (!isRecord(parsed) || !isRecord(parsed.payload)) {
    return null
  }
  const rev = parsed.payload.storageRevision
  if (typeof rev !== "number" || !Number.isSafeInteger(rev) || rev < 1) {
    return null
  }
  return rev
}

function assertExpectedRevision(
  current: string | null,
  nextValue: string,
  expectedRevision: number | undefined,
): "write" | "noop" {
  if (expectedRevision === undefined) {
    return "write"
  }
  if (current === nextValue) {
    return "noop"
  }
  const currentRevision = extractStoredRevision(current)
  if (currentRevision !== expectedRevision) {
    throw new EdgeSyncError(
      "edge_sync.storage_conflict",
      `expected stored revision ${expectedRevision}, found ${currentRevision === null ? "corrupt" : currentRevision}`,
    )
  }
  return "write"
}

export function createMemoryCommitmentStorage(): EdgeCommitmentStorage {
  const store = new Map<string, string>()
  return {
    load: (key) => store.get(key) ?? null,
    save: (key, value, expectedRevision) => {
      if (assertExpectedRevision(store.get(key) ?? null, value, expectedRevision) === "write") {
        store.set(key, value)
      }
    },
    remove: (key) => {
      store.delete(key)
    },
  }
}

export function createWebStorageCommitmentAdapter(storage: WebStorageLike): EdgeCommitmentStorage {
  return {
    load: (key) => storage.getItem(key),
    save: (key, value, expectedRevision) => {
      if (assertExpectedRevision(storage.getItem(key), value, expectedRevision) === "write") {
        storage.setItem(key, value)
      }
    },
    remove: (key) => storage.removeItem(key),
  }
}

export function createIndexedDbCommitmentStorage(
  factory: EdgeCommitmentIndexedDbFactory,
  dbName = "norn.edge.commitments",
  storeName = "anchors",
): EdgeCommitmentStorage {
  const openDb = (): Promise<IdbDatabaseLike> =>
    new Promise((resolve, reject) => {
      const req = factory.open(dbName, 1)
      req.onupgradeneeded = () => {
        const db = req.result
        if (!db.objectStoreNames.contains(storeName)) {
          db.createObjectStore(storeName)
        }
      }
      req.onsuccess = () => resolve(req.result)
      req.onerror = () => reject(new Error(req.error?.message ?? "failed to open IndexedDB"))
    })

  return {
    load: async (key) => {
      const db = await openDb()
      try {
        return await new Promise<string | null>((resolve, reject) => {
          const tx = db.transaction(storeName, "readonly")
          const req = tx.objectStore(storeName).get(key)
          req.onsuccess = () => resolve(typeof req.result === "string" ? req.result : null)
          req.onerror = () => reject(new Error(req.error?.message ?? "IndexedDB read failed"))
        })
      } finally {
        db.close()
      }
    },
    save: async (key, value, expectedRevision) => {
      const db = await openDb()
      try {
        await new Promise<void>((resolve, reject) => {
          let settled = false
          let conflictError: EdgeSyncError | null = null
          const finishResolve = (): void => {
            if (!settled) {
              settled = true
              resolve()
            }
          }
          const finishReject = (error: unknown): void => {
            if (!settled) {
              settled = true
              reject(error)
            }
          }
          const tx = db.transaction(storeName, "readwrite")
          const store = tx.objectStore(storeName)
          tx.oncomplete = () => finishResolve()
          tx.onabort = () =>
            finishReject(conflictError ?? new Error(tx.error?.message ?? "IndexedDB write aborted"))
          tx.onerror = () =>
            finishReject(conflictError ?? new Error(tx.error?.message ?? "IndexedDB write failed"))
          if (expectedRevision === undefined) {
            store.put(value, key)
            return
          }
          const existingReq = store.get(key)
          existingReq.onerror = () =>
            finishReject(new Error(existingReq.error?.message ?? "IndexedDB read failed"))
          existingReq.onsuccess = () => {
            const current = typeof existingReq.result === "string" ? existingReq.result : null
            let action: "write" | "noop"
            try {
              action = assertExpectedRevision(current, value, expectedRevision)
            } catch (error) {
              conflictError =
                error instanceof EdgeSyncError
                  ? error
                  : new EdgeSyncError("edge_sync.storage_conflict", "concurrent storage write conflict")
              if (typeof tx.abort === "function") {
                try {
                  tx.abort()
                } catch (abortError) {
                  void abortError
                }
              }
              finishReject(conflictError)
              return
            }
            if (action === "write") {
              store.put(value, key)
            }
          }
        })
      } finally {
        db.close()
      }
    },
    remove: async (key) => {
      const db = await openDb()
      try {
        await new Promise<void>((resolve, reject) => {
          const tx = db.transaction(storeName, "readwrite")
          tx.objectStore(storeName).delete(key)
          tx.oncomplete = () => resolve()
          tx.onabort = () => reject(new Error(tx.error?.message ?? "IndexedDB delete aborted"))
          tx.onerror = () => reject(new Error(tx.error?.message ?? "IndexedDB delete failed"))
        })
      } finally {
        db.close()
      }
    },
  }
}

export class EdgeCellCommitmentClient {
  readonly #storage: EdgeCommitmentStorage
  readonly #explicitStorageKey: string | undefined
  readonly #localCell: LocalCell | undefined
  readonly #storageAuthenticator: EdgeStorageAuthenticator | undefined
  #boundIdentity: EdgeCommitmentIdentity | null
  #provisionalIdentity: EdgeCommitmentIdentity | null = null
  #provisionalHolders = 0
  #anchor: EdgeCommitment | null = null
  #pending: Array<OptimisticIntent> = []
  #writtenStorageKeys = new Set<string>()
  #pendingRemovalKeys = new Set<string>()
  #lastStorageRevision = 0
  #lastPayloadDigest: string | null = null
  #appliedDeltaMarker: AppliedDeltaMarker | null = null
  #sessionGeneration = 0
  #queue: Promise<void> = Promise.resolve()

  constructor(options: EdgeCellCommitmentClientOptions = {}) {
    this.#storage = options.storage ?? createMemoryCommitmentStorage()
    this.#explicitStorageKey = options.storageKey
    this.#localCell = options.localCell
    this.#storageAuthenticator = options.storageAuthenticator
    if (options.identity !== undefined) {
      this.#boundIdentity = {
        cellId: requireNonEmpty("cellId", options.identity.cellId),
        scopeKey: requireNonEmpty("scopeKey", options.identity.scopeKey),
        recipient: requireNonEmpty("recipient", options.identity.recipient),
      }
    } else {
      this.#boundIdentity = null
    }
  }

  #resolveStorageKey(identity: EdgeCommitmentIdentity): string {
    return this.#explicitStorageKey ?? edgeCommitmentStorageKey(identity)
  }

  #enqueue<T>(operation: () => Promise<T>): Promise<T> {
    const next = this.#queue.then(operation, operation)
    this.#queue = next.then(
      () => undefined,
      () => undefined,
    )
    return next
  }

  #assertGeneration(gen: number): void {
    if (gen !== this.#sessionGeneration) {
      throw new EdgeSyncError(
        "edge_sync.session_switched",
        "session switched while async edge commitment operation was in flight",
      )
    }
  }

  #reserveProvisionalIdentity(
    rawIdentity: unknown,
    label: string,
    registerKey: boolean,
    gen: number,
  ): {
    readonly identity: EdgeCommitmentIdentity
    readonly key: string
    readonly reserved: boolean
    readonly gen: number
  } {
    if (!isRecord(rawIdentity)) {
      throw new EdgeSyncError("edge_sync.invalid_field", `${label} must be an object`)
    }
    const identity: EdgeCommitmentIdentity = {
      cellId: requireNonEmpty("cellId", rawIdentity.cellId),
      scopeKey: requireNonEmpty("scopeKey", rawIdentity.scopeKey),
      recipient: requireNonEmpty("recipient", rawIdentity.recipient),
    }
    const existing = this.#boundIdentity ?? this.#anchor ?? this.#provisionalIdentity
    if (existing !== null) {
      verifyIdentityMatch(existing, identity)
    }
    let reserved = false
    if (this.#boundIdentity === null && this.#anchor === null) {
      if (this.#provisionalIdentity === null) {
        this.#provisionalIdentity = identity
      }
      this.#provisionalHolders += 1
      reserved = true
    }
    const key = this.#resolveStorageKey(identity)
    if (registerKey) {
      this.#writtenStorageKeys.add(key)
    }
    return { identity, key, reserved, gen }
  }

  #releaseProvisionalIdentity(reservation: {
    readonly identity: EdgeCommitmentIdentity
    readonly reserved: boolean
    readonly gen: number
  }): void {
    if (
      !reservation.reserved ||
      reservation.gen !== this.#sessionGeneration ||
      this.#provisionalIdentity === null
    ) {
      return
    }
    if (
      this.#provisionalIdentity.cellId === reservation.identity.cellId &&
      this.#provisionalIdentity.scopeKey === reservation.identity.scopeKey &&
      this.#provisionalIdentity.recipient === reservation.identity.recipient
    ) {
      this.#provisionalHolders = Math.max(0, this.#provisionalHolders - 1)
      if (this.#provisionalHolders === 0) {
        this.#provisionalIdentity = null
      }
    }
  }

  hydrate(expectedIdentity: EdgeCommitmentIdentity): Promise<EdgeCommitment | null> {
    const gen = this.#sessionGeneration
    let reservation: {
      readonly identity: EdgeCommitmentIdentity
      readonly key: string
      readonly reserved: boolean
      readonly gen: number
    }
    try {
      reservation = this.#reserveProvisionalIdentity(expectedIdentity, "expectedIdentity", true, gen)
    } catch (error) {
      return Promise.reject(error)
    }
    const { identity, key } = reservation
    return this.#enqueue(async () => {
      try {
        this.#assertGeneration(gen)
        if (this.#appliedDeltaMarker !== null) {
          throw new EdgeSyncError(
            "edge_sync.invalid_delta",
            "cannot hydrate while an applied LocalCell delta is awaiting persistence",
          )
        }
        const existingIdentity = this.#boundIdentity ?? this.#anchor
        if (existingIdentity !== null) {
          verifyIdentityMatch(existingIdentity, identity)
        }
        const raw = await this.#storage.load(key)
        this.#assertGeneration(gen)
        const liveAnchor = this.#anchor
        if (raw === null) {
          if (liveAnchor !== null || this.#lastStorageRevision > 0) {
            throw new EdgeSyncError("edge_sync.rollback", "cannot hydrate empty storage over a live pinned anchor")
          }
          this.#boundIdentity = identity
          this.#anchor = null
          this.#pending = []
          return null
        }
        let parsed: unknown
        try {
          parsed = JSON.parse(raw)
        } catch {
          throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted edge commitment state is not valid JSON")
        }
        assertNoProtoKeys(parsed, "edge_sync.corrupt_storage")
        if (!isRecord(parsed) || parsed.version !== 1 || !isRecord(parsed.payload)) {
          throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted edge commitment envelope has invalid shape")
        }
        const integrityDigest = parsed.integrityDigest
        if (typeof integrityDigest !== "string" || !HEX_64_RE.test(integrityDigest)) {
          throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted envelope missing valid integrityDigest")
        }
        const payload = parsed.payload
        const storageRevision = payload.storageRevision
        if (
          payload.version !== 1 ||
          typeof storageRevision !== "number" ||
          !Number.isSafeInteger(storageRevision) ||
          storageRevision < 1 ||
          !("anchor" in payload) ||
          !Array.isArray(payload.pending)
        ) {
          throw new EdgeSyncError(
            "edge_sync.corrupt_storage",
            "persisted payload missing valid storageRevision, anchor, or pending array",
          )
        }
        const canonicalPayload = canonicalJsonString(payload, "edge_sync.corrupt_storage")
        const expectedDigest = await computeEnvelopeDigest(canonicalPayload)
        this.#assertGeneration(gen)
        if (expectedDigest !== integrityDigest) {
          throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted storage envelope integrity digest mismatch")
        }
        if (this.#storageAuthenticator !== undefined) {
          if (typeof parsed.authTag !== "string" || parsed.authTag.length === 0) {
            throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted storage envelope missing authTag")
          }
          const authentic = await this.#storageAuthenticator.verify(canonicalPayload, parsed.authTag)
          this.#assertGeneration(gen)
          if (!authentic) {
            throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted storage envelope authentication failed")
          }
        }
        if (this.#lastStorageRevision > 0) {
          if (storageRevision < this.#lastStorageRevision) {
            throw new EdgeSyncError(
              "edge_sync.rollback",
              `persisted storageRevision ${storageRevision} regresses below live ${this.#lastStorageRevision}`,
            )
          }
          if (
            storageRevision === this.#lastStorageRevision &&
            this.#lastPayloadDigest !== null &&
            integrityDigest !== this.#lastPayloadDigest
          ) {
            throw new EdgeSyncError(
              "edge_sync.head_mismatch",
              "persisted payload equivocates at equal storageRevision",
            )
          }
        }
        const rawAnchor = payload.anchor
        if (rawAnchor === null) {
          if (payload.pending.length > 0) {
            throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted pending intents require a pinned anchor")
          }
          if (liveAnchor !== null) {
            throw new EdgeSyncError("edge_sync.rollback", "cannot hydrate null anchor over a live pinned anchor")
          }
          this.#boundIdentity = identity
          this.#anchor = null
          this.#pending = []
          this.#lastStorageRevision = Math.max(this.#lastStorageRevision, storageRevision)
          this.#lastPayloadDigest = integrityDigest
          return null
        }
        const verifiedAnchor = await verifyCommitmentWire(rawAnchor, true)
        this.#assertGeneration(gen)
        verifyIdentityMatch(identity, verifiedAnchor)
        if (liveAnchor !== null) {
          if (verifiedAnchor.commitSeq < liveAnchor.commitSeq) {
            throw new EdgeSyncError(
              "edge_sync.rollback",
              `persisted commitSeq ${verifiedAnchor.commitSeq} regresses below live ${liveAnchor.commitSeq}`,
            )
          }
          if (verifiedAnchor.epoch < liveAnchor.epoch) {
            throw new EdgeSyncError(
              "edge_sync.epoch_regression",
              `persisted epoch ${verifiedAnchor.epoch} regresses below live ${liveAnchor.epoch}`,
            )
          }
          if (
            verifiedAnchor.commitSeq === liveAnchor.commitSeq &&
            verifiedAnchor.commitmentDigest !== liveAnchor.commitmentDigest
          ) {
            throw new EdgeSyncError("edge_sync.head_mismatch", "persisted anchor equivocates with live anchor")
          }
        }
        const verifiedPending: Array<OptimisticIntent> = []
        const seen = new Set<string>()
        for (const item of payload.pending) {
          const verifiedItem = validatePersistedIntent(item, verifiedAnchor)
          if (seen.has(verifiedItem.intentId)) {
            throw new EdgeSyncError("edge_sync.corrupt_storage", `duplicate persisted intent ${verifiedItem.intentId}`)
          }
          seen.add(verifiedItem.intentId)
          verifiedPending.push(verifiedItem)
        }
        this.#boundIdentity = identity
        this.#anchor = verifiedAnchor
        this.#pending = verifiedPending
        this.#lastStorageRevision = Math.max(this.#lastStorageRevision, storageRevision)
        this.#lastPayloadDigest = integrityDigest
        return deepClone(verifiedAnchor)
      } finally {
        this.#releaseProvisionalIdentity(reservation)
      }
    })
  }

  pinCommitment(commitment: EdgeCommitment): Promise<EdgeCommitment> {
    const gen = this.#sessionGeneration
    let commitmentSnapshot: EdgeCommitment
    let reservation: {
      readonly identity: EdgeCommitmentIdentity
      readonly key: string
      readonly reserved: boolean
      readonly gen: number
    }
    try {
      commitmentSnapshot = snapshotCommitmentInput(commitment)
      reservation = this.#reserveProvisionalIdentity(commitmentSnapshot, "commitment", false, gen)
    } catch (error) {
      return Promise.reject(error)
    }
    return this.#enqueue(async () => {
      try {
        this.#assertGeneration(gen)
        if (this.#appliedDeltaMarker !== null) {
          throw new EdgeSyncError(
            "edge_sync.invalid_delta",
            "cannot pin while an applied LocalCell delta is awaiting persistence",
          )
        }
        const verified = await verifyCommitmentWire(commitmentSnapshot)
        this.#assertGeneration(gen)
        if (this.#boundIdentity !== null) {
          verifyIdentityMatch(this.#boundIdentity, verified)
        }
        if (this.#anchor !== null) {
          if (commitmentsEqual(this.#anchor, verified)) {
            return deepClone(this.#anchor)
          }
          throw new EdgeSyncError("edge_sync.already_pinned", "anchor already pinned; call clearOnSessionSwitch first")
        }
        const identity = reservation.identity
        const prepared = await this.#prepareEnvelope(verified, [], gen)
        await this.#writePreparedEnvelope(identity, prepared.serialized, gen)
        this.#assertGeneration(gen)
        this.#boundIdentity = identity
        this.#anchor = verified
        this.#pending = []
        this.#lastStorageRevision = prepared.storageRevision
        this.#lastPayloadDigest = prepared.integrityDigest
        return deepClone(verified)
      } finally {
        this.#releaseProvisionalIdentity(reservation)
      }
    })
  }

  pinnedCommitment(): EdgeCommitment | null {
    return this.#anchor === null ? null : deepClone(this.#anchor)
  }

  stageOptimisticIntent(request: StageOptimisticIntentRequest): Promise<OptimisticIntent> {
    const gen = this.#sessionGeneration
    return this.#enqueue(async () => {
      this.#assertGeneration(gen)
      if (this.#appliedDeltaMarker !== null) {
        throw new EdgeSyncError(
          "edge_sync.invalid_delta",
          "cannot stage intent while an applied LocalCell delta is awaiting persistence",
        )
      }
      const anchor = this.#anchor
      if (anchor === null) {
        throw new EdgeSyncError("edge_sync.unpinned", "cannot stage optimistic intent before pinning an anchor")
      }
      const intentId = requireNonEmpty("intentId", request.intentId)
      const actionId = requireNonEmpty("actionId", request.actionId)
      const payloadDigest = requireNonEmpty("payloadDigest", request.payloadDigest)
      hexToBytes("payloadDigest", payloadDigest)
      if (this.#pending.some((item) => item.intentId === intentId)) {
        throw new EdgeSyncError("edge_sync.duplicate_intent", `intent ${intentId} is already staged`)
      }
      let preflightResult: LocalPreflight | undefined
      if (this.#localCell !== undefined && request.actionMsg !== undefined) {
        preflightResult = this.#localCell.preflight(
          request.actionMsg,
          request.token ?? null,
          request.nowMs ?? Date.now(),
        )
        if (!preflightResult.canRun) {
          throw new EdgeSyncError(
            "edge_sync.preflight_refused",
            preflightResult.refusal?.message ?? "local preflight refused optimistic intent",
          )
        }
      }
      const rawPreview =
        request.optimisticPreview !== undefined ? request.optimisticPreview : preflightResult?.optimisticPreview
      const preview = normalizeJsonValue("optimisticPreview", rawPreview)
      const normalizedPreflight =
        preflightResult !== undefined
          ? (normalizeJsonValue("preflight", preflightResult) as LocalPreflight)
          : undefined
      const entry: OptimisticIntent = {
        intentId,
        actionId,
        payloadDigest,
        baseCommitSeq: anchor.commitSeq,
        baseEpoch: anchor.epoch,
        basePolicyHash: anchor.policyHash,
        rebaseRequired: false,
        ...(preview !== undefined ? { optimisticPreview: preview } : {}),
        ...(normalizedPreflight !== undefined ? { preflight: normalizedPreflight } : {}),
      }
      const nextPending = [...this.#pending, entry]
      const prepared = await this.#prepareEnvelope(anchor, nextPending, gen)
      await this.#writePreparedEnvelope(anchor, prepared.serialized, gen)
      this.#assertGeneration(gen)
      this.#pending = nextPending
      this.#lastStorageRevision = prepared.storageRevision
      this.#lastPayloadDigest = prepared.integrityDigest
      return deepClone(entry)
    })
  }

  discardPendingIntent(intentId: string): Promise<boolean> {
    const gen = this.#sessionGeneration
    return this.#enqueue(async () => {
      this.#assertGeneration(gen)
      if (this.#appliedDeltaMarker !== null) {
        throw new EdgeSyncError(
          "edge_sync.invalid_delta",
          "cannot discard intent while an applied LocalCell delta is awaiting persistence",
        )
      }
      const anchor = this.#anchor
      if (anchor === null) {
        throw new EdgeSyncError("edge_sync.unpinned", "cannot discard pending intent before pinning an anchor")
      }
      const id = requireNonEmpty("intentId", intentId)
      const nextPending = this.#pending.filter((item) => item.intentId !== id)
      if (nextPending.length === this.#pending.length) {
        return false
      }
      const prepared = await this.#prepareEnvelope(anchor, nextPending, gen)
      await this.#writePreparedEnvelope(anchor, prepared.serialized, gen)
      this.#assertGeneration(gen)
      this.#pending = nextPending
      this.#lastStorageRevision = prepared.storageRevision
      this.#lastPayloadDigest = prepared.integrityDigest
      return true
    })
  }

  pendingIntents(): ReadonlyArray<OptimisticIntent> {
    return this.#pending.map((item) => deepClone(item))
  }

  readOptimisticIntent(intentId: string): OptimisticIntent | null {
    const found = this.#pending.find((item) => item.intentId === intentId)
    return found === undefined ? null : deepClone(found)
  }

  verifyAndAdvance(request: SyncAdvanceRequest): Promise<SyncAdvanceReport> {
    const gen = this.#sessionGeneration
    return this.#enqueue(async () => {
      this.#assertGeneration(gen)
      const pinned = this.#anchor
      if (pinned === null) {
        throw new EdgeSyncError("edge_sync.unpinned", "cannot verify sync advance without a pinned anchor")
      }
      const headSnapshot = snapshotCommitmentInput(request.serverHead)
      const suffixSnapshot = snapshotSuffixSteps(request.suffix)
      const deltaSnapshot =
        request.delta !== undefined && request.delta !== null
          ? snapshotAndValidateDelta(request.delta, suffixSnapshot.length, headSnapshot)
          : null

      const head = await verifyCommitmentWire(headSnapshot)
      this.#assertGeneration(gen)
      verifyIdentityMatch(pinned, head)
      if (head.commitSeq < pinned.commitSeq) {
        throw new EdgeSyncError(
          "edge_sync.rollback",
          `server commitSeq ${head.commitSeq} regresses below pinned ${pinned.commitSeq}`,
        )
      }
      if (head.epoch < pinned.epoch) {
        throw new EdgeSyncError(
          "edge_sync.epoch_regression",
          `server epoch ${head.epoch} regresses below pinned ${pinned.epoch}`,
        )
      }
      const expectedLen = head.commitSeq - pinned.commitSeq
      if (suffixSnapshot.length !== expectedLen) {
        throw new EdgeSyncError(
          "edge_sync.suffix_length_mismatch",
          `expected ${expectedLen} suffix steps, got ${suffixSnapshot.length}`,
        )
      }
      let runningSeq = pinned.commitSeq
      let runningEpoch = pinned.epoch
      let runningChainRoot = pinned.chainRoot
      let runningStateRoot = pinned.stateRoot
      const ackedIds = new Set<string>()
      for (let i = 0; i < suffixSnapshot.length; i += 1) {
        const step = suffixSnapshot[i]
        if (step === undefined) {
          throw new EdgeSyncError("edge_sync.broken_chain_link", `missing suffix step at index ${i}`)
        }
        const expectedSeq = runningSeq + 1
        if (step.commitSeq !== expectedSeq || step.epoch < runningEpoch || step.prevChainRoot !== runningChainRoot) {
          throw new EdgeSyncError("edge_sync.broken_chain_link", `broken link at suffix index ${i}`)
        }
        const expectedNextRoot = await deriveChainRootHex(
          runningChainRoot,
          step.commitSeq,
          step.epoch,
          step.nextStateRoot,
          step.ackedIntentId,
        )
        this.#assertGeneration(gen)
        if (step.nextChainRoot !== expectedNextRoot) {
          throw new EdgeSyncError("edge_sync.broken_chain_link", `forged chain root at suffix index ${i}`)
        }
        if (step.ackedIntentId !== null) {
          ackedIds.add(step.ackedIntentId)
        }
        runningSeq = expectedSeq
        runningEpoch = step.epoch
        runningChainRoot = step.nextChainRoot
        runningStateRoot = step.nextStateRoot
      }
      if (runningEpoch !== head.epoch || runningChainRoot !== head.chainRoot || runningStateRoot !== head.stateRoot) {
        throw new EdgeSyncError("edge_sync.head_mismatch", "verified suffix tip does not match serverHead")
      }
      const deltaDigest =
        deltaSnapshot !== null ? await sha256Hex(canonicalJsonString(deltaSnapshot.cellDelta)) : null
      this.#assertGeneration(gen)
      const marker = this.#appliedDeltaMarker
      let skipApply = false
      if (marker !== null) {
        if (
          deltaSnapshot === null ||
          deltaDigest === null ||
          marker.commitmentDigest !== head.commitmentDigest ||
          marker.version !== deltaSnapshot.cellDelta.version ||
          marker.deltaDigest !== deltaDigest
        ) {
          throw new EdgeSyncError(
            "edge_sync.invalid_delta",
            "cannot advance past an unpersisted applied LocalCell delta with a different head or delta",
          )
        }
        skipApply = true
      }
      const reconcilePending = (sourcePending: ReadonlyArray<OptimisticIntent>) => {
        const retiredIntentIds: Array<string> = []
        const rebaseRequiredIntentIds: Array<string> = []
        const carryForwardIntentIds: Array<string> = []
        const nextPending: Array<OptimisticIntent> = []
        for (const intent of sourcePending) {
          if (ackedIds.has(intent.intentId)) {
            retiredIntentIds.push(intent.intentId)
          } else if (
            intent.rebaseRequired ||
            head.policyHash !== intent.basePolicyHash ||
            head.epoch !== intent.baseEpoch
          ) {
            rebaseRequiredIntentIds.push(intent.intentId)
            nextPending.push({ ...deepClone(intent), rebaseRequired: true })
          } else {
            carryForwardIntentIds.push(intent.intentId)
            nextPending.push(deepClone(intent))
          }
        }
        return { retiredIntentIds, rebaseRequiredIntentIds, carryForwardIntentIds, nextPending }
      }
      let reconciled = reconcilePending(this.#pending)
      let prepared = await this.#prepareEnvelope(head, reconciled.nextPending, gen)
      this.#assertGeneration(gen)
      if (!skipApply && this.#localCell !== undefined && deltaSnapshot !== null && deltaDigest !== null) {
        this.#localCell.apply(deltaSnapshot.cellDelta)
        this.#appliedDeltaMarker = {
          commitmentDigest: head.commitmentDigest,
          version: deltaSnapshot.cellDelta.version,
          deltaDigest,
        }
      }
      const storageKey = this.#resolveStorageKey(head)
      for (let attempt = 0; attempt < 4; attempt += 1) {
        try {
          await this.#writePreparedEnvelope(head, prepared.serialized, gen)
          break
        } catch (error) {
          if (!(error instanceof EdgeSyncError) || error.code !== "edge_sync.storage_conflict" || attempt === 3) {
            throw error
          }
          const loaded = await this.#loadAndVerifyStoredEnvelope(storageKey, head, gen)
          if (loaded === null) {
            throw error
          }
          if (loaded.storageRevision <= this.#lastStorageRevision) {
            throw error
          }
          if (loaded.anchor !== null) {
            if (loaded.anchor.commitSeq > head.commitSeq || loaded.anchor.epoch > head.epoch) {
              throw error
            }
            if (
              loaded.anchor.commitSeq === head.commitSeq &&
              loaded.anchor.commitmentDigest !== head.commitmentDigest
            ) {
              throw new EdgeSyncError("edge_sync.head_mismatch", "persisted anchor equivocates with verified serverHead")
            }
          }
          this.#lastStorageRevision = loaded.storageRevision
          this.#lastPayloadDigest = loaded.integrityDigest
          const mergedById = new Map<string, OptimisticIntent>()
          for (const item of loaded.pending) {
            mergedById.set(item.intentId, deepClone(item))
          }
          for (const item of this.#pending) {
            if (!mergedById.has(item.intentId)) {
              mergedById.set(item.intentId, deepClone(item))
            }
          }
          reconciled = reconcilePending(Array.from(mergedById.values()))
          prepared = await this.#prepareEnvelope(head, reconciled.nextPending, gen)
          this.#assertGeneration(gen)
        }
      }
      this.#assertGeneration(gen)
      this.#appliedDeltaMarker = null
      this.#lastStorageRevision = prepared.storageRevision
      this.#lastPayloadDigest = prepared.integrityDigest
      this.#anchor = head
      this.#pending = reconciled.nextPending
      return {
        anchor: deepClone(head),
        retiredIntentIds: reconciled.retiredIntentIds,
        rebaseRequiredIntentIds: reconciled.rebaseRequiredIntentIds,
        carryForwardIntentIds: reconciled.carryForwardIntentIds,
        pending: reconciled.nextPending.map((item) => deepClone(item)),
      }
    })
  }

  verifyAndAdvanceCommitment(request: SyncAdvanceRequest): Promise<SyncAdvanceReport> {
    return this.verifyAndAdvance(request)
  }

  clearOnSessionSwitch(): Promise<void> {
    this.#sessionGeneration += 1
    if (this.#explicitStorageKey !== undefined) {
      this.#pendingRemovalKeys.add(this.#explicitStorageKey)
    }
    if (this.#boundIdentity !== null) {
      this.#pendingRemovalKeys.add(this.#resolveStorageKey(this.#boundIdentity))
    }
    if (this.#anchor !== null) {
      this.#pendingRemovalKeys.add(this.#resolveStorageKey(this.#anchor))
    }
    for (const key of this.#writtenStorageKeys) {
      this.#pendingRemovalKeys.add(key)
    }
    this.#writtenStorageKeys.clear()
    this.#anchor = null
    this.#pending = []
    this.#boundIdentity = null
    this.#provisionalIdentity = null
    this.#provisionalHolders = 0
    this.#lastStorageRevision = 0
    this.#lastPayloadDigest = null
    this.#appliedDeltaMarker = null

    return this.#enqueue(async () => {
      for (const key of Array.from(this.#pendingRemovalKeys)) {
        await this.#storage.remove(key)
        this.#pendingRemovalKeys.delete(key)
      }
    })
  }

  async #prepareEnvelope(
    anchor: EdgeCommitment | null,
    pending: ReadonlyArray<OptimisticIntent>,
    gen: number,
  ): Promise<PreparedEnvelope> {
    this.#assertGeneration(gen)
    const storageRevision = this.#lastStorageRevision + 1
    const payload: PersistedPayload = {
      version: 1,
      storageRevision,
      anchor,
      pending,
    }
    const canonicalPayload = canonicalJsonString(payload)
    const integrityDigest = await computeEnvelopeDigest(canonicalPayload)
    this.#assertGeneration(gen)
    const authTag =
      this.#storageAuthenticator !== undefined ? await this.#storageAuthenticator.sign(canonicalPayload) : undefined
    this.#assertGeneration(gen)
    const envelope: PersistedEnvelope = {
      version: 1,
      payload,
      integrityDigest,
      ...(authTag !== undefined ? { authTag } : {}),
    }
    return {
      storageRevision,
      integrityDigest,
      serialized: JSON.stringify(envelope),
    }
  }

  async #loadAndVerifyStoredEnvelope(
    key: string,
    expectedIdentity: EdgeCommitmentIdentity,
    gen: number,
  ): Promise<{
    readonly storageRevision: number
    readonly integrityDigest: string
    readonly anchor: EdgeCommitment | null
    readonly pending: Array<OptimisticIntent>
  } | null> {
    const raw = await this.#storage.load(key)
    this.#assertGeneration(gen)
    if (raw === null) {
      return null
    }
    let parsed: unknown
    try {
      parsed = JSON.parse(raw)
    } catch {
      throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted edge commitment state is not valid JSON")
    }
    assertNoProtoKeys(parsed, "edge_sync.corrupt_storage")
    if (!isRecord(parsed) || parsed.version !== 1 || !isRecord(parsed.payload)) {
      throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted edge commitment envelope has invalid shape")
    }
    const integrityDigest = parsed.integrityDigest
    if (typeof integrityDigest !== "string" || !HEX_64_RE.test(integrityDigest)) {
      throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted envelope missing valid integrityDigest")
    }
    const payload = parsed.payload
    const storageRevision = payload.storageRevision
    if (
      payload.version !== 1 ||
      typeof storageRevision !== "number" ||
      !Number.isSafeInteger(storageRevision) ||
      storageRevision < 1 ||
      !("anchor" in payload) ||
      !Array.isArray(payload.pending)
    ) {
      throw new EdgeSyncError(
        "edge_sync.corrupt_storage",
        "persisted payload missing valid storageRevision, anchor, or pending array",
      )
    }
    const canonicalPayload = canonicalJsonString(payload, "edge_sync.corrupt_storage")
    const expectedDigest = await computeEnvelopeDigest(canonicalPayload)
    this.#assertGeneration(gen)
    if (expectedDigest !== integrityDigest) {
      throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted storage envelope integrity digest mismatch")
    }
    if (this.#storageAuthenticator !== undefined) {
      if (typeof parsed.authTag !== "string" || parsed.authTag.length === 0) {
        throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted storage envelope missing authTag")
      }
      const authentic = await this.#storageAuthenticator.verify(canonicalPayload, parsed.authTag)
      this.#assertGeneration(gen)
      if (!authentic) {
        throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted storage envelope authentication failed")
      }
    }
    const rawAnchor = payload.anchor
    if (rawAnchor === null) {
      if (payload.pending.length > 0) {
        throw new EdgeSyncError("edge_sync.corrupt_storage", "persisted pending intents require a pinned anchor")
      }
      return { storageRevision, integrityDigest, anchor: null, pending: [] }
    }
    const verifiedAnchor = await verifyCommitmentWire(rawAnchor, true)
    this.#assertGeneration(gen)
    verifyIdentityMatch(expectedIdentity, verifiedAnchor)
    const verifiedPending: Array<OptimisticIntent> = []
    const seen = new Set<string>()
    for (const item of payload.pending) {
      const verifiedItem = validatePersistedIntent(item, verifiedAnchor)
      if (seen.has(verifiedItem.intentId)) {
        throw new EdgeSyncError("edge_sync.corrupt_storage", `duplicate persisted intent ${verifiedItem.intentId}`)
      }
      seen.add(verifiedItem.intentId)
      verifiedPending.push(verifiedItem)
    }
    return {
      storageRevision,
      integrityDigest,
      anchor: verifiedAnchor,
      pending: verifiedPending,
    }
  }

  async #writePreparedEnvelope(identity: EdgeCommitmentIdentity, serialized: string, gen: number): Promise<void> {
    this.#assertGeneration(gen)
    const key = this.#resolveStorageKey(identity)
    this.#writtenStorageKeys.add(key)
    await this.#storage.save(key, serialized, this.#lastStorageRevision)
  }
}
