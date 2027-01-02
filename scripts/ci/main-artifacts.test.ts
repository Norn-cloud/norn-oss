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
  runCapture,
  statSync,
  withTempDir,
  writeFileSync,
} from "./lib/runtime.ts"
import {
  GATE_KEY_VERSION,
  LEAN_KEY_FILES,
  LEAN_KEY_VERSION,
  MAX_CHECK_CACHES_ATTEMPTS,
  MAX_COMPRESSED_BYTES,
  MAX_QUALIFYING_RUNS,
  MAX_SCANNED_MAIN_RUNS,
  MAX_VERDICT_ENTRIES,
  MAX_VERDICT_UNCOMPRESSED_BYTES,
  checkCaches,
  computeGateKey,
  computeLeanKey,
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
  stageLean,
  type FetchFn,
} from "./main-artifacts.ts"
import { CONTROL_SUITES, CONTROL_SUITE_NAMES } from "./runtime-controls.ts"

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
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-api/src/runtime/disclosure.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-cell-rivet/src/access.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-cell-rivet/src/disclosure_cache.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-cell-rivet/src/search_actor.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/actor.rs -> crates/norn-cell-rivet/src/search_follow.rs",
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
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/disclosure.rs -> crates/norn-cell/src/disclosure/tally.rs",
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
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/preflight.rs -> crates/norn-kernel/src/action_commit/resolve.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/publication.rs -> crates/norn-cell/src/host.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/publication.rs -> crates/norn-kernel/src/action_commit/v2_commit.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/publication.rs -> crates/norn-kernel/src/action_commit/v2_exec.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/sources.rs -> crates/norn-cell/src/host.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/sources.rs -> crates/norn-cell/src/read/objects.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/replay/sources.rs -> crates/norn-kernel/src/action_commit/v2_publication.rs",
  "crates/norn-skeleton-guard/src/assurance/mediation/wiring/search.rs -> crates/norn-cell/src/search/governed.rs",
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

function controlModuleVerdictJson(
  key: string,
  module = "crates/norn-kernel/src/lib.rs",
  overrides: Record<string, unknown> = {},
): string {
  return JSON.stringify({
    schema: 1,
    id: `verus-control:module:${module}`,
    key,
    passed: true,
    payload: {
      kind: "control-module",
      module,
      module_sha256: "d".repeat(64),
      controls: {
        sample_control: {
          law: "sample_law",
          module,
          function: "check_invariant",
          mutant_sha256: "e".repeat(64),
          failure: "postcondition",
        },
      },
    },
    ...overrides,
  })
}

function controlBridgeVerdictJson(
  key: string,
  group: "handoff" | "local_composition" = "handoff",
  name = "evolution_source",
  overrides: Record<string, unknown> = {},
): string {
  return JSON.stringify({
    schema: 1,
    id: `verus-control:${group}:${name}`,
    key,
    passed: true,
    payload: {
      kind: "control-bridge",
      group,
      name,
      bridge: {
        link: "source->check",
        scope: "sampled bridge",
        inputs_sha256: { "verification/engine/bridge.rs": "f".repeat(64) },
        queries: {
          lemma_a: { mode: "proof", statement_sha256: "1".repeat(64) },
        },
        rejected_mutants: {
          mutant_a: { function: "lemma_a", mutant_sha256: "2".repeat(64) },
        },
        assumptions: ["trusted axioms"],
        open_steps: ["none"],
        implementation_correspondence: "structural",
      },
    },
    ...overrides,
  })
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

  test("gate-key matches fixed golden vector under GATE_KEY_VERSION", () =>
    Effect.runPromise(
      checkProperty("gate-key-golden-vector", [1], () =>
        withTempDir("norn-gate-golden-", dir =>
          Effect.gen(function* () {
            mkdirSync(join(dir, "crates/norn-skeleton-guard"), { recursive: true })
            mkdirSync(join(dir, ".cargo"), { recursive: true })
            writeFileSync(
              join(dir, "crates/norn-skeleton-guard/Cargo.toml"),
              '[package]\nname = "norn-skeleton-guard"\n',
            )
            writeFileSync(join(dir, ".cargo/config.toml"), "[build]\njobs = 1\n")

            const actual = yield* computeGateKey({
              root: dir,
              os: "Linux",
              arch: "X64",
              toolchain: "1.100.0",
            })
            assert.equal(
              actual,
              "Linux-X64-1.100.0-5b174c5c2a07b9c73d06a7c23c152bc4868b5ecc3d2de949e2e41dce48974634",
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

            const ctrlProofDir = join(dir, "ctrl-proof")
            const ctrlOutDir = join(dir, "ctrl-out")
            const ctrlReportPath = join(dir, "controls-report.json")
            const keyC = "c".repeat(64)
            mkdirSync(ctrlProofDir, { recursive: true })
            writeFileSync(join(ctrlProofDir, `${KEY_A}.json`), controlModuleVerdictJson(KEY_A))
            writeFileSync(
              join(ctrlProofDir, `${KEY_B}.json`),
              controlBridgeVerdictJson(KEY_B, "handoff", "evolution_source"),
            )
            writeFileSync(
              join(ctrlProofDir, `${keyC}.json`),
              controlBridgeVerdictJson(keyC, "local_composition", "noninterference"),
            )
            writeFileSync(
              ctrlReportPath,
              JSON.stringify({
                units: [
                  { id: "verus-control:module:crates/norn-kernel/src/lib.rs", key: KEY_A },
                  { id: "verus-control:handoff:evolution_source", key: KEY_B },
                  { id: "verus-control:local_composition:noninterference", key: keyC },
                ],
              }),
            )
            const prunedCtrl = yield* pruneVerdicts({
              kind: "controls",
              report: ctrlReportPath,
              proofDir: ctrlProofDir,
              outDir: ctrlOutDir,
            })
            assert.deepEqual(prunedCtrl.keys, [KEY_A, KEY_B, keyC])
            assert.deepEqual(readdirSync(ctrlOutDir).sort(), [`${KEY_A}.json`, `${KEY_B}.json`, `${keyC}.json`])

            const badCtrlRes = yield* Effect.result(
              pruneVerdicts({ kind: "controls", report: reportPath, proofDir, outDir: ctrlOutDir }),
            )
            assert.equal(Result.isFailure(badCtrlRes), true)

            const unexpectedPayloadRes = yield* Effect.result(
              pruneVerdicts({ kind: "verus", report: ctrlReportPath, proofDir: ctrlProofDir, outDir: prunedDir }),
            )
            assert.equal(Result.isFailure(unexpectedPayloadRes), true)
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
  test("happy paths for verus, spock, controls, and gate on same-repo PR", () =>
    Effect.runPromise(
      checkProperty("fetch-happy-paths", ["verus", "spock", "controls", "gate"] as const, kind =>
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
                : kind === "controls"
                  ? buildZip([
                      { name: `${KEY_A}.json`, data: controlModuleVerdictJson(KEY_A), dataDescriptor: true },
                      {
                        name: `${KEY_B}.json`,
                        data: controlBridgeVerdictJson(KEY_B, "local_composition", "noninterference"),
                        dataDescriptor: true,
                      },
                    ])
                  : buildZip([
                      { name: `${KEY_A}.json`, data: verdictJson(KEY_A, `${kind}::u1`), dataDescriptor: true },
                      { name: `${KEY_B}.json`, data: verdictJson(KEY_B, `${kind}::u2`), dataDescriptor: true },
                    ])
            const prefix =
              kind === "verus"
                ? "proof-verdicts-verus"
                : kind === "spock"
                  ? "proof-verdicts-spock"
                  : kind === "controls"
                    ? "proof-verdicts-controls"
                    : "main-norn-gate"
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

  test("main push skips self and staging-promoted runs without consuming the 5-run artifact cap, enforces hard scan cap, and enforces attempt rules", () =>
    Effect.runPromise(
      checkProperty("main-push-cap-and-attempts", [1], () =>
        withTempDir("norn-cap-", dir =>
          Effect.gen(function* () {
            const zip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
            const blobUrl = "https://blob.example.test/cap.zip"

            const promotedRuns: Record<string, unknown>[] = [makeRun({ id: 600, head_sha: HEAD_SHA })]
            const promotedArtifacts: Record<number, { readonly artifacts: readonly Record<string, unknown>[] }> = {}
            for (let i = 1; i <= 7; i += 1) {
              const runId = 600 - i
              const sha = hexKeyFromSeed(300 + i).slice(0, 40)
              promotedRuns.push(makeRun({ id: runId, head_sha: sha }))
              promotedArtifacts[runId] = { artifacts: [] }
            }
            const realRunSha = hexKeyFromSeed(308).slice(0, 40)
            promotedRuns.push(makeRun({ id: 592, head_sha: realRunSha }))
            const artAfterPromoted = makeArtifact(zip, {
              id: 808,
              name: "proof-verdicts-verus-1",
              workflow_run: { id: 592, head_sha: realRunSha, head_branch: "main" },
            })
            promotedArtifacts[592] = { artifacts: [artAfterPromoted] }

            const { fetchFn: fetchPromoted } = createMockFetch({
              runs: promotedRuns,
              artifactsByRun: promotedArtifacts,
              redirects: { [String(artAfterPromoted.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const destPromoted = join(dir, "promoted-hit")
            const promotedRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "push",
              ref: "refs/heads/main",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              dest: destPromoted,
              token: "tok",
              fetchFn: fetchPromoted,
              log: () => {},
            })
            assert.equal(promotedRes.hit, true)
            assert.equal(promotedRes.runId, 592)

            const runs: Record<string, unknown>[] = [
              makeRun({ id: 600, head_sha: HEAD_SHA }),
              makeRun({ id: 599, head_sha: hexKeyFromSeed(401).slice(0, 40) }),
              makeRun({ id: 598, head_sha: hexKeyFromSeed(402).slice(0, 40) }),
            ]
            const artifactsByRun: Record<number, { readonly artifacts: readonly Record<string, unknown>[] }> = {
              599: { artifacts: [] },
              598: { artifacts: [] },
            }
            for (let i = 1; i <= 7; i += 1) {
              const runId = 598 - i
              const sha = hexKeyFromSeed(410 + i).slice(0, 40)
              runs.push(makeRun({ id: runId, head_sha: sha }))
              artifactsByRun[runId] = {
                artifacts: [
                  makeArtifact(zip, {
                    id: 750 + i,
                    name: "proof-verdicts-spock-1",
                    workflow_run: { id: runId, head_sha: sha, head_branch: "main" },
                  }),
                ],
              }
            }
            const run6Sha = hexKeyFromSeed(416).slice(0, 40)
            const artOn6 = makeArtifact(zip, {
              id: 806,
              name: "proof-verdicts-verus-1",
              workflow_run: { id: 592, head_sha: run6Sha, head_branch: "main" },
            })
            artifactsByRun[592] = { artifacts: [artOn6] }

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
            assert.equal(artifactQueries.length, 2 + MAX_QUALIFYING_RUNS)
            assert.equal(artifactQueries.some(r => r.url.includes("/runs/592/")), false)

            const run5Sha = hexKeyFromSeed(415).slice(0, 40)
            const artOn5 = makeArtifact(zip, {
              id: 805,
              name: "proof-verdicts-verus-1",
              workflow_run: { id: 593, head_sha: run5Sha, head_branch: "main" },
            })
            const { fetchFn: fetchFifth } = createMockFetch({
              runs,
              artifactsByRun: { ...artifactsByRun, 593: { artifacts: [artOn5] } },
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
            assert.equal(fifthRes.runId, 593)

            const hardCapRuns: Record<string, unknown>[] = []
            const hardCapArtifacts: Record<number, { readonly artifacts: readonly Record<string, unknown>[] }> = {}
            for (let i = 1; i <= MAX_SCANNED_MAIN_RUNS + 2; i += 1) {
              const runId = 1000 - i
              const sha = hexKeyFromSeed(500 + i).slice(0, 40)
              hardCapRuns.push(makeRun({ id: runId, head_sha: sha }))
              hardCapArtifacts[runId] = { artifacts: [] }
            }
            const beyondCapId = 1000 - (MAX_SCANNED_MAIN_RUNS + 1)
            const beyondCapSha = hexKeyFromSeed(500 + MAX_SCANNED_MAIN_RUNS + 1).slice(0, 40)
            const artBeyondCap = makeArtifact(zip, {
              id: 899,
              name: "proof-verdicts-verus-1",
              workflow_run: { id: beyondCapId, head_sha: beyondCapSha, head_branch: "main" },
            })
            hardCapArtifacts[beyondCapId] = { artifacts: [artBeyondCap] }

            const { fetchFn: fetchHardCap, requests: hardCapReqs } = createMockFetch({
              runs: hardCapRuns,
              artifactsByRun: hardCapArtifacts,
              redirects: { [String(artBeyondCap.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const destHardCap = join(dir, "hard-cap-miss")
            const hardCapRes = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "push",
              ref: "refs/heads/main",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              dest: destHardCap,
              token: "tok",
              fetchFn: fetchHardCap,
              log: () => {},
            })
            assert.equal(hardCapRes.hit, false)
            assert.equal(existsSync(destHardCap), false)
            const hardCapQueries = hardCapReqs.filter(r => r.url.includes("/artifacts?"))
            assert.equal(hardCapQueries.length, MAX_SCANNED_MAIN_RUNS)
            assert.equal(hardCapQueries.some(r => r.url.includes(`/runs/${beyondCapId}/`)), false)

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

  test("controls fetch rejects malformed payloads without disturbing existing verdicts", () => {
    const invalidPayloads: readonly (readonly [string, string])[] = [
      ["missing-payload", verdictJson(KEY_A, "verus-control:module:crates/a.rs")],
      ["id-mismatch", controlModuleVerdictJson(KEY_A, "crates/a.rs", { id: "verus-control:module:crates/b.rs" })],
      [
        "bad-bridge-group",
        controlBridgeVerdictJson(KEY_A, "handoff", "evolution_source", {
          payload: { kind: "control-bridge", group: "other", name: "evolution_source", bridge: {} },
        }),
      ],
      [
        "bad-control-digest",
        JSON.stringify({
          schema: 1,
          id: "verus-control:module:crates/a.rs",
          key: KEY_A,
          passed: true,
          payload: {
            kind: "control-module",
            module: "crates/a.rs",
            module_sha256: "not-hex",
            controls: {},
          },
        }),
      ],
    ]
    return Effect.runPromise(
      checkProperty("controls-payload-rejections", invalidPayloads, ([, rawJson]) =>
        withTempDir("norn-ctrl-reject-", dir =>
          Effect.gen(function* () {
            const dest = join(dir, "proof")
            mkdirSync(dest, { recursive: true })
            writeFileSync(join(dest, `${KEY_B}.json`), verdictJson(KEY_B, "crates/existing.rs"))
            const badZip = buildZip([{ name: `${KEY_A}.json`, data: rawJson }])
            const art = makeArtifact(badZip, { id: 940, name: "proof-verdicts-controls-1" })
            const blobUrl = "https://blob.example.test/bad-controls.zip"
            const { fetchFn } = createMockFetch({
              runs: [makeRun()],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: badZip },
            })
            const res = yield* fetchFromMain({
              kind: "controls",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/4/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.deepEqual(readdirSync(dest), [`${KEY_B}.json`])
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

  test("refuses non-ancestor main runs during fetch even with matching artifact metadata and valid digest", () => {
    const cases: readonly (readonly [string, Record<string, unknown>])[] = [
      ["behind", { status: "behind", merge_base_commit: { sha: BASE_SHA }, base_commit: { sha: MAIN_SHA_1 } }],
      ["diverged", { status: "diverged", merge_base_commit: { sha: MAIN_SHA_2 }, base_commit: { sha: MAIN_SHA_1 } }],
      ["wrong-merge-base", { status: "ahead", merge_base_commit: { sha: MAIN_SHA_2 }, base_commit: { sha: MAIN_SHA_1 } }],
      ["wrong-base-commit", { status: "ahead", merge_base_commit: { sha: MAIN_SHA_1 }, base_commit: { sha: MAIN_SHA_2 } }],
    ]
    return Effect.runPromise(
      checkProperty("fetch-ancestry-skip", cases, ([label, comparePayload]) =>
        withTempDir(`norn-ancestry-${label}-`, dir =>
          Effect.gen(function* () {
            const zip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
            const art = makeArtifact(zip, { id: 960 })
            const blobUrl = "https://blob.example.test/non-ancestor.zip"
            const { fetchFn, requests } = createMockFetch({
              runs: [makeRun({ id: 500, head_sha: MAIN_SHA_1 })],
              compares: { [`${MAIN_SHA_1}...${BASE_SHA}`]: comparePayload },
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const dest = join(dir, "non-ancestor")
            const res = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/20/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false, `expected ancestry rejection for ${label}`)
            assert.equal(existsSync(dest), false)
            assert.equal(requests.some(r => r.url.includes("/artifacts")), false)
          }),
        ),
      ),
    )
  })

  test("refuses gate artifact whose binary bytes do not match manifest sha256 even when archive digest matches", () =>
    Effect.runPromise(
      checkProperty("fetch-gate-binary-checksum-mismatch", [false, true] as const, precreateDir =>
        withTempDir("norn-gate-sha-", dir =>
          Effect.gen(function* () {
            const gateKey = `Linux-X64-1.100.0-${KEY_A}`
            const expectedBin = new Uint8Array([0x7f, 0x45, 0x4c, 0x46, 1, 2, 3, 4])
            const tamperedBin = new Uint8Array([0x7f, 0x45, 0x4c, 0x46, 9, 9, 9, 9])
            const zip = buildZip([
              { name: "manifest.json", data: JSON.stringify({ schema: 1, key: gateKey, sha256: sha256(expectedBin) }) },
              { name: "norn-gate", data: tamperedBin },
            ])
            const art = makeArtifact(zip, { id: 961, name: "main-norn-gate-1" })
            const blobUrl = "https://blob.example.test/gate-tampered.zip"
            const { fetchFn } = createMockFetch({
              runs: [makeRun({ id: 500, head_sha: MAIN_SHA_1 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const outDir = join(dir, "gate-out")
            const dest = join(outDir, "norn-gate")
            if (precreateDir) {
              mkdirSync(outDir, { recursive: true })
            }
            const res = yield* fetchFromMain({
              kind: "gate",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/21/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              gateKey,
              dest,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.ok(res.reason.includes("Gate binary digest does not match manifest"))
            assert.equal(existsSync(dest), false)
            if (precreateDir) {
              assert.deepEqual(readdirSync(outDir), [])
            } else {
              assert.equal(existsSync(outDir), false)
            }
          }),
        ),
      ),
    ))

  test("refuses artifact belonging to a different workflow run id", () =>
    Effect.runPromise(
      checkProperty("fetch-artifact-other-run", [499, 501, 9999] as const, foreignRunId =>
        withTempDir("norn-other-run-", dir =>
          Effect.gen(function* () {
            const zip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
            const art = makeArtifact(zip, {
              id: 962,
              workflow_run: { id: foreignRunId, head_sha: MAIN_SHA_1, head_branch: "main" },
            })
            const blobUrl = "https://blob.example.test/other-run.zip"
            const { fetchFn, requests } = createMockFetch({
              runs: [makeRun({ id: 500, head_sha: MAIN_SHA_1 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const dest = join(dir, "other-run")
            const res = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/22/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.equal(res.reason, "artifact workflow_run metadata mismatch")
            assert.equal(existsSync(dest), false)
            assert.equal(requests.some(r => r.url === String(art.archive_download_url)), false)
          }),
        ),
      ),
    ))

  test("refuses artifact belonging to a different commit head_sha", () =>
    Effect.runPromise(
      checkProperty("fetch-artifact-other-commit", [MAIN_SHA_2, HEAD_SHA, BASE_SHA] as const, foreignSha =>
        withTempDir("norn-other-sha-", dir =>
          Effect.gen(function* () {
            const zip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
            const art = makeArtifact(zip, {
              id: 963,
              workflow_run: { id: 500, head_sha: foreignSha, head_branch: "main" },
            })
            const blobUrl = "https://blob.example.test/other-sha.zip"
            const { fetchFn, requests } = createMockFetch({
              runs: [makeRun({ id: 500, head_sha: MAIN_SHA_1 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const dest = join(dir, "other-sha")
            const res = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/23/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.equal(res.reason, "artifact workflow_run metadata mismatch")
            assert.equal(existsSync(dest), false)
            assert.equal(requests.some(r => r.url === String(art.archive_download_url)), false)
          }),
        ),
      ),
    ))

  test("refuses artifact belonging to a non-main workflow_run head_branch", () =>
    Effect.runPromise(
      checkProperty("fetch-artifact-other-branch", ["staging", "ci/other", undefined] as const, foreignBranch =>
        withTempDir("norn-other-branch-", dir =>
          Effect.gen(function* () {
            const zip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
            const art = makeArtifact(zip, {
              id: 965,
              workflow_run: { id: 500, head_sha: MAIN_SHA_1, head_branch: foreignBranch },
            })
            const blobUrl = "https://blob.example.test/other-branch.zip"
            const { fetchFn, requests } = createMockFetch({
              runs: [makeRun({ id: 500, head_sha: MAIN_SHA_1 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const dest = join(dir, "other-branch")
            const res = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/25/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.equal(res.reason, "artifact workflow_run metadata mismatch")
            assert.equal(existsSync(dest), false)
            assert.equal(requests.some(r => r.url === String(art.archive_download_url)), false)
          }),
        ),
      ),
    ))

  test("refuses expired artifacts even with matching metadata and valid zip", () =>
    Effect.runPromise(
      checkProperty("fetch-expired-artifact", [true, undefined] as const, expiredValue =>
        withTempDir("norn-expired-", dir =>
          Effect.gen(function* () {
            const zip = buildZip([{ name: `${KEY_A}.json`, data: verdictJson(KEY_A) }])
            const art = makeArtifact(zip, { id: 964, expired: expiredValue })
            const blobUrl = "https://blob.example.test/expired.zip"
            const { fetchFn, requests } = createMockFetch({
              runs: [makeRun({ id: 500, head_sha: MAIN_SHA_1 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: zip },
            })
            const dest = join(dir, "expired")
            const res = yield* fetchFromMain({
              kind: "verus",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/24/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              dest,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, false)
            assert.equal(existsSync(dest), false)
            assert.equal(requests.some(r => r.url === String(art.archive_download_url)), false)
          }),
        ),
      ),
    ))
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

  test("reports rate limit guidance on 403 and 429 while still failing closed on other error statuses", () =>
    Effect.runPromise(
      checkProperty("check-caches-rate-limit-guidance", [403, 429, 401, 404, 502] as const, status =>
        Effect.gen(function* () {
          const logs: string[] = []
          const { fetchFn, requests } = createMockFetch({
            cachesByRef: {
              "refs/pull/12/merge": { status, body: { message: `status-${status}` } },
            },
          })
          const res = yield* checkCaches({
            repo: REPO,
            event: "pull_request",
            ref: "refs/pull/12/merge",
            prNumber: "12",
            headRef: "main",
            headRepo: "fork/norn",
            token: "tok",
            retryDelayMs: 0,
            fetchFn,
            log: line => {
              logs.push(line)
            },
          })
          assert.equal(res.ok, false)
          if (status === 403) {
            const expected =
              "caches API returned status 403 for refs/pull/12/merge (rate limit or missing permission (actions: read); re-run this job once)"
            assert.equal(requests.length, 1)
            assert.equal(res.reason, expected)
            assert.ok(logs.some(line => line.includes(expected)))
          } else if (status === 429) {
            const expected =
              "caches API returned status 429 for refs/pull/12/merge (rate limit, re-run this job)"
            assert.equal(requests.length, 1)
            assert.equal(res.reason, expected)
            assert.ok(logs.some(line => line.includes(expected)))
          } else if (status >= 500) {
            assert.equal(requests.length, MAX_CHECK_CACHES_ATTEMPTS)
            assert.equal(res.reason, `caches API returned status ${status} for refs/pull/12/merge`)
          } else {
            assert.equal(requests.length, 1)
            assert.equal(res.reason, `caches API returned status ${status} for refs/pull/12/merge`)
          }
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
          let exactToolsBunSteps = 0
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
            const isExactTools = file === "exact-tools.yml"
            if (!triggersOnPullRequest(parsed.on) && !isExactTools) continue
            if (triggersOnPullRequest(parsed.on)) {
              prWorkflowCount += 1
            }
            for (const [jobId, job] of Object.entries(parsed.jobs ?? {})) {
              for (const step of job.steps ?? []) {
                if (typeof step.uses === "string" && step.uses.startsWith("oven-sh/setup-bun@")) {
                  if (isExactTools) {
                    exactToolsBunSteps += 1
                  }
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
          assert.ok(exactToolsBunSteps >= 1, "exact-tools.yml must define a setup-bun step locked to no-cache: true")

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

          assert.ok(mainArtifactsSteps >= 14, `expected at least 14 main-artifacts.ts steps, found ${mainArtifactsSteps}`)

          const verusSteps = ci.jobs.proofs?.steps ?? []
          assert.equal(
            verusSteps.some(
              step => typeof step.run === "string" && step.run.includes("main-artifacts.ts fetch") && step.run.includes("--kind controls"),
            ),
            true,
            "ci.yml:proofs must fetch controls verdicts via main-artifacts.ts --kind controls",
          )
          assert.equal(
            verusSteps.some(
              step =>
                typeof step.run === "string" &&
                step.run.includes("main-artifacts.ts prune-verdicts") &&
                step.run.includes("--kind controls"),
            ),
            true,
            "ci.yml:proofs must prune controls verdicts via main-artifacts.ts prune-verdicts --kind controls",
          )
          assert.equal(
            verusSteps.some(
              step =>
                typeof step.uses === "string" &&
                step.uses.startsWith("actions/upload-artifact@") &&
                String(((step.with ?? {}) as Record<string, unknown>).name ?? "") ===
                  "proof-verdicts-controls-${{ github.run_attempt }}",
            ),
            true,
            "ci.yml:proofs must upload proof-verdicts-controls-${{ github.run_attempt }}",
          )
          assert.equal(
            ciRaw.includes("norn-proofs-controls-"),
            false,
            "ci.yml must not use any norn-proofs-controls-* Actions cache",
          )

          const ciCheckout = (ci.jobs.ci?.steps ?? []).find(
            step => typeof step.uses === "string" && step.uses.startsWith("actions/checkout@"),
          )
          assert.deepEqual(ciCheckout?.with, { "persist-credentials": false }, "ci job must check out every test it accounts for")
          const reportStep = (ci.jobs.ci?.steps ?? []).find(step => step.run === 'bun scripts/ci/test-report.ts "$RUNNER_TEMP/tests"')
          assert.ok(reportStep, "ci job must fail when a selected test did not run")
          assert.equal(reportStep["continue-on-error"], undefined)
          assert.equal(
            reportStep.if,
            "${{ !cancelled() && needs.plan.result == 'success' && needs.plan.outputs.promoted_run_id == '' && (github.event_name != 'pull_request' || !github.event.pull_request.draft) }}",
          )

          const controlSteps = ci.jobs.runtime_controls?.steps ?? []
          const reuseControls = controlSteps.find(step => String(step.run ?? "").includes("--kind runtime-controls"))
          assert.equal(reuseControls?.if, "${{ github.event_name == 'pull_request' }}", "only pull requests may reuse runtime controls")
          const selectControls = controlSteps.find(step => step.id === "suites")
          assert.equal(reuseControls?.id, "reuse")
          assert.deepEqual(selectControls?.env, { REUSED: "${{ steps.reuse.outputs.hit }}" })
          assert(String(selectControls?.run).includes('[[ $REUSED == true ]] || rm -rf -- "$RUNNER_TEMP/control-reports"\n'))
          assert.equal(controlSteps.some(step => String(step.uses ?? "").startsWith("actions/cache")), false)
          const stageSteps = controlSteps.filter(step => JSON.stringify(step).includes("proof-verdicts-runtime-controls"))
          assert.equal(stageSteps.length, 2)
          for (const step of stageSteps) {
            assert.equal(step.if, "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}")
          }
          const countStep = controlSteps.find(step => step.name === "Require every planted fault")
          assert.ok(countStep)
          assert.equal(countStep.if, undefined)
          const comparison = String(countStep.run)
          assert.deepEqual(
            /^for section in (.+); do$/m.exec(comparison)?.[1]?.split(" ").sort(),
            CONTROL_SUITE_NAMES.map(suite => CONTROL_SUITES[suite].section as string).sort(),
          )
          assert(comparison.startsWith("set -euo pipefail\n"))
          assert.equal(
            comparison.slice(comparison.indexOf("; do\n") + 5),
            [
              '  jq -e --arg section "$section" --slurpfile faults "$GITHUB_WORKSPACE/verification/engine/runtime-faults.json" \'',
              "    (.[$section].rejected_mutants | keys) == ($faults[0].groups[$section] | [.faults, .probes, .examples | values | keys[]] | sort)",
              '  \' "${section//_/-}-controls.json"',
              "done\n",
            ].join("\n"),
          )

          const testNeeds = ci.jobs.test?.needs
          const needsList = Array.isArray(testNeeds) ? testNeeds : typeof testNeeds === "string" ? [testNeeds] : []
          assert.deepEqual(needsList, ["plan"])
        }),
      ),
    ))

  test("a draft runs no heavy job and can never pass the required check", () =>
    Effect.runPromise(
      checkProperty("draft-pull-request-check", [1], () =>
        Effect.sync(() => {
          type Job = { readonly name?: string; readonly if?: string; readonly needs?: string | readonly string[]; readonly "continue-on-error"?: unknown; readonly steps?: readonly Record<string, unknown>[] }
          type Workflow = { readonly on: { readonly pull_request?: unknown }; readonly jobs: Record<string, Job> }
          const workflow = (file: string) =>
            Bun.YAML.parse(readFileSync(join(REPO_ROOT, ".github/workflows", file), "utf8")) as Workflow
          const { on, jobs } = workflow("ci.yml")
          assert.deepEqual(on.pull_request, { types: ["opened", "synchronize", "reopened", "ready_for_review"] })
          assert.equal(jobs["plan"]?.if, "${{ github.event_name != 'pull_request' || !github.event.pull_request.draft }}")
          for (const [id, job] of Object.entries(jobs)) {
            if (id === "plan" || id === "ci") continue
            assert.ok([job.needs ?? []].flat().includes("plan"), `${id} must wait for the plan`)
            const condition = job.if ?? ""
            assert.ok(!condition.includes("always()"), `${id} must not run without a plan`)
            if (id !== "assurance" && id !== "cache") assert.ok(!condition.includes("cancelled()"), `${id} must need a passing plan`)
          }
          assert.equal(jobs["assurance"]?.if, "${{ !cancelled() && needs.plan.result == 'success' && needs.plan.outputs.promoted_run_id == '' }}")
          assert.equal(
            jobs["cache"]?.if?.split("needs.plan.result == 'success' &&").length,
            (jobs["cache"]?.if?.split("||").length ?? 0) + 1,
            "each way to write the cache must need a passing plan",
          )
          const required = jobs["ci"]
          assert.equal(required?.name, "${{ github.event_name == 'workflow_dispatch' && 'ci (started by hand)' || github.event_name == 'pull_request' && github.base_ref != 'main' && 'ci (not against main)' || 'ci' }}", "a run that can compare with anything but main must not report the required check")
          assert.equal(required?.if, "${{ always() }}", "a skipped required check counts as passed")
          const gate = required?.steps?.[0]
          assert.equal(gate?.["if"], undefined)
          assert.equal(gate?.["continue-on-error"], undefined)
          assert.equal(required?.["continue-on-error"], undefined)
          const results = ["PLAN", "NAMES", "CORE", "TEST", "STUDIO", "PROOFS", "RUNTIME_CONTROLS", "ASSURANCE"]
          assert.deepEqual(gate?.["env"], {
            EVENT: "${{ github.event_name }}",
            REF_NAME: "${{ github.ref }}",
            DRAFT: "${{ github.event.pull_request.draft || false }}",
            TARGET: "${{ github.base_ref }}",
            TEST_GROUPS: "${{ needs.plan.outputs.groups }}",
            PROMOTED_RUN_ID: "${{ needs.plan.outputs.promoted_run_id }}",
            STUDIO_CHANGED: "${{ needs.plan.outputs.studio }}",
            ...Object.fromEntries(results.map(name => [name, `\${{ needs.${name.toLowerCase()}.result }}`])),
          })
          const verdict = (draft: boolean, result: string, target = "main") =>
            Bun.spawnSync(["/bin/bash", "-c", String(gate?.["run"])], {
              env: {
                EVENT: "pull_request",
                REF_NAME: "refs/pull/1/merge",
                DRAFT: String(draft),
                TARGET: target,
                TEST_GROUPS: "[]",
                PROMOTED_RUN_ID: "",
                STUDIO_CHANGED: "false",
                ...Object.fromEntries(results.map(name => [name, result])),
              },
            }).exitCode
          assert.equal(verdict(false, "success"), 0)
          assert.equal(verdict(false, "success", "another-branch"), 0)
          assert.equal(verdict(false, "success", "Main"), 1)
          assert.equal(verdict(false, "skipped"), 1)
          assert.equal(verdict(true, "success"), 1)
          assert.equal(verdict(true, "skipped"), 1)
          const performance = workflow("performance.yml")
          assert.deepEqual(performance.on.pull_request, { types: ["labeled", "synchronize", "reopened"] })
          assert.equal(
            performance.jobs["sample"]?.if,
            "${{ github.event_name != 'pull_request' || (contains(github.event.pull_request.labels.*.name, 'run-perf') && (github.event.action != 'labeled' || github.event.label.name == 'run-perf')) }}",
          )
        }),
      ),
    ))

  test("locks ci.yml gate build command and env to GATE_KEY_VERSION", () =>
    Effect.runPromise(
      checkProperty("gate-build-command-key-version-lock", [1], () =>
        Effect.sync(() => {
          assert.equal(
            GATE_KEY_VERSION,
            "norn-gate-key/v1",
            "GATE_KEY_VERSION changed; update this lock alongside the ci.yml gate build command",
          )

          const ciRaw = readFileSync(join(REPO_ROOT, ".github/workflows/ci.yml"), "utf8")
          const ci = Bun.YAML.parse(ciRaw) as {
            readonly env?: Record<string, unknown>
            readonly defaults?: Record<string, unknown>
            readonly jobs: Record<
              string,
              {
                readonly name?: string
                readonly "runs-on"?: string
                readonly env?: Record<string, unknown>
                readonly defaults?: Record<string, unknown>
                readonly steps?: readonly Record<string, unknown>[]
              }
            >
          }

          assert.equal(
            ci.env,
            undefined,
            `ci.yml must not define top-level env under ${GATE_KEY_VERSION} lock; bump GATE_KEY_VERSION and update this test`,
          )
          assert.equal(
            ci.defaults,
            undefined,
            `ci.yml must not define top-level defaults under ${GATE_KEY_VERSION} lock; bump GATE_KEY_VERSION and update this test`,
          )

          const gateJob = ci.jobs.plan
          assert.ok(gateJob, "ci.yml must define jobs.plan")
          assert.equal(gateJob.name, "plan")
          assert.equal(gateJob["runs-on"], "ubuntu-24.04")
          assert.equal(
            gateJob.defaults,
            undefined,
            `gate build job must not define defaults under ${GATE_KEY_VERSION} lock; bump GATE_KEY_VERSION and update this test`,
          )
          assert.deepEqual(
            gateJob.env,
            {
              RUSTUP_TOOLCHAIN: "1.100.0",
              CARGO_INCREMENTAL: "0",
              CARGO_TERM_COLOR: "never",
              NORN_CI_SCOPE: "${{ github.event_name == 'pull_request' && 'affected' || 'full' }}",
            },
            `gate build job env drifted from ${GATE_KEY_VERSION} lock; bump GATE_KEY_VERSION and update this test`,
          )

          const steps = gateJob.steps ?? []
          const cargoBuildSteps = steps.filter(
            step => typeof step.run === "string" && step.run.includes("cargo "),
          )
          assert.equal(
            cargoBuildSteps.length,
            1,
            `expected exactly 1 cargo step in gate build job for ${GATE_KEY_VERSION}`,
          )
          const buildStep = cargoBuildSteps[0]!
          assert.equal(
            buildStep.env,
            undefined,
            `gate build cargo step must not add unhashed env overrides under ${GATE_KEY_VERSION}`,
          )
          const buildLines = String(buildStep.run)
            .split("\n")
            .map(line => line.trim())
            .filter(line => line.length > 0)
          assert.deepEqual(
            buildLines,
            [
              'rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --no-self-update',
              "cargo build --locked --release --manifest-path crates/norn-skeleton-guard/Cargo.toml --target-dir crates/norn-skeleton-guard/target --bin norn-gate",
            ],
            `gate build command drifted from ${GATE_KEY_VERSION} lock; bump GATE_KEY_VERSION and update this test`,
          )

          const keyStep = steps.find(step => step.id === "gate-key")
          assert.ok(keyStep, "gate build job must define gate-key step")
          assert.deepEqual(keyStep.env, {
            GATE_OS: "${{ runner.os }}",
            GATE_ARCH: "${{ runner.arch }}",
          })
          const keyRun = String(keyStep.run ?? "")
          for (const flag of ['--root "$PWD"', '--os "$GATE_OS"', '--arch "$GATE_ARCH"', '--toolchain "$RUSTUP_TOOLCHAIN"']) {
            assert.ok(keyRun.includes(flag), `gate-key step must pass ${flag}`)
          }
        }),
      ),
    ))

  test("lean-key matches snapshot.SOURCES, golden vector under LEAN_KEY_VERSION, and reacts to every input", () =>
    Effect.runPromise(
      checkProperty("lean-key-and-staging-laws", [1], () =>
        Effect.gen(function* () {
          const snapRes = yield* runCapture(
            [
              "python3",
              "-B",
              "-c",
              "import json, sys; sys.path.insert(0, 'verification/assurance'); import snapshot; print(json.dumps(sorted(str(p) for p in snapshot.SOURCES)))",
            ],
            { cwd: REPO_ROOT },
          )
          assert.equal(snapRes.exitCode, 0, snapRes.stderr)
          const snapshotSources = JSON.parse(snapRes.stdout) as string[]
          assert.deepEqual(
            [...LEAN_KEY_FILES],
            snapshotSources,
            "LEAN_KEY_FILES must exactly match verification/assurance/snapshot.py SOURCES",
          )

          const digest = "47bf4bbd78f70c2e9670598ab7124d92b6efb7330ff33e5fbb4030f6fd72e4e4"
          const key1 = yield* computeLeanKey({ root: REPO_ROOT, version: "4.34.1", digest })
          const key2 = yield* computeLeanKey({ root: REPO_ROOT, version: "4.34.1", digest })
          assert.equal(key1, key2)

          const expectedHash = createHash("sha256")
          expectedHash.update(`${LEAN_KEY_VERSION}\0`)
          expectedHash.update("4.34.1\0")
          expectedHash.update(`${digest}\0`)
          for (const relPath of LEAN_KEY_FILES) {
            const content = readFileSync(join(REPO_ROOT, relPath))
            expectedHash.update(`F\0${relPath}\0${content.length}\0`)
            expectedHash.update(content)
            expectedHash.update("\0")
          }
          assert.equal(key1, `4.34.1-${expectedHash.digest("hex")}`)

          const diffVersion = yield* computeLeanKey({ root: REPO_ROOT, version: "4.34.2", digest })
          assert.notEqual(diffVersion, key1)
          const diffDigest = yield* computeLeanKey({ root: REPO_ROOT, version: "4.34.1", digest: KEY_A })
          assert.notEqual(diffDigest, key1)

          const badVersion = yield* Effect.result(computeLeanKey({ root: REPO_ROOT, version: "4.34/1", digest }))
          assert.equal(Result.isFailure(badVersion), true)
          const badDigest = yield* Effect.result(computeLeanKey({ root: REPO_ROOT, version: "4.34.1", digest: "not-hex" }))
          assert.equal(Result.isFailure(badDigest), true)

          yield* withTempDir("norn-lean-key-", dir =>
            Effect.gen(function* () {
              for (const relPath of LEAN_KEY_FILES) {
                const full = join(dir, relPath)
                mkdirSync(dirname(full), { recursive: true })
                writeFileSync(full, `content:${relPath}\n`, "utf8")
              }
              const baseKey = yield* computeLeanKey({ root: dir, version: "4.34.1", digest })
              for (const relPath of LEAN_KEY_FILES) {
                const full = join(dir, relPath)
                writeFileSync(full, `mutated:${relPath}\n`, "utf8")
                const mutatedKey = yield* computeLeanKey({ root: dir, version: "4.34.1", digest })
                assert.notEqual(mutatedKey, baseKey, `mutating ${relPath} must change lean-key`)
                writeFileSync(full, `content:${relPath}\n`, "utf8")
              }

              const reportPath = join(dir, "lean.json")
              const validReport = JSON.stringify({
                status: "passed",
                lean: "4.34.1",
                input_sha256: { "verification/assurance/Audit.lean": KEY_A },
                source_sha256: { "Audit.lean": KEY_A },
              })
              writeFileSync(reportPath, validReport, "utf8")
              const stagedDir = join(dir, "staged-lean")
              const staged = yield* stageLean({ report: reportPath, key: baseKey, outDir: stagedDir })
              assert.equal(staged.key, baseKey)
              assert.equal(staged.sha256, sha256(new TextEncoder().encode(validReport)))
              const manifest = JSON.parse(readFileSync(join(stagedDir, "manifest.json"), "utf8")) as Record<string, unknown>
              assert.deepEqual(manifest, { schema: 1, key: baseKey, sha256: staged.sha256 })

              const failedReportPath = join(dir, "failed-lean.json")
              writeFileSync(failedReportPath, JSON.stringify({ status: "failed", lean: "4.34.1", input_sha256: {}, source_sha256: {} }), "utf8")
              const failedStage = yield* Effect.result(stageLean({ report: failedReportPath, key: baseKey, outDir: stagedDir }))
              assert.equal(Result.isFailure(failedStage), true)

              const cliKeyCode = yield* runCli(["lean-key", "--root", dir, "--version", "4.34.1", "--digest", digest], {})
              assert.equal(cliKeyCode, 0)
              const cliStageDir = join(dir, "cli-staged-lean")
              const cliStageCode = yield* runCli(
                ["stage-lean", "--report", reportPath, "--key", baseKey, "--out-dir", cliStageDir],
                {},
              )
              assert.equal(cliStageCode, 0)
              assert.equal(existsSync(join(cliStageDir, "manifest.json")), true)
              assert.equal(existsSync(join(cliStageDir, "lean.json")), true)
            }),
          )
        }),
      ),
    ))

  test("fetchFromMain --kind lean accepts valid archive and refuses key/digest/status/entry mismatches without touching existing dest", () =>
    Effect.runPromise(
      checkProperty("fetch-lean-happy-and-refusals", [1], () =>
        withTempDir("norn-lean-fetch-", dir =>
          Effect.gen(function* () {
            const leanKey = `4.34.1-${KEY_A}`
            const validReport = new TextEncoder().encode(
              JSON.stringify({
                status: "passed",
                lean: "4.34.1",
                input_sha256: { "verification/assurance/Audit.lean": KEY_A },
                source_sha256: { "Audit.lean": KEY_A },
              }),
            )
            const goodZip = buildZip([
              { name: "manifest.json", data: JSON.stringify({ schema: 1, key: leanKey, sha256: sha256(validReport) }) },
              { name: "lean.json", data: validReport },
            ])
            const art = makeArtifact(goodZip, { id: 901, name: "proof-verdicts-lean-1" })
            const blobUrl = "https://blob.example.test/lean.zip?sig=ok"
            const { fetchFn } = createMockFetch({
              runs: [makeRun({ id: 500 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: goodZip },
            })
            const dest = join(dir, "out/lean.json")
            const outPath = join(dir, "lean.out")
            const res = yield* fetchFromMain({
              kind: "lean",
              repo: REPO,
              event: "pull_request",
              ref: "refs/pull/9/merge",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              headRepo: REPO,
              leanKey,
              dest,
              output: outPath,
              token: "tok",
              fetchFn,
              log: () => {},
            })
            assert.equal(res.hit, true)
            assert.equal(readFileSync(outPath, "utf8"), "hit=true\n")
            assert.deepEqual(new Uint8Array(readFileSync(dest)), validReport)

            const { fetchFn: mainPushFetch, requests: mainPushRequests } = createMockFetch({
              runs: [makeRun({ id: 500 })],
              artifactsByRun: { 500: { artifacts: [art] } },
              redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
              blobs: { [blobUrl]: goodZip },
            })
            const mainPushRes = yield* fetchFromMain({
              kind: "lean",
              repo: REPO,
              event: "push",
              ref: "refs/heads/main",
              headSha: HEAD_SHA,
              baseSha: BASE_SHA,
              leanKey,
              dest: join(dir, "main-push-lean.json"),
              token: "tok",
              fetchFn: mainPushFetch,
              log: () => {},
            })
            assert.equal(mainPushRes.hit, false)
            assert.equal(mainPushRequests.length, 0)

            const failedReport = new TextEncoder().encode(
              JSON.stringify({ status: "failed", lean: "4.34.1", input_sha256: {}, source_sha256: {} }),
            )
            const badZips: readonly (readonly [string, Uint8Array])[] = [
              [
                "wrong-key",
                buildZip([
                  { name: "manifest.json", data: JSON.stringify({ schema: 1, key: `4.34.1-${KEY_B}`, sha256: sha256(validReport) }) },
                  { name: "lean.json", data: validReport },
                ]),
              ],
              [
                "wrong-digest",
                buildZip([
                  { name: "manifest.json", data: JSON.stringify({ schema: 1, key: leanKey, sha256: KEY_B }) },
                  { name: "lean.json", data: validReport },
                ]),
              ],
              [
                "failed-status",
                buildZip([
                  { name: "manifest.json", data: JSON.stringify({ schema: 1, key: leanKey, sha256: sha256(failedReport) }) },
                  { name: "lean.json", data: failedReport },
                ]),
              ],
              [
                "extra-file",
                buildZip([
                  { name: "manifest.json", data: JSON.stringify({ schema: 1, key: leanKey, sha256: sha256(validReport) }) },
                  { name: "lean.json", data: validReport },
                  { name: "extra.txt", data: "x" },
                ]),
              ],
            ]

            for (const [label, badZip] of badZips) {
              const preserved = join(dir, `preserved-${label}.json`)
              writeFileSync(preserved, "{\"keep\":true}", "utf8")
              const badArt = makeArtifact(badZip, { id: 910, name: "proof-verdicts-lean-1" })
              const badBlob = `https://blob.example.test/lean-${label}.zip`
              const { fetchFn: badFetch } = createMockFetch({
                runs: [makeRun({ id: 500 })],
                artifactsByRun: { 500: { artifacts: [badArt] } },
                redirects: { [String(badArt.archive_download_url)]: { status: 302, location: badBlob } },
                blobs: { [badBlob]: badZip },
              })
              const badRes = yield* fetchFromMain({
                kind: "lean",
                repo: REPO,
                event: "pull_request",
                ref: "refs/pull/9/merge",
                headSha: HEAD_SHA,
                baseSha: BASE_SHA,
                headRepo: REPO,
                leanKey,
                dest: preserved,
                token: "tok",
                fetchFn: badFetch,
                log: () => {},
              })
              assert.equal(badRes.hit, false, `expected lean refusal for ${label}`)
              assert.equal(readFileSync(preserved, "utf8"), "{\"keep\":true}", `${label} must not disturb existing dest`)
            }
          }),
        ),
      ),
    ))

  test("fetchFromMain --kind runtime-controls reuses matching suites on pull requests only", () =>
    Effect.runPromise(
      withTempDir("norn-controls-fetch-", dir =>
        Effect.gen(function* () {
          const inputsDir = join(dir, "inputs")
          mkdirSync(inputsDir)
          const suites: Record<string, unknown> = {}
          const files = CONTROL_SUITE_NAMES.map(suite => {
            const { report, section } = CONTROL_SUITES[suite]
            const path = suite === "match-runtime" ? "crates/norn-match/src/lib.rs" : "crates/norn-cell/src/lib.rs"
            const key = suite === "batch-runtime" ? KEY_B : KEY_A
            writeFileSync(join(inputsDir, `${suite}.json`), JSON.stringify({
              schema: 1, suite, key, files: { "crates/norn-checker/src/proof_policy.json": KEY_B, [path]: KEY_A },
            }))
            const data = new TextEncoder().encode(JSON.stringify({
              scope: "sampled",
              policy_sha256: KEY_B,
              [section]: {
                inputs: { [suite === "match-runtime" ? "lib.rs" : path]: KEY_A },
                rejected_mutants: { planted: {} },
              },
            }))
            suites[suite] = { key: KEY_A, sha256: sha256(data) }
            return { name: report, data }
          })
          const zip = buildZip([{ name: "manifest.json", data: JSON.stringify({ schema: 1, suites }) }, ...files])
          const art = makeArtifact(zip, { id: 951, name: "proof-verdicts-runtime-controls-1" })
          const blobUrl = "https://blob.example.test/controls.zip"
          const attempt = (name: string, change: Record<string, unknown> = {}, digest?: string) =>
            Effect.gen(function* () {
              const listed = digest === undefined ? art : { ...art, digest }
              const { fetchFn, requests } = createMockFetch({
                runs: [makeRun({ id: 500 })],
                artifactsByRun: { 500: { artifacts: [listed] } },
                redirects: { [String(art.archive_download_url)]: { status: 302, location: blobUrl } },
                blobs: { [blobUrl]: zip },
              })
              const dest = join(dir, name)
              const result = yield* fetchFromMain({
                kind: "runtime-controls",
                repo: REPO,
                event: "pull_request",
                ref: "refs/pull/9/merge",
                headSha: HEAD_SHA,
                baseSha: BASE_SHA,
                headRepo: REPO,
                controlInputs: inputsDir,
                dest,
                token: "tok",
                fetchFn,
                log: () => {},
                ...change,
              })
              return { result, requests: requests.length, reports: existsSync(dest) ? readdirSync(dest).sort() : [] }
            })

          const reused = yield* attempt("reused")
          assert.equal(reused.result.hit, true)
          assert.deepEqual(
            reused.reports,
            CONTROL_SUITE_NAMES.filter(suite => suite !== "batch-runtime").map(suite => CONTROL_SUITES[suite].report as string).sort(),
          )
          for (const [name, change] of [
            ["main", { event: "push", ref: "refs/heads/main" }],
            ["staging", { event: "push", ref: "refs/heads/staging" }],
            ["dispatch", { event: "workflow_dispatch", ref: "refs/heads/main" }],
            ["fork", { headRepo: "someone/norn" }],
            ["no-inputs", { controlInputs: undefined }],
          ] as const) {
            const cold = yield* attempt(name, change)
            assert.deepEqual([cold.result.hit, cold.requests, cold.reports], [false, 0, []], name)
          }
          const swapped = yield* attempt("swapped", {}, `sha256:${KEY_B}`)
          assert.deepEqual([swapped.result.hit, swapped.reports], [false, []])
        }),
      ),
    ))

  test("locks ci.yml lean build command and env to LEAN_KEY_VERSION", () =>
    Effect.runPromise(
      checkProperty("lean-build-command-key-version-lock", [1], () =>
        Effect.sync(() => {
          assert.equal(
            LEAN_KEY_VERSION,
            "norn-lean-key/v1",
            "LEAN_KEY_VERSION changed; update this lock alongside the ci.yml lean build command",
          )

          const ciRaw = readFileSync(join(REPO_ROOT, ".github/workflows/ci.yml"), "utf8")
          const ci = Bun.YAML.parse(ciRaw) as {
            readonly env?: Record<string, unknown>
            readonly defaults?: Record<string, unknown>
            readonly jobs: Record<
              string,
              {
                readonly name?: string
                readonly "runs-on"?: string
                readonly permissions?: Record<string, unknown>
                readonly outputs?: Record<string, unknown>
                readonly env?: Record<string, unknown>
                readonly defaults?: Record<string, unknown>
                readonly steps?: readonly Record<string, unknown>[]
              }
            >
          }

          assert.equal(ci.env, undefined)
          assert.equal(ci.defaults, undefined)

          const leanJob = ci.jobs.proofs
          assert.ok(leanJob, "ci.yml must define jobs.proofs")
          assert.equal(leanJob.name, "proofs")
          assert.equal(leanJob["runs-on"], "ubuntu-24.04")
          assert.equal(leanJob.defaults, undefined)
          assert.deepEqual(leanJob.permissions, { contents: "read", actions: "read" })
          assert.deepEqual(leanJob.env, {
            LEAN_VERSION: "4.34.1",
            LEAN_DIGEST: "47bf4bbd78f70c2e9670598ab7124d92b6efb7330ff33e5fbb4030f6fd72e4e4",
            RUSTUP_TOOLCHAIN: "1.100.0-x86_64-unknown-linux-gnu",
            NORN_CI_BASE: "${{ needs.plan.outputs.base_sha }}",
            VERUS_USE_RUSTUP: "1",
          })
          assert.equal(leanJob.outputs?.lean_outcome, "${{ steps.lean-digests.outputs.outcome }}")

          const steps = leanJob.steps ?? []
          const keyStep = steps.find(step => step.id === "lean-key")
          assert.ok(keyStep, "lean job must define lean-key step")
          const keyRun = String(keyStep.run ?? "")
          for (const flag of ['--root "$PWD"', '--version "$LEAN_VERSION"', '--digest "$LEAN_DIGEST"']) {
            assert.ok(keyRun.includes(flag), `lean-key step must pass ${flag}`)
          }

          const fetchStep = steps.find(step => step.id === "reuse-lean")
          assert.ok(fetchStep, "lean job must define reuse-lean step")
          assert.equal(fetchStep.if, "${{ github.event_name == 'pull_request' }}")
          assert.equal(String(fetchStep.run ?? "").includes("--kind lean"), true)
          assert.equal(String(fetchStep.run ?? "").includes('--lean-key "$LEAN_KEY"'), true)

          for (const stepName of [
            "Install checksum-pinned Lean",
            "Prepare the locked Lean proof libraries",
            "Check composition theorems and their axioms",
          ]) {
            const step = steps.find(s => s.name === stepName)
            assert.ok(step, `lean job must define ${stepName}`)
            assert.equal(step.if, "steps.reuse-lean.outputs.hit != 'true'")
            assert.equal(step.env, undefined, `${stepName} must not add unhashed env overrides under ${LEAN_KEY_VERSION}`)
          }

          const checkStep = steps.find(s => s.name === "Check composition theorems and their axioms")
          assert.equal(
            String(checkStep?.run ?? "").includes('verification/assurance/check.sh "$RUNNER_TEMP/assurance-libs"'),
            true,
          )

          const digestsStep = steps.find(step => step.id === "lean-digests")
          assert.ok(digestsStep, "lean job must define digests step")
          assert.deepEqual(digestsStep.env, {
            REUSE_HIT: "${{ steps.reuse-lean.outputs.hit }}",
          })
          const digestsLines = String(digestsStep.run ?? "")
            .split("\n")
            .map(line => line.trim())
            .filter(line => line.length > 0)
          assert.deepEqual(digestsLines, [
            "set -euo pipefail",
            "outcome=proved",
            'if [[ "$REUSE_HIT" == "true" ]]; then',
            "outcome=cached",
            "fi",
            'echo "report=$(sha256sum "$RUNNER_TEMP/lean.json" | cut -d \' \' -f1)" >> "$GITHUB_OUTPUT"',
            'echo "outcome=$outcome" >> "$GITHUB_OUTPUT"',
          ])

          const assuranceSteps = ci.jobs.assurance?.steps ?? []
          const reportStep = assuranceSteps.find(
            s => typeof s.run === "string" && s.run.includes("verification/engine/report.py"),
          )
          assert.ok(reportStep, "assurance job must invoke verification/engine/report.py")
          assert.equal((reportStep.env as Record<string, unknown> | undefined)?.LEAN_OUTCOME, "${{ needs.proofs.outputs.lean_outcome }}")
          assert.equal(String(reportStep.run ?? "").includes('"$LEAN_OUTCOME" "$RUNTIME_OUTCOMES" >'), true)
          assert.equal(
            (reportStep.env as Record<string, unknown> | undefined)?.RUNTIME_OUTCOMES,
            "${{ needs.runtime_controls.outputs.outcomes }}",
          )
        }),
      ),
    ))
})
