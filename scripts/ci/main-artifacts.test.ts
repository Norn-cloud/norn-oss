import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { dirname, join, relative, resolve } from "node:path"
import { deflateRawSync } from "node:zlib"
import {
  Arbitrary,
  Effect,
  Schema,
  between,
  checkProperty,
  constantFrom,
} from "../../tools/norn-ts/test/property.ts"
import {
  Result,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  statSync,
  withTempDir,
  writeFileSync,
} from "./lib/runtime.ts"
import {
  MAX_CHECK_CACHES_ATTEMPTS,
  MAX_COMPRESSED_BYTES,
  MAX_QUALIFYING_RUNS,
  MAX_VERDICT_ENTRIES,
  MAX_VERDICT_UNCOMPRESSED_BYTES,
  checkCaches,
  computeGateKey,
  crc32,
  fetchFromMain,
  isAllowedDownloadUrl,
  isQualifyingMainRun,
  isValidAncestryCompare,
  parseZipStrict,
  pruneVerdicts,
  resolveCacheCheckRefs,
  runCli,
  stageGate,
  type FetchFn,
} from "./main-artifacts.ts"

const REPO_ROOT = resolve(dirname(new URL(import.meta.url).pathname), "../..")
const REPO = "norn-org/norn"
const HEAD_SHA = "1".repeat(40)
const BASE_SHA = "2".repeat(40)
const MAIN_SHA_1 = "3".repeat(40)
const MAIN_SHA_2 = "4".repeat(40)
const KEY_A = "a".repeat(64)
const KEY_B = "b".repeat(64)

const ALLOWED_EXTERNAL_TEST_INCLUDES: readonly string[] = [
  "crates/norn-skeleton-guard/src/assurance/domains/impact.rs -> verification/engine/contracts.toml",
  "crates/norn-skeleton-guard/src/assurance/domains/impact.rs -> verification/engine/interfaces.toml",
  "crates/norn-skeleton-guard/src/assurance/domains/tests.rs -> verification/engine/contracts.toml",
  "crates/norn-skeleton-guard/src/assurance/domains/tests.rs -> verification/engine/interfaces.toml",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-api/src/runtime.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-cell-rivet/src/access.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-cell-rivet/src/search_actor.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-cell/src/search/types.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs -> crates/norn-cell/src/host/v2_commit.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs -> crates/norn-kernel/src/action_commit/v2_bind.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs -> crates/norn-kernel/src/action_commit/v2_claims.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs -> crates/norn-kernel/src/action_commit/v2_publication.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs -> crates/norn-kernel/src/action_commit/v2_rules.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs -> crates/norn-kernel/src/action_commit/v2_witness.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs -> crates/norn-kernel/src/commit/canonical_key.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/capacity.rs -> crates/norn-api/src/actions/v2/native/capacity.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/catalog.rs -> crates/norn-cell/src/model.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/catalog/counters.rs -> crates/norn-cell/src/model.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/catalog/counters.rs -> crates/norn-kernel/src/decision_commit.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/catalog/counters.rs -> crates/norn-kernel/src/decision_commit/object_index.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-api/src/object_routes.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-api/src/privacy.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-api/src/privacy/cell_disclosure.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-api/src/privacy/disclosure.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-api/src/privacy/row_visibility.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-api/src/view_routes.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-cell/src/disclosure/mod.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/flow.rs -> crates/norn-api/src/privacy/cell_disclosure.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/flow.rs -> crates/norn-cell/src/disclosure/mod.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/flow.rs -> crates/norn-checker/src/ifc/mod.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/flow/catalog.rs -> crates/norn-checker/src/ifc/v2/lattice.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/flow/catalog.rs -> crates/norn-checker/src/ifc/v2/mod.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/frontier.rs -> crates/norn-checker/src/decision.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/projection.rs -> crates/norn-api/src/privacy.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/quantity.rs -> crates/norn-kernel/src/quantity.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/ranks.rs -> crates/norn-checker/src/feature_reachability.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/read.rs -> crates/norn-api/src/authz.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/read.rs -> crates/norn-api/src/host.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/read.rs -> crates/norn-api/src/object_routes.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/read.rs -> crates/norn-api/src/policy.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay.rs -> crates/norn-kernel/src/action_commit/v2_commit.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay.rs -> crates/norn-kernel/src/action_commit/v2_replay_core.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay.rs -> crates/norn-kernel/src/action_commit/v2_witness.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/preflight.rs -> crates/norn-cell-wasm/src/decide.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/preflight.rs -> crates/norn-kernel/src/action_commit/mod.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/preflight.rs -> crates/norn-kernel/src/action_commit/v2_commit.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/preflight.rs -> crates/norn-kernel/src/replay_decision.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/publication.rs -> crates/norn-cell/src/host.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/publication.rs -> crates/norn-kernel/src/action_commit/v2_commit.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/publication.rs -> crates/norn-kernel/src/action_commit/v2_exec.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/sources.rs -> crates/norn-cell/src/host.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/sources.rs -> crates/norn-cell/src/read/objects.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/sources.rs -> crates/norn-kernel/src/action_commit/v2_publication.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/search.rs -> crates/norn-cell-rivet/src/search_actor.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/search.rs -> crates/norn-cell/src/search/revision_core.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/search.rs -> crates/norn-cell/src/search/scoring.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/search.rs -> crates/norn-cell/src/search/store.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/search.rs -> crates/norn-cell/src/search/visibility_core.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/storage.rs -> crates/norn-cell/src/read/markings_batch.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/storage.rs -> crates/norn-cell/src/read/objects.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/storage.rs -> crates/norn-cell/src/system.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/versions.rs -> crates/norn-kernel/src/commit/mod.rs",
  "crates/norn-skeleton-guard/src/assurance/policy.rs -> crates/norn-checker/src/proof_policy.json",
  "crates/norn-skeleton-guard/src/assurance/policy.rs -> verification/assurance/Audit.lean",
  "crates/norn-skeleton-guard/src/assurance/policy.rs -> verification/engine/PROMISES.md",
  "crates/norn-skeleton-guard/src/assurance/tests.rs -> packages/norn-sdk/src/generated/norn-api.ts",
  "crates/norn-skeleton-guard/src/assurance/tests.rs -> packages/norn-sdk/src/legacy/generated/norn-api.ts",
  "crates/norn-skeleton-guard/src/assurance/tests.rs -> sdks/openapi/norn-api.legacy.openapi.json",
  "crates/norn-skeleton-guard/src/assurance/tests.rs -> sdks/openapi/norn-api.openapi.json",
  "crates/norn-skeleton-guard/src/assurance/tests.rs -> verification/engine/contracts.toml",
]

interface ZipSpec {
  readonly name: string
  readonly data: Uint8Array | string
  readonly method?: 0 | 8
  readonly flags?: number
  readonly externalAttrs?: number
  readonly versionMadeBy?: number
  readonly dataDescriptor?: boolean
  readonly localNameOverride?: string
}

function sha256(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex")
}

function buildZip(specs: readonly ZipSpec[]): Uint8Array {
  const localParts: Uint8Array[] = []
  const cdParts: Uint8Array[] = []
  let offset = 0
  const encoder = new TextEncoder()

  for (const spec of specs) {
    const raw = typeof spec.data === "string" ? encoder.encode(spec.data) : spec.data
    const method = spec.method ?? 8
    const compressed = method === 8 ? new Uint8Array(deflateRawSync(raw)) : raw
    const checksum = crc32(raw)
    const nameBytes = encoder.encode(spec.name)
    const localNameBytes = encoder.encode(spec.localNameOverride ?? spec.name)
    const flags = (spec.flags ?? 0) | (spec.dataDescriptor ? 0x0008 : 0)
    const versionMadeBy = spec.versionMadeBy ?? (3 << 8) | 20
    const externalAttrs = spec.externalAttrs ?? (0o100644 << 16)

    const lfh = new Uint8Array(30 + localNameBytes.length)
    const lfhView = new DataView(lfh.buffer)
    lfhView.setUint32(0, 0x04034b50, true)
    lfhView.setUint16(4, 20, true)
    lfhView.setUint16(6, flags, true)
    lfhView.setUint16(8, method, true)
    lfhView.setUint32(14, spec.dataDescriptor ? 0 : checksum, true)
    lfhView.setUint32(18, spec.dataDescriptor ? 0 : compressed.length, true)
    lfhView.setUint32(22, spec.dataDescriptor ? 0 : raw.length, true)
    lfhView.setUint16(26, localNameBytes.length, true)
    lfhView.setUint16(28, 0, true)
    lfh.set(localNameBytes, 30)

    const dd = spec.dataDescriptor ? new Uint8Array(16) : new Uint8Array(0)
    if (spec.dataDescriptor) {
      const ddView = new DataView(dd.buffer)
      ddView.setUint32(0, 0x08074b50, true)
      ddView.setUint32(4, checksum, true)
      ddView.setUint32(8, compressed.length, true)
      ddView.setUint32(12, raw.length, true)
    }

    const cdh = new Uint8Array(46 + nameBytes.length)
    const cdhView = new DataView(cdh.buffer)
    cdhView.setUint32(0, 0x02014b50, true)
    cdhView.setUint16(4, versionMadeBy, true)
    cdhView.setUint16(6, 20, true)
    cdhView.setUint16(8, flags, true)
    cdhView.setUint16(10, method, true)
    cdhView.setUint32(16, checksum, true)
    cdhView.setUint32(20, compressed.length, true)
    cdhView.setUint32(24, raw.length, true)
    cdhView.setUint16(28, nameBytes.length, true)
    cdhView.setUint16(30, 0, true)
    cdhView.setUint16(32, 0, true)
    cdhView.setUint32(38, externalAttrs, true)
    cdhView.setUint32(42, offset, true)
    cdh.set(nameBytes, 46)

    localParts.push(lfh, compressed, dd)
    cdParts.push(cdh)
    offset += lfh.length + compressed.length + dd.length
  }

  const cdOffset = offset
  let cdSize = 0
  for (const part of cdParts) cdSize += part.length

  const eocd = new Uint8Array(22)
  const eocdView = new DataView(eocd.buffer)
  eocdView.setUint32(0, 0x06054b50, true)
  eocdView.setUint16(4, 0, true)
  eocdView.setUint16(6, 0, true)
  eocdView.setUint16(8, specs.length, true)
  eocdView.setUint16(10, specs.length, true)
  eocdView.setUint32(12, cdSize, true)
  eocdView.setUint32(16, cdOffset, true)
  eocdView.setUint16(20, 0, true)

  const totalSize = offset + cdSize + eocd.length
  const out = new Uint8Array(totalSize)
  let pos = 0
  for (const part of [...localParts, ...cdParts, eocd]) {
    out.set(part, pos)
    pos += part.length
  }
  return out
}

function verdictJson(key: string, id = "unit::proof", passed = true, schema = 1): string {
  return JSON.stringify({ schema, id, key, passed })
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  })
}

interface MockRequest {
  readonly url: string
  readonly headers: Record<string, string>
  readonly redirect: RequestRedirect | undefined
  readonly hasSignal: boolean
}

interface MockHarnessOptions {
  readonly workflow?: Record<string, unknown>
  readonly workflowStatus?: number
  readonly runs?: readonly Record<string, unknown>[]
  readonly compares?: Readonly<Record<string, Record<string, unknown>>>
  readonly artifactsByRun?: Readonly<
    Record<number, { readonly total_count?: number; readonly artifacts: readonly Record<string, unknown>[] }>
  >
  readonly redirects?: Readonly<Record<string, { readonly status?: number; readonly location?: string }>>
  readonly blobs?: Readonly<Record<string, Uint8Array | Response>>
  readonly cachesByRef?: Readonly<Record<string, { readonly status?: number; readonly body: unknown }>>
  readonly cachesSequenceByRef?: Readonly<Record<string, readonly { readonly status?: number; readonly body: unknown }[]>>
}

function createMockFetch(opts: MockHarnessOptions): {
  readonly fetchFn: FetchFn
  readonly requests: MockRequest[]
} {
  const requests: MockRequest[] = []
  const seqCounters = new Map<string, number>()

  const fetchFn: FetchFn = (input, init) => {
    const hdrs: Record<string, string> = {}
    if (init?.headers) {
      const h = new Headers(init.headers)
      h.forEach((value, key) => {
        hdrs[key.toLowerCase()] = value
      })
    }
    requests.push({
      url: input,
      headers: hdrs,
      redirect: init?.redirect,
      hasSignal: init?.signal !== undefined,
    })

    if (opts.blobs && input in opts.blobs) {
      const entry = opts.blobs[input]!
      if (entry instanceof Response) return Promise.resolve(entry)
      return Promise.resolve(
        new Response(entry, {
          status: 200,
          headers: { "content-length": String(entry.byteLength) },
        }),
      )
    }

    if (opts.redirects && input in opts.redirects) {
      const redir = opts.redirects[input]!
      const headers = new Headers()
      if (redir.location !== undefined) headers.set("location", redir.location)
      return Promise.resolve(new Response(null, { status: redir.status ?? 302, headers }))
    }

    const parsed = new URL(input)
    if (parsed.pathname === `/repos/${REPO}/actions/workflows/ci.yml`) {
      if (opts.workflowStatus && opts.workflowStatus !== 200) {
        return Promise.resolve(jsonResponse({ message: "error" }, opts.workflowStatus))
      }
      return Promise.resolve(
        jsonResponse(opts.workflow ?? { id: 101, path: ".github/workflows/ci.yml", name: "CI" }),
      )
    }

    if (/^\/repos\/[^/]+\/[^/]+\/actions\/workflows\/\d+\/runs$/.test(parsed.pathname)) {
      return Promise.resolve(jsonResponse({ workflow_runs: opts.runs ?? [] }))
    }

    const compareMatch = /^\/repos\/[^/]+\/[^/]+\/compare\/([0-9a-f]{40})\.\.\.([0-9a-f]{40})$/.exec(parsed.pathname)
    if (compareMatch) {
      const key = `${compareMatch[1]}...${compareMatch[2]}`
      const payload = opts.compares?.[key] ?? {
        status: "ahead",
        merge_base_commit: { sha: compareMatch[1] },
        base_commit: { sha: compareMatch[1] },
      }
      return Promise.resolve(jsonResponse(payload))
    }

    const artifactsMatch = /^\/repos\/[^/]+\/[^/]+\/actions\/runs\/(\d+)\/artifacts$/.exec(parsed.pathname)
    if (artifactsMatch) {
      const runId = Number(artifactsMatch[1])
      const bundle = opts.artifactsByRun?.[runId] ?? { artifacts: [] }
      return Promise.resolve(
        jsonResponse({
          total_count: bundle.total_count ?? bundle.artifacts.length,
          artifacts: bundle.artifacts,
        }),
      )
    }

    if (parsed.pathname === `/repos/${REPO}/actions/caches`) {
      const ref = parsed.searchParams.get("ref") ?? ""
      const seq = opts.cachesSequenceByRef?.[ref]
      if (seq && seq.length > 0) {
        const idx = seqCounters.get(ref) ?? 0
        seqCounters.set(ref, idx + 1)
        const entry = seq[Math.min(idx, seq.length - 1)]!
        return Promise.resolve(jsonResponse(entry.body, entry.status ?? 200))
      }
      const cfg = opts.cachesByRef?.[ref]
      if (cfg) {
        return Promise.resolve(jsonResponse(cfg.body, cfg.status ?? 200))
      }
      return Promise.resolve(jsonResponse({ total_count: 0, actions_caches: [] }))
    }

    return Promise.resolve(jsonResponse({ message: `unmocked URL: ${input}` }, 404))
  }

  return { fetchFn, requests }
}

function makeRun(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    id: 500,
    workflow_id: 101,
    path: ".github/workflows/ci.yml",
    event: "push",
    head_branch: "main",
    status: "completed",
    conclusion: "success",
    head_sha: MAIN_SHA_1,
    run_attempt: 1,
    repository: { full_name: REPO },
    ...overrides,
  }
}

function makeArtifact(
  zipBytes: Uint8Array,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  const id = typeof overrides.id === "number" ? overrides.id : 900
  return {
    id,
    name: "proof-verdicts-verus-1",
    expired: false,
    digest: `sha256:${sha256(zipBytes)}`,
    archive_download_url: `https://api.github.com/repos/${REPO}/actions/artifacts/${id}/zip`,
    workflow_run: {
      id: 500,
      head_sha: MAIN_SHA_1,
      head_branch: "main",
    },
    ...overrides,
  }
}

function hexKeyFromSeed(seed: number): string {
  return createHash("sha256").update(`key-${seed}`).digest("hex")
}

function triggersOnPullRequest(onField: unknown): boolean {
  if (typeof onField === "string") return onField === "pull_request"
  if (Array.isArray(onField)) return onField.includes("pull_request")
  if (typeof onField === "object" && onField !== null) return "pull_request" in onField
  return false
}

describe("main-artifacts property laws", () => {
  test("archive law: valid maps roundtrip identically and any bit-flip or truncation is refused or yields exact original bytes", () =>
    Effect.runPromise(
      checkProperty(
        "zip-roundtrip-and-tamper-resistance",
        Arbitrary.all([
          Arbitrary.array(
            Arbitrary.all([
              between(1, 500),
              Arbitrary.array(between(0, 255), { minLength: 0, maxLength: 64 }),
              constantFrom<0 | 8>([0, 8]),
              Arbitrary.schema(Schema.Boolean),
            ]),
            { minLength: 1, maxLength: 5 },
          ),
          between(0, 4096),
          between(0, 7),
          between(1, 64),
        ]),
        ([rawEntries, flipPos, flipBit, truncAmt]) =>
          Effect.gen(function* () {
            const seen = new Set<string>()
            const specs: ZipSpec[] = []
            const expected = new Map<string, Uint8Array>()
            for (const [id, byteList, method, dataDescriptor] of rawEntries) {
              const name = `f_${id}.bin`
              if (seen.has(name)) continue
              seen.add(name)
              const data = new Uint8Array(byteList)
              specs.push({ name, data, method, dataDescriptor })
              expected.set(name, data)
            }
            const zip = buildZip(specs)
            const limits = { maxEntries: 16, maxUncompressedBytes: 64 * 1024 }
            const decoded = yield* parseZipStrict(zip, limits)
            assert.equal(decoded.length, expected.size)
            for (const entry of decoded) {
              assert.deepEqual(entry.data, expected.get(entry.name))
            }

            const mutated = zip.slice()
            const idx = flipPos % mutated.length
            mutated[idx] = mutated[idx]! ^ (1 << flipBit)
            const mutatedOutcome = yield* Effect.result(parseZipStrict(mutated, limits))
            if (Result.isSuccess(mutatedOutcome)) {
              assert.equal(mutatedOutcome.success.length, expected.size)
              for (const entry of mutatedOutcome.success) {
                assert.deepEqual(entry.data, expected.get(entry.name))
              }
            }

            const cut = Math.max(0, zip.length - Math.min(truncAmt, zip.length))
            const truncated = zip.subarray(0, cut)
            const truncOutcome = yield* Effect.result(parseZipStrict(truncated, limits))
            assert.equal(Result.isFailure(truncOutcome), true)
          }),
        { seed: 0x5a100001, runs: 80 },
      ),
    ))

  test("run-selection combinatorics law: run and ancestry checks accept iff every condition holds", () => {
    const singleFaults: Array<readonly [boolean, readonly boolean[]]> = []
    const allTrue = Array.from({ length: 13 }, () => true)
    for (const isMainPush of [false, true]) {
      singleFaults.push([isMainPush, allTrue])
      for (let i = 0; i < 13; i += 1) {
        const vec = allTrue.slice()
        vec[i] = false
        singleFaults.push([isMainPush, vec])
      }
    }
    const multiFault = Arbitrary.all([
      Arbitrary.schema(Schema.Boolean),
      Arbitrary.array(Arbitrary.schema(Schema.Boolean), { minLength: 13, maxLength: 13 }),
    ])

    const checkCase = ([isMainPush, bits]: readonly [boolean, readonly boolean[]]) =>
      Effect.sync(() => {
        const [
          okRepo,
          okWorkflow,
          okPath,
          okEvent,
          okBranch,
          okStatus,
          okConclusion,
          okShaFormat,
          okNotSelf,
          okAttempt,
          okCompareStatus,
          okMergeBase,
          okBaseCommit,
        ] = bits
        const runSha = !okShaFormat ? "not-a-sha" : !okNotSelf ? HEAD_SHA : MAIN_SHA_1
        const run = makeRun({
          repository: { full_name: okRepo ? REPO : "other/repo" },
          workflow_id: okWorkflow ? 101 : 999,
          path: okPath ? ".github/workflows/ci.yml" : ".github/workflows/other.yml",
          event: okEvent ? "push" : "pull_request",
          head_branch: okBranch ? "main" : "staging",
          status: okStatus ? "completed" : "in_progress",
          conclusion: okConclusion ? "success" : "failure",
          head_sha: runSha,
          run_attempt: okAttempt ? 1 : 0,
        })
        const compare: Record<string, unknown> = {
          status: okCompareStatus ? "ahead" : "diverged",
          merge_base_commit: { sha: okMergeBase ? runSha : MAIN_SHA_2 },
          base_commit: { sha: okBaseCommit ? runSha : MAIN_SHA_2 },
        }
        const runOk = isQualifyingMainRun(run, {
          repo: REPO,
          workflowId: 101,
          isMainPush,
          headSha: HEAD_SHA,
        })
        const ancOk = isValidAncestryCompare(compare, runSha)
        const expected =
          Boolean(okRepo) &&
          Boolean(okWorkflow) &&
          Boolean(okPath) &&
          Boolean(okEvent) &&
          Boolean(okBranch) &&
          Boolean(okStatus) &&
          Boolean(okConclusion) &&
          Boolean(okShaFormat) &&
          (!isMainPush || Boolean(okNotSelf)) &&
          Boolean(okAttempt) &&
          Boolean(okCompareStatus) &&
          Boolean(okMergeBase) &&
          Boolean(okBaseCommit)
        assert.equal(runOk && ancOk, expected)
      })

    return Effect.runPromise(
      Effect.all([
        checkProperty("run-selection-single-faults", singleFaults, checkCase),
        checkProperty("run-selection-multi-faults", multiFault, checkCase, { seed: 0x5a100003, runs: 200 }),
      ]),
    )
  })

  test("atomic staging law: destination contains either all valid files or zero files", () =>
    Effect.runPromise(
      checkProperty(
        "atomic-verdict-staging",
        Arbitrary.all([
          between(1, 4),
          between(0, 2),
          constantFrom(["passed-false", "key-mismatch", "bad-filename", "bad-schema"] as const),
          Arbitrary.schema(Schema.Boolean),
        ]),
        ([validCount, invalidCount, defectKind, precreateDest]) =>
          withTempDir("norn-atomic-", dir =>
            Effect.gen(function* () {
              const specs: ZipSpec[] = []
              const expectedFiles: string[] = []
              for (let i = 0; i < validCount; i += 1) {
                const key = hexKeyFromSeed(i + 1)
                specs.push({ name: `${key}.json`, data: verdictJson(key, `unit-${i}`) })
                expectedFiles.push(`${key}.json`)
              }
              for (let j = 0; j < invalidCount; j += 1) {
                const key = hexKeyFromSeed(100 + j)
                if (defectKind === "passed-false") {
                  specs.push({ name: `${key}.json`, data: verdictJson(key, `bad-${j}`, false) })
                } else if (defectKind === "key-mismatch") {
                  specs.push({ name: `${key}.json`, data: verdictJson(hexKeyFromSeed(200 + j), `bad-${j}`, true) })
                } else if (defectKind === "bad-filename") {
                  specs.push({ name: `invalid-${j}.json`, data: verdictJson(key, `bad-${j}`, true) })
                } else {
                  specs.push({ name: `${key}.json`, data: verdictJson(key, `bad-${j}`, true, 0) })
                }
              }
              const zip = buildZip(specs)
              const art = makeArtifact(zip, { id: 950 })
              const blobUrl = "https://blob.example.test/atomic.zip"
              const { fetchFn } = createMockFetch({
                runs: [makeRun()],
                artifactsByRun: { 500: { artifacts: [art] } },
                redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
                blobs: { [blobUrl]: zip },
              })
              const dest = join(dir, "proof")
              if (precreateDest) {
                mkdirSync(dest, { recursive: true })
              }
              const res = yield* fetchFromMain({
                kind: "verus",
                repo: REPO,
                event: "pull_request",
                ref: "refs/pull/15/merge",
                headSha: HEAD_SHA,
                baseSha: BASE_SHA,
                headRepo: REPO,
                dest,
                token: "tok",
                fetchFn,
                log: () => {},
              })
              if (invalidCount === 0) {
                assert.equal(res.hit, true)
                assert.deepEqual(readdirSync(dest).sort(), expectedFiles.sort())
              } else {
                assert.equal(res.hit, false)
                if (precreateDest) {
                  assert.deepEqual(readdirSync(dest), [])
                } else {
                  assert.equal(existsSync(dest), false)
                }
              }
            }),
          ),
        { seed: 0x5a100002, runs: 40 },
      ),
    ))
})

describe("main-artifacts gate-key, staging, and pruning", () => {
  test("gate-key is deterministic, reacts to guard/.cargo/platform edits, and ignores target/", () =>
    Effect.runPromise(
      checkProperty("gate-key-determinism", [1], () =>
        withTempDir("norn-gate-key-", dir =>
          Effect.gen(function* () {
            mkdirSync(join(dir, "crates/norn-skeleton-guard/src"), { recursive: true })
            mkdirSync(join(dir, "crates/norn-skeleton-guard/target/release"), { recursive: true })
            mkdirSync(join(dir, ".cargo"), { recursive: true })
            writeFileSync(join(dir, "crates/norn-skeleton-guard/Cargo.toml"), '[package]\nname = "g"\n')
            writeFileSync(join(dir, "crates/norn-skeleton-guard/src/lib.rs"), "pub fn a() {}\n")
            writeFileSync(join(dir, "crates/norn-skeleton-guard/target/release/norn-gate"), "ignored-1")
            writeFileSync(join(dir, ".cargo/config.toml"), "[build]\njobs = 1\n")

            const k1 = yield* computeGateKey({ root: dir, os: "Linux", arch: "X64", toolchain: "1.100.0" })
            const k2 = yield* computeGateKey({ root: dir, os: "Linux", arch: "X64", toolchain: "1.100.0" })
            assert.equal(k1, k2)
            assert.match(k1, /^Linux-X64-1\.100\.0-[0-9a-f]{64}$/)

            writeFileSync(join(dir, "crates/norn-skeleton-guard/target/release/norn-gate"), "ignored-2")
            assert.equal(
              yield* computeGateKey({ root: dir, os: "Linux", arch: "X64", toolchain: "1.100.0" }),
              k1,
            )

            writeFileSync(join(dir, "crates/norn-skeleton-guard/src/lib.rs"), "pub fn b() {}\n")
            const kGuard = yield* computeGateKey({ root: dir, os: "Linux", arch: "X64", toolchain: "1.100.0" })
            assert.notEqual(kGuard, k1)

            writeFileSync(join(dir, ".cargo/config.toml"), "[build]\njobs = 2\n")
            const kCargo = yield* computeGateKey({ root: dir, os: "Linux", arch: "X64", toolchain: "1.100.0" })
            assert.notEqual(kCargo, kGuard)

            assert.notEqual(
              yield* computeGateKey({ root: dir, os: "Linux", arch: "ARM64", toolchain: "1.100.0" }),
              kCargo,
            )
            assert.notEqual(
              yield* computeGateKey({ root: dir, os: "Linux", arch: "X64", toolchain: "1.101.0" }),
              kCargo,
            )
          }),
        ),
      ),
    ))

  test("external includes in norn-skeleton-guard match the exact test-only allowlist", () =>
    Effect.runPromise(
      checkProperty("external-include-allowlist", [1], () =>
        Effect.sync(() => {
          const guardRoot = join(REPO_ROOT, "crates/norn-skeleton-guard")
          const discovered = new Set<string>()
          const filesWithExternalIncludes = new Set<string>()

          const walk = (dir: string): void => {
            for (const entry of readdirSync(dir, { withFileTypes: true })) {
              const full = join(dir, entry.name)
              if (entry.isDirectory()) {
                if (relative(REPO_ROOT, full).replaceAll("\\", "/") === "crates/norn-skeleton-guard/target") {
                  continue
                }
                walk(full)
              } else if (entry.isFile() && full.endsWith(".rs")) {
                const text = readFileSync(full, "utf8")
                const pattern = /include(?:_str|_bytes)?!\s*\(\s*"([^"]+)"\s*\)/g
                let match: RegExpExecArray | null
                while ((match = pattern.exec(text)) !== null) {
                  const resolvedTarget = resolve(dirname(full), match[1]!)
                  const relTarget = relative(REPO_ROOT, resolvedTarget).replaceAll("\\", "/")
                  if (!relTarget.startsWith("crates/norn-skeleton-guard/")) {
                    const relFile = relative(REPO_ROOT, full).replaceAll("\\", "/")
                    discovered.add(`${relFile} -> ${relTarget}`)
                    filesWithExternalIncludes.add(relFile)
                  }
                }
              }
            }
          }

          walk(guardRoot)
          assert.deepEqual([...discovered].sort(), [...ALLOWED_EXTERNAL_TEST_INCLUDES])
          for (const relFile of filesWithExternalIncludes) {
            const content = readFileSync(join(REPO_ROOT, relFile), "utf8")
            assert.ok(
              content.includes("#[test]") || content.includes("#[cfg(test)]"),
              `${relFile} includes a file outside crates/norn-skeleton-guard/ without being test-only`,
            )
          }
        }),
      ),
    ))

  test("stageGate and pruneVerdicts package exact validated outputs", () =>
    Effect.runPromise(
      checkProperty("stage-gate-and-prune-verdicts", [1], () =>
        withTempDir("norn-stage-", dir =>
          Effect.gen(function* () {
            const bin = join(dir, "norn-gate")
            const stagedDir = join(dir, "staged")
            const payload = new Uint8Array([0x7f, 0x45, 0x4c, 0x46, 1, 2, 3, 4])
            writeFileSync(bin, payload)
            const staged = yield* stageGate({ bin, key: `Linux-X64-1.100.0-${KEY_A}`, outDir: stagedDir })
            assert.equal(staged.sha256, sha256(payload))
            const manifest = JSON.parse(readFileSync(join(stagedDir, "manifest.json"), "utf8")) as Record<string, unknown>
            assert.deepEqual(manifest, {
              schema: 1,
              key: `Linux-X64-1.100.0-${KEY_A}`,
              sha256: sha256(payload),
            })
            assert.notEqual(statSync(join(stagedDir, "norn-gate")).mode & 0o111, 0)

            const proofDir = join(dir, "proof")
            const prunedDir = join(dir, "pruned")
            const reportPath = join(dir, "verus.json")
            mkdirSync(proofDir, { recursive: true })
            writeFileSync(join(proofDir, `${KEY_A}.json`), verdictJson(KEY_A, "u1"))
            writeFileSync(join(proofDir, `${KEY_B}.json`), verdictJson(KEY_B, "u2"))
            writeFileSync(reportPath, JSON.stringify({ units: [{ id: "u1", key: KEY_A }] }))

            const pruned = yield* pruneVerdicts({ report: reportPath, proofDir, outDir: prunedDir })
            assert.deepEqual(pruned.keys, [KEY_A])
            assert.deepEqual(readdirSync(prunedDir).sort(), [`${KEY_A}.json`])

            writeFileSync(
              reportPath,
              JSON.stringify({ units: [{ id: "u1", key: KEY_A }, { id: "u3", key: "c".repeat(64) }] }),
            )
            const missingRes = yield* Effect.result(pruneVerdicts({ report: reportPath, proofDir, outDir: prunedDir }))
            assert.equal(Result.isFailure(missingRes), true)
          }),
        ),
      ),
    ))
})

describe("main-artifacts strict ZIP rejections", () => {
  test("rejects disallowed names, modes, duplicates, encryption, mismatches, count cap, and size cap", () => {
    const limits = { maxEntries: MAX_VERDICT_ENTRIES, maxUncompressedBytes: MAX_VERDICT_UNCOMPRESSED_BYTES }
    const tooMany: ZipSpec[] = []
    for (let i = 0; i < MAX_VERDICT_ENTRIES + 1; i += 1) {
      tooMany.push({ name: `${String(i).padStart(64, "0")}.json`, data: "{}" })
    }
    const cases: readonly (readonly [string, Uint8Array, { readonly maxEntries: number; readonly maxUncompressedBytes: number }])[] = [
      ["traversal", buildZip([{ name: `../${KEY_A}.json`, data: "{}" }]), limits],
      ["absolute", buildZip([{ name: `/${KEY_A}.json`, data: "{}" }]), limits],
      ["subdir", buildZip([{ name: `sub/${KEY_A}.json`, data: "{}" }]), limits],
      ["backslash", buildZip([{ name: "a\\b.json", data: "{}" }]), limits],
      ["symlink", buildZip([{ name: `${KEY_A}.json`, data: "target", externalAttrs: 0o120777 << 16 }]), limits],
      ["directory", buildZip([{ name: `${KEY_A}.json`, data: "", externalAttrs: 0o040755 << 16 }]), limits],
      ["duplicate", buildZip([{ name: `${KEY_A}.json`, data: "{}" }, { name: `${KEY_A}.json`, data: "{}" }]), limits],
      ["encrypted", buildZip([{ name: `${KEY_A}.json`, data: "{}", flags: 0x0001 }]), limits],
      ["lfh-mismatch", buildZip([{ name: `${KEY_A}.json`, data: "{}", localNameOverride: `${KEY_B}.json` }]), limits],
      ["count-cap", buildZip(tooMany), limits],
      ["size-cap", buildZip([{ name: `${KEY_A}.json`, data: new Uint8Array(1024 * 1024), method: 8 }]), { maxEntries: 2, maxUncompressedBytes: 512 * 1024 }],
    ]
    return Effect.runPromise(
      checkProperty("strict-zip-rejections", cases, ([label, archive, lim]) =>
        Effect.map(Effect.result(parseZipStrict(archive, lim)), outcome => {
          assert.equal(Result.isFailure(outcome), true, `expected rejection for ${label}`)
        }),
      ),
    )
  })
})

describe("main-artifacts fetchFromMain", () => {
  test("happy paths for verus, spock, and gate on same-repo PR", () =>
    Effect.runPromise(
      checkProperty("fetch-happy-paths", ["verus", "spock", "gate"] as const, kind =>
        withTempDir("norn-happy-", dir =>
          Effect.gen(function* () {
            const gateKey = `Linux-X64-1.100.0-${KEY_A}`
            const binBytes = new Uint8Array([0x7f, 0x45, 0x4c, 0x46, 9, 8, 7])
            const zip =
              kind === "gate"
                ? buildZip([
                    { name: "manifest.json", data: JSON.stringify({ schema: 1, key: gateKey, sha256: sha256(binBytes) }) },
                    { name: "norn-gate", data: binBytes },
                  ])
                : buildZip([
                    { name: `${KEY_A}.json`, data: verdictJson(KEY_A, `${kind}::u1`), dataDescriptor: true },
                    { name: `${KEY_B}.json`, data: verdictJson(KEY_B, `${kind}::u2`), dataDescriptor: true },
                  ])
            const prefix =
              kind === "verus" ? "proof-verdicts-verus" : kind === "spock" ? "proof-verdicts-spock" : "main-norn-gate"
            const art = makeArtifact(zip, { id: 701, name: `${prefix}-1` })
            const blobUrl = `https://blob.example.test/${kind}.zip?sig=abc`
            const { fetchFn, requests } = createMockFetch({
              runs: [makeRun({ id: 500 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const dest = kind === "gate" ? join(dir, "release/norn-gate") : join(dir, `${kind}-proof`)
            const outPath = join(dir, `${kind}.out`)
            const sumPath = join(dir, `${kind}.summary`)
            const result = yield* fetchFromMain({
              kind,
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/7/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              gateKey: kind === "gate" ? gateKey : undefined,
              dest,
              output: outPath,
              summary: sumPath,
              token: "secret-token",
              fetchFn,
              log: () => {},
            })

            assert.equal(result.hit, true)
            assert.equal(result.runId, 500)
            assert.equal(readFileSync(outPath, "utf8"), "hit=true\n")
            assert.ok(readFileSync(sumPath, "utf8").includes("Reused"))
            if (kind === "gate") {
              assert.deepEqual(new Uint8Array(readFileSync(dest)), binBytes)
              assert.notEqual(statSync(dest).mode & 0o111, 0)
            } else {
              assert.deepEqual(readdirSync(dest).sort(), [`${KEY_A}.json`, `${KEY_B}.json`])
            }

            const downloadReq = requests.find(r => r.url === String(art.archive_download_url))
            assert.equal(downloadReq?.redirect, "manual")
            assert.equal(downloadReq?.headers.authorization, "Bearer secret-token")
            assert.equal(downloadReq?.hasSignal, true)

            const blobReq = requests.find(r => r.url === blobUrl)
            assert.equal(blobReq?.redirect, "error")
            assert.equal(blobReq?.headers.authorization, undefined)
            assert.equal(blobReq?.hasSignal, true)
          }),
        ),
      ),
    ))

  test("main push skips self and staging-promoted runs, caps scan at 5 qualifying runs, and enforces attempt rules", () =>
    Effect.runPromise(
      checkProperty("main-push-cap-and-attempts", [1], () =>
        withTempDir("norn-cap-", dir =>
          Effect.gen(function* () {
            const zip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
            const runs: Record<string, unknown>[] = [makeRun({ id: 600, head_sha: HEAD_SHA })]
            const artifactsByRun: Record<number, { readonly artifacts: readonly Record<string, unknown>[] }> = {}
            for (let i = 1; i <= 7; i += 1) {
              const runId = 600 - i
              const sha = String(i + 2).repeat(40).slice(0, 40)
              runs.push(makeRun({ id: runId, head_sha: sha }))
              artifactsByRun[runId] = { artifacts: [] }
            }
            const run6Sha = "8".repeat(40)
            const artOn6 = makeArtifact(zip, {
              id: 806,
              name: "proof-verdicts-verus-1",
              workflow_run: { id: 594, head_sha: run6Sha, head_branch: "main" },
            })
            artifactsByRun[594] = { artifacts: [artOn6] }
            const blobUrl = "https://blob.example.test/cap.zip"

            const { fetchFn: fetchCap, requests: capRequests } = createMockFetch({
              runs,
              artifactsByRun,
              redirects: { [String(artOn6.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const destCap = join(dir, "cap-miss")
            const capRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "push",
              ref: "refs/heads/main",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              dest: destCap,
              token: "tok",
              fetchFn: fetchCap,
              log: () => {},
            })
            assert.equal(capRes.hit, false)
            assert.equal(existsSync(destCap), false)
            const artifactQueries = capRequests.filter(r => r.url.includes("/artifacts?"))
            assert.equal(artifactQueries.length, MAX_QUALIFYING_RUNS)
            assert.equal(artifactQueries.some(r => r.url.includes("/runs/594/")), false)

            const run5Sha = "7".repeat(40)
            const artOn5 = makeArtifact(zip, {
              id: 805,
              name: "proof-verdicts-verus-1",
              workflow_run: { id: 595, head_sha: run5Sha, head_branch: "main" },
            })
            const { fetchFn: fetchFifth } = createMockFetch({
              runs,
              artifactsByRun: { ...artifactsByRun, 595: { artifacts: [artOn5] } },
              redirects: { [String(artOn5.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const destFifth = join(dir, "cap-hit-5")
            const fifthRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "push",
              ref: "refs/heads/main",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              dest: destFifth,
              token: "tok",
              fetchFn: fetchFifth,
              log: () => {},
            })
            assert.equal(fifthRes.hit, true)
            assert.equal(fifthRes.runId, 595)

            const zip2 = buildZip([{ name: `${KEY_B}.json`, data: verdictJson(KEY_B, "a2") }])
            const art1 = makeArtifact(zip, { id: 911, name: "proof-verdicts-verus-1" })
            const art2 = makeArtifact(zip2, { id: 912, name: "proof-verdicts-verus-2" })
            const art3 = makeArtifact(zip, { id: 913, name: "proof-verdicts-verus-3" })
            const blob2 = "https://blob.example.test/a2.zip"

            const { fetchFn: fetchAttempt } = createMockFetch({
              runs: [makeRun({ id: 500, run_attempt: 2 })],
              artifactsByRun: { 500: { artifacts: [art1, art2, art3] } },
              redirects: { [String(art2.archive_download_url)]: { status: 302, location: blob2 } },
              blobs: { [blob2]: zip2 },
            })
            const destAttempt = join(dir, "attempt-2")
            const attemptRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/1/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest: destAttempt,
              token: "tok",
              fetchFn: fetchAttempt,
              log: () => {},
            })
            assert.equal(attemptRes.hit, true)
            assert.equal(attemptRes.attempt, 2)
            assert.deepEqual(readdirSync(destAttempt), [`${KEY_B}.json`])

            const { fetchFn: fetchOver } = createMockFetch({
              runs: [makeRun({ id: 500, run_attempt: 2 })],
              artifactsByRun: { 500: { artifacts: [art3] } },
            })
            const overRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/1/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest: join(dir, "over"),
              token: "tok",
              fetchFn: fetchOver,
              log: () => {},
            })
            assert.equal(overRes.hit, false)

            const art2Dup = makeArtifact(zip2, { id: 914, name: "proof-verdicts-verus-2" })
            const { fetchFn: fetchDup } = createMockFetch({
              runs: [makeRun({ id: 500, run_attempt: 2 })],
              artifactsByRun: { 500: { artifacts: [art1, art2, art2Dup] } },
            })
            const dupRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/1/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest: join(dir, "dup"),
              token: "tok",
              fetchFn: fetchDup,
              log: () => {},
            })
            assert.equal(dupRes.hit, false)
          }),
        ),
      ),
    ))

  test("refuses off-prefix archive_download_url without sending Authorization, plus digest/gate/redirect/cap/timeout rejections", () => {
    const validZip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
    const alteredZip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A, "other") }])

    const offPrefixUrls = [
      "https://other.example.test/repos/norn-org/norn/actions/artifacts/900/zip",
      "https://api.github.com/repos/other/repo/actions/artifacts/900/zip",
      "https://api.github.com/repos/norn-org/norn/actions/artifacts/../../../other/zip",
      "http://api.github.com/repos/norn-org/norn/actions/artifacts/900/zip",
    ]

    return Effect.runPromise(
      checkProperty("download-prefix-and-rejections", offPrefixUrls, badUrl =>
        withTempDir("norn-reject-", dir =>
          Effect.gen(function* () {
            assert.equal(isAllowedDownloadUrl(badUrl, "https://api.github.com", REPO), false)
            const badArt = makeArtifact(validZip, { id: 901, archive_download_url: badUrl })
            const { fetchFn, requests } = createMockFetch({
              runs: [makeRun()],
              artifactsByRun: { 500: { artifacts: [badArt] } },
            })
            const dest = join(dir, "off-prefix")
            const res = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/4/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest,
              token: "secret-token",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.equal(existsSync(dest), false)
            assert.equal(requests.some(r => r.url === badUrl), false)

            const digestArt = makeArtifact(validZip, { id: 930 })
            const digestBlob = "https://blob.example.test/altered.zip"
            const { fetchFn: fetchDigest } = createMockFetch({
              runs: [makeRun()],
              artifactsByRun: { 500: { artifacts: [digestArt] } },
              redirects: { [String(digestArt.archive_download_url)]: { status: 302, location: digestBlob } },
              blobs: { [digestBlob]: alteredZip },
            })
            assert.equal(
              (
                yield* fetchFromMain({
                  kind: "verus",
                  repo: REPO,
                  event: "pull_request",
                  ref: "refs/pull/4/merge",
                  headSha: HEAD_SHA,
                  baseSha: BASE_SHA,
                  headRepo: REPO,
                  dest: join(dir, "digest"),
                  token: "tok",
                  fetchFn: fetchDigest,
                  log: () => {},
                })
              ).hit,
              false,
            )

            const gateBin = new Uint8Array([1, 2, 3])
            const badGateZip = buildZip([
              { name: "manifest.json", data: JSON.stringify({ schema: 1, key: `Linux-X64-1.100.0-${KEY_B}`, sha256: sha256(gateBin) }) },
              { name: "norn-gate", data: gateBin },
            ])
            const badGateArt = makeArtifact(badGateZip, { id: 933, name: "main-norn-gate-1" })
            const gateBlob = "https://blob.example.test/gate-bad.zip"
            const { fetchFn: fetchBadGate } = createMockFetch({
              runs: [makeRun()],
              artifactsByRun: { 500: { artifacts: [badGateArt] } },
              redirects: { [String(badGateArt.archive_download_url)]: { status: 302, location: gateBlob } },
              blobs: { [gateBlob]: badGateZip },
            })
            assert.equal(
              (
                yield* fetchFromMain({
                  kind: "gate",
                  repo: REPO,
                  event: "pull_request",
                  ref: "refs/pull/4/merge",
                  headSha: HEAD_SHA,
                  baseSha: BASE_SHA,
                  headRepo: REPO,
                  gateKey: `Linux-X64-1.100.0-${KEY_A}`,
                  dest: join(dir, "bad-gate"),
                  token: "tok",
                  fetchFn: fetchBadGate,
                  log: () => {},
                })
              ).hit,
              false,
            )

            const httpRedirArt = makeArtifact(validZip, { id: 935 })
            const { fetchFn: fetchHttpRedir } = createMockFetch({
              runs: [makeRun()],
              artifactsByRun: { 500: { artifacts: [httpRedirArt] } },
              redirects: { [String(httpRedirArt.archive_download_url)]: { status: 302, location: "http://blob.example.test/a.zip" } },
            })
            assert.equal(
              (
                yield* fetchFromMain({
                  kind: "verus",
                  repo: REPO,
                  event: "pull_request",
                  ref: "refs/pull/4/merge",
                  headSha: HEAD_SHA,
                  baseSha: BASE_SHA,
                  headRepo: REPO,
                  dest: join(dir, "http-redir"),
                  token: "tok",
                  fetchFn: fetchHttpRedir,
                  log: () => {},
                })
              ).hit,
              false,
            )

            const capArt = makeArtifact(validZip, { id: 936 })
            const capBlob = "https://blob.example.test/big.zip"
            const stream = new ReadableStream<Uint8Array>({
              start(controller) {
                controller.enqueue(new Uint8Array(MAX_COMPRESSED_BYTES + 1))
                controller.close()
              },
            })
            const { fetchFn: fetchTooBig } = createMockFetch({
              runs: [makeRun()],
              artifactsByRun: { 500: { artifacts: [capArt] } },
              redirects: { [String(capArt.archive_download_url)]: { status: 302, location: capBlob } },
              blobs: { [capBlob]: new Response(stream, { status: 200 }) },
            })
            assert.equal(
              (
                yield* fetchFromMain({
                  kind: "verus",
                  repo: REPO,
                  event: "pull_request",
                  ref: "refs/pull/4/merge",
                  headSha: HEAD_SHA,
                  baseSha: BASE_SHA,
                  headRepo: REPO,
                  dest: join(dir, "too-big"),
                  token: "tok",
                  fetchFn: fetchTooBig,
                  log: () => {},
                })
              ).hit,
              false,
            )

            const slowFetch: FetchFn = () =>
              Effect.runPromise(Effect.sleep("5 seconds").pipe(Effect.as(jsonResponse({}))))
            const timeoutRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/4/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest: join(dir, "timeout"),
              token: "tok",
              requestTimeoutMs: 25,
              fetchFn: slowFetch,
              log: () => {},
            })
            assert.equal(timeoutRes.hit, false)
            assert.ok(timeoutRes.reason.includes("timed out"))
          }),
        ),
      ),
    )
  })

  test("fork PRs, workflow_dispatch, schedule, staging pushes run cold with zero API calls, and CLI handles network failure", () => {
    const coldEvents = [
      { event: "pull_request", ref: "refs/pull/10/merge", headRepo: "fork-owner/norn" },
      { event: "workflow_dispatch", ref: "refs/heads/main", headRepo: undefined },
      { event: "schedule", ref: "refs/heads/main", headRepo: undefined },
      { event: "push", ref: "refs/heads/staging", headRepo: undefined },
    ] as const
    return Effect.runPromise(
      checkProperty("cold-events-zero-api", coldEvents, item =>
        withTempDir("norn-cold-", dir =>
          Effect.gen(function* () {
            let called = 0
            const fetchFn: FetchFn = () => {
              called += 1
              return Promise.resolve(jsonResponse({}))
            }
            const res = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: item.event,
              ref: item.ref,
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: item.headRepo,
              dest: join(dir, "dest"),
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.equal(called, 0)

            const failFetch: FetchFn = () => Promise.reject(new Error("connection reset"))
            const outPath = join(dir, "out")
            const code = yield* runCli(
              [
                "fetch",
                "--kind",
                "verus",
                "--repo",
                REPO,
                "--event",
                "pull_request",
                "--ref",
                "refs/pull/2/merge",
                "--head-sha",
                HEAD_SHA,
                "--base-sha",
                BASE_SHA,
                "--head-repo",
                REPO,
                "--dest",
                join(dir, "proof"),
                "--output",
                outPath,
              ],
              { GH_TOKEN: "tok" },
              failFetch,
            )
            assert.equal(code, 0)
            assert.equal(readFileSync(outPath, "utf8"), "hit=false\n")
          }),
        ),
      ),
    )
  })
})

describe("main-artifacts checkCaches", () => {
  test("refuses PR and same-repo head branch caches immediately with zero retry, and scopes fork PR main to merge ref only", () =>
    Effect.runPromise(
      checkProperty("check-caches-scopes-and-immediate-failures", [1], () =>
        Effect.gen(function* () {
          const { fetchFn: listedHit, requests: listedReqs } = createMockFetch({
            cachesByRef: {
              "refs/pull/42/merge": { body: { total_count: 1, actions_caches: [{ id: 1, key: "k" }] } },
            },
          })
          const r1 = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/42/merge",
            prNumber: "42",
            headRef: "feat/a",
            headRepo: REPO,
            token: "tok",
            retryDelayMs: 0,
            fetchFn: listedHit,
            log: () => {},
          })
          assert.equal(r1.ok, false)
          assert.equal(listedReqs.length, 1)

          const { fetchFn: countOnlyHit, requests: countReqs } = createMockFetch({
            cachesByRef: {
              "refs/pull/42/merge": { body: { total_count: 2, actions_caches: [] } },
            },
          })
          const r2 = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/42/merge",
            prNumber: "42",
            headRef: "feat/a",
            headRepo: REPO,
            token: "tok",
            retryDelayMs: 0,
            fetchFn: countOnlyHit,
            log: () => {},
          })
          assert.equal(r2.ok, false)
          assert.equal(countReqs.length, 1)

          const { fetchFn: arrayOnlyHit, requests: arrayOnlyReqs } = createMockFetch({
            cachesByRef: {
              "refs/pull/42/merge": { body: { total_count: 0, actions_caches: [{ id: 3, key: "k3" }] } },
            },
          })
          const r2b = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/42/merge",
            prNumber: "42",
            headRef: "feat/a",
            headRepo: REPO,
            token: "tok",
            retryDelayMs: 0,
            fetchFn: arrayOnlyHit,
            log: () => {},
          })
          assert.equal(r2b.ok, false)
          assert.equal(arrayOnlyReqs.length, 1)

          const { fetchFn: headBranchHit } = createMockFetch({
            cachesByRef: {
              "refs/pull/42/merge": { body: { total_count: 0, actions_caches: [] } },
              "refs/heads/feat/a": { body: { total_count: 1, actions_caches: [{ id: 2, key: "k2" }] } },
            },
          })
          const r3 = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/42/merge",
            prNumber: "42",
            headRef: "feat/a",
            headRepo: REPO,
            token: "tok",
            retryDelayMs: 0,
            fetchFn: headBranchHit,
            log: () => {},
          })
          assert.equal(r3.ok, false)

          const { fetchFn: forkMainFetch, requests: forkMainReqs } = createMockFetch({
            cachesByRef: {
              "refs/pull/99/merge": { body: { total_count: 0, actions_caches: [] } },
              "refs/heads/main": { body: { total_count: 50, actions_caches: [{ id: 1 }] } },
            },
          })
          const rFork = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/99/merge",
            prNumber: "99",
            headRef: "main",
            headRepo: "external-fork/norn",
            token: "tok",
            retryDelayMs: 0,
            fetchFn: forkMainFetch,
            log: () => {},
          })
          assert.equal(rFork.ok, true)
          assert.deepEqual(rFork.checkedRefs, ["refs/pull/99/merge"])
          assert.equal(forkMainReqs.length, 1)
          assert.equal(forkMainReqs.some(r => r.url.includes("refs%2Fheads%2Fmain")), false)

          for (const writerRef of ["refs/heads/main", "refs/heads/staging"]) {
            const writerRes = yield* checkCaches({
              repo: REPO,
              event: "push",
              ref: writerRef,
              token: "tok",
              retryDelayMs: 0,
              fetchFn: listedHit,
              log: () => {},
            })
            assert.equal(writerRes.ok, true)
            assert.deepEqual(writerRes.checkedRefs, [])
          }

          const sameRepoMain = resolveCacheCheckRefs({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/7/merge",
            prNumber: "7",
            headRef: "main",
            headRepo: REPO,
          })
          assert.equal(sameRepoMain.ok, true)
          if (sameRepoMain.ok) {
            assert.deepEqual(sameRepoMain.refs, ["refs/pull/7/merge"])
          }
        }),
      ),
    ))

  test("retries 5xx, network errors, and timeouts up to 3 attempts, fails immediately on 4xx or missing token", () =>
    Effect.runPromise(
      checkProperty("check-caches-retry-and-fail-closed", [1], () =>
        Effect.gen(function* () {
          const { fetchFn: recover5xx, requests: recoverReqs } = createMockFetch({
            cachesSequenceByRef: {
              "refs/pull/12/merge": [
                { status: 503, body: { message: "unavailable" } },
                { status: 200, body: { total_count: 0, actions_caches: [] } },
              ],
            },
          })
          const rRecover = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/12/merge",
            prNumber: "12",
            headRef: "main",
            headRepo: "fork/norn",
            token: "tok",
            retryDelayMs: 0,
            fetchFn: recover5xx,
            log: () => {},
          })
          assert.equal(rRecover.ok, true)
          assert.equal(recoverReqs.length, 2)

          const { fetchFn: persist5xx, requests: persistReqs } = createMockFetch({
            cachesByRef: {
              "refs/pull/12/merge": { status: 502, body: { message: "bad gateway" } },
            },
          })
          const rPersist = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/12/merge",
            prNumber: "12",
            headRef: "main",
            headRepo: "fork/norn",
            token: "tok",
            retryDelayMs: 0,
            fetchFn: persist5xx,
            log: () => {},
          })
          assert.equal(rPersist.ok, false)
          assert.equal(persistReqs.length, MAX_CHECK_CACHES_ATTEMPTS)

          const { fetchFn: http403, requests: reqs403 } = createMockFetch({
            cachesByRef: {
              "refs/pull/12/merge": { status: 403, body: { message: "forbidden" } },
            },
          })
          const r403 = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/12/merge",
            prNumber: "12",
            headRef: "main",
            headRepo: "fork/norn",
            token: "tok",
            retryDelayMs: 0,
            fetchFn: http403,
            log: () => {},
          })
          assert.equal(r403.ok, false)
          assert.equal(reqs403.length, 1)

          let timeoutCalls = 0
          const slowFetch: FetchFn = () => {
            timeoutCalls += 1
            return Effect.runPromise(Effect.sleep("5 seconds").pipe(Effect.as(jsonResponse({}))))
          }
          const rTimeout = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/12/merge",
            prNumber: "12",
            headRef: "main",
            headRepo: "fork/norn",
            token: "tok",
            requestTimeoutMs: 20,
            retryDelayMs: 0,
            fetchFn: slowFetch,
            log: () => {},
          })
          assert.equal(rTimeout.ok, false)
          assert.equal(timeoutCalls, MAX_CHECK_CACHES_ATTEMPTS)

          const { fetchFn: badShape } = createMockFetch({
            cachesByRef: {
              "refs/pull/12/merge": { status: 200, body: { unexpected: true } },
            },
          })
          const rBadShape = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/12/merge",
            prNumber: "12",
            headRef: "main",
            headRepo: "fork/norn",
            token: "tok",
            retryDelayMs: 0,
            fetchFn: badShape,
            log: () => {},
          })
          assert.equal(rBadShape.ok, false)

          const code = yield* runCli(
            [
              "check-caches",
              "--repo",
              REPO,
              "--event",
              "pull_request",
              "--ref",
              "refs/pull/12/merge",
              "--pr-number",
              "12",
              "--head-ref",
              "feat/x",
              "--head-repo",
              REPO,
            ],
            {},
            http403,
          )
          assert.equal(code, 1)
        }),
      ),
    ))
})

describe("workflow wiring for main artifacts and pull_request caches", () => {
  test("every pull_request workflow disables setup-bun cache and ci.yml wires env vars, Effect deps, and main artifacts cleanly", () =>
    Effect.runPromise(
      checkProperty("workflow-wiring-invariants", [1], () =>
        Effect.sync(() => {
          const workflowsDir = join(REPO_ROOT, ".github/workflows")
          const workflowFiles = readdirSync(workflowsDir)
            .filter(name => name.endsWith(".yml") || name.endsWith(".yaml"))
            .sort()

          let prWorkflowCount = 0
          for (const file of workflowFiles) {
            const raw = readFileSync(join(workflowsDir, file), "utf8")
            const parsed = Bun.YAML.parse(raw) as {
              readonly on?: unknown
              readonly jobs?: Record<
                string,
                {
                  readonly needs?: string | readonly string[]
                  readonly env?: Record<string, unknown>
                  readonly steps?: readonly Record<string, unknown>[]
                }
              >
            }
            if (!triggersOnPullRequest(parsed.on)) continue
            prWorkflowCount += 1
            for (const [jobId, job] of Object.entries(parsed.jobs ?? {})) {
              for (const step of job.steps ?? []) {
                if (typeof step.uses === "string" && step.uses.startsWith("oven-sh/setup-bun@")) {
                  const stepWith = (step.with ?? {}) as Record<string, unknown>
                  assert.equal(
                    stepWith["no-cache"],
                    true,
                    `${file}:${jobId} setup-bun must set no-cache: true`,
                  )
                }
              }
            }
          }
          assert.ok(prWorkflowCount >= 3, `expected at least 3 pull_request workflows, found ${prWorkflowCount}`)

          const ciRaw = readFileSync(join(workflowsDir, "ci.yml"), "utf8")
          const ci = Bun.YAML.parse(ciRaw) as {
            readonly jobs: Record<
              string,
              {
                readonly needs?: string | readonly string[]
                readonly env?: Record<string, unknown>
                readonly steps?: readonly Record<string, unknown>[]
              }
            >
          }

          let mainArtifactsSteps = 0
          for (const [jobId, job] of Object.entries(ci.jobs)) {
            assert.equal(job.env?.GH_TOKEN, undefined, `${jobId} must not expose GH_TOKEN at job level`)
            const steps = job.steps ?? []
            let usesMainArtifacts = false
            for (const step of steps) {
              if (typeof step.uses === "string" && step.uses.startsWith("actions/cache")) {
                const stepWith = (step.with ?? {}) as Record<string, unknown>
                const key = String(stepWith.key ?? "")
                assert.equal(key.startsWith("norn-gate-"), false, `${jobId} must not use norn-gate cache`)
                assert.equal(key.startsWith("docs-gate-"), false, `${jobId} must not use docs-gate cache`)
                assert.equal(key.startsWith("norn-proofs-"), false, `${jobId} must not use norn-proofs cache`)
              }
              if (typeof step.run === "string" && step.run.includes("main-artifacts.ts")) {
                usesMainArtifacts = true
                mainArtifactsSteps += 1
                assert.equal(
                  step.run.includes("${{"),
                  false,
                  `${jobId} step calling main-artifacts.ts must pass expressions via env:, never interpolate in run:`,
                )
              }
            }
            if (usesMainArtifacts) {
              const installsEffect = steps.some(
                step =>
                  step["working-directory"] === "tools/norn-ts" &&
                  String(step.run ?? "").includes("bun install --frozen-lockfile"),
              )
              assert.equal(installsEffect, true, `ci.yml:${jobId} must install tools/norn-ts Effect dependencies`)
            }
          }

          assert.ok(mainArtifactsSteps >= 7, `expected at least 7 main-artifacts.ts steps, found ${mainArtifactsSteps}`)

          const ciCheckout = (ci.jobs.ci?.steps ?? []).find(
            step => typeof step.uses === "string" && step.uses.startsWith("actions/checkout@"),
          )
          const sparse = String(((ciCheckout?.with ?? {}) as Record<string, unknown>)["sparse-checkout"] ?? "")
          assert.ok(sparse.includes("scripts/ci"), "ci job sparse-checkout must include scripts/ci")
          assert.ok(sparse.includes("tools/norn-ts"), "ci job sparse-checkout must include tools/norn-ts")

          const testNeeds = ci.jobs.test?.needs
          const needsList = Array.isArray(testNeeds) ? testNeeds : typeof testNeeds === "string" ? [testNeeds] : []
          assert.deepEqual(needsList, ["plan"])
        }),
      ),
    ))
})
